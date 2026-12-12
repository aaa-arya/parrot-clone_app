//! Phone model and the backend trait the Windows adapter implements.
//! State names mirror those the original app reports (idle, incoming, dialing, held, held_active,
//! slc_connected, disconnected, service_available, in_band_ringtone, voice_recognition).

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    #[default]
    Disconnected,
    /// Service-level connection (Bluetooth HFP SLC) is up.
    SlcConnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CallState {
    #[default]
    Idle,
    Incoming,
    Dialing,
    Active,
    Held,
    HeldActive,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneStatus {
    pub link: LinkState,
    pub call: CallState,
    /// True only while Windows has routed an active call to this computer's local audio device.
    pub audio_routed_to_local: bool,
    pub service_available: bool,
    pub in_band_ringtone: bool,
    pub voice_recognition: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// Only phones that expose hands-free calling can be used.
    pub calling_capable: bool,
    pub connected: bool,
}

/// Who currently owns the single per-Windows-session phone runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeOwner {
    #[default]
    Available,
    ThisProcess,
    OtherProcess,
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum PhoneError {
    #[error("{0}")]
    Failed(String),
    #[error("Another Parrot runtime is using the phone. Ask it to release the phone, then connect here.")]
    OwnedElsewhere,
    #[error("Phone {0} was not found. Refresh devices and choose a current calling-capable phone.")]
    NotFound(String),
    #[error("{0} is not supported on this platform")]
    Unsupported(&'static str),
}

pub trait PhoneBackend: Send + Sync {
    fn list_phones(&self) -> Result<Vec<Phone>, PhoneError>;
    fn connect(&self, id: &str) -> Result<(), PhoneError>;
    fn disconnect(&self, id: &str) -> Result<(), PhoneError>;
    /// Remove the pairing / app registration for this phone.
    fn forget(&self, id: &str) -> Result<(), PhoneError>;
    fn status(&self) -> PhoneStatus;
    fn runtime_owner(&self) -> RuntimeOwner;
    /// Stop (`false`) or restore (`true`) Windows' own hands-free calling for this phone, so calls
    /// route to this app instead of the PC's built-in telephony.
    fn set_accessory_calls(&self, id: &str, enabled: bool) -> Result<(), PhoneError>;
    fn accept_incoming(&self) -> Result<(), PhoneError> {
        Err(PhoneError::Unsupported("Answering calls"))
    }
    fn hang_up(&self) -> Result<(), PhoneError> {
        Err(PhoneError::Unsupported("Ending calls"))
    }
    fn dial(&self, _number: &str) -> Result<(), PhoneError> {
        Err(PhoneError::Unsupported("Dialing"))
    }
}

/// In-memory backend for development on non-Windows machines and for tests.
pub struct MockBackend {
    inner: Mutex<MockInner>,
}

struct MockInner {
    phones: Vec<Phone>,
    status: PhoneStatus,
    accessory_calls: bool,
}

impl Default for MockBackend {
    fn default() -> Self {
        MockBackend {
            inner: Mutex::new(MockInner {
                phones: vec![
                    Phone { id: "mock-1".into(), name: "Pixel (mock)".into(), calling_capable: true, connected: false },
                    Phone { id: "mock-2".into(), name: "Headphones (mock)".into(), calling_capable: false, connected: false },
                ],
                status: PhoneStatus::default(),
                accessory_calls: true,
            }),
        }
    }
}

impl MockBackend {
    pub fn accessory_calls_enabled(&self) -> bool {
        self.inner.lock().unwrap().accessory_calls
    }
    pub fn set_call_state(&self, call: CallState) {
        let mut g = self.inner.lock().unwrap();
        g.status.call = call;
        g.status.audio_routed_to_local = matches!(call, CallState::Active | CallState::HeldActive);
    }
}

impl PhoneBackend for MockBackend {
    fn list_phones(&self) -> Result<Vec<Phone>, PhoneError> {
        Ok(self.inner.lock().unwrap().phones.clone())
    }
    fn connect(&self, id: &str) -> Result<(), PhoneError> {
        let mut g = self.inner.lock().unwrap();
        let p = g.phones.iter_mut().find(|p| p.id == id).ok_or_else(|| PhoneError::NotFound(id.into()))?;
        if !p.calling_capable {
            return Err(PhoneError::Failed("This device does not support hands-free calling.".into()));
        }
        p.connected = true;
        g.status.link = LinkState::SlcConnected;
        g.status.service_available = true;
        Ok(())
    }
    fn disconnect(&self, id: &str) -> Result<(), PhoneError> {
        let mut g = self.inner.lock().unwrap();
        let p = g.phones.iter_mut().find(|p| p.id == id).ok_or_else(|| PhoneError::NotFound(id.into()))?;
        p.connected = false;
        g.status = PhoneStatus::default();
        Ok(())
    }
    fn forget(&self, id: &str) -> Result<(), PhoneError> {
        let mut g = self.inner.lock().unwrap();
        let before = g.phones.len();
        g.phones.retain(|p| p.id != id);
        if g.phones.len() == before {
            return Err(PhoneError::NotFound(id.into()));
        }
        g.status = PhoneStatus::default();
        Ok(())
    }
    fn status(&self) -> PhoneStatus {
        self.inner.lock().unwrap().status.clone()
    }
    fn runtime_owner(&self) -> RuntimeOwner {
        RuntimeOwner::Available
    }
    fn set_accessory_calls(&self, id: &str, enabled: bool) -> Result<(), PhoneError> {
        let mut g = self.inner.lock().unwrap();
        if !g.phones.iter().any(|p| p.id == id) {
            return Err(PhoneError::NotFound(id.into()));
        }
        g.accessory_calls = enabled;
        Ok(())
    }
    fn accept_incoming(&self) -> Result<(), PhoneError> {
        let mut g = self.inner.lock().unwrap();
        if g.status.call != CallState::Incoming {
            return Err(PhoneError::Failed("no incoming call".into()));
        }
        g.status.call = CallState::Active;
        g.status.audio_routed_to_local = true;
        Ok(())
    }
    fn hang_up(&self) -> Result<(), PhoneError> {
        self.inner.lock().unwrap().status.call = CallState::Idle;
        Ok(())
    }
}
