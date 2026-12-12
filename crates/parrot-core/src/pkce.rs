//! PKCE (RFC 7636) helpers and the authorize-URL builder for desktop sign-in.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use url::Url;

pub const AUTHORIZE_PATH: &str = "/api/auth/desktop/authorize";

#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

fn random_b64(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

/// S256 code challenge for a verifier.
pub fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Pkce {
    pub fn generate() -> Self {
        // 48 random bytes -> 64 base64url chars, inside the 43..=128 range RFC 7636 requires.
        let verifier = random_b64(48);
        let challenge = challenge_for(&verifier);
        Pkce { verifier, challenge, state: random_b64(24) }
    }
}

pub fn authorize_url(
    base: &str,
    client_id: &str,
    redirect_uri: &str,
    pkce: &Pkce,
) -> Result<Url, url::ParseError> {
    let mut url = Url::parse(base)?.join(AUTHORIZE_PATH)?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &pkce.state);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_vector() {
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(challenge_for(v), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn generated_values_are_valid_and_unique() {
        let a = Pkce::generate();
        let b = Pkce::generate();
        assert!((43..=128).contains(&a.verifier.len()));
        assert_eq!(a.challenge, challenge_for(&a.verifier));
        assert_ne!(a.verifier, b.verifier);
        assert_ne!(a.state, b.state);
    }

    #[test]
    fn authorize_url_has_required_params() {
        let p = Pkce::generate();
        let u = authorize_url("https://parrotvoice.app", "parrot-lite-windows", "http://127.0.0.1:5555/callback", &p).unwrap();
        assert_eq!(u.path(), AUTHORIZE_PATH);
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "parrot-lite-windows");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5555/callback");
        assert_eq!(q["state"], p.state);
    }
}
