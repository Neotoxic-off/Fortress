//! Upgrading a vault of format 1 to format 2: its index becomes this device's first log.
//!
//! `vault.json` is the commit point. Before it is rewritten the folder is a vault of format 1,
//! which never reads `log/`; after, it is a vault of format 2, which never reads `index.bin`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use super::log_session::write_genesis_log;
use super::rollback::Tracked;
use super::{
    INDEX_FILE, LogSession, Session, Vault, VaultError, backup_of, copy_synced, remove_leftover,
};
use crate::crypto::MasterKey;
use crate::index::Index;
use crate::oplog::{Devices, log_folder};

/// The index of format 1, kept after the upgrade so an older Fortress could still be pointed
/// at it by hand.
pub(super) const FORMAT_1_INDEX: &str = "index.bin.v1";
const ALREADY_UPGRADED: &str = "This vault is already upgraded.";
const CHANGED_ON_DISK: &str = "vault.json in the vault folder is no longer of this format: lock the vault and unlock it again.";
const REKEY_UNFINISHED: &str = "Finish the re-key before upgrading the vault.";
const EXPORTS_UNFINISHED: &str =
    "Lock the vault and unlock it again to finish cleaning up an export, then upgrade.";

impl Vault {
    /// True when the open vault keeps its index in logs (format 2).
    pub fn is_upgraded(&self) -> Result<bool, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.log.is_some())
    }

    /// Converts the unlocked vault to format 2; it stays unlocked, now kept in this device's log.
    /// A failure, or a crash, before `vault.json` is rewritten leaves the vault of format 1.
    pub fn upgrade(&self) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        self.require_upgradable(session)?;
        let devices: Devices = self.devices()?;
        let mut log: LogSession = self.write_log(&session.key, &session.index)?;
        self.keep_format_1_index()?;
        // Before the commit: a creator whose key was lost could add or remove no device.
        log.save_device(devices)?;
        if let Err(error) = self.write_upgraded_header(log.origin(), &session.key) {
            log.forget_device();
            return Err(error);
        }
        // The record may follow a longer log, from an upgrade that was undone by hand.
        self.record_generation(&session.key, Tracked::CreatorLog, log.head_seq());
        self.remove_format_1_index();
        session.log = Some(log);
        Ok(())
    }

    fn require_upgradable(&self, session: &Session) -> Result<(), VaultError> {
        if session.log.is_some() {
            return Err(VaultError::Rejected(ALREADY_UPGRADED.to_owned()));
        }
        if self.rekey_pending()? {
            return Err(VaultError::Rejected(REKEY_UNFINISHED.to_owned()));
        }
        if !session.pending_exports.as_ref().is_some_and(Vec::is_empty) {
            return Err(VaultError::Rejected(EXPORTS_UNFINISHED.to_owned()));
        }
        Ok(())
    }

    /// Writes the log that recreates `index` (see `write_genesis_log`): the header is only
    /// rewritten once that log gives `index` back.
    fn write_log(&self, key: &MasterKey, index: &Index) -> Result<LogSession, VaultError> {
        // vault.json may have been replaced since unlock: a log/ of format 2 is then not ours.
        if !self.header_is_format_1()? {
            return Err(VaultError::Rejected(CHANGED_ON_DISK.to_owned()));
        }
        // Nothing reads log/ in format 1: whatever it holds is left by an interrupted upgrade.
        remove_folder(&log_folder(&self.root))?;
        write_genesis_log(&self.root, key, index, self.device_name.clone())
    }

    fn keep_format_1_index(&self) -> io::Result<()> {
        copy_synced(&self.root.join(INDEX_FILE), &self.root.join(FORMAT_1_INDEX))
    }

    /// Once the header is of format 2 the index files are never read again: they go, so no
    /// tool mistakes them for the current index. `index.bin.v1` stays.
    fn remove_format_1_index(&self) {
        let index: PathBuf = self.root.join(INDEX_FILE);
        for path in [index.with_extension("tmp"), backup_of(&index), index] {
            remove_leftover(&path);
        }
    }
}

