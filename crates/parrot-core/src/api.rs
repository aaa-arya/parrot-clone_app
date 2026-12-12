//! HTTP client for the Parrot server.
//!
//! Endpoint paths come from strings found in the original binary. Request/response *bodies* were not
//! recoverable from it, so the JSON shapes below are ASSUMPTIONS (marked `ASSUMPTION`) and should be
//! checked against your server.

use crate::update::{parse_manifest, verify_sha256, UpdateError, UpdateManifest, MANIFEST_PATH};
use serde::{Deserialize, Serialize};
use std::fmt;
use url::Url;

pub const TOKEN_PATH: &str = "/api/auth/desktop/token";
pub const DEVICE_PATH: &str = "/api/auth/desktop/device";
pub const LOGOUT_PATH: &str = "/api/auth/logout";
pub const WS_ENDPOINT_PATH: &str = "/api/bridge/ws-endpoint";
/// Refuse update packages larger than this.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Invalid server URL")]
    BadUrl,
    #[error("Could not reach {0}")]
    Network(String),
    #[error("Desktop sign-in was rejected or expired. Start again from the app.")]
    Unauthorized,
    #[error("The server returned HTTP {0}")]
    Status(u16),
    #[error("{0}")]
    BadResponse(&'static str),
    #[error("{0}")]
    AuthMessage(String),
    #[error("Resource exceeds the Parrot App size limit")]
    TooLarge,
    #[error(transparent)]
    Update(#[from] UpdateError),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub access_token: String,
    pub expires_at_ms: u64,
    pub user_id: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").field("user_id", &self.user_id).field("expires_at_ms", &self.expires_at_ms).field("access_token", &"<redacted>").finish()
    }
}

impl Session {
    /// Treat the session as expired 30 s early so requests don't race the deadline.
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms + 30_000 >= self.expires_at_ms
    }
}

#[derive(Clone)]
pub struct DeviceRegistration {
    pub device_id: String,
    pub device_token: String,
}

impl fmt::Debug for DeviceRegistration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceRegistration").field("device_id", &self.device_id).field("device_token", &"<redacted>").finish()
    }
}

// ASSUMPTION: token endpoint returns {"access_token"|"session_token"|"token", "expires_in": seconds, "user": {"id"} | "user_id"}
#[derive(Deserialize)]
struct TokenResponse {
    #[serde(alias = "session_token", alias = "token")]
    access_token: Option<String>,
    expires_in: Option<u64>,
    user: Option<UserRef>,
    user_id: Option<String>,
}
#[derive(Deserialize)]
struct UserRef {
    id: Option<String>,
}

// ASSUMPTION: device endpoint returns {"device_id"|"id", "token"}
#[derive(Deserialize)]
struct DeviceResponse {
    #[serde(alias = "id")]
    device_id: Option<String>,
    token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirebaseAuthResponse {
    id_token: Option<String>,
    refresh_token: Option<String>,
    email: Option<String>,
    local_id: Option<String>,
    expires_in: Option<String>,
}

#[derive(Deserialize)]
struct FirebaseRefreshResponse {
    id_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<String>,
}

#[derive(Deserialize)]
struct FirebaseErrorBody {
    error: Option<FirebaseErrorDetail>,
}

#[derive(Deserialize)]
struct FirebaseErrorDetail {
    message: Option<String>,
}

fn map_firebase_error(code: &str) -> String {
    let base = code.split(':').next().unwrap_or(code).trim();
    match base {
        "INVALID_LOGIN_CREDENTIALS" | "INVALID_PASSWORD" | "EMAIL_NOT_FOUND" => {
            "Invalid email or password.".into()
        }
        "EMAIL_EXISTS" => "An account with this email already exists.".into(),
        "INVALID_EMAIL" => "Please enter a valid email address.".into(),
        "MISSING_PASSWORD" => "Please enter a password.".into(),
        "USER_DISABLED" => "This account has been disabled.".into(),
        "OPERATION_NOT_ALLOWED" => {
            "Email/Password sign-in is not enabled in Firebase Console.".into()
        }
        "TOO_MANY_ATTEMPTS_TRY_LATER" => "Too many attempts. Please try again later.".into(),
        _ if base.starts_with("WEAK_PASSWORD") => {
            "Password should be at least 6 characters.".into()
        }
        _ => format!("Firebase auth error: {code}"),
    }
}

#[derive(Deserialize)]
struct WsEndpointResponse {
    ws_url: Option<String>,
}

#[derive(Clone)]
pub struct ApiClient {
    base: Url,
    http: reqwest::Client,
}

fn map_send(e: reqwest::Error, host: &str) -> ApiError {
    let _ = e;
    ApiError::Network(host.to_string())
}

fn check(status: reqwest::StatusCode) -> Result<(), ApiError> {
    match status.as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err(ApiError::Unauthorized),
        s => Err(ApiError::Status(s)),
    }
}

