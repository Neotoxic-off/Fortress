//! The vault side of the list of exports in progress (`crate::export_list`): saved with every
//! change, and cleaned at unlock.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use super::{Session, Vault, VaultError, write_atomic};
use crate::crypto::MasterKey;
use crate::export_list::{self, PendingExport};
use crate::journal;
use crate::repair;

/// Encrypted list of exports in progress, so a crash's plaintext leftovers are found again.
pub(super) const EXPORTS_FILE: &str = "exports.bin";
const EXPORTS_PAUSED: &str = "Fortress could not read its list of unfinished exports, so exporting is paused. Lock the vault and unlock it again to retry.";

/// Moves a damaged file to `<name>.bad`; false, logged, when that fails.
pub(super) fn set_aside(path: &Path) -> bool {
    let mut aside: OsString = OsString::from(path.as_os_str());
    aside.push(".bad");
    match fs::rename(path, PathBuf::from(aside)) {
        Ok(()) => true,
        Err(error) => {
            journal::error(&format!("could not set {} aside: {error}", path.display()));
            false
        }
    }
}

/// Cleans an interrupted export's files; true when that failed and the entry must stay listed.
fn still_pending(entry: &PendingExport) -> bool {
    match repair::clean_export(&entry.part, &entry.placeholder) {
        Ok(()) => false,
        Err(error) => {
            // The log is not encrypted: it names neither the export folder nor the file.
            journal::error(&format!(
                "could not clean an interrupted export: {}",
                journal::reason(&error.into())
            ));
            true
        }
    }
}

impl Vault {
    fn write_pending_exports(
        &self,
        key: &MasterKey,
        pending: &[PendingExport],
    ) -> Result<(), VaultError> {
        let bytes: Vec<u8> = export_list::encode(key, pending)?;
        Ok(write_atomic(&self.root.join(EXPORTS_FILE), &bytes)?)
    }

