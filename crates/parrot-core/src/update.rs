//! Update manifest (`/downloads/parrot-app/latest.json`), version comparison and checksum check.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MANIFEST_PATH: &str = "/downloads/parrot-app/latest.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    /// Absolute URL of the .msix, or a path relative to the server origin.
    pub url: String,
    /// Lower-case hex SHA-256 of the package.
    pub sha256: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Unsupported,
    Checking,
    Current,
    Available,
    Downloading,
    Downloaded,
    Installing,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub phase: UpdatePhase,
    pub current: String,
    pub latest: Option<String>,
    pub checked_at_ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpdateError {
    #[error("The published release information is unreadable")]
    BadManifest,
    #[error("Update download did not match its published checksum")]
    ChecksumMismatch,
}

/// Parse dotted numeric versions of any length (MSIX uses four parts, e.g. 0.1.0.72).
pub fn parse_version(v: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = v.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    let (Some(mut a), Some(mut b)) = (parse_version(current), parse_version(latest)) else { return false };
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    b > a
}

pub fn parse_manifest(json: &str) -> Result<UpdateManifest, UpdateError> {
    let m: UpdateManifest = serde_json::from_str(json).map_err(|_| UpdateError::BadManifest)?;
    let hex_ok = m.sha256.len() == 64 && m.sha256.bytes().all(|b| b.is_ascii_hexdigit());
    if parse_version(&m.version).is_none() || !hex_ok || m.url.is_empty() {
        return Err(UpdateError::BadManifest);
    }
    Ok(m)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), UpdateError> {
    if sha256_hex(bytes).eq_ignore_ascii_case(expected_hex) {
        Ok(())
    } else {
        Err(UpdateError::ChecksumMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_part_versions_compare() {
        assert!(is_newer("0.1.0.72", "0.1.0.73"));
        assert!(is_newer("0.1.0.72", "0.2"));
        assert!(!is_newer("0.1.0.72", "0.1.0.72"));
        assert!(!is_newer("0.1.0.72", "0.1.0.9"));
        assert!(!is_newer("0.1.0.72", "garbage"));
    }

    #[test]
    fn manifest_validation() {
        let good = format!(r#"{{"version":"0.1.0.73","url":"/downloads/p.msix","sha256":"{}"}}"#, sha256_hex(b"x"));
        assert_eq!(parse_manifest(&good).unwrap().version, "0.1.0.73");
        assert_eq!(parse_manifest(r#"{"version":"1.0","url":"u","sha256":"short"}"#), Err(UpdateError::BadManifest));
        assert_eq!(parse_manifest("nope"), Err(UpdateError::BadManifest));
    }

    #[test]
    fn checksum_known_vector() {
        // SHA-256("abc")
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(verify_sha256(b"abc", "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").is_ok());
        assert_eq!(verify_sha256(b"abd", &sha256_hex(b"abc")), Err(UpdateError::ChecksumMismatch));
    }
}