impl ApiClient {
    pub fn new(base: &str) -> Result<Self, ApiError> {
        let base = Url::parse(base).map_err(|_| ApiError::BadUrl)?;
        if base.host_str().is_none() || !matches!(base.scheme(), "https" | "http") {
            return Err(ApiError::BadUrl);
        }
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("parrot-app-clone/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| ApiError::BadUrl)?;
        Ok(ApiClient { base, http })
    }

    pub fn base(&self) -> &Url {
        &self.base
    }

    fn url(&self, path: &str) -> Result<Url, ApiError> {
        self.base.join(path).map_err(|_| ApiError::BadUrl)
    }

    fn host(&self) -> String {
        self.base.host_str().unwrap_or("the server").to_string()
    }

    pub async fn exchange_code(&self, code: &str, verifier: &str, client_id: &str, redirect_uri: &str, now_ms: u64) -> Result<Session, ApiError> {
        let resp = self
            .http
            .post(self.url(TOKEN_PATH)?)
            .form(&[("grant_type", "authorization_code"), ("code", code), ("code_verifier", verifier), ("client_id", client_id), ("redirect_uri", redirect_uri)])
            .send()
            .await
            .map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())?;
        let t: TokenResponse = resp.json().await.map_err(|_| ApiError::BadResponse("Parrot could not verify this sign-in. Return to the app and try again."))?;
        let access_token = t.access_token.filter(|s| !s.is_empty()).ok_or(ApiError::BadResponse("Server did not issue a desktop session"))?;
        let expires_in = t.expires_in.ok_or(ApiError::BadResponse("Missing session expiry"))?;
        let user_id = t.user.and_then(|u| u.id).or(t.user_id).filter(|s| !s.is_empty()).ok_or(ApiError::BadResponse("Missing user identity"))?;
        Ok(Session { access_token, expires_at_ms: now_ms + expires_in * 1000, user_id, refresh_token: None })
    }

    pub async fn firebase_auth(
        &self,
        api_key: &str,
        email: &str,
        password: &str,
        sign_up: bool,
        now_ms: u64,
    ) -> Result<Session, ApiError> {
        let action = if sign_up { "signUp" } else { "signInWithPassword" };
        let url = format!("https://identitytoolkit.googleapis.com/v1/accounts:{action}?key={api_key}");
        let resp = self
            .http
            .post(&url)
            .json(&serde_json::json!({
                "email": email,
                "password": password,
                "returnSecureToken": true
            }))
            .send()
            .await
            .map_err(|e| map_send(e, "identitytoolkit.googleapis.com"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            if let Ok(err) = serde_json::from_str::<FirebaseErrorBody>(&text) {
                if let Some(msg) = err.error.and_then(|e| e.message) {
                    return Err(ApiError::AuthMessage(map_firebase_error(&msg)));
                }
            }
            return Err(ApiError::Status(status.as_u16()));
        }
        let parsed: FirebaseAuthResponse = serde_json::from_str(&text)
            .map_err(|_| ApiError::BadResponse("Invalid Firebase sign-in response."))?;
        let access_token = parsed
            .id_token
            .filter(|s| !s.is_empty())
            .ok_or(ApiError::BadResponse("Firebase did not issue a token."))?;
        let expires_in = parsed
            .expires_in
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(3600);
        let user_id = parsed
            .email
            .or(parsed.local_id)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| email.to_string());
        Ok(Session {
            access_token,
            expires_at_ms: now_ms + expires_in * 1000,
            user_id,
            refresh_token: parsed.refresh_token.filter(|s| !s.is_empty()),
        })
    }

