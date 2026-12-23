//! The vault's protection settings (`settings.bin`), encrypted with the vault key so that only
//! someone who can unlock the vault can relax them.

use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::pending_exports::set_aside;
use super::{Vault, VaultError, write_atomic};
use crate::config::Protection;
use crate::crypto::{MasterKey, decrypt_bytes, encrypt_bytes};
use crate::journal;

pub(super) const SETTINGS_FILE: &str = "settings.bin";
const KIND: &str = "fortress-settings";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Stored {
    kind: String,
    version: u32,
    protection: Protection,
}

fn encode(key: &MasterKey, protection: Protection) -> Result<Vec<u8>> {
    let stored: Stored = Stored {
        kind: KIND.to_owned(),
        version: VERSION,
        protection,
    };
    encrypt_bytes(key, &serde_json::to_vec(&stored)?)
}

fn decode(key: &MasterKey, bytes: &[u8]) -> Result<Protection> {
    let stored: Stored = serde_json::from_slice(&decrypt_bytes(key, bytes)?)?;
    if stored.kind != KIND || stored.version != VERSION {
        bail!("not Fortress settings of version {VERSION}");
    }
    Ok(stored.protection)
}

impl Vault {
    /// The protection this unlocked vault keeps; `None` before it keeps any. A file that does not
    /// open with the vault key is set aside as `settings.bin.bad`, and counts as none.
    pub fn protection(&self) -> Result<Option<Protection>, VaultError> {
        let key: MasterKey = self.key()?;
        let path: PathBuf = self.root.join(SETTINGS_FILE);
        let bytes: Vec<u8> = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match decode(&key, &bytes) {
            Ok(protection) => Ok(Some(protection)),
            Err(error) => {
                journal::error(&format!("{} is damaged: {error:#}", path.display()));
                if !set_aside(&path) {
                    return Err(VaultError::Rejected(
                        "Fortress could not read the vault's settings.".to_owned(),
                    ));
                }
                Ok(None)
            }
        }
    }

    /// Keeps `protection` in this unlocked vault.
    pub fn save_protection(&self, protection: Protection) -> Result<(), VaultError> {
        let bytes: Vec<u8> = encode(&self.key()?, protection)?;
        Ok(write_atomic(&self.root.join(SETTINGS_FILE), &bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AutoLockMinutes;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, new_vault};

    fn weak() -> Result<Protection, String> {
        Ok(Protection {
            content_protection: false,
            auto_lock_minutes: AutoLockMinutes::try_from(30)?,
            check_updates: false,
        })
    }

    #[test]
    fn protection_saved_is_read_back_after_a_new_unlock_and_none_before() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let before: Option<Protection> = vault.protection()?;
        vault.save_protection(weak()?)?;
        vault.lock()?;
        let locked: Result<Option<Protection>, VaultError> = vault.protection();
        vault.unlock(PASSWORD)?;
        assert_eq!(before, None);
        assert!(matches!(locked, Err(VaultError::Locked)));
        assert_eq!(vault.protection()?, Some(weak()?));
        Ok(())
    }

    #[test]
    fn protection_kept_encrypted_does_not_show_in_the_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.save_protection(weak()?)?;
        let bytes: Vec<u8> = fs::read(vault.root.join(SETTINGS_FILE))?;
        assert!(bytes.starts_with(b"FTB1"));
        assert!(!bytes.windows(9).any(|part| part == b"protectio"));
        Ok(())
    }

    #[test]
    fn protection_that_does_not_open_is_set_aside_and_counts_as_none() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        fs::write(vault.root.join(SETTINGS_FILE), b"edited by hand")?;
        assert_eq!(vault.protection()?, None);
        assert_eq!(
            fs::read(vault.root.join("settings.bin.bad"))?,
            b"edited by hand"
        );
        Ok(())
    }

    #[test]
    fn decode_refuses_another_kind_of_file_under_the_vault_key() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let other: Vec<u8> = encrypt_bytes(
            &key,
            br#"{"kind":"fortress-exports","version":1,"protection":{"contentProtection":false,"autoLockMinutes":30,"checkUpdates":false}}"#,
        )?;
        assert!(decode(&key, &other).is_err());
        assert_eq!(decode(&key, &encode(&key, weak()?)?)?, weak()?);
        Ok(())
    }
}
