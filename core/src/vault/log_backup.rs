//! What Back Up Vault and Repair from Backup do with the logs of a vault of format 2: the backup
//! gets every log as it stood when the backup listed the files, so it never names a file whose
//! blob it lacks.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::log_session::{LogSession, device_of, log_key, merged, read_logs};
use super::{INDEX_FILE, Session, Vault, VaultError, backup_of, create_replacing};
use crate::crypto::MasterKey;
use crate::index::Index;
use crate::oplog::{DeviceId, Log, Origin, create_log_folder, log_folder};
use crate::repair;

const UNREADABLE_LOG: &str = "The backup in that folder holds changes this Fortress cannot read: they are damaged, or a newer Fortress made them. Backing up there would erase them. Back up into another folder.";

/// A log of the vault, and how much of it a backup copies: logs only grow.
pub(super) struct ListedLog {
    path: PathBuf,
    name: OsString,
    length: u64,
}

/// The logs a folder holds, read as logs of the vault its origin describes.
type HeldLogs = (Origin, BTreeMap<DeviceId, Log>);

/// The files of `folder` named as device logs, in the order of their names.
pub(super) fn log_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let entries: fs::ReadDir = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let path: PathBuf = entry?.path();
        if device_of(&path).is_some() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Every log of the open vault as it stands now; this device's own up to its last whole batch.
pub(super) fn listed_logs(session: &LogSession) -> io::Result<Vec<ListedLog>> {
    let (own, end): (&Path, u64) = session.own_log();
    let mut logs: Vec<ListedLog> = Vec::new();
    for path in log_files(session.folder())? {
        let length: u64 = if path == own {
            end
        } else {
            fs::metadata(&path)?.len()
        };
        let name: OsString = path.file_name().unwrap_or_default().to_owned();
        logs.push(ListedLog { path, name, length });
    }
    Ok(logs)
}

/// Copies `logs` into the backup at `root`, each through a temporary name flushed to disk.
pub(super) fn copy_logs(logs: &[ListedLog], root: &Path) -> io::Result<()> {
    create_log_folder(root)?;
    let folder: PathBuf = log_folder(root);
    for log in logs {
        let target: PathBuf = folder.join(&log.name);
        let temp: PathBuf = target.with_extension("tmp");
        let mut source: io::Take<File> = File::open(&log.path)?.take(log.length);
        let mut copy: File = create_replacing(&temp)?;
        if io::copy(&mut source, &mut copy)? != log.length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{} got shorter during the backup", log.path.display()),
            ));
        }
        copy.sync_all()?;
        drop(copy);
        fs::rename(&temp, &target)?;
    }
    Ok(())
}

