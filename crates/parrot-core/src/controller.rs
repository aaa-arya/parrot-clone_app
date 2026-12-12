//! Application controller: owns session, device registration, phone selection and update state,
//! and exposes one operation per UI command. The Tauri layer is a thin wrapper over this.

use crate::api::{ApiClient, ApiError, DeviceRegistration, Session};
use crate::callback::{wait_for_callback, CallbackError};
use crate::phone::{CallState, Phone, PhoneBackend, PhoneError, PhoneStatus, RuntimeOwner};
use crate::pkce::{authorize_url, Pkce};
use crate::update::{is_newer, UpdateManifest, UpdatePhase, UpdateStatus};
use serde::Serialize;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CLIENT_ID: &str = "parrot-lite-windows";

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error(transparent)]
    Callback(#[from] CallbackError),
    #[error(transparent)]
    Phone(#[from] PhoneError),
    #[error("Could not open the browser: {0}")]
    Browser(String),
    #[error("Bridge is built in. Sign in to connect.")]
    NotSignedIn,
    #[error("Session has expired")]
    SessionExpired,
    #[error("Register this computer to continue.")]
    NoDevice,
    #[error("A sign-in is already in progress.")]
    LoginInProgress,
    #[error("{0}")]
    Other(String),
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    #[default]
    Stopped,
    Ready,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub app_version: String,
    pub signed_in: bool,
    pub firebase_signed_in: bool,
    pub test_mode: bool,
    pub user_id: Option<String>,
    pub login_in_progress: bool,
    pub device_registered: bool,
    pub bridge: BridgeState,
    pub message: String,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub phones: Vec<Phone>,
    pub selected_phone: Option<String>,
    pub phone_status: PhoneStatus,
    pub auto_answer: bool,
    pub runtime_owner: RuntimeOwner,
    pub accessory_calls_stopped: bool,
    pub update: UpdateStatus,
}

#[derive(Default)]
struct Inner {
    session: Option<Session>,
    firebase_auth: bool,
    test_mode: bool,
    device: Option<DeviceRegistration>,
    ws_url: Option<String>,
    bridge: BridgeState,
    selected: Option<String>,
    phones: Vec<Phone>,
    auto_answer: bool,
    accessory_stopped: bool,
    login_in_progress: bool,
    error: Option<String>,
    notice: Option<String>,
    update: UpdateStatus,
    pending_update: Option<UpdateManifest>,
}

pub struct Controller {
    api: ApiClient,
    backend: Arc<dyn PhoneBackend>,
    version: String,
    firebase_api_key: Option<String>,
    inner: Mutex<Inner>,
    cancel: Arc<AtomicBool>,
    login_timeout: Duration,
}

impl Controller {
    pub fn new(base_url: &str, current_version: &str, backend: Arc<dyn PhoneBackend>) -> Result<Self, AppError> {
        let mut inner = Inner::default();
        inner.update = UpdateStatus { phase: UpdatePhase::Unsupported, current: current_version.into(), ..Default::default() };
        Ok(Controller {
            api: ApiClient::new(base_url)?,
            backend,
            version: current_version.into(),
            firebase_api_key: None,
            inner: Mutex::new(inner),
            cancel: Arc::new(AtomicBool::new(false)),
            login_timeout: Duration::from_secs(300),
        })
    }

    pub fn with_firebase_api_key(mut self, key: impl Into<String>) -> Self {
        let k = key.into();
        if !k.trim().is_empty() {
            self.firebase_api_key = Some(k);
        }
        self
    }

    pub fn with_login_timeout(mut self, d: Duration) -> Self {
        self.login_timeout = d;
        self
    }

    pub fn api(&self) -> &ApiClient {
        &self.api
    }

    pub fn firebase_id_token(&self) -> Option<String> {
        let g = self.inner.lock().unwrap();
        if g.firebase_auth {
            g.session.as_ref().map(|s| s.access_token.clone())
        } else {
            None
        }
    }

    pub fn current_firebase_session(&self) -> Option<Session> {
        let g = self.inner.lock().unwrap();
        if g.firebase_auth {
            g.session.clone()
        } else {
            None
        }
    }

    pub async fn restore_firebase_session(&self, mut session: Session) -> Result<Session, AppError> {
        if session.is_expired(now_ms()) {
            let Some(rt) = session.refresh_token.as_deref() else {
                return Err(AppError::Api(ApiError::Unauthorized));
            };
            let Some(api_key) = self.firebase_api_key.as_deref() else {
                return Err(AppError::Other("Firebase API key is not configured.".into()));
            };
            session = self
                .api
                .firebase_refresh(api_key, rt, &session.user_id, now_ms())
                .await?;
        }
        {
            let mut g = self.inner.lock().unwrap();
            g.session = Some(session.clone());
            g.firebase_auth = true;
            g.test_mode = false;
            g.error = None;
        }
        let _ = self.refresh_devices().await;
        Ok(session)
    }

    // ---- snapshot ------------------------------------------------------------------------

    pub fn snapshot(&self) -> Snapshot {
        let g = self.inner.lock().unwrap();
        let phone_status = self.backend.status();
        let selected_name = g.selected.as_ref().and_then(|id| g.phones.iter().find(|p| &p.id == id)).map(|p| p.name.clone());
        let message = if let Some(e) = &g.error {
            e.clone()
        } else if g.login_in_progress {
            "Finish signing in in your browser.".into()
        } else if g.test_mode {
            if let Some(name) = selected_name {
                format!("Connected to {name} (Test mode).")
            } else {
                "Test mode: choose a phone to connect.".into()
            }
        } else if g.session.is_none() {
            "Bridge is built in. Sign in to connect.".into()
        } else if !g.firebase_auth && g.device.is_none() {
            "Register this computer to continue.".into()
        } else if !g.firebase_auth && g.bridge == BridgeState::Error {
            "The built-in Bridge could not start. Retry the connection.".into()
        } else if let Some(name) = selected_name {
            format!("Connected to {name}.")
        } else {
            "Choose a phone to connect.".into()
        };
        Snapshot {
            app_version: self.version.clone(),
            signed_in: g.session.is_some(),
            firebase_signed_in: g.firebase_auth,
            test_mode: g.test_mode,
            user_id: g.session.as_ref().map(|s| s.user_id.clone()),
            login_in_progress: g.login_in_progress,
            device_registered: g.device.is_some(),
            bridge: g.bridge,
            message,
            error: g.error.clone(),
            notice: g.notice.clone(),
            phones: g.phones.clone(),
            selected_phone: g.selected.clone(),
            phone_status,
            auto_answer: g.auto_answer,
            runtime_owner: self.backend.runtime_owner(),
            accessory_calls_stopped: g.accessory_stopped,
            update: g.update.clone(),
        }
    }

    fn set_error(&self, e: &AppError) {
        self.inner.lock().unwrap().error = Some(e.to_string());
    }

    fn session(&self) -> Result<Session, AppError> {
        let g = self.inner.lock().unwrap();
        match &g.session {
            None => Err(AppError::NotSignedIn),
            Some(s) if s.is_expired(now_ms()) => Err(AppError::SessionExpired),
            Some(s) => Ok(s.clone()),
        }
    }

    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(Arc<dyn PhoneBackend>) -> T + Send + 'static) -> Result<T, AppError> {
        let b = self.backend.clone();
        tokio::task::spawn_blocking(move || f(b)).await.map_err(|e| AppError::Other(e.to_string()))
    }

    // ---- sign-in -------------------------------------------------------------------------

    /// Browser-based PKCE sign-in. `open_url` should launch the system browser.
    pub async fn login<F>(&self, open_url: F) -> Result<(), AppError>
    where
        F: FnOnce(&str) -> Result<(), String>,
    {
        {
            let mut g = self.inner.lock().unwrap();
            if g.login_in_progress {
                return Err(AppError::LoginInProgress);
            }
            g.login_in_progress = true;
            g.error = None;
            g.notice = None;
        }
        self.cancel.store(false, Ordering::SeqCst);
        let result = self.login_inner(open_url).await;
        let mut g = self.inner.lock().unwrap();
        g.login_in_progress = false;
        match result {
            Ok(session) => {
                g.session = Some(session);
                Ok(())
            }
            Err(AppError::Callback(CallbackError::Cancelled)) => {
                g.notice = Some("Sign-in cancelled. Return to Parrot App to try again.".into());
                Err(AppError::Callback(CallbackError::Cancelled))
            }
            Err(e) => {
                g.error = Some(e.to_string());
                Err(e)
            }
        }
    }

    async fn login_inner<F>(&self, open_url: F) -> Result<Session, AppError>
    where
        F: FnOnce(&str) -> Result<(), String>,
    {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| AppError::Other(format!("Could not start local sign-in callback: {e}")))?;
        let port = listener.local_addr().map_err(|e| AppError::Other(e.to_string()))?.port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let pkce = Pkce::generate();
        let url = authorize_url(self.api.base().as_str(), CLIENT_ID, &redirect, &pkce).map_err(|_| ApiError::BadUrl)?;
        open_url(url.as_str()).map_err(AppError::Browser)?;

        let (state, cancel, timeout) = (pkce.state.clone(), self.cancel.clone(), self.login_timeout);
        let code = tokio::task::spawn_blocking(move || wait_for_callback(&listener, &state, timeout, &cancel))
            .await
            .map_err(|e| AppError::Other(e.to_string()))??;
        Ok(self.api.exchange_code(&code, &pkce.verifier, CLIENT_ID, &redirect, now_ms()).await?)
    }

    pub fn cancel_login(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Sign in or create an account with Firebase Email/Password authentication.
    pub async fn firebase_login(&self, email: &str, password: &str, sign_up: bool) -> Result<(), AppError> {
        let email = email.trim();
        if email.is_empty() || password.is_empty() {
            let e = AppError::Other("Please enter both email and password.".into());
            self.set_error(&e);
            return Err(e);
        }
        let Some(api_key) = self.firebase_api_key.as_deref() else {
            let e = AppError::Other("Firebase API key is not configured.".into());
            self.set_error(&e);
            return Err(e);
        };
        {
            let mut g = self.inner.lock().unwrap();
            g.error = None;
            g.notice = None;
        }
        match self.api.firebase_auth(api_key, email, password, sign_up, now_ms()).await {
            Ok(session) => {
                {
                    let mut g = self.inner.lock().unwrap();
                    g.session = Some(session);
                    g.firebase_auth = true;
                    g.test_mode = false;
                    g.error = None;
                    g.notice = None;
                }
                let _ = self.refresh_devices().await;
                Ok(())
            }
            Err(e) => {
                let e = AppError::Api(e);
                self.set_error(&e);
                Err(e)
            }
        }
    }

    /// Bypass server sign-in/registration so Bluetooth phone connections can be tested locally.
    pub async fn enter_test_mode(&self) -> Result<(), AppError> {
        {
            let mut g = self.inner.lock().unwrap();
            g.test_mode = true;
            g.error = None;
            g.notice = Some("Test mode active: Bluetooth connection enabled without sign-in.".into());
        }
        self.refresh_devices().await.map(|_| ())
    }

    /// Sign out locally first, then try to revoke server-side.
    pub async fn logout(&self) -> Result<(), AppError> {
        let (session, firebase_auth, selected, stopped) = {
            let mut g = self.inner.lock().unwrap();
            let was_fb = g.firebase_auth;
            g.firebase_auth = false;
            g.test_mode = false;
            let taken = (g.session.take(), was_fb, g.selected.take(), g.accessory_stopped);
            g.device = None;
            g.ws_url = None;
            g.bridge = BridgeState::Stopped;
            g.accessory_stopped = false;
            g.error = None;
            taken
        };
        if let Some(id) = selected {
            let id2 = id.clone();
            let _ = self.blocking(move |b| {
                if stopped {
                    let _ = b.set_accessory_calls(&id2, true);
                }
                b.disconnect(&id2)
            })
            .await;
        }
        let notice = match (session, firebase_auth) {
            (Some(s), false) => match self.api.logout(&s).await {
                Ok(()) => None,
                Err(_) => Some("Signed out locally. Server revocation could not be confirmed; its session will expire automatically.".to_string()),
            },
            _ => None,
        };
        self.inner.lock().unwrap().notice = notice;
        Ok(())
    }

    // ---- device & bridge -----------------------------------------------------------------

    /// Register this computer with the server (idempotent) and start the bridge.
    pub async fn prepare_device(&self, computer_name: &str) -> Result<(), AppError> {
        let session = self.session()?;
        if self.inner.lock().unwrap().device.is_none() {
            match self.api.register_device(&session, computer_name).await {
                Ok(d) => self.inner.lock().unwrap().device = Some(d),
                Err(e) => {
                    let e = AppError::Api(e);
                    self.set_error(&e);
                    return Err(e);
                }
            }
        }
        self.retry_bridge().await
    }

    pub async fn retry_bridge(&self) -> Result<(), AppError> {
        let device = self.inner.lock().unwrap().device.clone().ok_or(AppError::NoDevice)?;
        match self.api.ws_endpoint(&device).await {
            Ok(url) => {
                let mut g = self.inner.lock().unwrap();
                g.ws_url = Some(url);
                g.bridge = BridgeState::Ready;
                g.error = None;
                Ok(())
            }
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                g.bridge = BridgeState::Error;
                g.ws_url = None;
                Err(e.into())
            }
        }
    }

    /// WebSocket URL of the voice-agent bridge, once `prepare_device` succeeded.
    pub fn bridge_url(&self) -> Option<String> {
        self.inner.lock().unwrap().ws_url.clone()
    }

    // ---- phones --------------------------------------------------------------------------

    pub async fn refresh_devices(&self) -> Result<Vec<Phone>, AppError> {
        let phones = self.blocking(|b| b.list_phones()).await??;
        self.inner.lock().unwrap().phones = phones.clone();
        Ok(phones)
    }

    pub async fn connect_phone(&self, id: &str) -> Result<(), AppError> {
        let (local_only, has_device, bridge_ready) = {
            let g = self.inner.lock().unwrap();
            (g.test_mode || g.firebase_auth, g.device.is_some(), g.bridge == BridgeState::Ready)
        };
        if !local_only {
            self.session()?;
            if !has_device {
                return Err(AppError::NoDevice);
            }
        }
        if self.backend.runtime_owner() == RuntimeOwner::OtherProcess {
            return Err(PhoneError::OwnedElsewhere.into());
        }
        if !local_only && !bridge_ready {
            self.retry_bridge().await?;
        }
        let id_owned = id.to_string();
        let r = self.blocking(move |b| b.connect(&id_owned)).await?;
        match r {
            Ok(()) => {
                let mut g = self.inner.lock().unwrap();
                g.selected = Some(id.into());
                g.error = None;
                Ok(())
            }
            Err(e) => {
                let e = AppError::Phone(e);
                self.set_error(&e);
                Err(e)
            }
        }
    }

    pub async fn disconnect_phone(&self) -> Result<(), AppError> {
        let (id, stopped) = {
            let g = self.inner.lock().unwrap();
            (g.selected.clone(), g.accessory_stopped)
        };
        let Some(id) = id else { return Ok(()) };
        let id2 = id.clone();
        self.blocking(move |b| {
            if stopped {
                let _ = b.set_accessory_calls(&id2, true);
            }
            b.disconnect(&id2)
        })
        .await??;
        let mut g = self.inner.lock().unwrap();
        g.selected = None;
        g.accessory_stopped = false;
        Ok(())
    }

    pub async fn forget_phone(&self, id: &str) -> Result<(), AppError> {
        if self.inner.lock().unwrap().selected.as_deref() == Some(id) {
            self.disconnect_phone().await?;
        }
        let id_owned = id.to_string();
        self.blocking(move |b| b.forget(&id_owned)).await??;
        self.refresh_devices().await.map(|_| ())
    }

    pub async fn stop_accessory_calls(&self) -> Result<(), AppError> {
        self.set_accessory(false).await
    }

    pub async fn restore_accessory_calls(&self) -> Result<(), AppError> {
        self.set_accessory(true).await
    }

    async fn set_accessory(&self, enabled: bool) -> Result<(), AppError> {
        let id = self.inner.lock().unwrap().selected.clone().ok_or_else(|| AppError::Other("Choose a phone to connect.".into()))?;
        self.blocking(move |b| b.set_accessory_calls(&id, enabled)).await??;
        self.inner.lock().unwrap().accessory_stopped = !enabled;
        Ok(())
    }

    pub fn set_auto_answer(&self, on: bool) {
        self.inner.lock().unwrap().auto_answer = on;
    }

    /// Poll the phone; answers an incoming call when auto-answer is on. Call every few hundred ms
    /// from a worker thread (it may block on the backend).
    pub fn tick(&self) -> Result<(), PhoneError> {
        let (auto, connected) = {
            let g = self.inner.lock().unwrap();
            (g.auto_answer, g.selected.is_some())
        };
        if auto && connected && self.backend.status().call == CallState::Incoming {
            self.backend.accept_incoming()?;
        }
        Ok(())
    }

    // ---- updates -------------------------------------------------------------------------

    pub async fn check_update(&self) -> UpdateStatus {
        self.inner.lock().unwrap().update.phase = UpdatePhase::Checking;
        let result = self.api.latest_release().await;
        let mut g = self.inner.lock().unwrap();
        let current = self.version.clone();
        g.update = match result {
            Ok(m) if is_newer(&current, &m.version) => {
                let st = UpdateStatus { phase: UpdatePhase::Available, current, latest: Some(m.version.clone()), checked_at_ms: Some(now_ms()), error: None };
                g.pending_update = Some(m);
                st
            }
            Ok(m) => UpdateStatus { phase: UpdatePhase::Current, current, latest: Some(m.version), checked_at_ms: Some(now_ms()), error: None },
            Err(e) => UpdateStatus { phase: UpdatePhase::Unsupported, current, latest: None, checked_at_ms: Some(now_ms()), error: Some(e.to_string()) },
        };
        g.update.clone()
    }

    /// Download + checksum-verify the pending update; the caller installs the returned package.
    pub async fn download_update(&self) -> Result<Vec<u8>, AppError> {
        let m = self.inner.lock().unwrap().pending_update.clone().ok_or_else(|| AppError::Other("No update is available.".into()))?;
        self.inner.lock().unwrap().update.phase = UpdatePhase::Downloading;
        match self.api.download_update(&m).await {
            Ok(bytes) => {
                self.inner.lock().unwrap().update.phase = UpdatePhase::Downloaded;
                Ok(bytes)
            }
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                g.update.phase = UpdatePhase::Available;
                g.update.error = Some(e.to_string());
                Err(e.into())
            }
        }
    }

    pub fn mark_installing(&self) {
        self.inner.lock().unwrap().update.phase = UpdatePhase::Installing;
    }

    // ---- UI proxy ------------------------------------------------------------------------

    pub async fn desktop_api(&self, method: &str, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, AppError> {
        let s = self.session()?;
        Ok(self.api.passthrough(&s, method, path, body).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testserver::{start, Fake};
    use crate::phone::MockBackend;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn routes(version: &str) -> Fake {
        let sum = crate::update::sha256_hex(b"PKG");
        start(vec![
            ("POST /api/auth/desktop/token", 200, r#"{"access_token":"tok","expires_in":3600,"user":{"id":"u1"}}"#.into()),
            ("POST /api/auth/desktop/device", 200, r#"{"device_id":"d1","token":"dt"}"#.into()),
            ("GET /api/bridge/ws-endpoint", 200, r#"{"ws_url":"wss://bridge.example/ws"}"#.into()),
            ("POST /api/auth/logout", 200, "{}".into()),
            ("GET /downloads/parrot-app/latest.json", 200, format!(r#"{{"version":"{version}","url":"/downloads/p.msix","sha256":"{sum}"}}"#)),
            ("GET /downloads/p.msix", 200, "PKG".into()),
        ])
    }

    /// Plays the browser: follow the authorize URL's redirect_uri with a code and the same state.
    fn fake_browser(url: &str) -> Result<(), String> {
        let u = url::Url::parse(url).unwrap();
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        let redirect = url::Url::parse(&q["redirect_uri"]).unwrap();
        let (port, state) = (redirect.port().unwrap(), q["state"].clone());
        std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET /callback?code=AUTHCODE&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
        });
        assert_eq!(u.path(), "/api/auth/desktop/authorize");
        Ok(())
    }

    fn controller(fake: &Fake) -> (Controller, Arc<MockBackend>) {
        let b = Arc::new(MockBackend::default());
        (Controller::new(&fake.base, "0.1.0.72", b.clone()).unwrap().with_login_timeout(Duration::from_secs(10)), b)
    }

    #[tokio::test]
    async fn full_flow_login_register_connect_autoanswer_logout() {
        let fake = routes("0.1.0.72");
        let (c, backend) = controller(&fake);
        assert_eq!(c.snapshot().message, "Bridge is built in. Sign in to connect.");

        // gated until signed in and registered
        assert!(matches!(c.connect_phone("mock-1").await, Err(AppError::NotSignedIn)));

        c.login(fake_browser).await.unwrap();
        let s = c.snapshot();
        assert!(s.signed_in && s.user_id.as_deref() == Some("u1") && !s.login_in_progress);
        assert_eq!(s.message, "Register this computer to continue.");
        let token_req = fake.requests.lock().unwrap()[0].clone();
        assert!(token_req.contains("code=AUTHCODE") && token_req.contains("code_verifier="));

        assert!(matches!(c.connect_phone("mock-1").await, Err(AppError::NoDevice)));
        c.prepare_device("DESKTOP-TEST").await.unwrap();
        assert_eq!(c.bridge_url().as_deref(), Some("wss://bridge.example/ws"));
        assert_eq!(c.snapshot().message, "Choose a phone to connect.");

        assert_eq!(c.refresh_devices().await.unwrap().len(), 2);
        // a non-calling device is refused with a visible error
        assert!(c.connect_phone("mock-2").await.is_err());
        assert!(c.snapshot().error.is_some());
        c.connect_phone("mock-1").await.unwrap();
        let s = c.snapshot();
        assert_eq!(s.selected_phone.as_deref(), Some("mock-1"));
        assert_eq!(s.message, "Connected to Pixel (mock).");
        assert_eq!(s.phone_status.link, crate::phone::LinkState::SlcConnected);

        // auto-answer only fires when enabled
        backend.set_call_state(CallState::Incoming);
        c.tick().unwrap();
        assert_eq!(c.snapshot().phone_status.call, CallState::Incoming);
        c.set_auto_answer(true);
        c.tick().unwrap();
        assert_eq!(c.snapshot().phone_status.call, CallState::Active);

        // accessory calls: stop, then restore automatically on disconnect
        c.stop_accessory_calls().await.unwrap();
        assert!(!backend.accessory_calls_enabled() && c.snapshot().accessory_calls_stopped);
        c.disconnect_phone().await.unwrap();
        assert!(backend.accessory_calls_enabled() && c.snapshot().selected_phone.is_none());

        c.connect_phone("mock-1").await.unwrap();
        c.logout().await.unwrap();
        let s = c.snapshot();
        assert!(!s.signed_in && !s.device_registered && s.selected_phone.is_none() && s.notice.is_none());
        assert_eq!(s.phone_status.link, crate::phone::LinkState::Disconnected);
        assert!(fake.requests.lock().unwrap().iter().any(|r| r.starts_with("POST /api/auth/logout")));
    }

    #[tokio::test]
    async fn login_can_be_cancelled_and_rejects_forged_state() {
        let fake = routes("0.1.0.72");
        let (c, _) = controller(&fake);
        let c = Arc::new(c);
        let c2 = c.clone();
        let task = tokio::spawn(async move { c2.login(|_| Ok(())).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(c.snapshot().login_in_progress);
        assert!(matches!(c.login(|_| Ok(())).await, Err(AppError::LoginInProgress)));
        c.cancel_login();
        assert!(matches!(task.await.unwrap(), Err(AppError::Callback(CallbackError::Cancelled))));
        let s = c.snapshot();
        assert!(!s.signed_in && !s.login_in_progress && s.error.is_none() && s.notice.is_some());

        // forged callback: wrong state must not reach the token endpoint
        let forged = |url: &str| {
            let q: std::collections::HashMap<_, _> = url::Url::parse(url).unwrap().query_pairs().into_owned().collect();
            let port = url::Url::parse(&q["redirect_uri"]).unwrap().port().unwrap();
            std::thread::spawn(move || {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET /callback?code=X&state=WRONG HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
                let mut o = String::new();
                let _ = s.read_to_string(&mut o);
            });
            Ok(())
        };
        assert!(matches!(c.login(forged).await, Err(AppError::Callback(CallbackError::StateMismatch))));
        assert!(!fake.requests.lock().unwrap().iter().any(|r| r.starts_with("POST /api/auth/desktop/token")));
    }

    #[tokio::test]
    async fn bridge_failure_is_reported_and_retryable() {
        // server without a ws-endpoint route -> 404 -> bridge error
        let fake = start(vec![
            ("POST /api/auth/desktop/token", 200, r#"{"access_token":"t","expires_in":60,"user_id":"u"}"#.into()),
            ("POST /api/auth/desktop/device", 200, r#"{"id":"d","token":"dt"}"#.into()),
        ]);
        let (c, _) = controller(&fake);
        c.login(fake_browser).await.unwrap();
        assert!(c.prepare_device("PC").await.is_err());
        let s = c.snapshot();
        assert!(s.device_registered);
        assert_eq!(s.bridge, BridgeState::Error);
        assert_eq!(s.message, "The built-in Bridge could not start. Retry the connection.");
    }

    #[tokio::test]
    async fn update_check_and_verified_download() {
        let fake = routes("0.1.0.73");
        let (c, _) = controller(&fake);
        let st = c.check_update().await;
        assert_eq!((st.phase, st.latest.as_deref()), (UpdatePhase::Available, Some("0.1.0.73")));
        assert_eq!(c.download_update().await.unwrap(), b"PKG");
        assert_eq!(c.snapshot().update.phase, UpdatePhase::Downloaded);

        let fake = routes("0.1.0.72");
        let (c, _) = controller(&fake);
        assert_eq!(c.check_update().await.phase, UpdatePhase::Current);
        assert!(c.download_update().await.is_err());

        let (c, _) = controller(&start(vec![]));
        let st = c.check_update().await;
        assert!(st.error.is_some());
    }
}
