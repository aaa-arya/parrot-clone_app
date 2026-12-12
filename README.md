# Parrot App (clone)

A Windows desktop app that lets a voice agent take your phone's calls from this computer: the phone
pairs over Bluetooth hands-free, and the PC acts as the call endpoint. Rebuilt in Rust + Tauri v2
after studying `parrot-app-0.1.0.72-x64.msix`.

## What was learned from the original package

- Tauri v2 app, Rust "bridge" layer (Bluetooth, phone line, audio, resampling) plus an embedded web UI.
- MSIX manifest: full-trust classic app, `phoneCall`, `phoneCallSystem`, `phoneLineTransportManagement`,
  Bluetooth and microphone capabilities, phone-call activation, `parrot-app.exe` alias. Mirrored in `packaging/`.
- 25 UI-callable commands, each individually permitted (`desktop_snapshot`, `desktop_login`, …). Same names and
  permission model here.
- Server endpoints: `/api/auth/desktop/{authorize,token,device}`, `/api/auth/logout`,
  `/api/bridge/ws-endpoint`, `/downloads/parrot-app/latest.json`; OAuth client id `parrot-lite-windows`, PKCE S256,
  loopback `127.0.0.1:<port>/callback`.
- Phone states: idle / incoming / dialing / held / held_active; link slc_connected / disconnected.
- One phone runtime per Windows session (named mutex), with release/recovery messaging.
- The embedded UI could **not** be recovered (assets are not plain brotli), so `ui/` is new, not a copy.

## Call and audio flow

- Pair the phone with Windows over Bluetooth and connect it from the app. Enable **Answer automatically** if you
  want Windows to answer incoming calls.
- Windows routes an active call to **This PC** before the Gemini session starts. The app reports whether the call is
  routed to the PC; switching it back to the phone stops the live session, and switching back to the PC starts it.
- The app captures the PC's default communications render endpoint with WASAPI loopback. This captures caller audio
  from the call playback path and follows changes to that endpoint; it does not use the phone's Bluetooth HFP mic.
- Gemini Live sends generated audio to a call render endpoint. If VB-CABLE is installed, the app prefers its playback
  endpoint so Windows can use the corresponding recording endpoint as the call microphone. Configure the Windows
  communications microphone to **CABLE Output** (or the equivalent endpoint for another virtual cable). Keep the
  communications speaker on the laptop or headset used to hear the caller.
- Select an assistant in the app and configure its Gemini API key. On Windows, saving stores the key in the current
  user's Credential Manager; `GEMINI_API_KEY` can override it for deployment. The key is no longer embedded in the
  app source or prefilled in the UI. Transient connection and audio-device failures retry with backoff; invalid
  credentials and unsupported device formats are reported for correction.
- Rotate any Gemini key that was present in an earlier build before distributing updated packages; old executables
  and MSIX files retain the value they were built with.

## Build on Windows

```powershell
cargo install tauri-cli --version "^2"
cargo check --manifest-path src-tauri/Cargo.toml --target x86_64-pc-windows-msvc
cargo test -p parrot-core
cargo tauri dev
.\packaging\build-msix.ps1 -Version 0.1.0.1 -Pfx C:\keys\sign.pfx -PfxPassword (Read-Host -AsSecureString)
```

The Windows Rust target has passed `cargo check`; this does not validate live phone audio or a signed MSIX install.
The UI is plain HTML/CSS/JavaScript in `ui/`. On non-Windows platforms the app uses a mock phone backend.
Set `PARROT_BASE_URL` to use a different server (default `https://parrotvoice.app`). Update the package identity and
publisher in `packaging/AppxManifest.xml` before signing your own MSIX.

## Current limitations

- **Route calls to Parrot** (`set_accessory_calls`) is not implemented; the UI reports that this feature is
  unavailable on the current Windows backend.
- **Dialing** is not implemented by the Windows backend.
- **Invitation-code sign-in** and the media/monitor URL commands are stubs.
- Closing the window minimizes it; there is no tray icon yet.
- The desktop API's token/device response shapes remain assumptions. Check them against the server contract before
  relying on sign-in or update behavior in a production deployment.
