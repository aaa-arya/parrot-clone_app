//! Windows WASAPI live audio I/O for Gemini Live voice calls.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
#[cfg(windows)]
use windows::Win32::Media::Audio::{
    eCommunications, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE, DEVICE_STATEMASK_ALL, DEVICE_STATE_ACTIVE,
    WAVEFORMATEXTENSIBLE,
};
#[cfg(windows)]
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};

#[cfg(windows)]
const WAVE_FORMAT_PCM: u16 = 1;
#[cfg(windows)]
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
#[cfg(windows)]
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
#[cfg(windows)]
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_U128: u128 = 0x00000003_0000_0010_8000_00aa00389b71;
#[cfg(windows)]
const KSDATAFORMAT_SUBTYPE_PCM_U128: u128 = 0x00000001_0000_0010_8000_00aa00389b71;

/// Persistent WASAPI render stream for playing Gemini's 24 kHz PCM16 audio into the call.
#[cfg(windows)]
pub struct CallAudioOut {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: usize,
    dst_rate: u32,
    dst_channels: usize,
    dst_bits: u16,
    dst_valid_bits: u16,
    is_float: bool,
    is_pcm: bool,
    did_com_init: bool,
    pub device_id: String,
    pub device_name: String,
}

#[cfg(windows)]
impl CallAudioOut {
    pub fn open() -> Result<Self, String> {
        unsafe {
            let did_com_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;

            let (chosen, _all) = find_call_render_device(&enumerator);
            let (device, device_name) = chosen
                .or_else(|| {
                    enumerator
                        .GetDefaultAudioEndpoint(eRender, eCommunications)
                        .ok()
                        .map(|d| (d, "Default Communications Output".to_string()))
                })
                .ok_or("No active audio render endpoint found")?;

            let device_id = audio_endpoint_id(&device).unwrap_or_default();
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioClient: {e}"))?;
            let mix_ptr = client
                .GetMixFormat()
                .map_err(|e| format!("GetMixFormat: {e}"))?;
            let mix = &*mix_ptr;
            let dst_rate = mix.nSamplesPerSec;
            let dst_channels = mix.nChannels as usize;
            let dst_bits = mix.wBitsPerSample;
            let format_tag = mix.wFormatTag;
            let (is_float, is_pcm, dst_valid_bits) = if format_tag == WAVE_FORMAT_IEEE_FLOAT {
                (true, false, dst_bits)
            } else if format_tag == WAVE_FORMAT_EXTENSIBLE {
                let ext = &*(mix_ptr as *const WAVEFORMATEXTENSIBLE);
                let sub = ext.SubFormat;
                let valid_bits = ext.Samples.wValidBitsPerSample;
                (
                    sub == windows::core::GUID::from_u128(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_U128),
                    sub == windows::core::GUID::from_u128(KSDATAFORMAT_SUBTYPE_PCM_U128),
                    if valid_bits == 0 {
                        dst_bits
                    } else {
                        valid_bits
                    },
                )
            } else if format_tag == WAVE_FORMAT_PCM {
                (false, true, dst_bits)
            } else {
                CoTaskMemFree(Some(mix_ptr.cast()));
                return Err(format!("Unsupported WASAPI mix format tag: {format_tag}"));
            };
            if !((is_float && dst_bits == 32)
                || (is_pcm
                    && matches!(dst_bits, 16 | 24 | 32)
                    && dst_valid_bits > 0
                    && dst_valid_bits <= dst_bits))
            {
                CoTaskMemFree(Some(mix_ptr.cast()));
                return Err(format!(
                    "Unsupported WASAPI output format: {}-bit {}",
                    dst_bits,
                    if is_float { "float" } else { "PCM" }
                ));
            }

            let init_res =
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, mix_ptr, None);
            CoTaskMemFree(Some(mix_ptr.cast()));
            init_res.map_err(|e| format!("IAudioClient::Initialize: {e}"))?;

            let buffer_frames = client
                .GetBufferSize()
                .map_err(|e| format!("GetBufferSize: {e}"))?
                as usize;
            let render: IAudioRenderClient = client
                .GetService()
                .map_err(|e| format!("GetService IAudioRenderClient: {e}"))?;
            client
                .Start()
                .map_err(|e| format!("IAudioClient::Start: {e}"))?;

            Ok(Self {
                client,
                render,
                buffer_frames,
                dst_rate,
                dst_channels,
                dst_bits,
                dst_valid_bits,
                is_float,
                is_pcm,
                did_com_init,
                device_id,
                device_name,
            })
        }
    }

    pub fn write_pcm16_mono(&self, src_rate: u32, samples: &[i16]) -> Result<(), String> {
        if samples.is_empty() {
            return Ok(());
        }
        let dst_frames =
            ((samples.len() as u64 * self.dst_rate as u64) / src_rate as u64).max(1) as usize;
        let mut written = 0usize;
        let mut last_progress = std::time::Instant::now();
        unsafe {
            while written < dst_frames {
                let padding = self
                    .client
                    .GetCurrentPadding()
                    .map_err(|e| format!("GetCurrentPadding: {e}"))?
                    as usize;
                let avail = self.buffer_frames.saturating_sub(padding);
                if avail == 0 {
                    if last_progress.elapsed() >= std::time::Duration::from_secs(2) {
                        return Err(
                            "Audio output buffer stopped draining; check the selected speaker endpoint."
                                .into(),
                        );
                    }
                    std::thread::sleep(std::time::Duration::from_millis(8));
                    continue;
                }
                last_progress = std::time::Instant::now();
                let to_write = avail.min(dst_frames - written);
                let buf_ptr = self
                    .render
                    .GetBuffer(to_write as u32)
                    .map_err(|e| format!("GetBuffer: {e}"))?;

                for i in 0..to_write {
                    let dst_idx = written + i;
                    let src_pos = (dst_idx as f64) * (src_rate as f64) / (self.dst_rate as f64);
                    let idx0 = (src_pos as usize).min(samples.len().saturating_sub(1));
                    let idx1 = (idx0 + 1).min(samples.len().saturating_sub(1));
                    let frac = (src_pos - idx0 as f64) as f32;
                    let s0 = samples[idx0] as f32 / 32768.0;
                    let s1 = samples[idx1] as f32 / 32768.0;
                    let sample_f32 = s0 + (s1 - s0) * frac;

                    for ch in 0..self.dst_channels {
                        let out_idx = i * self.dst_channels + ch;
                        if self.is_float && self.dst_bits == 32 {
                            *(buf_ptr as *mut f32).add(out_idx) = sample_f32;
                        } else if self.is_pcm {
                            let shift = self.dst_bits - self.dst_valid_bits;
                            let max = (1i64 << (self.dst_valid_bits - 1)) - 1;
                            let min = -(1i64 << (self.dst_valid_bits - 1));
                            let quantized = ((sample_f32 as f64) * max as f64)
                                .round()
                                .clamp(min as f64, max as f64)
                                as i64;
                            let value = quantized << shift;
                            match self.dst_bits {
                                16 => *(buf_ptr as *mut i16).add(out_idx) = value as i16,
                                24 => {
                                    let dst = (buf_ptr as *mut u8).add(out_idx * 3);
                                    *dst = value as u8;
                                    *dst.add(1) = (value >> 8) as u8;
                                    *dst.add(2) = (value >> 16) as u8;
                                }
                                32 => *(buf_ptr as *mut i32).add(out_idx) = value as i32,
                                _ => unreachable!("output format was validated"),
                            }
                        }
                    }
                }
                self.render
                    .ReleaseBuffer(to_write as u32, 0)
                    .map_err(|e| format!("ReleaseBuffer: {e}"))?;
                written += to_write;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for CallAudioOut {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if self.did_com_init {
                CoUninitialize();
            }
        }
    }
}

/// Captures caller audio from the PC's call playback loopback as 16 kHz PCM16 mono.
#[cfg(windows)]
pub fn spawn_call_capture(
    stop: Arc<AtomicBool>,
    tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    tx_error: tokio::sync::mpsc::UnboundedSender<String>,
    out_device_id: Arc<Mutex<Option<String>>>,
    ai_last_audio_ms: Arc<AtomicU64>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || unsafe {
        let did_init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Err(err) = capture_loop(&stop, &tx, &out_device_id, &ai_last_audio_ms) {
            let _ = tx_error.send(err);
        }
        if did_init {
            CoUninitialize();
        }
    })
}

