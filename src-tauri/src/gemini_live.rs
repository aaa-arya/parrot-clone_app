//! Gemini Live API (`BidiGenerateContent`) WebSocket bridge over `tokio-rustls`.

use crate::audio;
use crate::firestore::AssistantConfig;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, protocol::Message, Error as WebSocketError,
};

const GEMINI_HOST: &str = "generativelanguage.googleapis.com";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiTranscriptEvent {
    pub role: String,
    pub text: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiStatusEvent {
    pub active: bool,
    pub detail: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiRecordingEvent {
    pub recording_id: String,
    pub duration_secs: u64,
}

const RECORDING_RATE: u32 = 16_000;
const MAX_RECORDING_SAMPLES: usize = 16_000 * 60 * 20; // cap at ~20 minutes (~38 MB)

fn save_wav_pcm16_mono(path: &std::path::Path, sample_rate: u32, samples: &[i16]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, wav).map_err(|e| e.to_string())
}

pub struct GeminiSessionHandle {
    stop: Arc<AtomicBool>,
    cancel: Arc<tokio::sync::Notify>,
}

impl GeminiSessionHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.cancel.notify_one();
    }
}

pub fn start_session(
    app: AppHandle,
    api_key: String,
    assistant: AssistantConfig,
) -> GeminiSessionHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let cancel = Arc::new(tokio::sync::Notify::new());
    let cancel_bg = cancel.clone();
    tauri::async_runtime::spawn(async move {
        let mut attempt = 0u32;
        let mut terminal_error = None;
        while !stop_bg.load(Ordering::Acquire) {
            let _ = app.emit(
                "gemini-status",
                GeminiStatusEvent {
                    active: true,
                    detail: format!("Connecting Gemini Live ({})…", assistant.name),
                },
            );
            let run = run_gemini_live(&app, &stop_bg, &cancel_bg, &api_key, &assistant);
            tokio::pin!(run);
            let result = tokio::select! {
                result = &mut run => Some(result),
                _ = cancel_bg.notified() => None,
            };
            if stop_bg.load(Ordering::Acquire) || result.is_none() {
                break;
            }

            let error = match result.expect("cancellation handled above") {
                Ok(()) => break,
                Err(err) => err,
            };
            if !is_retryable_error(&error) {
                terminal_error = Some(error);
                break;
            }

            attempt = attempt.saturating_add(1);
            let delay_secs = retry_delay_secs(attempt);
            let _ = app.emit(
                "gemini-status",
                GeminiStatusEvent {
                    active: true,
                    detail: format!("Reconnecting Gemini Live in {delay_secs}s: {error}"),
                },
            );
            tokio::select! {
                _ = cancel_bg.notified() => break,
                _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {},
            }
        }

        if let Some(err) = terminal_error {
            let _ = app.emit("gemini-error", err.clone());
            let _ = app.emit(
                "gemini-status",
                GeminiStatusEvent {
                    active: false,
                    detail: err,
                },
            );
        }
    });
    GeminiSessionHandle { stop, cancel }
}

fn retry_delay_secs(attempt: u32) -> u64 {
    1u64 << attempt.saturating_sub(1).min(5)
}

fn is_retryable_error(error: &str) -> bool {
    if let Some(status_line) = error.strip_prefix("Gemini Live rejected connection: ") {
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok());
        return matches!(status, Some(429) | Some(500..=599));
    }

    if error.contains("Unsupported WASAPI") || error.contains("Invalid Gemini host") {
        return false;
    }

    if let Some(code) = error
        .strip_prefix("Gemini closed (")
        .and_then(|tail| tail.split(')').next())
        .and_then(|value| value.parse::<u16>().ok())
    {
        return !matches!(code, 1002 | 1003 | 1007 | 1008 | 1009);
    }

    true
}

