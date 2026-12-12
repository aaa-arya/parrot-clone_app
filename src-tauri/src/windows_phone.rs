//! Windows phone adapter: Bluetooth hands-free phones via `PhoneLineTransportDevice`.
//!
//! Windows Runtime adapter for Bluetooth hands-free call discovery, answer/end, and routing
//! answered call audio to the PC's local audio device.

use parrot_core::phone::{CallState, LinkState};
use parrot_core::phone::{Phone, PhoneBackend, PhoneError, PhoneStatus, RuntimeOwner};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::{
    core::{w, Ref, HSTRING},
    ApplicationModel::Calls::{
        PhoneCall, PhoneCallAudioDevice, PhoneCallManager, PhoneCallOperationStatus,
        PhoneCallStatus, PhoneLine, PhoneLineTransport, PhoneLineTransportDevice, PhoneLineWatcher,
        PhoneLineWatcherEventArgs,
    },
    Devices::Enumeration::{DeviceAccessStatus, DeviceInformation},
    Foundation::TypedEventHandler,
    Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE},
    Win32::System::Threading::CreateMutexW,
};

/// Only one Parrot runtime per Windows session may hold the phone.
const MUTEX_NAME: windows::core::PCWSTR = w!("Local\\ParrotAppCloneRuntime");

struct OwnedMutex(HANDLE);
// SAFETY: a mutex HANDLE is just a kernel object id; we only ever close it.
unsafe impl Send for OwnedMutex {}
impl Drop for OwnedMutex {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Connected {
    id: String,
    // Keep the device alive while connected.
    _device: PhoneLineTransportDevice,
    line: Option<PhoneLine>,
}
// SAFETY: WinRT phone-line objects are agile; we only touch them under `state`'s lock.
unsafe impl Send for Connected {}

#[derive(Default)]
struct State {
    owner: Option<OwnedMutex>,
    connected: Option<Connected>,
}

pub struct WindowsBackend {
    state: Mutex<State>,
    other_owner_seen: AtomicBool,
}

fn werr(e: windows::core::Error) -> PhoneError {
    PhoneError::Failed(e.to_string())
}

impl WindowsBackend {
    pub fn new() -> Self {
        WindowsBackend {
            state: Mutex::new(State::default()),
            other_owner_seen: AtomicBool::new(false),
        }
    }

    fn claim_runtime(&self, st: &mut State) -> Result<(), PhoneError> {
        if st.owner.is_some() {
            return Ok(());
        }
        unsafe {
            let h = CreateMutexW(None, true, MUTEX_NAME).map_err(werr)?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                self.other_owner_seen.store(true, Ordering::SeqCst);
                return Err(PhoneError::OwnedElsewhere);
            }
            st.owner = Some(OwnedMutex(h));
        }
        self.other_owner_seen.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn open(id: &str) -> Result<PhoneLineTransportDevice, PhoneError> {
        PhoneLineTransportDevice::FromId(&HSTRING::from(id)).map_err(werr)
    }

    fn resolve_phone_line(transport_device_id: &str) -> Option<PhoneLine> {
        let store = PhoneCallManager::RequestStoreAsync().ok()?.get().ok()?;
        let mut candidates = Vec::<PhoneLine>::new();
        if let Ok(watcher) = store.RequestLineWatcher() {
            let ids = Arc::new(Mutex::new(Vec::<windows::core::GUID>::new()));
            let done = Arc::new(AtomicBool::new(false));
            let ids_cb = ids.clone();
            let done_cb = done.clone();
            let added_tok = watcher
                .LineAdded(&TypedEventHandler::<
                    PhoneLineWatcher,
                    PhoneLineWatcherEventArgs,
                >::new(
                    move |_sender, args: Ref<'_, PhoneLineWatcherEventArgs>| {
                        if let Ok(args) = args.ok() {
                            if let Ok(id) = args.LineId() {
                                if let Ok(mut list) = ids_cb.lock() {
                                    list.push(id);
                                }
                            }
                        }
                        Ok(())
                    },
                ))
                .ok();
            let done_tok = watcher
                .EnumerationCompleted(&TypedEventHandler::<
                    PhoneLineWatcher,
                    windows::core::IInspectable,
                >::new(move |_sender, _args| {
                    done_cb.store(true, Ordering::Release);
                    Ok(())
                }))
                .ok();
            if watcher.Start().is_ok() {
                for _ in 0..30 {
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let _ = watcher.Stop();
            }
            if let Some(tok) = added_tok {
                let _ = watcher.RemoveLineAdded(tok);
            }
            if let Some(tok) = done_tok {
                let _ = watcher.RemoveEnumerationCompleted(tok);
            }
            if let Ok(list) = ids.lock() {
                for line_id in list.iter().copied() {
                    if let Ok(op) = PhoneLine::FromIdAsync(line_id) {
                        if let Ok(line) = op.get() {
                            candidates.push(line);
                        }
                    }
                }
            };
        }
        let target_lower = transport_device_id.to_lowercase();
        if let Some(exact) = candidates.iter().find(|line| {
            line.TransportDeviceId()
                .map(|id| id.to_string().to_lowercase() == target_lower)
                .unwrap_or(false)
        }) {
            return Some(exact.clone());
        }
        if let Some(bt) = candidates
            .iter()
            .find(|line| matches!(line.Transport(), Ok(PhoneLineTransport::Bluetooth)))
        {
            return Some(bt.clone());
        }
        if let Some(first) = candidates.into_iter().next() {
            return Some(first);
        }
        let line_id = store.GetDefaultLineAsync().ok()?.get().ok()?;
        PhoneLine::FromIdAsync(line_id).ok()?.get().ok()
    }