/// Once the header of the backup at `root` names `logs`, any other log, and the index of format 1
/// a backup made before the upgrade had, go.
pub(super) fn remove_other_indexes(logs: &[ListedLog], root: &Path) -> io::Result<()> {
    let kept: BTreeSet<&OsString> = logs.iter().map(|log| &log.name).collect();
    let folder: PathBuf = log_folder(root);
    for path in log_files(&folder)? {
        if path
            .file_name()
            .is_some_and(|name| !kept.contains(&name.to_owned()))
        {
            fs::remove_file(&path)?;
        }
    }
    repair::remove_temp_files(&folder, |_| false)?;
    let index: PathBuf = root.join(INDEX_FILE);
    for path in [backup_of(&index), index] {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// BLAKE3 of the name and content of every log in `root`.
pub(super) fn logs_mark(root: &Path) -> io::Result<String> {
    let mut hasher: blake3::Hasher = blake3::Hasher::new();
    for path in log_files(&log_folder(root))? {
        let mut content: blake3::Hasher = blake3::Hasher::new();
        content.update_reader(File::open(&path)?)?;
        hasher.update(path.file_name().unwrap_or_default().as_encoded_bytes());
        hasher.update(content.finalize().as_bytes());
    }
    Ok(hasher.finalize().to_hex().to_string())
}

impl Vault {
    /// The logs in `root` read as logs of this vault, with what the header says of them; `None`
    /// when this vault keeps no log or `root` holds none.
    fn logs_held(&self, root: &Path) -> Result<Option<HeldLogs>, VaultError> {
        let (key, origin): (MasterKey, Option<Origin>) = {
            let guard: std::sync::MutexGuard<'_, Option<Session>> = self.session()?;
            let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
            let origin: Option<Origin> = session.log.as_ref().map(|log| log.origin().clone());
            (log_key(&session.key), origin)
        };
        let Some(origin): Option<Origin> = origin else {
            return Ok(None);
        };
        if log_files(&log_folder(root))?.is_empty() {
            return Ok(None);
        }
        let logs: BTreeMap<DeviceId, Log> = read_logs(root, &origin.vault, &key)?;
        Ok(Some((origin, logs)))
    }

    /// True when a log in `root` is a log of this vault, false when none of them is; `None` when
    /// there is none to tell.
    pub(super) fn logs_open(&self, root: &Path) -> Result<Option<bool>, VaultError> {
        Ok(self
            .logs_held(root)?
            .map(|(_, logs)| logs.values().any(|log| !log.frames.is_empty())))
    }

    /// The index the logs in `root` give, `None` when it holds none. Refused when one of them is
    /// damaged or cannot be read, as nothing then tells what it holds.
    pub(super) fn merged_logs(&self, root: &Path) -> Result<Option<Index>, VaultError> {
        let Some((origin, logs)): Option<HeldLogs> = self.logs_held(root)? else {
            return Ok(None);
        };
        let whole: usize = logs.values().filter(|log| log.damaged.is_none()).count();
        if whole != log_files(&log_folder(root))?.len() {
            return Err(VaultError::Rejected(UNREADABLE_LOG.to_owned()));
        }
        merged(&origin, &logs).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::VAULT_FOLDER_NAME;
    use crate::importer::ImportProgress;
    use crate::index::Node;
    use crate::task::Task;
    use crate::task::tests::wait;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::BackupTarget;
    use crate::vault::backup::{OTHER_VAULT, UNFINISHED};
    use crate::vault::tests::read_back;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// The vault in the folder `name` of `scratch`, as the device whose keys are in `devices`.
    fn window(scratch: &ScratchDir, name: &str, devices: &str) -> Vault {
        Vault::new(scratch.0.join(name), FAST_KDF).with_devices(scratch.0.join(devices))
    }

    /// An unlocked vault of format 2 holding one file, and an empty drive.
    fn fixture(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, Node, PathBuf)> {
        let vault: Vault = window(scratch, "vault", "devices");
        vault.create_log_vault(PASSWORD)?;
        vault.unlock(PASSWORD)?;
        let node: Node = import(&vault, scratch, "notes.txt", b"backed up")?;
        let drive: PathBuf = scratch.0.join("drive");
        fs::create_dir(&drive)?;
        Ok((Arc::new(vault), node, drive))
    }

    fn backed_up(vault: &Arc<Vault>, picked: &Path) -> Fallible<ImportProgress> {
        let target: BackupTarget = vault.backup_target(picked)?;
        let task: Task = Task::new("backup");
        let job: Arc<Vault> = Arc::clone(vault);
        task.start(move |task| job.back_up(&target, task))?;
        wait(&task)
    }

    /// The backup on the drive, opened on another PC.
    fn elsewhere(scratch: &ScratchDir) -> Fallible<Vault> {
        let name: String = format!("drive/{VAULT_FOLDER_NAME}");
        let copy: Vault = window(scratch, &name, "elsewhere");
        copy.unlock(PASSWORD)?;
        Ok(copy)
    }

    fn refusal(result: Result<BackupTarget, VaultError>) -> Option<String> {
        match result {
            Err(VaultError::Rejected(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn a_backup_opens_on_another_pc_with_the_same_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        let copy: Vault = elsewhere(&scratch)?;
        assert_eq!(progress.failures.len(), 0);
        assert_eq!(copy.nodes()?, vault.nodes()?);
        assert_eq!(read_back(&copy, &node)?, b"backed up");
        Ok(())
    }

    #[test]
    fn a_backup_again_follows_the_vault_and_drops_a_log_made_there() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        // Only reorganized there: nothing of it would be lost.
        let copy: Vault = elsewhere(&scratch)?;
        copy.rename(&node.id, "renamed there.txt")?;
        drop(copy);
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        let added: Node = import(&vault, &scratch, "new.txt", b"new")?;
        assert_eq!(backed_up(&vault, &drive)?.failures.len(), 0);
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        assert_eq!(log_files(&log_folder(&root))?.len(), 1);
        assert_eq!(
            logs_mark(&root)?,
            fs::read_to_string(root.join("backup.mark"))?
        );
        let copy: Vault = elsewhere(&scratch)?;
        assert_eq!(copy.nodes()?, vault.nodes()?);
        assert_eq!(read_back(&copy, &added)?, b"new");
        assert!(!copy.blob_path(&node.id).exists());
        Ok(())
    }

    #[test]
    fn a_backup_that_got_files_of_its_own_is_refused_and_left_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy: Vault = elsewhere(&scratch)?;
        let theirs: Node = import(&copy, &scratch, "theirs.txt", b"only there")?;
        copy.lock()?;
        let reason: String = refusal(vault.backup_target(&drive)).ok_or("not refused")?;
        assert!(reason.starts_with("The backup in that folder was opened as a vault"));
        copy.unlock(PASSWORD)?;
        assert_eq!(read_back(&copy, &theirs)?, b"only there");
        Ok(())
    }

    /// A run that stopped after the header: the mark is still the one written before it.
    #[test]
    fn a_file_added_to_a_backup_that_stopped_halfway_is_not_erased() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        for mark in [Some(UNFINISHED), None] {
            let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
            backed_up(&vault, &drive)?;
            let path: PathBuf = drive.join(VAULT_FOLDER_NAME).join("backup.mark");
            match mark {
                Some(mark) => fs::write(&path, mark)?,
                None => fs::remove_file(&path)?,
            }
            let copy: Vault = elsewhere(&scratch)?;
            import(&copy, &scratch, "theirs.txt", b"only there")?;
            drop(copy);
            let reason: String = refusal(vault.backup_target(&drive)).ok_or("not refused")?;
            assert!(reason.starts_with("The backup in that folder was opened as a vault"));
            drop(vault);
            fs::remove_dir_all(&drive)?;
            fs::remove_dir_all(scratch.0.join("vault"))?;
        }
        Ok(())
    }

    /// The removal of a deleted file's copy fails, after the header of format 2 was written over
    /// a backup of format 1 whose index and mark are still there.
    #[cfg(windows)]
    #[test]
    fn a_file_added_to_a_backup_that_stopped_while_changing_format_is_not_erased() -> TestResult {
        use crate::testing::{SHARE_READ, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(window(&scratch, "vault", "devices"));
        vault.create(PASSWORD)?;
        let node: Node = import(&vault, &scratch, "old.txt", b"old")?;
        let drive: PathBuf = scratch.0.join("drive");
        fs::create_dir(&drive)?;
        backed_up(&vault, &drive)?;
        vault.upgrade()?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        let held: File = hold_open(&root.join("blobs").join(node.id.as_str()), SHARE_READ)?;
        let failures: usize = backed_up(&vault, &drive)?.failures.len();
        drop(held);
        let copy: Vault = elsewhere(&scratch)?;
        import(&copy, &scratch, "theirs.txt", b"only there")?;
        drop(copy);
        assert_eq!(failures, 1);
        assert!(root.join(INDEX_FILE).exists());
        assert!(refusal(vault.backup_target(&drive)).is_some());
        Ok(())
    }

    /// A crafted backup whose `folder` is a junction to the user's documents.
    #[cfg(windows)]
    #[test]
    fn a_backup_holding_a_junction_is_refused_and_what_it_points_to_is_left_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        let documents: PathBuf = scratch.0.join("Documents");
        fs::create_dir(&documents)?;
        fs::write(documents.join("draft.tmp"), b"unsaved work")?;
        for folder in ["log", "blobs", "thumbs"] {
            let link: PathBuf = drive.join(VAULT_FOLDER_NAME).join(folder);
            let aside: PathBuf = scratch.0.join(folder);
            fs::rename(&link, &aside)?;
            crate::testing::junction(&link, &documents)?;
            let reason: String = refusal(vault.backup_target(&drive)).ok_or("not refused")?;
            fs::remove_dir(&link)?;
            fs::rename(&aside, &link)?;
            assert!(reason.contains("is a link to another folder"));
        }
        assert_eq!(fs::read(documents.join("draft.tmp"))?, b"unsaved work");
        assert!(vault.backup_target(&drive).is_ok());
        Ok(())
    }

    #[test]
    fn a_backup_with_a_log_that_cannot_be_read_whole_is_refused_and_left_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy: Vault = elsewhere(&scratch)?;
        copy.create_folder(None, "There")?;
        drop(copy);
        let folder: PathBuf = log_folder(&drive.join(VAULT_FOLDER_NAME));
        let theirs: PathBuf = log_files(&folder)?
            .into_iter()
            .find(|path| {
                !log_folder(vault.root())
                    .join(path.file_name().unwrap_or_default())
                    .exists()
            })
            .ok_or("no log made there")?;
        let mut bytes: Vec<u8> = fs::read(&theirs)?;
        *bytes.last_mut().ok_or("empty log")? ^= 1;
        fs::write(&theirs, &bytes)?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(UNREADABLE_LOG)
        );
        assert_eq!(fs::read(&theirs)?, bytes);
        Ok(())
    }

    #[test]
    fn a_backup_of_before_the_upgrade_becomes_one_of_format_2() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(window(&scratch, "vault", "devices"));
        vault.create(PASSWORD)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"both formats")?;
        let drive: PathBuf = scratch.0.join("drive");
        fs::create_dir(&drive)?;
        backed_up(&vault, &drive)?;
        vault.upgrade()?;
        assert_eq!(backed_up(&vault, &drive)?.failures.len(), 0);
        let copy: Vault = elsewhere(&scratch)?;
        assert!(copy.is_upgraded()?);
        assert_eq!(read_back(&copy, &node)?, b"both formats");
        assert!(!copy.root().join(INDEX_FILE).exists());
        assert!(!backup_of(&copy.root().join(INDEX_FILE)).exists());
        Ok(())
    }

    #[test]
    fn a_change_made_after_the_backup_listed_the_logs_stays_out_of_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        let logs: Vec<ListedLog> = {
            let guard = vault.session()?;
            let session: &Session = guard.as_ref().ok_or("locked")?;
            listed_logs(session.log.as_ref().ok_or("no log")?)?
        };
        vault.create_folder(None, "Later")?;
        copy_logs(&logs, &drive)?;
        let copied: Index = vault.merged_logs(&drive)?.ok_or("no log copied")?;
        let names: Vec<&str> = copied.nodes().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["notes.txt"]);
        Ok(())
    }

    #[test]
    fn another_vault_or_a_backup_of_before_a_rekey_is_refused_as_target_and_source() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, _, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        let other: Vault = window(&scratch, "other", "devices");
        other.create_log_vault(PASSWORD)?;
        other.unlock(PASSWORD)?;
        let of_another: Option<String> = refusal(other.backup_target(&drive));
        vault.begin_rekey(PASSWORD)?;
        vault.rekey(&Task::new("rekey"))?;
        let of_before: Option<String> = refusal(vault.backup_target(&drive));
        assert_eq!(of_another.as_deref(), Some(OTHER_VAULT));
        assert_eq!(of_before.as_deref(), Some(OTHER_VAULT));
        assert!(refusal(vault.repair_source(&drive)).is_some());
        assert!(elsewhere(&scratch).is_ok());
        Ok(())
    }

    #[test]
    fn a_missing_blob_comes_back_from_the_backup() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        backed_up(&vault, &drive)?;
        fs::remove_file(vault.blob_path(&node.id))?;
        let source: BackupTarget = vault.repair_source(&drive)?;
        let task: Task = Task::new("repair");
        let job: Arc<Vault> = Arc::clone(&vault);
        task.start(move |task| job.repair_from(&source, task))?;
        let progress: ImportProgress = wait(&task)?;
        assert_eq!((progress.repaired, progress.failures.len()), (1, 0));
        assert_eq!(read_back(&vault, &node)?, b"backed up");
        Ok(())
    }

    #[test]
    fn a_backup_made_during_a_rekey_opens() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = fixture(&scratch)?;
        vault.begin_rekey(PASSWORD)?;
        assert_eq!(backed_up(&vault, &drive)?.failures.len(), 0);
        assert_eq!(read_back(&elsewhere(&scratch)?, &node)?, b"backed up");
        Ok(())
    }
}
