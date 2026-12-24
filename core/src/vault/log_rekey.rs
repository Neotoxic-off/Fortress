//! The end of a re-key in format 2. Each device signs its own log, so none can seal the others'
//! again under the new key: the vault goes on in one new log, under a new vault id, that this
//! device creates from the index all the old logs give. That log waits in `rekeyed/log/` until the
//! header names it: a run that stops before leaves the old logs in use, and one that stops after
//! is completed at the next unlock.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::{Context, Result, bail};
use zeroize::Zeroizing;

use super::devices::own_name;
use super::log_session::{LogSession, device_of, log_key, write_genesis_log};
use super::migrate::{FORMAT_1_INDEX, remove_folder};
use super::rekey::INCOMPLETE;
use super::rollback::Tracked;
use super::{Session, Vault, VaultError};
use crate::crypto::MasterKey;
use crate::journal;
use crate::oplog::{DeviceId, Devices, LogError, Origin, log_folder, log_path, read_log_file};

/// Holds the new `log` folder until the header names its creator.
pub(super) const REKEYED_FOLDER: &str = "rekeyed";

pub(super) fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Puts the logs of `rekeyed` in place of those of `root`, which the old key opens.
fn replace_logs(rekeyed: &Path, root: &Path) -> io::Result<()> {
    remove_folder(&log_folder(root))?;
    fs::rename(log_folder(rekeyed), log_folder(root))?;
    if let Err(error) = remove_folder(rekeyed) {
        journal::error(&format!("could not remove {}: {error}", rekeyed.display()));
    }
    Ok(())
}

/// Refuses while a log cannot be read now, or only by a newer Fortress: the new log would leave
/// out what it holds. What is damaged in a log is lost with or without the re-key.
fn require_readable_logs(log: &LogSession, key: &MasterKey) -> Result<()> {
    for item in fs::read_dir(log.folder())? {
        let path: PathBuf = item?.path();
        let Some(device): Option<DeviceId> = device_of(&path) else {
            continue;
        };
        match read_log_file(&log.origin().vault, &device, key, &path) {
            Ok(_) | Err(LogError::NotALog) => {}
            Err(error) => bail!(
                "{} could not be read: {error}. {INCOMPLETE}",
                path.display()
            ),
        }
    }
    Ok(())
}

impl Vault {
    /// Ends the re-key to `key`, once every file opens with it. The header write is the commit
    /// point: it drops the old key and names the new log at once.
    pub(super) fn finish_log_rekey(&self, key: &MasterKey) -> Result<Zeroizing<String>> {
        let devices: Devices = self.devices()?;
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        let old: &mut LogSession = session.log.as_mut().context("the vault keeps no log")?;
        let rekeyed: PathBuf = self.root.join(REKEYED_FOLDER);
        if old.folder() == log_folder(&rekeyed) {
            // The last re-key could not move the logs in use out of the folder emptied below.
            replace_logs(&rekeyed, &self.root).context(INCOMPLETE)?;
            old.moved_to(&self.root);
        }
        require_readable_logs(old, &log_key(key))?;
        remove_folder(&rekeyed)?;
        let name: Option<String> = own_name(old, key)?.or_else(|| self.device_name.clone());
        let mut log: LogSession =
            write_genesis_log(&rekeyed, &key.current(), &session.index, name)?;
        // Before the commit: a creator whose key was lost could remove no device.
        log.save_device(devices)?;
        // The old key opens it, so it must not outlive that key.
        remove_if_present(&self.root.join(FORMAT_1_INDEX)).context(INCOMPLETE)?;
        let recovery_key: Zeroizing<String> =
            match self.finish_rekey_header(key, Some(log.origin())) {
                Ok(recovery_key) => recovery_key,
                Err(error) => {
                    log.forget_device();
                    return Err(error.into());
                }
            };
        // The record may follow a longer log, from a copy of this vault whose re-key ended before.
        self.record_generation(&key.current(), Tracked::CreatorLog, log.head_seq());
        match replace_logs(&rekeyed, &self.root) {
            Ok(()) => log.moved_to(&self.root),
            Err(error) => journal::error(&format!(
                "the logs of before the re-key stay until the next unlock: {error}"
            )),
        }
        session.key = key.current();
        session.log = Some(log);
        Ok(recovery_key)
    }