    /// The saved list; `None` when it cannot be read, so exports pause rather than lose it.
    /// A damaged list is set aside as `exports.bin.bad` and a fresh one starts.
    fn load_pending_exports(&self, key: &MasterKey) -> Option<Vec<PendingExport>> {
        let path: PathBuf = self.root.join(EXPORTS_FILE);
        let bytes: Vec<u8> = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(Vec::new()),
            Err(error) => {
                journal::error(&format!("could not read {}: {error}", path.display()));
                return None;
            }
        };
        match export_list::decode(key, &bytes) {
            Ok(pending) => Some(pending),
            Err(error) => {
                journal::error(&format!("{} is damaged: {error:#}", path.display()));
                set_aside(&path).then(Vec::new)
            }
        }
    }

    /// Unlock-time cleanup of exports a crash interrupted; an entry that cannot be cleaned
    /// stays listed for the next unlock, and a failure never blocks unlocking.
    pub(super) fn clean_interrupted_exports(&self, key: &MasterKey) -> Option<Vec<PendingExport>> {
        let pending: Vec<PendingExport> = self.load_pending_exports(key)?;
        if pending.is_empty() {
            return Some(pending);
        }
        let left: Vec<PendingExport> = pending.into_iter().filter(still_pending).collect();
        if let Err(error) = self.write_pending_exports(key, &left) {
            journal::error(&format!("could not save the interrupted exports: {error}"));
        }
        Some(left)
    }

    /// Changes the list of exports in progress and saves it, or leaves it as it was.
    fn change_pending_exports(
        &self,
        change: impl FnOnce(&mut Vec<PendingExport>),
    ) -> Result<(), VaultError> {
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        let mut next: Vec<PendingExport> = session
            .pending_exports
            .clone()
            .ok_or_else(|| VaultError::Rejected(EXPORTS_PAUSED.to_owned()))?;
        change(&mut next);
        self.write_pending_exports(&session.key, &next)?;
        session.pending_exports = Some(next);
        Ok(())
    }

    /// Lists `entries` before any of their files is written, in one flushed write.
    pub fn begin_exports(&self, entries: &[PendingExport]) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| pending.extend_from_slice(entries))
    }

    /// Lists `to` in place of `from`, when the reserved name turned out to be another one.
    pub fn move_export(&self, from: &PendingExport, to: &PendingExport) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| {
            pending.retain(|listed| listed != from);
            pending.push(to.clone());
        })
    }

    /// Forgets `entries` once their files are written or cleaned up, in one flushed write.
    pub fn end_exports(&self, entries: &[PendingExport]) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| pending.retain(|listed| !entries.contains(listed)))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_exports(&self) -> Result<Vec<PendingExport>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.pending_exports.clone().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use std::fs::File;

    use super::*;
    use crate::crypto::encrypt_bytes;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, new_vault};
    use crate::vault::tests::relock;

    /// An export into `scratch/SecretDestination`, recorded as begun.
    fn begun_export(
        vault: &Vault,
        scratch: &ScratchDir,
    ) -> Result<PendingExport, Box<dyn std::error::Error>> {
        let folder: PathBuf = scratch.0.join("SecretDestination");
        fs::create_dir_all(&folder)?;
        let entry: PendingExport = PendingExport::start(&folder, "notes.txt")?;
        vault.begin_exports(std::slice::from_ref(&entry))?;
        Ok(entry)
    }

    #[test]
    fn begin_export_lists_the_files_encrypted_and_end_export_forgets_them() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        let saved: Vec<u8> = fs::read(vault.root().join(EXPORTS_FILE))?;
        assert_eq!(vault.pending_exports()?, std::slice::from_ref(&entry));
        assert!(
            !saved
                .windows(17)
                .any(|window| window == b"SecretDestination")
        );
        vault.end_exports(std::slice::from_ref(&entry))?;
        relock(&vault)?;
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn unlock_after_an_interrupted_export_wipes_the_part_and_the_empty_placeholder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        fs::write(&entry.placeholder, b"")?;
        relock(&vault)?;
        assert!(!entry.part.exists());
        assert!(!entry.placeholder.exists());
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn unlock_after_an_interrupted_export_keeps_a_placeholder_with_content() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        fs::write(&entry.placeholder, b"the user's own file")?;
        relock(&vault)?;
        assert!(!entry.part.exists());
        assert_eq!(fs::read(&entry.placeholder)?, b"the user's own file");
        Ok(())
    }

    #[test]
    fn unlock_after_a_finished_empty_export_keeps_the_exported_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        fs::write(&entry.placeholder, b"")?;
        relock(&vault)?;
        assert!(entry.placeholder.exists());
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_keeps_listing_an_interrupted_export_it_could_not_clean() -> TestResult {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        let held: File = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&entry.part)?;
        relock(&vault)?;
        drop(held);
        assert_eq!(fs::read(&entry.part)?, b"plaintext");
        assert_eq!(vault.pending_exports()?, [entry]);
        Ok(())
    }

    #[test]
    fn unlock_with_a_damaged_export_list_sets_it_aside_and_starts_fresh() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::write(vault.root().join(EXPORTS_FILE), b"damaged")?;
        vault.unlock(PASSWORD)?;
        assert_eq!(fs::read(vault.root().join("exports.bin.bad"))?, b"damaged");
        begun_export(&vault, &scratch)?;
        assert_eq!(vault.pending_exports()?.len(), 1);
        Ok(())
    }

    #[test]
    fn unlock_with_a_list_of_another_kind_sets_it_aside_and_touches_no_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = PendingExport::start(&scratch.0, "victim.txt")?;
        fs::write(&entry.part, b"not an export")?;
        let plain: Vec<u8> = serde_json::to_vec(&serde_json::json!({
            "kind": "photo", "version": 1, "entries": [entry.clone()]
        }))?;
        fs::write(
            vault.root().join(EXPORTS_FILE),
            encrypt_bytes(&vault.key()?, &plain)?,
        )?;
        relock(&vault)?;
        assert_eq!(fs::read(&entry.part)?, b"not an export");
        assert!(vault.root().join("exports.bin.bad").exists());
        Ok(())
    }

    #[test]
    fn unlock_with_an_export_list_it_cannot_read_unlocks_and_pauses_exports() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::create_dir(vault.root().join(EXPORTS_FILE))?;
        vault.unlock(PASSWORD)?;
        let folder: PathBuf = scratch.0.join("Out");
        let refused: Result<(), VaultError> =
            vault.begin_exports(&[PendingExport::start(&folder, "a.txt")?]);
        assert!(matches!(refused, Err(VaultError::Rejected(_))));
        assert!(vault.root().join(EXPORTS_FILE).is_dir());
        Ok(())
    }

    #[test]
    fn unlock_whose_list_cannot_be_saved_still_unlocks_and_cleans() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let entry: PendingExport = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        vault.lock()?;
        fs::create_dir(vault.root().join("exports.tmp"))?;
        vault.unlock(PASSWORD)?;
        assert!(!entry.part.exists());
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }
}