    fn active_calls(line: Option<&PhoneLine>) -> Vec<PhoneCall> {
        let Some(line) = line else {
            return Vec::new();
        };
        let Ok(res) = line.GetAllActivePhoneCalls() else {
            return Vec::new();
        };
        let Ok(list) = res.AllActivePhoneCalls() else {
            return Vec::new();
        };
        list.into_iter().collect()
    }

    fn current_call_state(line: Option<&PhoneLine>) -> CallState {
        let mut talking = false;
        let mut held = false;
        for call in Self::active_calls(line) {
            match call.Status() {
                Ok(PhoneCallStatus::Incoming) => return CallState::Incoming,
                Ok(PhoneCallStatus::Dialing) => return CallState::Dialing,
                Ok(PhoneCallStatus::Talking) => talking = true,
                Ok(PhoneCallStatus::Held) => held = true,
                _ => {}
            }
        }
        if talking && held {
            return CallState::HeldActive;
        }
        if talking {
            return CallState::Active;
        }
        if held {
            return CallState::Held;
        }
        // Fallback to global PhoneCallManager flags if PhoneLine had no active calls or wasn't available.
        if PhoneCallManager::IsCallIncoming().unwrap_or(false) {
            CallState::Incoming
        } else if PhoneCallManager::IsCallActive().unwrap_or(false) {
            CallState::Active
        } else {
            CallState::Idle
        }
    }

