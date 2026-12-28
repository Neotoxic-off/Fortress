//! The Windows protections of fortress-win, as the app and its server use them: a hardened
//! process, sealed device keys, the vault key kept in RAM, the user's input and leaving, and
//! Windows Hello.

use std::ffi::OsStr;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::anyhow;
use zeroize::Zeroizing;

use crate::server::{self, AppState, Hello};
use crate::window::LockSignal;
use fortress_core::journal;
use fortress_core::oplog::SecretProtector;
use fortress_core::vault::KeyMemory;
use fortress_win::session::SessionEvent;
use fortress_win::{dpapi, hello, input, memory, process};

/// Mixed into each sealed device key: DPAPI opens it only for this purpose.
const DEVICE_KEY_PURPOSE: &[u8] = b"Fortress device key";

/// Refuses other programs of this user the memory of this process, and keeps Windows Error
/// Reporting from dumping it. Fortress runs on without either, saying so in the log.
pub fn harden_process(program: &Path) {
    if let Err(error) = process::deny_memory_access() {
        journal::error(&format!("could not protect this process's memory: {error}"));
    }
    let Some(name) = program.file_name().and_then(OsStr::to_str) else {
        return;
    };
    if let Err(error) = process::exclude_from_error_reports(name) {
        journal::error(&format!("could not keep crash reports off: {error}"));
    }
}

/// Seals device keys with DPAPI, for this Windows account only.
pub struct Dpapi;

impl SecretProtector for Dpapi {
    fn protect(&self, secret: &[u8]) -> io::Result<Vec<u8>> {
        dpapi::protect(secret, DEVICE_KEY_PURPOSE)
    }

    fn unprotect(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
        dpapi::unprotect(sealed, DEVICE_KEY_PURPOSE)
    }
}

/// Keeps the unlocked vault's key in RAM with `VirtualLock`.
pub struct RamKeyMemory;

impl KeyMemory for RamKeyMemory {
    fn keep(&self, region: &Range<usize>) {
        if let Err(error) = memory::keep_in_ram(region) {
            journal::error(&format!("the vault key may be paged out: {error}"));
        }
    }

    fn release(&self, region: &Range<usize>) {
        if let Err(error) = memory::release(region) {
            journal::error(&format!(
                "could not release the vault key's memory: {error}"
            ));
        }
    }
}

/// The time since the user's last input anywhere in the Windows session.
#[must_use]
pub fn input_idle() -> Option<Duration> {
    input::idle_time()
        .inspect_err(|error| journal::error(&format!("could not read the input time: {error}")))
        .ok()
}

/// Windows Hello over the app's window, once the window is open.
pub struct WindowsHello {
    pub window: Arc<OnceLock<isize>>,
}

impl Hello for WindowsHello {
    fn available(&self) -> bool {
        hello::available()
            .inspect_err(|error| journal::error(&format!("Windows Hello unknown: {error}")))
            .unwrap_or(false)
    }

    fn verify(&self, message: &str) -> anyhow::Result<bool> {
        let window: isize = *self
            .window
            .get()
            .ok_or_else(|| anyhow!("the window is not open yet"))?;
        Ok(hello::verify(window, message)?)
    }
}

/// Locks the vault each time the user leaves the PC, before Windows goes on, and tells the page.
pub fn lock_when_the_user_leaves(state: AppState, signal: Arc<LockSignal>) {
    let watched: io::Result<()> = fortress_win::session::watch(move |event| {
        if server::lock_on_leave(&state, leaving(event)) {
            signal.send();
        }
    });
    if let Err(error) = watched {
        journal::error(&format!("the vault will not lock with Windows: {error}"));
    }
}

fn leaving(event: SessionEvent) -> &'static str {
    match event {
        SessionEvent::Locked => "Windows locked",
        SessionEvent::SwitchedAway => "another user took the device",
        SessionEvent::LoggingOff => "the user is logging off",
        SessionEvent::Suspending => "the device is going to sleep",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_opens_what_it_sealed_for_device_keys_only() -> io::Result<()> {
        let sealed: Vec<u8> = Dpapi.protect(b"device key")?;
        assert_eq!(Dpapi.unprotect(&sealed)?.as_slice(), b"device key");
        assert!(dpapi::unprotect(&sealed, b"another purpose").is_err());
        Ok(())
    }

    #[test]
    fn windows_hello_before_the_window_opens_is_an_error() {
        let hello: WindowsHello = WindowsHello {
            window: Arc::default(),
        };
        assert!(hello.verify("Confirm it is you").is_err());
    }

    #[test]
    fn leaving_names_each_way_the_user_leaves() {
        assert_eq!(
            [
                SessionEvent::Locked,
                SessionEvent::SwitchedAway,
                SessionEvent::LoggingOff,
                SessionEvent::Suspending
            ]
            .map(leaving),
            [
                "Windows locked",
                "another user took the device",
                "the user is logging off",
                "the device is going to sleep"
            ]
        );
    }
}