#[cfg(not(windows))]
pub fn spawn_call_capture(
    _stop: Arc<AtomicBool>,
    _tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    _tx_error: tokio::sync::mpsc::UnboundedSender<String>,
    _out_device_id: Arc<Mutex<Option<String>>>,
    _ai_last_audio_ms: Arc<AtomicU64>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(|| {})
}

#[cfg(windows)]
unsafe fn capture_loop(
    stop: &AtomicBool,
    tx: &tokio::sync::mpsc::Sender<Vec<i16>>,
    out_device_id: &Mutex<Option<String>>,
    ai_last_audio_ms: &AtomicU64,
) -> Result<(), String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The Windows call is routed to this PC before Gemini starts. Loop back the call's render
        // endpoint so we receive caller audio without capturing the phone's HFP microphone.
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eCommunications)
            .map_err(|e| format!("No default communications render endpoint: {e}"))?;
        let device_id = audio_endpoint_id(&device)
            .ok_or_else(|| "Could not identify the communications render endpoint".to_string())?;
        if !capture_loop_on_device(
            stop,
            tx,
            &enumerator,
            &device,
            &device_id,
            out_device_id,
            ai_last_audio_ms,
        )? {
            return Ok(());
        }
    }
}

/// Returns true when the default endpoint changed and capture should be reopened.
#[cfg(windows)]
unsafe fn capture_loop_on_device(
    stop: &AtomicBool,
    tx: &tokio::sync::mpsc::Sender<Vec<i16>>,
    enumerator: &IMMDeviceEnumerator,
    device: &IMMDevice,
    device_id: &str,
    out_device_id: &Mutex<Option<String>>,
    ai_last_audio_ms: &AtomicU64,
) -> Result<bool, String> {
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK;

    let client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| e.to_string())?;
    let mix_ptr = client.GetMixFormat().map_err(|e| e.to_string())?;
    let mix = &*mix_ptr;
    let src_rate = mix.nSamplesPerSec;
    let src_channels = mix.nChannels as usize;
    let src_bits = mix.wBitsPerSample;
    let format_tag = mix.wFormatTag;
    let (is_float, is_pcm, src_valid_bits) = if format_tag == WAVE_FORMAT_IEEE_FLOAT {
        (true, false, src_bits)
    } else if format_tag == WAVE_FORMAT_PCM {
        (false, true, src_bits)
    } else if format_tag == WAVE_FORMAT_EXTENSIBLE {
        let ext = &*(mix_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        let valid_bits = ext.Samples.wValidBitsPerSample;
        (
            sub == windows::core::GUID::from_u128(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_U128),
            sub == windows::core::GUID::from_u128(KSDATAFORMAT_SUBTYPE_PCM_U128),
            if valid_bits == 0 {
                src_bits
            } else {
                valid_bits
            },
        )
    } else {
        CoTaskMemFree(Some(mix_ptr.cast()));
        return Err(format!(
            "Unsupported WASAPI capture format tag: {format_tag}"
        ));
    };
    if !((is_float && src_bits == 32)
        || (is_pcm
            && matches!(src_bits, 16 | 24 | 32)
            && src_valid_bits > 0
            && src_valid_bits <= src_bits))
    {
        CoTaskMemFree(Some(mix_ptr.cast()));
        return Err(format!(
            "Unsupported WASAPI capture format: {}-bit {}",
            src_bits,
            if is_float { "float" } else { "PCM" }
        ));
    }

    let init_res = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, mix_ptr, None);
    CoTaskMemFree(Some(mix_ptr.cast()));
    init_res.map_err(|e| e.to_string())?;

    let cap: IAudioCaptureClient = client.GetService().map_err(|e| e.to_string())?;
    client.Start().map_err(|e| e.to_string())?;

    let mut mono_16k = Vec::with_capacity(1600);
    let mut last_endpoint_check = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        if last_endpoint_check.elapsed() >= std::time::Duration::from_millis(300) {
            last_endpoint_check = std::time::Instant::now();
            if let Ok(current) = enumerator.GetDefaultAudioEndpoint(eRender, eCommunications) {
                if audio_endpoint_id(&current).as_deref() != Some(device_id) {
                    let _ = client.Stop();
                    return Ok(true);
                }
            }
        }
        loop {
            let Ok(packet_len) = cap.GetNextPacketSize() else {
                break;
            };
            if packet_len == 0 {
                break;
            }
            let mut data_ptr = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut pkt_flags = 0u32;
            if cap
                .GetBuffer(&mut data_ptr, &mut frames, &mut pkt_flags, None, None)
                .is_err()
            {
                break;
            }
            const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;
            let n_frames = frames as usize;
            let is_silent = (pkt_flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0;
            // Echo gate: when Gemini plays on the same endpoint we loop back, mute captured
            // audio through the estimated end of its current output chunk plus a drain tail.
            let same_endpoint = out_device_id
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .map(|id| id.eq_ignore_ascii_case(device_id))
                .unwrap_or(false);
            let ai_audio_until = ai_last_audio_ms.load(Ordering::Relaxed);
            let echo_gated = same_endpoint && ai_audio_until > now_ms();
            if echo_gated {
                mono_16k.clear();
            } else if n_frames > 0 && !data_ptr.is_null() && !is_silent {
                let out_frames = ((n_frames as u64 * 16_000) / src_rate as u64).max(1) as usize;
                for i in 0..out_frames {
                    let src_idx = ((i as u64 * src_rate as u64) / 16_000) as usize;
                    let src_idx = src_idx.min(n_frames - 1);
                    let mut sum = 0.0f32;
                    for ch in 0..src_channels {
                        let idx = src_idx * src_channels + ch;
                        let v = if is_float && src_bits == 32 {
                            *(data_ptr as *const f32).add(idx)
                        } else if is_pcm {
                            let raw = match src_bits {
                                16 => *(data_ptr as *const i16).add(idx) as i64,
                                24 => {
                                    let src = (data_ptr as *const u8).add(idx * 3);
                                    let packed = (*src as i32)
                                        | ((*src.add(1) as i32) << 8)
                                        | ((*src.add(2) as i32) << 16);
                                    ((packed << 8) >> 8) as i64
                                }
                                32 => *(data_ptr as *const i32).add(idx) as i64,
                                _ => unreachable!("capture format was validated"),
                            };
                            let aligned = raw >> (src_bits - src_valid_bits);
                            aligned as f32 / (1i64 << (src_valid_bits - 1)) as f32
                        } else {
                            0.0
                        };
                        sum += v;
                    }
                    let avg = (sum / src_channels.max(1) as f32).clamp(-1.0, 1.0);
                    mono_16k.push((avg * 32767.0) as i16);
                }
            } else if n_frames > 0 && is_silent {
                let out_frames = ((n_frames as u64 * 16_000) / src_rate as u64).max(1) as usize;
                mono_16k.resize(mono_16k.len() + out_frames, 0);
            }
            let _ = cap.ReleaseBuffer(frames);
        }
        if mono_16k.len() >= 1600 {
            let chunk = std::mem::take(&mut mono_16k);
            if tx.blocking_send(chunk).is_err() {
                let _ = client.Stop();
                return Ok(false);
            }
        }
    }
    let _ = client.Stop();
    Ok(false)
}