async fn run_gemini_live(
    app: &AppHandle,
    stop: &Arc<AtomicBool>,
    cancel: &Arc<tokio::sync::Notify>,
    api_key: &str,
    assistant: &AssistantConfig,
) -> Result<(), String> {
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let tcp = TcpStream::connect((GEMINI_HOST, 443))
        .await
        .map_err(|e| format!("Gemini TCP connect failed: {e}"))?;
    let server_name = rustls::pki_types::ServerName::try_from(GEMINI_HOST)
        .map_err(|_| "Invalid Gemini host".to_string())?
        .to_owned();
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| format!("Gemini TLS handshake failed: {e}"))?;

    let query = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("key", api_key);
        serializer.finish()
    };
    let url = format!(
        "wss://{GEMINI_HOST}/ws/google.ai.generativelanguage.v1alpha.GenerativeService.BidiGenerateContent?{}",
        query
    );
    let mut request = url
        .into_client_request()
        .map_err(|e| format!("Could not build Gemini WebSocket request: {e}"))?;
    request.headers_mut().insert(
        "x-goog-api-key",
        HeaderValue::from_str(api_key)
            .map_err(|e| format!("Invalid Gemini API key header: {e}"))?,
    );
    let mut ws = match client_async(request, tls).await {
        Ok((ws, _response)) => ws,
        Err(WebSocketError::Http(response)) => {
            return Err(format!(
                "Gemini Live rejected connection: HTTP {} {}",
                response.status().as_u16(),
                response.status().canonical_reason().unwrap_or("")
            ));
        }
        Err(err) => return Err(format!("Gemini WebSocket handshake failed: {err}")),
    };

    let model_name = if assistant.model.starts_with("models/") {
        assistant.model.clone()
    } else if assistant.model.contains("gemini") {
        format!("models/{}", assistant.model)
    } else {
        "models/gemini-3.1-flash-live-preview".to_string()
    };

    let setup_msg = json!({
        "setup": {
            "model": model_name,
            "generationConfig": {
                "responseModalities": ["AUDIO"]
            },
            "systemInstruction": {
                "parts": [{ "text": assistant.system_prompt }]
            }
        }
    });
    ws.send(Message::text(setup_msg.to_string()))
        .await
        .map_err(|e| format!("Gemini setup send failed: {e}"))?;

    let (tx_pcm, mut rx_pcm) = tokio::sync::mpsc::channel::<Vec<i16>>(32);
    let (tx_audio_error, mut rx_audio_error) = tokio::sync::mpsc::unbounded_channel::<String>();
    let out_device_id = Arc::new(Mutex::new(None::<String>));
    let ai_last_audio_ms = Arc::new(AtomicU64::new(0));
    let _cap_handle = audio::spawn_call_capture(
        stop.clone(),
        tx_pcm,
        tx_audio_error.clone(),
        out_device_id.clone(),
        ai_last_audio_ms.clone(),
    );

    let (tx_out, mut rx_out) = tokio::sync::mpsc::unbounded_channel::<Vec<i16>>();
    let clear_audio = Arc::new(AtomicBool::new(false));
    let clear_audio_out = clear_audio.clone();
    let out_device_id_out = out_device_id.clone();
    let ai_last_audio_ms_out = ai_last_audio_ms.clone();
    let (tx_name, rx_name) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let stop_out = stop.clone();
    let tx_audio_error_out = tx_audio_error;
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            match audio::CallAudioOut::open() {
                Ok(out) => {
                    if let Ok(mut g) = out_device_id_out.lock() {
                        *g = Some(out.device_id.clone());
                    }
                    let _ = tx_name.send(Ok(out.device_name.clone()));
                    while !stop_out.load(Ordering::Relaxed) {
                        if clear_audio_out.swap(false, Ordering::AcqRel) {
                            while rx_out.try_recv().is_ok() {}
                        }
                        match rx_out.blocking_recv() {
                            Some(pcm) => {
                                if clear_audio_out.swap(false, Ordering::AcqRel) {
                                    while rx_out.try_recv().is_ok() {}
                                    continue;
                                }
                                // Keep loopback muted for the full duration of this queued chunk,
                                // then let the capture endpoint's buffers drain before reopening it.
                                // A timestamp of only the last write allowed long utterances to
                                // leak their final words back into Gemini and trigger repetition.
                                let playback_ms = (pcm.len() as u64 * 1_000 / 24_000).max(1);
                                let playback_until = audio::now_ms()
                                    .saturating_add(playback_ms)
                                    .saturating_add(1_500);
                                ai_last_audio_ms_out.fetch_max(playback_until, Ordering::Relaxed);
                                if let Err(err) = out.write_pcm16_mono(24_000, &pcm) {
                                    let _ = tx_audio_error_out.send(err);
                                    break;
                                }
                                let drain_until = audio::now_ms().saturating_add(1_500);
                                ai_last_audio_ms_out.fetch_max(drain_until, Ordering::Relaxed);
                            }
                            None => break,
                        }
                    }
                }
                Err(e) => {
                    let _ = tx_name.send(Err(e));
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = tx_name.send(Ok("Mock audio".into()));
            while rx_out.blocking_recv().is_some() {}
        }
    });

    let device_name = rx_name
        .await
        .map_err(|_| "Audio thread exited".to_string())?
        .map_err(|e| format!("Audio out error: {e}"))?;
    let _ = app.emit(
        "gemini-status",
        GeminiStatusEvent {
            active: true,
            detail: format!("Gemini Live connected · Audio out: {device_name}"),
        },
    );

    let mut recording_samples = Vec::<i16>::new();
    let recording_id = format!(
        "rec-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    let mut setup_complete = false;
    let mut pending_audio = VecDeque::<Vec<i16>>::new();
    let mut audio_flush = tokio::time::interval(std::time::Duration::from_millis(100));
    audio_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        tokio::select! {
            _ = cancel.notified() => break,
            Some(err) = rx_audio_error.recv() => {
                return Err(format!("Call audio device failed: {err}"));
            }
            _ = audio_flush.tick(), if setup_complete && !pending_audio.is_empty() => {
                if let Some(chunk) = pending_audio.pop_front() {
                    send_pcm_chunk(&mut ws, &chunk).await?;
                }
            }
            Some(chunk) = rx_pcm.recv() => {
                if recording_samples.len() < MAX_RECORDING_SAMPLES {
                    let take = chunk.len().min(MAX_RECORDING_SAMPLES - recording_samples.len());
                    recording_samples.extend_from_slice(&chunk[..take]);
                }
                if setup_complete && pending_audio.is_empty() {
                    send_pcm_chunk(&mut ws, &chunk).await?;
                } else {
                    if pending_audio.len() == 150 {
                        pending_audio.pop_front();
                    }
                    pending_audio.push_back(chunk);
                }
            }
            frame = ws.next() => {
                let message = match frame {
                    Some(Ok(message)) => message,
                    Some(Err(err)) => return Err(format!("Gemini WebSocket read failed: {err}")),
                    None => return Err("Gemini WebSocket stream ended unexpectedly".into()),
                };
                let payload = match message {
                    Message::Text(text) => text.as_bytes().to_vec(),
                    Message::Binary(bytes) => bytes.to_vec(),
                    Message::Ping(payload) => {
                        ws.send(Message::Pong(payload)).await
                            .map_err(|e| format!("Gemini WebSocket pong failed: {e}"))?;
                        continue;
                    }
                    Message::Pong(_) | Message::Frame(_) => continue,
                    Message::Close(frame) => {
                        if let Some(frame) = frame {
                            let code = u16::from(frame.code);
                            if code != 1000 && code != 1001 {
                                return Err(format!("Gemini closed ({code}): {}", frame.reason));
                            }
                        }
                        break;
                    }
                };
                let Ok(v) = serde_json::from_slice::<Value>(&payload) else { continue };
                if !setup_complete && v.get("setupComplete").is_some() {
                    setup_complete = true;
                    if !assistant.first_message.trim().is_empty() {
                        let greet = json!({
                            "clientContent": {
                                "turns": [{
                                    "role": "user",
                                    "parts": [{ "text": format!("Greet the caller by saying: {}", assistant.first_message) }]
                                }],
                                "turnComplete": true
                            }
                        });
                        ws.send(Message::text(greet.to_string()))
                            .await
                            .map_err(|e| format!("Gemini greeting send failed: {e}"))?;
                    }
                }
                if let Some(sc) = v.get("serverContent") {
                    if sc.get("interrupted").and_then(Value::as_bool) == Some(true) {
                        clear_audio.store(true, Ordering::Release);
                    }
                    if let Some(in_tr) = sc.get("inputTranscription").and_then(|t| t.get("text")).and_then(|s| s.as_str()) {
                        if !in_tr.trim().is_empty() {
                            let _ = app.emit("gemini-transcript", GeminiTranscriptEvent { role: "caller".into(), text: in_tr.trim().into() });
                        }
                    }
                    if let Some(out_tr) = sc.get("outputTranscription").and_then(|t| t.get("text")).and_then(|s| s.as_str()) {
                        if !out_tr.trim().is_empty() {
                            let _ = app.emit("gemini-transcript", GeminiTranscriptEvent { role: "assistant".into(), text: out_tr.trim().into() });
                        }
                    }
                    if let Some(parts) = sc.get("modelTurn").and_then(|m| m.get("parts")).and_then(|p| p.as_array()) {
                        for part in parts {
                            if let Some(txt) = part.get("text").and_then(|s| s.as_str()) {
                                if !txt.trim().is_empty() {
                                    let _ = app.emit("gemini-transcript", GeminiTranscriptEvent { role: "assistant".into(), text: txt.trim().into() });
                                }
                            }
                            if let Some(b64) = part.get("inlineData").and_then(|d| d.get("data")).and_then(|s| s.as_str()) {
                                if let Ok(bytes) = B64.decode(b64) {
                                    let pcm16: Vec<i16> = bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
                                    // Downsample 24 kHz Gemini output to 16 kHz for local call recording.
                                    if !pcm16.is_empty() && recording_samples.len() < MAX_RECORDING_SAMPLES {
                                        let out_len = ((pcm16.len() as u64 * RECORDING_RATE as u64) / 24_000).max(1) as usize;
                                        for i in 0..out_len {
                                            if recording_samples.len() >= MAX_RECORDING_SAMPLES {
                                                break;
                                            }
                                            let src_idx = ((i as u64 * 24_000) / RECORDING_RATE as u64) as usize;
                                            recording_samples.push(pcm16[src_idx.min(pcm16.len() - 1)]);
                                        }
                                    }
                                    tx_out
                                        .send(pcm16)
                                        .map_err(|_| "Audio output thread exited".to_string())?;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let _ = ws.close(None).await;
    if recording_samples.len() > RECORDING_RATE as usize / 2 {
        if let Ok(dir) = app.path().app_local_data_dir() {
            let rec_path = dir.join("recordings").join(format!("{recording_id}.wav"));
            let duration_secs = (recording_samples.len() as u64) / RECORDING_RATE as u64;
            if save_wav_pcm16_mono(&rec_path, RECORDING_RATE, &recording_samples).is_ok() {
                let _ = app.emit(
                    "gemini-recording",
                    GeminiRecordingEvent {
                        recording_id,
                        duration_secs,
                    },
                );
            }
        }
    }
    Ok(())
}

async fn send_pcm_chunk<S>(stream: &mut S, chunk: &[i16]) -> Result<(), String>
where
    S: futures_util::Sink<Message> + Unpin,
    S::Error: std::fmt::Display,
{
    let mut raw = Vec::with_capacity(chunk.len() * 2);
    for sample in chunk {
        raw.extend_from_slice(&sample.to_le_bytes());
    }
    let msg = json!({
        "realtimeInput": {
            "audio": {
                "data": B64.encode(&raw),
                "mimeType": "audio/pcm;rate=16000"
            }
        }
    });
    stream
        .send(Message::text(msg.to_string()))
        .await
        .map_err(|e| format!("Gemini send failed: {e}"))
}
