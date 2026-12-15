//! WhatsApp Desktop detection and launcher helpers for Windows.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsAppStatus {
    pub desktop_running: bool,
    pub process_name: Option<String>,
    pub phone_bt_connected: bool,
}

pub fn check_status(phone_bt_connected: bool) -> WhatsAppStatus {
    let process_name = find_whatsapp_process();
    WhatsAppStatus {
        desktop_running: process_name.is_some(),
        process_name,
        phone_bt_connected,
    }
}

#[cfg(windows)]
fn find_whatsapp_process() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    for image in ["WhatsApp.Root.exe", "WhatsApp.exe"] {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {image}"), "/NH", "/FO", "CSV"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if stdout.to_lowercase().contains(&image.to_lowercase()) {
            return Some(image.to_string());
        }
    }
    None
}

#[cfg(not(windows))]
fn find_whatsapp_process() -> Option<String> {
    None
}

pub fn open_whatsapp() -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg("whatsapp:")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open WhatsApp: {e}"))
    }
    #[cfg(not(windows))]
    {
        Err("WhatsApp launch is only supported on Windows.".into())
    }
}
