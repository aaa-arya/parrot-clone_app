#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Tauri shell. All behaviour lives in `parrot-core::Controller`; each command here is a thin,
//! explicitly-permitted wrapper that returns a fresh `Snapshot` for the UI to render.

mod audio;
mod credentials;
mod firestore;
mod gemini_live;
mod install;
mod whatsapp;
#[cfg(windows)]
mod windows_phone;

#[cfg(not(windows))]
use parrot_core::MockBackend;
use parrot_core::{AppError, Controller, PhoneBackend, Snapshot};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
#[cfg(windows)]
use windows::core::w;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
#[cfg(windows)]
use windows::Win32::System::Threading::CreateMutexW;

const DEFAULT_BASE_URL: &str = "https://parrotvoice.app";
const DEFAULT_FIREBASE_API_KEY: &str = "AIzaSyBJtBMORVr7h8q-YJg6Mbj8l6MCD4qewLk";

struct AppState {
    ctl: Arc<Controller>,
    active_assistant: Arc<std::sync::Mutex<firestore::AssistantConfig>>,
    gemini_api_key: Arc<std::sync::Mutex<String>>,
    gemini_session: Arc<std::sync::Mutex<Option<gemini_live::GeminiSessionHandle>>>,
}

#[cfg(windows)]
struct AppInstanceGuard(HANDLE);

#[cfg(windows)]
impl AppInstanceGuard {
    fn acquire() -> Result<Option<Self>, String> {
        unsafe {
            let handle = CreateMutexW(None, true, w!("Local\\ParrotAppCloneDesktopInstance"))
                .map_err(|e| format!("Could not create the app instance guard: {e}"))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                Ok(None)
            } else {
                Ok(Some(Self(handle)))
            }
        }
    }
}

#[cfg(windows)]
impl Drop for AppInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn make_backend() -> Arc<dyn PhoneBackend> {
    #[cfg(windows)]
    {
        Arc::new(windows_phone::WindowsBackend::new())
    }
    #[cfg(not(windows))]
    {
        // Dev only: lets the UI be exercised on macOS/Linux with fake phones.
        Arc::new(MockBackend::default())
    }
}

/// Emit the new snapshot to the webview and convert the result for `invoke`.
fn finish(app: &AppHandle, ctl: &Controller, r: Result<(), AppError>) -> Result<Snapshot, String> {
    let snap = ctl.snapshot();
    let _ = app.emit("snapshot", &snap);
    // The error text is also in `snap.error`; returning Err lets the UI reject the invoke promise.
    r.map(|_| snap).map_err(|e| e.to_string())
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "This computer".into())
}

#[tauri::command]
fn desktop_snapshot(state: State<'_, AppState>) -> Snapshot {
    state.ctl.snapshot()
}

#[tauri::command]
async fn desktop_login(app: AppHandle, state: State<'_, AppState>) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let (ctl2, app2) = (ctl.clone(), app.clone());
    let r = ctl
        .login(move |url| {
            // login_in_progress is already set here, so the UI can show "finish in your browser".
            let _ = app2.emit("snapshot", ctl2.snapshot());
            app2.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| e.to_string())
        })
        .await;
    finish(&app, &ctl, r)
}

#[tauri::command]
fn desktop_cancel_login(app: AppHandle, state: State<'_, AppState>) -> Snapshot {
    state.ctl.cancel_login();
    let s = state.ctl.snapshot();
    let _ = app.emit("snapshot", &s);
    s
}

#[tauri::command]
async fn desktop_enter_test_mode(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.enter_test_mode().await;
    finish(&app, &ctl, r)
}

fn session_file_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|d| d.join("firebase_session.json"))
}

fn save_session_file(app: &AppHandle, session: Option<&parrot_core::api::Session>) {
    let Some(path) = session_file_path(app) else {
        return;
    };
    if let Some(s) = session {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(s) {
            let _ = std::fs::write(path, json);
        }
    } else {
        let _ = std::fs::remove_file(path);
    }
}

