//! User-scoped credential storage for provider secrets.

#[cfg(windows)]
use windows::{
    core::{w, PWSTR},
    Win32::Security::Credentials::{
        CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    },
};

#[cfg(windows)]
const GEMINI_KEY_TARGET: windows::core::PCWSTR = w!("ParrotAppClone.GeminiApiKey");

/// Loads the Gemini key from the environment first, then the current Windows user's Credential Manager.
pub fn load_gemini_api_key() -> Result<Option<String>, String> {
    if let Ok(value) = std::env::var("GEMINI_API_KEY") {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Ok(Some(value));
        }
    }

    #[cfg(windows)]
    unsafe {
        let mut raw = std::ptr::null_mut();
        if let Err(err) = CredReadW(GEMINI_KEY_TARGET, CRED_TYPE_GENERIC, None, &mut raw) {
            // ERROR_NOT_FOUND is expected before the user saves a key for the first time.
            if err.code().0 as u32 == 0x8007_0490 {
                return Ok(None);
            }
            return Err(format!(
                "Could not read Gemini key from Credential Manager: {err}"
            ));
        }
        if raw.is_null() {
            return Ok(None);
        }

        let blob_size = (*raw).CredentialBlobSize as usize;
        let blob = (*raw).CredentialBlob;
        let bytes = if blob_size == 0 {
            Vec::new()
        } else if blob.is_null() || blob_size > 2560 {
            CredFree(raw.cast());
            return Err("Stored Gemini API key has an invalid size.".into());
        } else {
            std::slice::from_raw_parts(blob, blob_size).to_vec()
        };
        CredFree(raw.cast());

        let value = String::from_utf8(bytes)
            .map_err(|_| "Stored Gemini API key is not valid UTF-8.".to_string())?;
        let value = value.trim().to_string();
        Ok((!value.is_empty()).then_some(value))
    }

    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// Saves the Gemini key to Windows Credential Manager. Non-Windows builds keep it in memory only.
pub fn save_gemini_api_key(value: &str) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        if value.len() > 2560 {
            return Err("Gemini API key is too long to store securely.".into());
        }
        let target = PWSTR::from_raw(GEMINI_KEY_TARGET.as_ptr() as *mut u16);
        let mut credential = CREDENTIALW::default();
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target;
        credential.CredentialBlobSize = value.len() as u32;
        credential.CredentialBlob = value.as_ptr() as *mut u8;
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        CredWriteW(&credential, 0)
            .map_err(|err| format!("Could not save Gemini key to Credential Manager: {err}"))
    }

    #[cfg(not(windows))]
    {
        let _ = value;
        Ok(())
    }
}