    pub async fn firebase_refresh(
        &self,
        api_key: &str,
        refresh_token: &str,
        user_id: &str,
        now_ms: u64,
    ) -> Result<Session, ApiError> {
        let url = format!("https://securetoken.googleapis.com/v1/token?key={api_key}");
        let resp = self
            .http
            .post(&url)
            .form(&[("grant_type", "refresh_token"), ("refresh_token", refresh_token)])
            .send()
            .await
            .map_err(|e| map_send(e, "securetoken.googleapis.com"))?;
        check(resp.status())?;
        let parsed: FirebaseRefreshResponse = resp
            .json()
            .await
            .map_err(|_| ApiError::BadResponse("Invalid Firebase token refresh response."))?;
        let access_token = parsed
            .id_token
            .filter(|s| !s.is_empty())
            .ok_or(ApiError::BadResponse("Firebase refresh did not return a token."))?;
        let expires_in = parsed
            .expires_in
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(3600);
        Ok(Session {
            access_token,
            expires_at_ms: now_ms + expires_in * 1000,
            user_id: user_id.to_string(),
            refresh_token: parsed.refresh_token.filter(|s| !s.is_empty()).or_else(|| Some(refresh_token.to_string())),
        })
    }

    pub async fn register_device(&self, session: &Session, computer_name: &str) -> Result<DeviceRegistration, ApiError> {
        let resp = self
            .http
            .post(self.url(DEVICE_PATH)?)
            .bearer_auth(&session.access_token)
            .json(&serde_json::json!({ "name": computer_name }))
            .send()
            .await
            .map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())?;
        let d: DeviceResponse = resp.json().await.map_err(|_| ApiError::BadResponse("Invalid device authorization response"))?;
        Ok(DeviceRegistration {
            device_id: d.device_id.filter(|s| !s.is_empty()).ok_or(ApiError::BadResponse("Missing device identity"))?,
            device_token: d.token.filter(|s| !s.is_empty()).ok_or(ApiError::BadResponse("Missing device authorization"))?,
        })
    }

    /// WebSocket URL of the voice-agent bridge for this device.
    pub async fn ws_endpoint(&self, device: &DeviceRegistration) -> Result<String, ApiError> {
        let resp = self
            .http
            .get(self.url(WS_ENDPOINT_PATH)?)
            .bearer_auth(&device.device_token)
            .send()
            .await
            .map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())?;
        let w: WsEndpointResponse = resp.json().await.map_err(|_| ApiError::BadResponse("Invalid endpoint response"))?;
        w.ws_url.filter(|s| !s.is_empty()).ok_or(ApiError::BadResponse("Device endpoint is missing"))
    }

    pub async fn logout(&self, session: &Session) -> Result<(), ApiError> {
        let resp = self.http.post(self.url(LOGOUT_PATH)?).bearer_auth(&session.access_token).send().await.map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())
    }

    pub async fn latest_release(&self) -> Result<UpdateManifest, ApiError> {
        let resp = self.http.get(self.url(MANIFEST_PATH)?).send().await.map_err(|_| ApiError::Network("parrotvoice.app to check for updates".into()))?;
        check(resp.status())?;
        let text = resp.text().await.map_err(|_| ApiError::BadResponse("The update check was interrupted"))?;
        Ok(parse_manifest(&text)?)
    }

    /// Download the package named by the manifest and verify its SHA-256 before returning it.
    pub async fn download_update(&self, m: &UpdateManifest) -> Result<Vec<u8>, ApiError> {
        let url = self.url(&m.url)?;
        if url.origin() != self.base.origin() {
            return Err(ApiError::BadUrl); // updates must come from the configured server
        }
        let resp = self.http.get(url).send().await.map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())?;
        if resp.content_length().map(|n| n > MAX_DOWNLOAD_BYTES).unwrap_or(false) {
            return Err(ApiError::TooLarge);
        }
        let bytes = resp.bytes().await.map_err(|e| map_send(e, &self.host()))?;
        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(ApiError::TooLarge);
        }
        verify_sha256(&bytes, &m.sha256)?;
        Ok(bytes.to_vec())
    }

    /// Authenticated call to the server's own API on behalf of the UI (`desktop_api` command).
    /// Only `/api/...` paths on the configured origin are allowed.
    pub async fn passthrough(&self, session: &Session, method: &str, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, ApiError> {
        if !path.starts_with("/api/") || path.contains("..") || path.starts_with("//") || path.contains('\\') {
            return Err(ApiError::BadUrl);
        }
        let url = self.url(path)?;
        if url.origin() != self.base.origin() {
            return Err(ApiError::BadUrl);
        }
        let m = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes()).map_err(|_| ApiError::BadUrl)?;
        if !matches!(m, reqwest::Method::GET | reqwest::Method::POST | reqwest::Method::PUT | reqwest::Method::PATCH | reqwest::Method::DELETE) {
            return Err(ApiError::BadUrl);
        }
        let mut rb = self.http.request(m, url).bearer_auth(&session.access_token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await.map_err(|e| map_send(e, &self.host()))?;
        check(resp.status())?;
        let text = resp.text().await.map_err(|e| map_send(e, &self.host()))?;
        if text.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&text).map_err(|_| ApiError::BadResponse("Invalid server response"))
    }
}

