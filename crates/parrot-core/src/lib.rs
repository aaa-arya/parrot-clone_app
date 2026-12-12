//! Platform-independent core of the Parrot App clone.
//! Everything here builds and is tested on any OS; the Windows Bluetooth/phone adapter and the
//! Tauri shell live in `src-tauri` and only call into this crate.

pub mod api;
pub mod callback;
pub mod controller;
pub mod phone;
pub mod pkce;
pub mod update;

pub use controller::{AppError, BridgeState, Controller, Snapshot, CLIENT_ID};
pub use phone::{MockBackend, Phone, PhoneBackend, PhoneError, PhoneStatus, RuntimeOwner};