#[cfg(windows)]
unsafe fn audio_endpoint_id(device: &IMMDevice) -> Option<String> {
    let ptr = device.GetId().ok()?;
    let id = ptr.to_string().ok();
    CoTaskMemFree(Some(ptr.0.cast()));
    id
}

#[cfg(windows)]
unsafe fn read_dev_name_and_state(dev: &IMMDevice, idx: u32) -> (String, String, u32) {
    let id_lower = dev
        .GetId()
        .ok()
        .and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            s
        })
        .unwrap_or_default()
        .to_lowercase();
    let name = dev
        .OpenPropertyStore(STGM_READ)
        .ok()
        .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName).ok())
        .and_then(|pv| {
            PropVariantToStringAlloc(&pv).ok().and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0.cast()));
                s
            })
        })
        .unwrap_or_else(|| format!("Device #{idx}"));
    let state = dev.GetState().map(|s| s.0).unwrap_or(0);
    (name, id_lower, state)
}

#[cfg(windows)]
unsafe fn find_call_render_device(
    enumerator: &IMMDeviceEnumerator,
) -> (Option<(IMMDevice, String)>, Vec<String>) {
    let mut names = Vec::new();
    let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATEMASK_ALL))
    else {
        return (None, names);
    };
    let Ok(count) = collection.GetCount() else {
        return (None, names);
    };
    let mut preferred: Option<(IMMDevice, String)> = None;
    let mut fallback_bt: Option<(IMMDevice, String)> = None;
    for idx in 0..count {
        let Ok(dev) = collection.Item(idx) else {
            continue;
        };
        let (name, id_lower, state) = read_dev_name_and_state(&dev, idx);
        names.push(name.clone());
        if state != DEVICE_STATE_ACTIVE.0 {
            continue;
        }
        let name_lower = name.to_lowercase();
        if preferred.is_none()
            && (name_lower.contains("cable input")
                || name_lower.contains("hands-free")
                || name_lower.contains("handsfree")
                || name_lower.contains("hf audio")
                || name_lower.contains("ag audio")
                || name_lower.contains("telephony")
                || id_lower.contains("bthhf"))
        {
            preferred = Some((dev, name));
        } else if fallback_bt.is_none() && name_lower.contains("bluetooth") {
            fallback_bt = Some((dev, name));
        }
    }
    (preferred.or(fallback_bt), names)
}