#[tauri::command]
async fn desktop_firebase_login(
    app: AppHandle,
    state: State<'_, AppState>,
    email: String,
    password: String,
    sign_up: bool,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.firebase_login(&email, &password, sign_up).await;
    if r.is_ok() {
        save_session_file(&app, ctl.current_firebase_session().as_ref());
    }
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_invitation_login(_code: String) -> Result<Snapshot, String> {
    // ASSUMPTION GAP: the original supports invitation-code sign-in, but its endpoint and payload
    // could not be recovered from the binary. Wire it to your server here.
    Err("Invitation sign-in is not configured in this build. Use browser sign-in.".into())
}

#[tauri::command]
async fn desktop_logout(app: AppHandle, state: State<'_, AppState>) -> Result<Snapshot, String> {
    if let Ok(mut guard) = state.gemini_session.lock() {
        if let Some(prev) = guard.take() {
            prev.stop();
        }
    }
    let ctl = state.ctl.clone();
    let r = ctl.logout().await;
    save_session_file(&app, None);
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_prepare_device(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.prepare_device(&computer_name()).await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_retry_bridge(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.retry_bridge().await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_phones(state: State<'_, AppState>) -> Result<Vec<parrot_core::Phone>, String> {
    state.ctl.refresh_devices().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn desktop_refresh_devices(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.refresh_devices().await.map(|_| ());
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_connect_phone(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.connect_phone(&id).await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_disconnect_phone(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.disconnect_phone().await;
    finish(&app, &ctl, r)
}

/// Release the phone link and the per-session phone runtime (so another Parrot runtime can take it).
#[tauri::command]
async fn desktop_close_phone_link(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.disconnect_phone().await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_forget_phone(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.forget_phone(&id).await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_stop_accessory_calls(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.stop_accessory_calls().await;
    finish(&app, &ctl, r)
}

#[tauri::command]
async fn desktop_restore_accessory_calls(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = ctl.restore_accessory_calls().await;
    finish(&app, &ctl, r)
}

#[tauri::command]
fn desktop_set_auto_answer(app: AppHandle, state: State<'_, AppState>, on: bool) -> Snapshot {
    state.ctl.set_auto_answer(on);
    let s = state.ctl.snapshot();
    let _ = app.emit("snapshot", &s);
    s
}

#[tauri::command]
fn desktop_set_active_assistant(
    state: State<'_, AppState>,
    assistant: firestore::AssistantConfig,
) -> Result<(), String> {
    *state
        .active_assistant
        .lock()
        .map_err(|_| "Assistant state unavailable")? = assistant;
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AiProviderStored {
    id: String,
    kind: String,
    name: String,
    base_url: String,
    model: String,
    api_key: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AiProviderView {
    id: String,
    kind: String,
    name: String,
    base_url: String,
    model: String,
    has_key: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AiProviderInput {
    id: Option<String>,
    kind: String,
    name: String,
    base_url: String,
    model: String,
    api_key: String,
}

fn providers_file_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|d| d.join("providers.json"))
}

fn load_providers_stored(app: &AppHandle) -> Vec<AiProviderStored> {
    let Some(path) = providers_file_path(app) else {
        return Vec::new();
    };
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_providers_stored(app: &AppHandle, list: &[AiProviderStored]) -> Result<(), String> {
    let path = providers_file_path(app).ok_or("Local app data directory unavailable.")?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("Could not save providers: {e}"))
}

fn to_provider_views(list: Vec<AiProviderStored>) -> Vec<AiProviderView> {
    list.into_iter()
        .map(|p| AiProviderView {
            id: p.id,
            kind: p.kind,
            name: p.name,
            base_url: p.base_url,
            model: p.model,
            has_key: !p.api_key.trim().is_empty(),
        })
        .collect()
}

#[tauri::command]
fn desktop_list_providers(app: AppHandle) -> Vec<AiProviderView> {
    to_provider_views(load_providers_stored(&app))
}

#[tauri::command]
fn desktop_save_provider(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: AiProviderInput,
) -> Result<Vec<AiProviderView>, String> {
    let name = provider.name.trim().to_string();
    let kind = provider.kind.trim().to_string();
    if name.is_empty() {
        return Err("Provider name is required.".into());
    }
    if provider.api_key.trim().is_empty() {
        return Err("API key is required.".into());
    }
    let api_key = provider.api_key.trim().to_string();
    let mut list = load_providers_stored(&app);
    let id = provider
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            format!("prov-{ms}")
        });
    let entry = AiProviderStored {
        id: id.clone(),
        kind: kind.clone(),
        name,
        base_url: provider.base_url.trim().to_string(),
        model: provider.model.trim().to_string(),
        api_key: api_key.clone(),
    };
    if let Some(existing) = list.iter_mut().find(|p| p.id == id) {
        *existing = entry;
    } else {
        list.push(entry);
    }
    save_providers_stored(&app, &list)?;
    if kind.eq_ignore_ascii_case("gemini") {
        let _ = credentials::save_gemini_api_key(&api_key);
        if let Ok(mut g) = state.gemini_api_key.lock() {
            *g = api_key;
        }
    }
    Ok(to_provider_views(list))
}

#[tauri::command]
fn desktop_delete_provider(app: AppHandle, id: String) -> Result<Vec<AiProviderView>, String> {
    let mut list = load_providers_stored(&app);
    list.retain(|p| p.id != id);
    save_providers_stored(&app, &list)?;
    Ok(to_provider_views(list))
}

#[tauri::command]
fn desktop_has_gemini_api_key(state: State<'_, AppState>) -> bool {
    state
        .gemini_api_key
        .lock()
        .map(|k| !k.trim().is_empty())
        .unwrap_or(false)
}

#[tauri::command]
fn desktop_get_gemini_api_key_preview(state: State<'_, AppState>) -> Option<String> {
    let key = state.gemini_api_key.lock().ok()?.trim().to_string();
    if key.is_empty() {
        return None;
    }
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return Some("••••••••".into());
    }
    let start: String = chars[..4].iter().collect();
    let end: String = chars[chars.len() - 4..].iter().collect();
    Some(format!("{start}••••••••{end}"))
}

#[tauri::command]
fn desktop_set_gemini_api_key(state: State<'_, AppState>, api_key: String) -> Result<(), String> {
    let trimmed = api_key.trim().to_string();
    if trimmed.is_empty() {
        return Err("Gemini API key cannot be empty.".into());
    }
    credentials::save_gemini_api_key(&trimmed)?;
    *state
        .gemini_api_key
        .lock()
        .map_err(|_| "API key state unavailable")? = trimmed;
    Ok(())
}

#[tauri::command]
fn desktop_start_gemini_call(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let key = state
        .gemini_api_key
        .lock()
        .map_err(|_| "API key unavailable")?
        .clone();
    if key.trim().is_empty() {
        return Err("Add a Gemini API key under AI providers before starting a live call.".into());
    }
    let assistant = state
        .active_assistant
        .lock()
        .map_err(|_| "Assistant unavailable")?
        .clone();
    let mut guard = state
        .gemini_session
        .lock()
        .map_err(|_| "Session lock unavailable")?;
    if let Some(prev) = guard.take() {
        prev.stop();
    }
    *guard = Some(gemini_live::start_session(app, key, assistant));
    Ok(())
}

#[tauri::command]
fn desktop_stop_gemini_call(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state
        .gemini_session
        .lock()
        .map_err(|_| "Session lock unavailable")?
        .take()
    {
        prev.stop();
    }
    let _ = app.emit(
        "gemini-status",
        gemini_live::GeminiStatusEvent {
            active: false,
            detail: "Gemini Live stopped.".into(),
        },
    );
    Ok(())
}

#[tauri::command]
async fn desktop_save_assistant(
    state: State<'_, AppState>,
    assistant: firestore::AssistantConfig,
) -> Result<(), String> {
    let tok = state.ctl.firebase_id_token();
    let val = serde_json::to_value(&assistant).map_err(|e| e.to_string())?;
    firestore::save_doc("assistants", &assistant.id, &val, tok.as_deref()).await
}

#[tauri::command]
async fn desktop_list_assistants(
    state: State<'_, AppState>,
) -> Result<Vec<firestore::AssistantConfig>, String> {
    let tok = state.ctl.firebase_id_token();
    let docs = firestore::list_docs("assistants", tok.as_deref()).await?;
    Ok(docs
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

#[tauri::command]
async fn desktop_delete_assistant(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let tok = state.ctl.firebase_id_token();
    firestore::delete_doc("assistants", &id, tok.as_deref()).await
}

#[tauri::command]
async fn desktop_save_call_history(
    state: State<'_, AppState>,
    call: serde_json::Value,
) -> Result<(), String> {
    let id = call
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or("Missing call id")?
        .to_string();
    let tok = state.ctl.firebase_id_token();
    firestore::save_doc("call_history", &id, &call, tok.as_deref()).await
}

#[tauri::command]
async fn desktop_list_call_history(
    state: State<'_, AppState>,
) -> Result<Vec<serde_json::Value>, String> {
    let tok = state.ctl.firebase_id_token();
    firestore::list_docs("call_history", tok.as_deref()).await
}

fn sanitize_recording_id(id: &str) -> Result<String, String> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Invalid recording id.".into());
    }
    Ok(id.to_string())
}

#[tauri::command]
fn desktop_get_recording_data(app: AppHandle, id: String) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    let clean = sanitize_recording_id(&id)?;
    let path = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("recordings")
        .join(format!("{clean}.wav"));
    let bytes = std::fs::read(&path).map_err(|_| "Local recording file not found.".to_string())?;
    Ok(format!("data:audio/wav;base64,{}", B64.encode(bytes)))
}

#[tauri::command]
async fn desktop_delete_call_history(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    recording_id: Option<String>,
) -> Result<(), String> {
    if let Some(rec_id) = recording_id {
        if let Ok(clean) = sanitize_recording_id(&rec_id) {
            if let Ok(dir) = app.path().app_local_data_dir() {
                let _ = std::fs::remove_file(dir.join("recordings").join(format!("{clean}.wav")));
            }
        }
    }
    let tok = state.ctl.firebase_id_token();
    firestore::delete_doc("call_history", &id, tok.as_deref()).await
}

#[tauri::command]
fn desktop_whatsapp_status(state: State<'_, AppState>) -> whatsapp::WhatsAppStatus {
    let bt_connected = state.ctl.snapshot().selected_phone.is_some();
    whatsapp::check_status(bt_connected)
}

#[tauri::command]
fn desktop_open_whatsapp() -> Result<(), String> {
    whatsapp::open_whatsapp()
}

/// Pairing happens in Windows' own Bluetooth settings; the phone then shows up after a refresh.
#[tauri::command]
fn desktop_start_pairing() -> Result<(), String> {
    open_windows_settings("ms-settings:bluetooth")
}

#[tauri::command]
fn desktop_open_settings(page: String) -> Result<(), String> {
    // Allow-list: the UI can't make us launch arbitrary URIs.
    match page.as_str() {
        "bluetooth" => open_windows_settings("ms-settings:bluetooth"),
        "privacy-microphone" => open_windows_settings("ms-settings:privacy-microphone"),
        "sound" => open_windows_settings("ms-settings:sound"),
        _ => Err("Unknown settings page".into()),
    }
}

fn open_windows_settings(uri: &'static str) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(uri)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err(format!(
            "Windows settings ({uri}) are only available on Windows"
        ))
    }
}

#[tauri::command]
fn desktop_open_external(app: AppHandle, url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid URL".to_string())?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("Only web links can be opened".into());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn desktop_check_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    ctl.check_update().await;
    finish(&app, &ctl, Ok(()))
}

#[tauri::command]
async fn desktop_install_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Snapshot, String> {
    let ctl = state.ctl.clone();
    let r = async {
        let bytes = ctl.download_update().await?;
        ctl.mark_installing();
        let _ = app.emit("snapshot", ctl.snapshot());
        install::install_msix(bytes).await.map_err(AppError::Other)
    }
    .await;
    finish(&app, &ctl, r)
}

/// Authenticated call to the server's own `/api/...` for the UI.
#[tauri::command]
async fn desktop_api(
    state: State<'_, AppState>,
    method: String,
    path: String,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    state
        .ctl
        .desktop_api(&method, &path, body)
        .await
        .map_err(|e| e.to_string())
}

/// ASSUMPTION GAP: live-call media/monitor URLs depend on server endpoints not recoverable from the binary.
#[tauri::command]
async fn desktop_media_url(_call_id: String) -> Result<String, String> {
    Err("Media service unavailable".into())
}

#[tauri::command]
async fn desktop_monitor_url(_call_id: String) -> Result<String, String> {
    Err("Media service unavailable".into())
}

#[tauri::command]
fn desktop_window(app: AppHandle, action: String) -> Result<(), String> {
    let w = app.get_webview_window("main").ok_or("Window not found")?;
    let r = match action.as_str() {
        // "close" only minimizes: there is no tray icon yet, so hiding would strand the app.
        "minimize" | "close" => w.minimize(),
        "toggle_maximize" => {
            if w.is_maximized().map_err(|e| e.to_string())? {
                w.unmaximize()
            } else {
                w.maximize()
            }
        }
        "exit" => {
            app.exit(0);
            Ok(())
        }
        _ => return Err("Unknown window action".into()),
    };
    r.map_err(|e| e.to_string())
}

fn main() {
    #[cfg(windows)]
    let _app_instance_guard = match AppInstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => return,
        Err(_) => return,
    };

    let base = std::env::var("PARROT_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.into());
    let firebase_key =
        std::env::var("FIREBASE_API_KEY").unwrap_or_else(|_| DEFAULT_FIREBASE_API_KEY.into());
    let gemini_key = credentials::load_gemini_api_key()
        .ok()
        .flatten()
        .unwrap_or_default();
    let ctl = Arc::new(
        Controller::new(&base, env!("CARGO_PKG_VERSION"), make_backend())
            .expect("invalid PARROT_BASE_URL")
            .with_firebase_api_key(firebase_key),
    );

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            ctl: ctl.clone(),
            active_assistant: Arc::new(
                std::sync::Mutex::new(firestore::AssistantConfig::default()),
            ),
            gemini_api_key: Arc::new(std::sync::Mutex::new(gemini_key)),
            gemini_session: Arc::new(std::sync::Mutex::new(None)),
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            if let Some(path) = session_file_path(&handle) {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(saved) = serde_json::from_str::<parrot_core::api::Session>(&raw) {
                        let c = ctl.clone();
                        let h = handle.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Ok(refreshed) = c.restore_firebase_session(saved).await {
                                save_session_file(&h, Some(&refreshed));
                                let _ = h.emit("snapshot", c.snapshot());
                            }
                        });
                    }
                }
            }
            // Poll the phone (auto-answer) and push snapshots to the UI only when something changed.
            tauri::async_runtime::spawn(async move {
                let mut last: Option<Snapshot> = None;
                let mut gemini_session_started = false;
                let mut missing_gemini_key_reported = false;
                let mut idle_since: Option<tokio::time::Instant> = None;
                let mut last_tick_error: Option<String> = None;
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let c = ctl.clone();
                    match tauri::async_runtime::spawn_blocking(move || c.tick()).await {
                        Ok(Err(err)) => {
                            let msg = err.to_string();
                            if last_tick_error.as_deref() != Some(&msg) {
                                let _ = handle.emit("call-audio-error", msg.clone());
                            }
                            last_tick_error = Some(msg);
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            if last_tick_error.as_deref() != Some(&msg) {
                                let _ = handle.emit("call-audio-error", msg.clone());
                            }
                            last_tick_error = Some(msg);
                        }
                        Ok(Ok(())) => last_tick_error = None,
                    }
                    let snap = ctl.snapshot();
                    let call_still_open = snap.selected_phone.is_some()
                        && snap.phone_status.call != parrot_core::phone::CallState::Idle;
                    let in_call = snap.selected_phone.is_some()
                        && (matches!(
                            snap.phone_status.call,
                            parrot_core::phone::CallState::Dialing
                        ) || (matches!(
                            snap.phone_status.call,
                            parrot_core::phone::CallState::Active
                                | parrot_core::phone::CallState::HeldActive
                        ) && snap.phone_status.audio_routed_to_local));
                    if call_still_open {
                        idle_since = None;
                    }
                    if in_call && !gemini_session_started {
                        let st = handle.state::<AppState>();
                        let key = st.gemini_api_key.lock().ok().map(|g| g.clone());
                        let asst = st.active_assistant.lock().ok().map(|a| a.clone());
                        if let (Some(k), Some(a)) = (key, asst) {
                            if k.trim().is_empty() {
                                if !missing_gemini_key_reported {
                                    let _ = handle.emit(
                                        "gemini-error",
                                        "Add a Gemini API key under AI providers to answer calls with Gemini.",
                                    );
                                    missing_gemini_key_reported = true;
                                }
                            } else if let Ok(mut guard) = st.gemini_session.lock() {
                                // A manual start may race this poller. Reuse that session rather
                                // than stopping it and opening a second audio stream.
                                if guard.is_none() {
                                    *guard = Some(gemini_live::start_session(handle.clone(), k, a));
                                }
                                gemini_session_started = true;
                                missing_gemini_key_reported = false;
                            }
                        }
                    } else if !call_still_open && gemini_session_started {
                        let since = idle_since.get_or_insert_with(tokio::time::Instant::now);
                        if since.elapsed() >= Duration::from_secs(2) {
                            let st = handle.state::<AppState>();
                            let session_lock = st.gemini_session.clone();
                            if let Ok(mut guard) = session_lock.lock() {
                                if let Some(prev) = guard.take() {
                                    prev.stop();
                                    let _ = handle.emit(
                                        "gemini-status",
                                        gemini_live::GeminiStatusEvent {
                                            active: false,
                                            detail: "Call ended.".into(),
                                        },
                                    );
                                }
                            };
                            gemini_session_started = false;
                            idle_since = None;
                        }
                    }
                    if !in_call {
                        missing_gemini_key_reported = false;
                    }
                    if last.as_ref() != Some(&snap) {
                        let _ = handle.emit("snapshot", &snap);
                        last = Some(snap);
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            desktop_api,
            desktop_cancel_login,
            desktop_check_update,
            desktop_close_phone_link,
            desktop_connect_phone,
            desktop_delete_assistant,
            desktop_delete_call_history,
            desktop_delete_provider,
            desktop_disconnect_phone,
            desktop_enter_test_mode,
            desktop_firebase_login,
            desktop_forget_phone,
            desktop_get_gemini_api_key_preview,
            desktop_get_recording_data,
            desktop_has_gemini_api_key,
            desktop_install_update,
            desktop_invitation_login,
            desktop_list_assistants,
            desktop_list_call_history,
            desktop_list_providers,
            desktop_login,
            desktop_logout,
            desktop_media_url,
            desktop_monitor_url,
            desktop_open_external,
            desktop_open_settings,
            desktop_open_whatsapp,
            desktop_phones,
            desktop_prepare_device,
            desktop_refresh_devices,
            desktop_restore_accessory_calls,
            desktop_retry_bridge,
            desktop_save_assistant,
            desktop_save_call_history,
            desktop_save_provider,
            desktop_set_active_assistant,
            desktop_set_auto_answer,
            desktop_set_gemini_api_key,
            desktop_snapshot,
            desktop_start_gemini_call,
            desktop_start_pairing,
            desktop_stop_accessory_calls,
            desktop_stop_gemini_call,
            desktop_whatsapp_status,
            desktop_window,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Parrot App");
}