    /// Completes a re-key that stopped after its header write, or drops the log of one that
    /// stopped before: the header names the new log's creator only once committed. A failure to
    /// complete it stops the unlock, as the logs in place would then show an empty vault.
    pub(super) fn settle_rekeyed_logs(&self, origin: &Origin) -> io::Result<()> {
        let rekeyed: PathBuf = self.root.join(REKEYED_FOLDER);
        if !rekeyed.try_exists()? {
            return Ok(());
        }
        let committed: bool = log_path(&rekeyed, &origin.genesis).try_exists()?
            && !log_path(&self.root, &origin.genesis).try_exists()?;
        if committed {
            return replace_logs(&rekeyed, &self.root);
        }
        if let Err(error) = remove_folder(&rekeyed) {
            journal::error(&format!("could not remove {}: {error}", rekeyed.display()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Node;
    use crate::task::Task;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::RollbackRecords;
    use crate::vault::tests::read_back;
    use crate::vault::{HEADER_FILE, rekey::REKEY_EXTENSION};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn window(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF).with_devices(scratch.0.join("devices"))
    }

    /// An unlocked vault upgraded to format 2 that holds one file, and a file deleted for good.
    fn upgraded(scratch: &ScratchDir) -> Fallible<(Vault, Node)> {
        let vault: Vault = window(scratch);
        vault.create(PASSWORD)?;
        let node: Node = import(&vault, scratch, "notes.txt", b"kept")?;
        let gone: Node = import(&vault, scratch, "gone.txt", b"gone")?;
        vault.upgrade()?;
        vault.trash(std::slice::from_ref(&gone.id))?;
        vault.purge(std::slice::from_ref(&gone.id))?;
        Ok((vault, node))
    }

    fn origin(vault: &Vault) -> Fallible<Origin> {
        let guard: MutexGuard<'_, Option<Session>> = vault.session()?;
        let session: &Session = guard.as_ref().ok_or("locked")?;
        Ok(session.log.as_ref().ok_or("no log")?.origin().clone())
    }

    fn log_names(vault: &Vault) -> Fallible<Vec<String>> {
        Ok(fs::read_dir(log_folder(vault.root()))?
            .map(|item| item.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<Vec<String>>>()?)
    }

    #[test]
    fn rekey_goes_on_in_one_new_log_the_old_key_does_not_open() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        let before: Origin = origin(&vault)?;
        let (_, index) = vault.snapshot()?;
        let old_header: Vec<u8> = fs::read(vault.root().join(HEADER_FILE))?;
        vault.begin_rekey(PASSWORD)?;
        vault.rekey(&Task::new("rekey"))?;
        let after: Origin = origin(&vault)?;
        let logs: Vec<String> = log_names(&vault)?;
        let later: Node = import(&vault, &scratch, "later.txt", b"later")?;
        vault.lock()?;
        let reopened: Vault = window(&scratch);
        reopened.unlock(PASSWORD)?;
        let (_, kept) = reopened.snapshot()?;
        assert_ne!(before.vault, after.vault);
        assert_ne!(before.genesis, after.genesis);
        assert_eq!(logs, [format!("{}.log", after.genesis.as_str())]);
        assert_eq!(origin(&reopened)?, after);
        assert_eq!(log_names(&reopened)?, logs);
        assert!(index.nodes().all(|listed| kept.get(&listed.id).is_ok()));
        assert_eq!(kept.nodes().count(), index.nodes().count() + 1);
        assert_eq!(read_back(&reopened, &node)?, b"kept");
        assert_eq!(read_back(&reopened, &later)?, b"later");
        assert!(!vault.root().join(FORMAT_1_INDEX).exists());
        assert!(!vault.root().join(REKEYED_FOLDER).exists());
        reopened.lock()?;
        fs::write(vault.root().join(HEADER_FILE), old_header)?;
        let old: Vault = window(&scratch);
        // The old header opens the old key, which opens nothing any more.
        old.unlock(PASSWORD)?;
        assert_eq!(old.nodes()?, []);
        Ok(())
    }

    #[test]
    fn edits_during_an_unfinished_rekey_are_kept_by_the_next_unlock_and_the_next_run() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        let before: Origin = origin(&vault)?;
        vault.begin_rekey(PASSWORD)?;
        let during: Node = import(&vault, &scratch, "during.txt", b"during")?;
        vault.lock()?;
        let resumed: Vault = window(&scratch);
        resumed.unlock(PASSWORD)?;
        let still: Origin = origin(&resumed)?;
        let listed: usize = resumed.nodes()?.len();
        resumed.begin_rekey(PASSWORD)?;
        resumed.rekey(&Task::new("rekey"))?;
        assert_eq!(still, before);
        assert_eq!(listed, 2);
        assert_eq!(read_back(&resumed, &node)?, b"kept");
        assert_eq!(read_back(&resumed, &during)?, b"during");
        assert!(!resumed.rekey_pending()?);
        Ok(())
    }

    #[test]
    fn a_crash_before_the_header_keeps_the_old_logs_and_drops_the_new_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        let before: Origin = origin(&vault)?;
        vault.begin_rekey(PASSWORD)?;
        let (key, index) = vault.snapshot()?;
        let rekeyed: PathBuf = vault.root().join(REKEYED_FOLDER);
        write_genesis_log(&rekeyed, &key.current(), &index, None)?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!(origin(&vault)?, before);
        assert_eq!(read_back(&vault, &node)?, b"kept");
        assert!(!rekeyed.exists());
        Ok(())
    }

    /// The state a crash leaves right after the header write, with the old logs in place or
    /// already removed.
    fn unlock_after_a_crash_past_the_header(old_logs_removed: bool) -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        let old_log: PathBuf = log_folder(vault.root()).join(&log_names(&vault)?[0]);
        let old_bytes: Vec<u8> = fs::read(&old_log)?;
        vault.begin_rekey(PASSWORD)?;
        vault.rekey(&Task::new("rekey"))?;
        let after: Origin = origin(&vault)?;
        vault.lock()?;
        let rekeyed: PathBuf = vault.root().join(REKEYED_FOLDER);
        fs::create_dir(&rekeyed)?;
        fs::rename(log_folder(vault.root()), log_folder(&rekeyed))?;
        if !old_logs_removed {
            fs::create_dir(log_folder(vault.root()))?;
            fs::write(&old_log, old_bytes)?;
        }
        vault.unlock(PASSWORD)?;
        assert_eq!(origin(&vault)?, after);
        assert_eq!(
            log_names(&vault)?,
            [format!("{}.log", after.genesis.as_str())]
        );
        assert_eq!(read_back(&vault, &node)?, b"kept");
        assert!(!rekeyed.exists());
        Ok(())
    }