    fn route_call_to_pc(call: &PhoneCall) -> Result<(), PhoneError> {
        let mut call_connected = false;
        for _ in 0..40 {
            match call.Status().map_err(werr)? {
                PhoneCallStatus::Talking => {
                    call_connected = true;
                    break;
                }
                PhoneCallStatus::Ended | PhoneCallStatus::Lost => {
                    return Err(PhoneError::Failed(
                        "The call ended before Windows could route audio to this PC.".into(),
                    ));
                }
                _ => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
        if !call_connected {
            return Err(PhoneError::Failed(
                "The call was answered, but Windows did not connect its audio in time.".into(),
            ));
        }

        let mut last_status = None;
        for _ in 0..10 {
            let status = call
                .ChangeAudioDeviceAsync(PhoneCallAudioDevice::LocalDevice)
                .map_err(werr)?
                .get()
                .map_err(werr)?;
            last_status = Some(status);
            if status == PhoneCallOperationStatus::Succeeded
                && call.AudioDevice().map_err(werr)? == PhoneCallAudioDevice::LocalDevice
            {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        let device = call
            .AudioDevice()
            .map(|d| format!("{d:?}"))
            .unwrap_or_else(|e| e.to_string());
        Err(PhoneError::Failed(format!(
            "Windows did not route the call to this PC (operation: {:?}, current device: {device}).",
            last_status
        )))
    }
}

impl PhoneBackend for WindowsBackend {
    fn list_phones(&self) -> Result<Vec<Phone>, PhoneError> {
        let selector = PhoneLineTransportDevice::GetDeviceSelectorForPhoneLineTransport(
            PhoneLineTransport::Bluetooth,
        )
        .map_err(werr)?;
        let infos = DeviceInformation::FindAllAsyncAqsFilter(&selector)
            .map_err(werr)?
            .get()
            .map_err(werr)?;
        let connected_id = self
            .state
            .lock()
            .unwrap()
            .connected
            .as_ref()
            .map(|c| c.id.clone());
        let mut out = Vec::new();
        for info in infos {
            let id = info.Id().map_err(werr)?.to_string();
            let name = info.Name().map_err(werr)?.to_string();
            // The selector only returns devices that expose hands-free calling.
            out.push(Phone {
                connected: connected_id.as_deref() == Some(id.as_str()),
                id,
                name,
                calling_capable: true,
            });
        }
        Ok(out)
    }

    fn connect(&self, id: &str) -> Result<(), PhoneError> {
        let mut st = self.state.lock().unwrap();
        self.claim_runtime(&mut st)?;
        let device = Self::open(id)?;
        let access = device
            .RequestAccessAsync()
            .map_err(werr)?
            .get()
            .map_err(werr)?;
        if access != DeviceAccessStatus::Allowed {
            return Err(PhoneError::Failed(
                "Windows did not allow phone access. Check Settings > Privacy > Phone calls."
                    .into(),
            ));
        }
        // Required once so Windows routes this phone's calls to this app (see manifest extension).
        device.RegisterApp().map_err(werr)?;
        let ok = device.ConnectAsync().map_err(werr)?.get().map_err(werr)?;
        if !ok {
            return Err(PhoneError::Failed(
                "Bluetooth HF link: the phone did not accept the connection.".into(),
            ));
        }
        let line = Self::resolve_phone_line(id);
        st.connected = Some(Connected {
            id: id.to_string(),
            _device: device,
            line,
        });
        Ok(())
    }

    fn disconnect(&self, id: &str) -> Result<(), PhoneError> {
        let mut st = self.state.lock().unwrap();
        if st.connected.as_ref().map(|c| c.id.as_str()) == Some(id) {
            st.connected = None;
        }
        if st.connected.is_none() {
            st.owner = None; // closes the mutex handle so another runtime can take the phone
        }
        Ok(())
    }

    fn forget(&self, id: &str) -> Result<(), PhoneError> {
        self.disconnect(id)?;
        Self::open(id)?.UnregisterApp().map_err(werr)
    }

    fn status(&self) -> PhoneStatus {
        let mut st = self.state.lock().unwrap();
        if let Some(conn) = &mut st.connected {
            let mut call = Self::current_call_state(conn.line.as_ref());
            if conn.line.is_none() && call != CallState::Idle {
                conn.line = Self::resolve_phone_line(&conn.id);
                call = Self::current_call_state(conn.line.as_ref());
            }
            let calls = Self::active_calls(conn.line.as_ref());
            let audio_routed_to_local = if !calls.is_empty() {
                calls.iter().any(|call| {
                    matches!(call.Status(), Ok(PhoneCallStatus::Talking))
                        && matches!(call.AudioDevice(), Ok(PhoneCallAudioDevice::LocalDevice))
                })
            } else {
                // If PhoneLine has no enumerated calls (fallback to PhoneCallManager), do not block local audio.
                matches!(call, CallState::Active | CallState::HeldActive)
            };
            PhoneStatus {
                link: LinkState::SlcConnected,
                call,
                audio_routed_to_local,
                service_available: true,
                ..Default::default()
            }
        } else {
            PhoneStatus::default()
        }
    }

    fn runtime_owner(&self) -> RuntimeOwner {
        if self.state.lock().unwrap().owner.is_some() {
            RuntimeOwner::ThisProcess
        } else if self.other_owner_seen.load(Ordering::SeqCst) {
            RuntimeOwner::OtherProcess
        } else {
            RuntimeOwner::Available
        }
    }

    fn set_accessory_calls(&self, _id: &str, _enabled: bool) -> Result<(), PhoneError> {
        // TODO: BluetoothSetServiceState(HandsfreeServiceClass) via Win32_Devices_Bluetooth.
        Err(PhoneError::Unsupported("Taking over hands-free calls"))
    }

    fn accept_incoming(&self) -> Result<(), PhoneError> {
        let (device_id, mut line) = {
            let st = self.state.lock().unwrap();
            let conn = st
                .connected
                .as_ref()
                .ok_or_else(|| PhoneError::Failed("No phone connected.".into()))?;
            (conn.id.clone(), conn.line.clone())
        };
        for attempt in 0..10 {
            if line.is_none() || attempt == 3 {
                let resolved = Self::resolve_phone_line(&device_id);
                if resolved.is_some() {
                    if let Some(conn) = self.state.lock().unwrap().connected.as_mut() {
                        conn.line = resolved.clone();
                    }
                    line = resolved;
                }
            }
            for call in Self::active_calls(line.as_ref()) {
                if matches!(call.Status(), Ok(PhoneCallStatus::Incoming)) {
                    let answer_status = call.AcceptIncoming().map_err(werr)?;
                    if answer_status != PhoneCallOperationStatus::Succeeded {
                        return Err(PhoneError::Failed(format!(
                            "Windows could not answer the incoming call ({answer_status:?})."
                        )));
                    }
                    return Self::route_call_to_pc(&call);
                }
            }
            if !PhoneCallManager::IsCallIncoming().unwrap_or(false) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err(PhoneError::Failed("No incoming call to answer.".into()))
    }

    fn hang_up(&self) -> Result<(), PhoneError> {
        let line = self
            .state
            .lock()
            .unwrap()
            .connected
            .as_ref()
            .and_then(|c| c.line.clone());
        for call in Self::active_calls(line.as_ref()) {
            if !matches!(
                call.Status(),
                Ok(PhoneCallStatus::Ended) | Ok(PhoneCallStatus::Lost)
            ) {
                call.End().map_err(werr)?;
            }
        }
        Ok(())
    }
}
