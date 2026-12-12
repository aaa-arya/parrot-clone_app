fn main() {
    // Every UI-callable command must be listed here AND granted in capabilities/default.json,
    // so the webview can only reach what is explicitly allowed.
    const COMMANDS: &[&str] = &[
        "desktop_api",
        "desktop_cancel_login",
        "desktop_check_update",
        "desktop_close_phone_link",
        "desktop_connect_phone",
        "desktop_delete_assistant",
        "desktop_delete_call_history",
        "desktop_disconnect_phone",
        "desktop_enter_test_mode",
        "desktop_firebase_login",
        "desktop_forget_phone",
        "desktop_has_gemini_api_key",
        "desktop_install_update",
        "desktop_invitation_login",
        "desktop_list_assistants",
        "desktop_list_call_history",
        "desktop_login",
        "desktop_logout",
        "desktop_media_url",
        "desktop_monitor_url",
        "desktop_open_external",
        "desktop_open_settings",
        "desktop_phones",
        "desktop_prepare_device",
        "desktop_refresh_devices",
        "desktop_restore_accessory_calls",
        "desktop_retry_bridge",
        "desktop_save_assistant",
        "desktop_save_call_history",
        "desktop_set_active_assistant",
        "desktop_set_auto_answer",
        "desktop_set_gemini_api_key",
        "desktop_snapshot",
        "desktop_start_gemini_call",
        "desktop_start_pairing",
        "desktop_stop_accessory_calls",
        "desktop_stop_gemini_call",
        "desktop_window",
    ];
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
