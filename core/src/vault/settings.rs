//! The vault's protection settings (`settings.bin`), encrypted with the vault key so that only
//! someone who can unlock the vault can relax them.

use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::pending_exports::set_aside;
use super::rollback::Tracked;
use super::{Vault, VaultError, write_atomic};
use crate::config::Protection;
use crate::crypto::MasterKey;
use crate::journal;
use crate::trusted_file::TrustedFile;

pub(super) const SETTINGS_FILE: &str = "settings.bin";
const KIND: &str = "fortress-settings";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Stored {
    kind: String,
    version: u32,
    protection: Protection,
    /// Raised by every save, so a copy put back from earlier shows as older. Absent before
    /// generations existed, and dropped when an older Fortress saves the settings: 0.
    #[serde(default)]
    generation: u64,
}

fn encode(key: &MasterKey, protection: Protection, generation: u64) -> Result<Vec<u8>> {
    let stored: Stored = Stored {
        kind: KIND.to_owned(),
        version: VERSION,
        protection,
        generation,
    };
    TrustedFile::Settings.seal(key, &serde_json::to_vec(&stored)?)
}

fn decode(key: &MasterKey, bytes: &[u8]) -> Result<Stored> {
    let stored: Stored = serde_json::from_slice(&TrustedFile::Settings.open(key, bytes)?)?;
    if stored.kind != KIND || stored.version != VERSION {
        bail!("not Fortress settings of version {VERSION}");
    }
    Ok(stored)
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
            Ok(stored) => Ok(Some(stored.protection)),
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
        self.write_protection(&self.key()?, protection)
    }

    fn write_protection(&self, key: &MasterKey, protection: Protection) -> Result<(), VaultError> {
        let current: u64 = self.settings_generation(key).unwrap_or(0);
        let generation: u64 = self.next_generation(key, Tracked::Settings, current);
        let bytes: Vec<u8> = encode(key, protection, generation)?;
        write_atomic(&self.root.join(SETTINGS_FILE), &bytes)?;
        self.record_generation(key, Tracked::Settings, generation);
        Ok(())
    }

    /// Writes the settings again with what they hold, or the defaults a vault without them
    /// gets, so that they count as newer than any copy seen before.
    pub(super) fn raise_settings(&self, key: &MasterKey) -> Result<(), VaultError> {
        let kept: Option<Protection> = fs::read(self.root.join(SETTINGS_FILE))
            .ok()
            .and_then(|bytes| decode(key, &bytes).ok())
            .map(|stored| stored.protection);
        let protection: Protection =
            kept.unwrap_or_else(|| crate::config::Preferences::default().protection());
        self.write_protection(key, protection)
    }

    /// The generation of `settings.bin`: 0 when there is none, as an older copy of a vault may
    /// lack it; `None` when it does not open, which `protection` then reports.
    pub(super) fn settings_generation(&self, key: &MasterKey) -> Option<u64> {
        match fs::read(self.root.join(SETTINGS_FILE)) {
            Ok(bytes) => decode(key, &bytes).ok().map(|stored| stored.generation),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(0),
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AutoLockMinutes;
    use crate::crypto::encrypt_bytes;
    use crate::index::Node;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, import, new_vault};
    use crate::vault::tests::relock;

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

    /// What someone who can write into the vault folder may have the user import, then copy over
    /// the settings.
    const fn imported_settings() -> &'static [u8] {
        br#"{"kind":"fortress-settings","version":1,"generation":99,"protection":{"contentProtection":false,"autoLockMinutes":30,"checkUpdates":false}}"#
    }

    #[test]
    fn an_imported_document_copied_over_the_settings_changes_no_protection() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.json", imported_settings())?;
        let blob: PathBuf = vault.root.join("blobs").join(node.id.as_str());
        fs::copy(blob, vault.root.join(SETTINGS_FILE))?;
        relock(&vault)?;
        assert_eq!(vault.protection()?, None);
        Ok(())
    }

    #[test]
    fn decode_refuses_another_kind_of_file_under_the_vault_key() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let exports: &[u8] = br#"{"kind":"fortress-exports","version":1,"protection":{"contentProtection":false,"autoLockMinutes":30,"checkUpdates":false}}"#;
        assert!(decode(&key, &TrustedFile::Settings.seal(&key, exports)?).is_err());
        assert!(decode(&key, &encrypt_bytes(&key, imported_settings())?).is_err());
        assert_eq!(
            decode(&key, &encode(&key, weak()?, 1)?)?.protection,
            weak()?
        );
        Ok(())
    }
}