    #[test]
    fn a_crash_after_the_header_is_completed_at_the_next_unlock() -> TestResult {
        unlock_after_a_crash_past_the_header(false)
    }

    #[test]
    fn a_crash_after_the_old_logs_went_is_completed_at_the_next_unlock() -> TestResult {
        unlock_after_a_crash_past_the_header(true)
    }

    /// Another program holds the old log, so it can be read but not removed.
    #[cfg(windows)]
    #[test]
    fn logs_a_rekey_could_not_move_stay_in_use_and_a_second_rekey_loses_nothing() -> TestResult {
        use crate::testing::{SHARE_READ, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        let old_log: PathBuf = log_folder(vault.root()).join(&log_names(&vault)?[0]);
        let rekeyed: PathBuf = vault.root().join(REKEYED_FOLDER);
        let held: fs::File = hold_open(&old_log, SHARE_READ)?;
        vault.begin_rekey(PASSWORD)?;
        vault.rekey(&Task::new("rekey"))?;
        let moved_late: bool = log_folder(&rekeyed).is_dir();
        let edited: Node = import(&vault, &scratch, "edited.txt", b"after the first")?;
        vault.begin_rekey(PASSWORD)?;
        let refused: bool = vault.rekey(&Task::new("rekey")).is_err();
        let still_there: bool = log_folder(&rekeyed).is_dir();
        drop(held);
        vault.rekey(&Task::new("rekey"))?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert!(moved_late && refused && still_there);
        assert_eq!(read_back(&vault, &node)?, b"kept");
        assert_eq!(read_back(&vault, &edited)?, b"after the first");
        assert!(!rekeyed.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn logs_a_rekey_could_not_move_are_moved_at_the_next_unlock_with_later_edits() -> TestResult {
        use crate::testing::{SHARE_READ, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _): (Vault, Node) = upgraded(&scratch)?;
        vault.lock()?;
        let records: RollbackRecords = RollbackRecords::new(scratch.0.join("records"));
        let vault: Vault = window(&scratch).with_rollback_records(records);
        vault.unlock(PASSWORD)?;
        let old_log: PathBuf = log_folder(vault.root()).join(&log_names(&vault)?[0]);
        let held: fs::File = hold_open(&old_log, SHARE_READ)?;
        vault.begin_rekey(PASSWORD)?;
        vault.rekey(&Task::new("rekey"))?;
        let edited: Node = import(&vault, &scratch, "edited.txt", b"after")?;
        vault.lock()?;
        let blocked: Result<(), VaultError> = vault.unlock(PASSWORD);
        drop(held);
        vault.unlock(PASSWORD)?;
        // Blocked by the log, and not taken for an older copy.
        assert!(matches!(blocked, Err(VaultError::Internal(_))));
        assert_eq!(read_back(&vault, &edited)?, b"after");
        assert!(!vault.root().join(REKEYED_FOLDER).exists());
        Ok(())
    }

    #[test]
    fn a_log_no_one_can_read_now_keeps_the_old_key() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node): (Vault, Node) = upgraded(&scratch)?;
        // A folder in place of a log: opening it fails, as a file another program holds would.
        let unreadable: PathBuf = log_folder(vault.root()).join(format!("{}.log", "a".repeat(64)));
        fs::create_dir(&unreadable)?;
        vault.begin_rekey(PASSWORD)?;
        let refused: bool = vault.rekey(&Task::new("rekey")).is_err();
        let pending: bool = vault.rekey_pending()?;
        fs::remove_dir(&unreadable)?;
        vault.rekey(&Task::new("rekey"))?;
        assert!(refused && pending);
        assert!(!vault.rekey_pending()?);
        assert_eq!(read_back(&vault, &node)?, b"kept");
        assert!(
            !vault
                .blob_path(&node.id)
                .with_extension(REKEY_EXTENSION)
                .exists()
        );
        Ok(())
    }
}
