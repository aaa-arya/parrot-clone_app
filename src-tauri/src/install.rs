//! Installing a downloaded, checksum-verified MSIX update.
//! UNVERIFIED: written without a Windows toolchain; compile and test on Windows.

#[cfg(windows)]
pub async fn install_msix(bytes: Vec<u8>) -> Result<(), String> {
    use windows::{
        core::HSTRING,
        Foundation::Uri,
        Management::Deployment::{DeploymentOptions, PackageManager},
    };
    use windows_collections::IIterable;

    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let path = std::env::temp_dir().join(format!("parrot-update-{}.msix", std::process::id()));
        std::fs::write(&path, &bytes).map_err(|e| format!("Could not save the update: {e}"))?;
        let uri_text = format!("file:///{}", path.to_string_lossy().replace('\\', "/"));
        let uri = Uri::CreateUri(&HSTRING::from(uri_text)).map_err(|e| e.to_string())?;
        let pm = PackageManager::new().map_err(|e| e.to_string())?;
        // Closes this app and installs over it. The package must be signed by a certificate the PC trusts.
        let op = pm
            .AddPackageAsync(
                &uri,
                None::<&IIterable<Uri>>,
                DeploymentOptions::ForceApplicationShutdown,
            )
            .map_err(|e| e.to_string())?;
        let result = op.get().map_err(|e| e.to_string())?;
        let code = result.ExtendedErrorCode().map_err(|e| e.to_string())?;
        if code.is_err() {
            let text = result
                .ErrorText()
                .map(|t| t.to_string())
                .unwrap_or_default();
            return Err(format!("The update did not install: {text}"));
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(windows))]
pub async fn install_msix(_bytes: Vec<u8>) -> Result<(), String> {
    Err("Updates can only be installed on Windows.".into())
}