pub(super) fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export_list::PendingExport;
    use crate::index::Node;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::log_session::UPGRADE_BATCH_OPS;
    use crate::vault::tests::{names, read_back};
    use crate::vault::{HEADER_FILE, LOG_FORMAT_VERSION};

    fn at(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF).with_devices(scratch.0.join("devices"))
    }

    /// An unlocked vault of format 1 with a folder, a file in it, a trashed folder and a
    /// file deleted for good. Returns the file left in the vault.
    fn filled_vault(scratch: &ScratchDir) -> Result<(Vault, Node), Box<dyn std::error::Error>> {
        let vault: Vault = at(scratch);
        vault.create(PASSWORD)?;
        let folder: Node = vault.create_folder(None, "Photos")?;
        let file: Node = import(&vault, scratch, "notes.txt", b"kept through the upgrade")?;
        vault.move_nodes(std::slice::from_ref(&file.id), Some(&folder.id))?;
        let trashed: Node = vault.create_folder(None, "Old")?;
        vault.trash(std::slice::from_ref(&trashed.id))?;
        let gone: Node = import(&vault, scratch, "gone.txt", b"bye")?;
        vault.trash(std::slice::from_ref(&gone.id))?;
        vault.purge(std::slice::from_ref(&gone.id))?;
        Ok((vault, file))
    }

    fn header_version(scratch: &ScratchDir) -> Result<u64, Box<dyn std::error::Error>> {
        let header: serde_json::Value =
            serde_json::from_slice(&fs::read(scratch.0.join("vault").join(HEADER_FILE))?)?;
        Ok(header["version"].as_u64().ok_or("no version")?)
    }

    fn log_count(scratch: &ScratchDir) -> Result<usize, Box<dyn std::error::Error>> {
        Ok(fs::read_dir(log_folder(&scratch.0.join("vault")))?.count())
    }

    /// Device keys recorded for any vault; none before the devices folder is first written.
    fn device_count(scratch: &ScratchDir) -> usize {
        fs::read_dir(scratch.0.join("devices")).map_or(0, Iterator::count)
    }

    #[test]
    fn upgrade_keeps_every_item_and_the_vault_opens_in_format_2() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, file): (Vault, Node) = filled_vault(&scratch)?;
        let (_, before): (MasterKey, Index) = vault.snapshot()?;
        vault.upgrade()?;
        let (_, kept_open): (MasterKey, Index) = vault.snapshot()?;
        vault.create_folder(None, "After")?;
        vault.lock()?;
        let reopened: Vault = at(&scratch);
        reopened.unlock(PASSWORD)?;
        let after: Vec<Node> = reopened.nodes()?;
        let root: PathBuf = scratch.0.join("vault");
        assert_eq!(kept_open, before);
        assert!(reopened.is_upgraded()?);
        assert_eq!(after.len(), before.nodes().count() + 1);
        assert!(before.nodes().all(|node| after.contains(node)));
        assert_eq!(reopened.stale_header_copy()?, None);
        assert_eq!(read_back(&reopened, &file)?, b"kept through the upgrade");
        assert_eq!(header_version(&scratch)?, u64::from(LOG_FORMAT_VERSION));
        assert!(!root.join(INDEX_FILE).exists());
        assert!(!backup_of(&root.join(INDEX_FILE)).exists());
        assert!(root.join(FORMAT_1_INDEX).is_file());
        assert_eq!(device_count(&scratch), 1);
        Ok(())
    }

    #[test]
    fn a_crash_after_the_log_leaves_a_vault_of_format_1_that_upgrades_again() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        let before: Vec<Node> = vault.nodes()?;
        let (key, index): (MasterKey, Index) = vault.snapshot()?;
        vault.write_log(&key, &index)?;
        vault.keep_format_1_index()?;
        vault.lock()?;
        let keys_left: usize = device_count(&scratch);
        vault.unlock(PASSWORD)?;
        let reopened_nodes: Vec<Node> = vault.nodes()?;
        let was_upgraded: bool = vault.is_upgraded()?;
        vault.upgrade()?;
        assert!(!was_upgraded);
        assert_eq!(keys_left, 0);
        assert_eq!(device_count(&scratch), 1);
        assert_eq!(reopened_nodes, before);
        assert_eq!(vault.nodes()?, before);
        assert_eq!(log_count(&scratch)?, 1);
        Ok(())
    }

    #[test]
    fn a_crash_after_the_header_leaves_a_vault_of_format_2_that_ignores_index_bin() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        let before: Vec<Node> = vault.nodes()?;
        let (key, index): (MasterKey, Index) = vault.snapshot()?;
        let mut log: LogSession = vault.write_log(&key, &index)?;
        vault.keep_format_1_index()?;
        log.save_device(vault.devices()?)?;
        vault.write_upgraded_header(log.origin(), &key)?;
        vault.lock()?;
        fs::write(
            scratch.0.join("vault").join(INDEX_FILE),
            b"never read again",
        )?;
        vault.unlock(PASSWORD)?;
        assert!(vault.is_upgraded()?);
        assert!(vault.is_creator()?);
        assert_eq!(vault.nodes()?, before);
        Ok(())
    }

    #[test]
    fn an_upgrade_that_cannot_save_the_key_of_this_device_changes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        fs::write(scratch.0.join("devices"), b"a file, not a folder")?;
        let refused: Result<(), VaultError> = vault.upgrade();
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert!(refused.is_err());
        assert!(!vault.is_upgraded()?);
        Ok(())
    }

    #[test]
    fn a_vault_of_format_1_with_a_stray_log_folder_unlocks_and_upgrades() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        let before: Vec<Node> = vault.nodes()?;
        vault.lock()?;
        let folder: PathBuf = log_folder(vault.root());
        fs::create_dir(&folder)?;
        fs::write(
            folder.join(format!("{}.log", "a".repeat(64))),
            b"half a log",
        )?;
        fs::write(folder.join("notes.txt"), b"not a log")?;
        vault.unlock(PASSWORD)?;
        let unlocked_nodes: Vec<Node> = vault.nodes()?;
        vault.upgrade()?;
        relock(&vault)?;
        assert_eq!(unlocked_nodes, before);
        assert_eq!(vault.nodes()?, before);
        assert_eq!(log_count(&scratch)?, 1);
        Ok(())
    }

    fn relock(vault: &Vault) -> TestResult {
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        Ok(())
    }

    fn is_rejected_as(result: &Result<(), VaultError>, reason: &str) -> bool {
        matches!(result, Err(VaultError::Rejected(message)) if message == reason)
    }

    #[test]
    fn upgrade_during_a_rekey_is_refused_and_changes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        vault.begin_rekey(PASSWORD)?;
        let refused: Result<(), VaultError> = vault.upgrade();
        assert!(is_rejected_as(&refused, REKEY_UNFINISHED));
        assert_eq!(header_version(&scratch)?, 1);
        assert!(!log_folder(vault.root()).exists());
        Ok(())
    }

    #[test]
    fn upgrade_with_an_unfinished_export_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        vault.begin_exports(&[PendingExport::start(&scratch.0, "notes.txt")?])?;
        let refused: Result<(), VaultError> = vault.upgrade();
        assert!(is_rejected_as(&refused, EXPORTS_UNFINISHED));
        assert_eq!(header_version(&scratch)?, 1);
        Ok(())
    }

    #[test]
    fn upgrade_of_a_vault_of_format_2_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = at(&scratch);
        vault.create_log_vault(PASSWORD)?;
        vault.unlock(PASSWORD)?;
        let refused: Result<(), VaultError> = vault.upgrade();
        assert!(is_rejected_as(&refused, ALREADY_UPGRADED));
        Ok(())
    }

    #[test]
    fn upgrade_twice_is_refused_the_second_time() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        vault.upgrade()?;
        let refused: Result<(), VaultError> = vault.upgrade();
        assert!(is_rejected_as(&refused, ALREADY_UPGRADED));
        Ok(())
    }

    #[test]
    fn upgrade_while_locked_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(vault.upgrade(), Err(VaultError::Locked)));
        Ok(())
    }

    #[test]
    fn upgrade_when_vault_json_on_disk_is_no_longer_of_format_1_is_refused_and_keeps_log()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        let other: Vault =
            Vault::new(scratch.0.join("other"), FAST_KDF).with_devices(scratch.0.join("devices"));
        other.create_log_vault(PASSWORD)?;
        fs::copy(
            other.root().join(HEADER_FILE),
            vault.root().join(HEADER_FILE),
        )?;
        let kept: PathBuf = log_folder(vault.root()).join("kept.txt");
        fs::create_dir(log_folder(vault.root()))?;
        fs::write(&kept, b"not ours to remove")?;
        let refused: Result<(), VaultError> = vault.upgrade();
        assert!(is_rejected_as(&refused, CHANGED_ON_DISK));
        assert!(kept.is_file());
        Ok(())
    }

    #[test]
    fn write_log_refuses_a_log_that_does_not_give_the_index_back() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        let id: crate::index::NodeId = crate::index::NodeId::generate()?;
        let mut live: Index = Index::default();
        live.create_folder(id.clone(), None, "Both live and purged", 1)?;
        // No index save makes this, and no log can state it: an item purged yet listed.
        let odd: Index = Index::from_parts(
            live.nodes().cloned().collect(),
            std::collections::BTreeSet::from([id]),
        );
        let (key, _): (MasterKey, Index) = vault.snapshot()?;
        let refused: Result<LogSession, VaultError> = vault.write_log(&key, &odd);
        assert!(matches!(refused, Err(VaultError::Internal(_))));
        assert_eq!(header_version(&scratch)?, 1);
        assert!(!vault.is_upgraded()?);
        assert_eq!(device_count(&scratch), 0);
        Ok(())
    }

    #[test]
    fn upgrade_whose_header_write_fails_leaves_format_1_and_the_session_usable() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = filled_vault(&scratch)?;
        // The header's own temp file is a folder, so writing vault.json fails.
        fs::create_dir(vault.root().join(HEADER_FILE).with_extension("tmp"))?;
        let failed: Result<(), VaultError> = vault.upgrade();
        let upgraded: bool = vault.is_upgraded()?;
        vault.create_folder(None, "After the failed upgrade")?;
        relock(&vault)?;
        assert!(failed.is_err());
        assert!(!upgraded);
        assert_eq!(header_version(&scratch)?, 1);
        assert!(vault.root().join(INDEX_FILE).is_file());
        assert_eq!(device_count(&scratch), 0);
        assert!(names(&vault)?.contains(&"After the failed upgrade".to_owned()));
        Ok(())
    }

    #[test]
    fn a_damaged_frame_in_the_middle_of_the_upgrade_log_keeps_the_items_before_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = at(&scratch);
        vault.create(PASSWORD)?;
        let paths: Vec<Vec<String>> = (0..600).map(|number| vec![format!("{number}")]).collect();
        vault.ensure_folder_paths(None, &paths)?;
        vault.upgrade()?;
        vault.lock()?;
        let log: PathBuf = fs::read_dir(log_folder(vault.root()))?
            .next()
            .ok_or("no log")??
            .path();
        let mut bytes: Vec<u8> = fs::read(&log)?;
        let middle: usize = bytes.len() / 2;
        bytes[middle] ^= 1;
        fs::write(&log, bytes)?;
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.nodes()?.len(), UPGRADE_BATCH_OPS);
        Ok(())
    }

    #[test]
    fn upgrade_without_a_devices_folder_fails_and_leaves_format_1() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        vault.create(PASSWORD)?;
        assert!(matches!(vault.upgrade(), Err(VaultError::Internal(_))));
        assert!(!vault.is_upgraded()?);
        assert_eq!(header_version(&scratch)?, 1);
        Ok(())
    }
}