#[cfg(test)]
pub(crate) mod testserver {
    //! Minimal canned-response HTTP server for tests.
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub struct Fake {
        pub base: String,
        pub requests: Arc<Mutex<Vec<String>>>,
    }

    /// `routes`: (request-line prefix, status, body). First match wins; otherwise 404.
    pub fn start(routes: Vec<(&'static str, u16, String)>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = vec![0u8; 16384];
                let mut got = 0;
                // read headers, then Content-Length body bytes
                loop {
                    let n = s.read(&mut buf[got..]).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    got += n;
                    let text = String::from_utf8_lossy(&buf[..got]).to_string();
                    if let Some(h) = text.find("\r\n\r\n") {
                        let cl = text[..h].lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                        if got >= h + 4 + cl {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf[..got]).to_string();
                let line = req.lines().next().unwrap_or("").to_string();
                log.lock().unwrap().push(req);
                let (status, body) = routes.iter().find(|(p, _, _)| line.starts_with(p)).map(|(_, st, b)| (*st, b.clone())).unwrap_or((404, String::new()));
                let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        Fake { base, requests }
    }
}

#[cfg(test)]
mod tests {
    use super::testserver::start;
    use super::*;

    #[tokio::test]
    async fn exchange_code_builds_session() {
        let fake = start(vec![("POST /api/auth/desktop/token", 200, r#"{"access_token":"tok","expires_in":3600,"user":{"id":"u1"}}"#.into())]);
        let api = ApiClient::new(&fake.base).unwrap();
        let s = api.exchange_code("CODE", "VERIFIER", "parrot-lite-windows", "http://127.0.0.1:1/callback", 1_000).await.unwrap();
        assert_eq!((s.access_token.as_str(), s.user_id.as_str(), s.expires_at_ms), ("tok", "u1", 3_601_000));
        let req = fake.requests.lock().unwrap()[0].clone();
        assert!(req.contains("grant_type=authorization_code") && req.contains("code_verifier=VERIFIER") && req.contains("client_id=parrot-lite-windows"));
        assert!(format!("{s:?}").contains("<redacted>") && !format!("{s:?}").contains("tok\""));
    }

    #[tokio::test]
    async fn incomplete_or_rejected_token_responses_fail() {
        let fake = start(vec![("POST /api/auth/desktop/token", 200, r#"{"access_token":"tok","user":{"id":"u1"}}"#.into())]);
        let e = ApiClient::new(&fake.base).unwrap().exchange_code("c", "v", "i", "r", 0).await.unwrap_err();
        assert!(matches!(e, ApiError::BadResponse("Missing session expiry")));
        let fake = start(vec![("POST /api/auth/desktop/token", 401, "{}".into())]);
        assert!(matches!(ApiClient::new(&fake.base).unwrap().exchange_code("c", "v", "i", "r", 0).await, Err(ApiError::Unauthorized)));
    }

    #[tokio::test]
    async fn device_and_ws_endpoint() {
        let fake = start(vec![
            ("POST /api/auth/desktop/device", 200, r#"{"device_id":"d1","token":"dt"}"#.into()),
            ("GET /api/bridge/ws-endpoint", 200, r#"{"ws_url":"wss://x.example/ws"}"#.into()),
        ]);
        let api = ApiClient::new(&fake.base).unwrap();
        let s = Session { access_token: "tok".into(), expires_at_ms: u64::MAX, user_id: "u1".into(), refresh_token: None };
        let d = api.register_device(&s, "DESKTOP-1").await.unwrap();
        assert_eq!(d.device_id, "d1");
        assert_eq!(api.ws_endpoint(&d).await.unwrap(), "wss://x.example/ws");
        let reqs = fake.requests.lock().unwrap().clone();
        assert!(reqs[0].to_lowercase().contains("authorization: bearer tok") && reqs[0].contains("DESKTOP-1"));
        assert!(reqs[1].to_lowercase().contains("authorization: bearer dt"));
    }

    #[tokio::test]
    async fn update_download_is_verified_and_origin_pinned() {
        let payload = "PACKAGE-BYTES";
        let sum = crate::update::sha256_hex(payload.as_bytes());
        let fake = start(vec![("GET /downloads/pkg.msix", 200, payload.into())]);
        let api = ApiClient::new(&fake.base).unwrap();
        let ok = UpdateManifest { version: "9.9".into(), url: "/downloads/pkg.msix".into(), sha256: sum.clone(), notes: None };
        assert_eq!(api.download_update(&ok).await.unwrap(), payload.as_bytes());
        let bad = UpdateManifest { sha256: crate::update::sha256_hex(b"other"), ..ok.clone() };
        assert!(matches!(api.download_update(&bad).await, Err(ApiError::Update(UpdateError::ChecksumMismatch))));
        let foreign = UpdateManifest { url: "https://evil.example/pkg.msix".into(), ..ok };
        assert!(matches!(api.download_update(&foreign).await, Err(ApiError::BadUrl)));
    }

    #[tokio::test]
    async fn passthrough_only_allows_api_paths() {
        let fake = start(vec![("GET /api/devices/x", 200, r#"{"ok":true}"#.into())]);
        let api = ApiClient::new(&fake.base).unwrap();
        let s = Session { access_token: "t".into(), expires_at_ms: u64::MAX, user_id: "u".into(), refresh_token: None };
        assert_eq!(api.passthrough(&s, "get", "/api/devices/x", None).await.unwrap()["ok"], true);
        for bad in ["/etc/passwd", "/api/../admin", "//evil.example/api/x", "/api/a\\b"] {
            assert!(matches!(api.passthrough(&s, "GET", bad, None).await, Err(ApiError::BadUrl)), "{bad}");
        }
        assert!(matches!(api.passthrough(&s, "TRACE", "/api/x", None).await, Err(ApiError::BadUrl)));
    }

    #[test]
    fn session_expiry_has_margin() {
        let s = Session { access_token: "t".into(), expires_at_ms: 100_000, user_id: "u".into(), refresh_token: None };
        assert!(!s.is_expired(60_000));
        assert!(s.is_expired(70_000));
    }
}
