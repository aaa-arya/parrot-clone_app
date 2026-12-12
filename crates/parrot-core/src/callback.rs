//! Loopback sign-in callback: parse the browser redirect and serve a small result page.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const CALLBACK_PATH: &str = "/callback";
const MAX_REQUEST_BYTES: usize = 8 * 1024;
const MAX_CODE_LEN: usize = 2048;

#[derive(Debug, thiserror::Error, PartialEq, Eq, Clone)]
pub enum CallbackError {
    #[error("Invalid callback request")]
    InvalidRequest,
    #[error("Callback origin mismatch")]
    OriginMismatch,
    #[error("Sign-in state did not match")]
    StateMismatch,
    #[error("Sign-in was rejected: {0}")]
    Provider(String),
    #[error("Invalid authorization code")]
    MissingCode,
    #[error("Incomplete or oversized callback")]
    TooLarge,
    #[error("Sign-in timed out")]
    Timeout,
    #[error("Sign-in cancelled")]
    Cancelled,
    #[error("Callback read failed: {0}")]
    Io(String),
}

fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Parse a raw HTTP request received on the loopback listener and return the authorization code.
pub fn parse_callback(raw: &str, port: u16, expected_state: &str) -> Result<String, CallbackError> {
    let mut lines = raw.split("\r\n");
    let request_line = lines.next().ok_or(CallbackError::InvalidRequest)?;
    let mut parts = request_line.split(' ');
    let (method, target) = (parts.next(), parts.next());
    if method != Some("GET") {
        return Err(CallbackError::InvalidRequest);
    }
    let target = target.ok_or(CallbackError::InvalidRequest)?;

    let host = lines
        .by_ref()
        .take_while(|l| !l.is_empty())
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("host").then(|| v.trim().to_string())
        })
        .ok_or(CallbackError::OriginMismatch)?;
    if host != format!("127.0.0.1:{port}") {
        return Err(CallbackError::OriginMismatch);
    }

    let url = url::Url::parse(&format!("http://127.0.0.1:{port}{target}")).map_err(|_| CallbackError::InvalidRequest)?;
    if url.path() != CALLBACK_PATH {
        return Err(CallbackError::InvalidRequest);
    }
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }
    // State is checked before anything else so a forged callback can't probe other branches.
    if !state.as_deref().map(|s| ct_eq(s, expected_state)).unwrap_or(false) {
        return Err(CallbackError::StateMismatch);
    }
    if let Some(e) = error {
        return Err(CallbackError::Provider(e.chars().take(64).collect()));
    }
    match code {
        Some(c) if !c.is_empty() && c.len() <= MAX_CODE_LEN => Ok(c),
        _ => Err(CallbackError::MissingCode),
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Parrot App</title>\
         <body style=\"font:16px system-ui;margin:3rem auto;max-width:28rem\"><p>{body}</p></body>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
}

fn read_request(stream: &mut TcpStream) -> Result<String, CallbackError> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).map_err(|e| CallbackError::Io(e.to_string()))?;
        if n == 0 {
            return Err(CallbackError::InvalidRequest);
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST_BYTES {
            return Err(CallbackError::TooLarge);
        }
    }
    String::from_utf8(buf).map_err(|_| CallbackError::InvalidRequest)
}

/// Block until the browser hits `/callback`, the timeout passes, or `cancel` is set.
/// Requests for other paths (e.g. /favicon.ico) are answered with 404 and ignored.
pub fn wait_for_callback(
    listener: &TcpListener,
    expected_state: &str,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<String, CallbackError> {
    let port = listener.local_addr().map_err(|e| CallbackError::Io(e.to_string()))?.port();
    listener.set_nonblocking(true).map_err(|e| CallbackError::Io(e.to_string()))?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(CallbackError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(CallbackError::Timeout);
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).ok();
                let raw = match read_request(&mut stream) {
                    Ok(r) => r,
                    Err(_) => {
                        respond(&mut stream, "400 Bad Request", "Invalid sign-in request.");
                        continue;
                    }
                };
                let is_callback = raw
                    .split("\r\n")
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .map(|t| t.split('?').next() == Some(CALLBACK_PATH))
                    .unwrap_or(false);
                if !is_callback {
                    respond(&mut stream, "404 Not Found", "Not found.");
                    continue;
                }
                return match parse_callback(&raw, port, expected_state) {
                    Ok(code) => {
                        respond(&mut stream, "200 OK", "Signed in to Parrot App. Return to the app. You can close this tab.");
                        Ok(code)
                    }
                    Err(e) => {
                        respond(&mut stream, "400 Bad Request", "Sign-in did not finish. Return to Parrot App and try again. You can close this tab.");
                        Err(e)
                    }
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(CallbackError::Io(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(path_q: &str, host: &str) -> String {
        format!("GET {path_q} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: x\r\n\r\n")
    }

    #[test]
    fn accepts_valid_callback() {
        let r = req("/callback?code=abc123&state=S", "127.0.0.1:4000");
        assert_eq!(parse_callback(&r, 4000, "S").unwrap(), "abc123");
    }

    #[test]
    fn rejects_wrong_state_host_and_missing_code() {
        assert_eq!(parse_callback(&req("/callback?code=a&state=X", "127.0.0.1:4000"), 4000, "S"), Err(CallbackError::StateMismatch));
        assert_eq!(parse_callback(&req("/callback?code=a&state=S", "evil.example:4000"), 4000, "S"), Err(CallbackError::OriginMismatch));
        assert_eq!(parse_callback(&req("/callback?state=S", "127.0.0.1:4000"), 4000, "S"), Err(CallbackError::MissingCode));
        assert_eq!(parse_callback(&req("/other?code=a&state=S", "127.0.0.1:4000"), 4000, "S"), Err(CallbackError::InvalidRequest));
    }

    #[test]
    fn provider_error_surfaces_after_state_check() {
        let r = req("/callback?error=access_denied&state=S", "127.0.0.1:4000");
        assert_eq!(parse_callback(&r, 4000, "S"), Err(CallbackError::Provider("access_denied".into())));
        let forged = req("/callback?error=access_denied&state=nope", "127.0.0.1:4000");
        assert_eq!(parse_callback(&forged, 4000, "S"), Err(CallbackError::StateMismatch));
    }

    #[test]
    fn listener_ignores_favicon_then_returns_code() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            for target in ["/favicon.ico", "/callback?code=zzz&state=ST"] {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).unwrap();
            }
        });
        let cancel = AtomicBool::new(false);
        let code = wait_for_callback(&listener, "ST", Duration::from_secs(5), &cancel).unwrap();
        assert_eq!(code, "zzz");
        t.join().unwrap();
    }

    #[test]
    fn cancel_and_timeout() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        assert_eq!(wait_for_callback(&l, "S", Duration::from_millis(150), &AtomicBool::new(false)), Err(CallbackError::Timeout));
        assert_eq!(wait_for_callback(&l, "S", Duration::from_secs(5), &AtomicBool::new(true)), Err(CallbackError::Cancelled));
    }
}
