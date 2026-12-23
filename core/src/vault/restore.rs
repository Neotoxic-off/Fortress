//! Repair from Backup: every listed file that is missing or damaged in the vault gets the backup's
//! copy back. The backup is only read, and a file in the vault is only replaced once its new copy
//! is written, decrypts and holds the listed content.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};

use super::backup::{BackupTarget, copy_checked, sidecar_opens};
use super::check::{
    BlobProblem, ListedFile, announce, blob_problem, ensure_blobs_present, file_nodes,
    for_each_file,
};
use super::{BLOBS_DIR, META_EXTENSION, Vault, VaultError};
use crate::crypto::{BlobReader, MasterKey};
use crate::index::{Index, NodeId};
use crate::journal;
use crate::task::Task;

const NO_VAULT: &str = "There is no Fortress vault in that folder.";
const NOT_ITS_BACKUP: &str = "That folder holds another Fortress vault, or a backup made before this vault was re-keyed: its files do not open here.";
const MAY_BE_SOUND: &str = "It was left as it is: it may be sound, and it was imported by an older Fortress that kept no hash to check a copy against. Try again, or check the drive.";
const NOT_HELD: &str = "The backup does not hold it.";
const DAMAGED_TOO: &str = "Its copy in the backup is damaged too.";

impl Vault {
    /// Checks the folder the user picked: this vault's backup, or the folder that holds it.
    pub fn repair_source(&self, picked: &Path) -> Result<BackupTarget, VaultError> {
        self.require_index_file()?;
        let root: PathBuf =
            Self::held_backup(picked).ok_or_else(|| VaultError::Rejected(NO_VAULT.to_owned()))?;
        self.refuse_overlap(&root)?;
        if !self.holds_same_vault(&root)? {
            return Err(VaultError::Rejected(NOT_ITS_BACKUP.to_owned()));
        }
        BackupTarget::lock(root)
    }

    /// Counts what `source` repaired; what it could not is listed as a failure of `task`.
    pub fn repair_from(&self, source: &BackupTarget, task: &Task) -> Result<()> {
        self.require_index_file()?;
        let (key, index): (MasterKey, Index) = self.snapshot()?;
        let files: Vec<ListedFile<'_>> = file_nodes(&index);
        announce(task, &files)?;
        let outcomes: Vec<Option<(BlobProblem, Result<()>)>> =
            for_each_file(task, &files, |file| {
                let problem: BlobProblem =
                    blob_problem(&key, &self.blob_path(&file.node.id), file)?;
                let restored: Result<()> = self.restore_blob(&key, source, file, &problem);
                Some((problem, restored))
            })?;
        for (file, outcome) in files.iter().zip(outcomes) {
            match outcome {
                None => {}
                Some((_, Ok(()))) => task.update(|progress| progress.repaired += 1)?,
                Some((problem, Err(reason))) => {
                    ensure_blobs_present(&self.root)?;
                    ensure_blobs_present(source.root())?;
                    task.fail(&file.node.name, &format!("{problem} {reason}"))?;
                }
            }
        }
        Ok(())
    }

    fn restore_blob(
        &self,
        key: &MasterKey,
        source: &BackupTarget,
        file: &ListedFile<'_>,
        problem: &BlobProblem,
    ) -> Result<()> {
        // Without a hash, a copy that decrypts could still be another file's.
        if file.hash.is_none() && matches!(problem, BlobProblem::Unreadable(_)) {
            bail!(MAY_BE_SOUND);
        }
        let id: &NodeId = &file.node.id;
        let held: PathBuf = source.root().join(BLOBS_DIR).join(id.as_str());
        copy_checked(&held, &self.blob_path(id), |copy| {
            BlobReader::open(copy, key, file.size)?.verify_content(file.hash)
        })
        .map_err(|error| match BlobProblem::from(error) {
            BlobProblem::Missing => anyhow!(NOT_HELD),
            BlobProblem::Damaged | BlobProblem::OtherContent => anyhow!(DAMAGED_TOO),
            BlobProblem::Unreadable(error) => {
                anyhow!("Copying it from the backup failed: {error}")
            }
        })?;
        restore_sidecar(key, &held, &self.meta_path(id));
        // Deleted for good meanwhile: its copy must not come back.
        if self.snapshot()?.1.is_purged(id) {
            self.wipe_item_files(id);
        }
        Ok(())
    }
}

/// The file is back without it: a sidecar only names a blob the index has lost.
fn restore_sidecar(key: &MasterKey, held_blob: &Path, sidecar: &Path) {
    let held: PathBuf = held_blob.with_extension(META_EXTENSION);
    let opens = |path: &Path| sidecar_opens(key, path).is_ok_and(|opens| opens);
    if opens(sidecar) || !opens(&held) {
        return;
    }
    if let Err(error) = copy_checked(&held, sidecar, |_| Ok(())) {
        journal::error(&format!("could not restore a sidecar: {error:#}"));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::config::VAULT_FOLDER_NAME;
    use crate::importer::ImportProgress;
    use crate::index::Node;
    use crate::task::tests::wait;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import, new_vault};
    use crate::vault::tests::read_back;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// A vault holding `a.txt` and `b.txt`, and the folder it was backed up to.
    struct Saved {
        scratch: ScratchDir,
        vault: Arc<Vault>,
        drive: PathBuf,
        first: Node,
        second: Node,
    }

    impl Saved {
        fn new() -> Fallible<Self> {
            let scratch: ScratchDir = ScratchDir::new()?;
            let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
            let first: Node = import(&vault, &scratch, "a.txt", b"first")?;
            let second: Node = import(&vault, &scratch, "b.txt", b"other")?;
            let drive: PathBuf = scratch.0.join("Backup drive");
            fs::create_dir_all(&drive)?;
            let target: BackupTarget = vault.backup_target(&drive)?;
            let job: Arc<Vault> = Arc::clone(&vault);
            let task: Task = Task::new("backup");
            task.start(move |task| job.back_up(&target, task))?;
            wait(&task)?;
            Ok(Self {
                scratch,
                vault,
                drive,
                first,
                second,
            })
        }

        fn repaired(&self) -> Fallible<ImportProgress> {
            let source: BackupTarget = self.vault.repair_source(&self.drive)?;
            let job: Arc<Vault> = Arc::clone(&self.vault);
            let task: Task = Task::new("repair");
            task.start(move |task| job.repair_from(&source, task))?;
            wait(&task)
        }

        fn held(&self, node: &Node) -> PathBuf {
            self.drive
                .join(VAULT_FOLDER_NAME)
                .join(BLOBS_DIR)
                .join(node.id.as_str())
        }
    }

    fn flip_last_byte(path: &Path) -> TestResult {
        let mut bytes: Vec<u8> = fs::read(path)?;
        *bytes.last_mut().ok_or("empty file")? ^= 1;
        fs::write(path, bytes)?;
        Ok(())
    }

    fn refusal(result: Result<BackupTarget, VaultError>) -> Option<String> {
        match result {
            Err(VaultError::Rejected(reason)) => Some(reason),
            _ => None,
        }
    }

    #[test]
    fn repair_restores_a_damaged_and_a_missing_file_with_its_sidecar() -> TestResult {
        let saved: Saved = Saved::new()?;
        let vault: &Arc<Vault> = &saved.vault;
        flip_last_byte(&vault.blob_path(&saved.first.id))?;
        fs::remove_file(vault.blob_path(&saved.second.id))?;
        fs::remove_file(vault.meta_path(&saved.second.id))?;
        let progress: ImportProgress = saved.repaired()?;
        assert_eq!((progress.repaired, progress.failures.len()), (2, 0));
        assert_eq!(read_back(vault, &saved.first)?, b"first");
        assert_eq!(read_back(vault, &saved.second)?, b"other");
        assert!(vault.meta_path(&saved.second.id).exists());
        Ok(())
    }

    #[test]
    fn repair_restores_two_blobs_swapped_on_disk() -> TestResult {
        let saved: Saved = Saved::new()?;
        let one: PathBuf = saved.vault.blob_path(&saved.first.id);
        let two: PathBuf = saved.vault.blob_path(&saved.second.id);
        let (first, second): (Vec<u8>, Vec<u8>) = (fs::read(&one)?, fs::read(&two)?);
        fs::write(&one, second)?;
        fs::write(&two, first)?;
        let progress: ImportProgress = saved.repaired()?;
        assert_eq!(progress.repaired, 2);
        assert_eq!(read_back(&saved.vault, &saved.first)?, b"first");
        Ok(())
    }

    #[test]
    fn repair_of_a_healthy_vault_repairs_nothing() -> TestResult {
        let progress: ImportProgress = Saved::new()?.repaired()?;
        assert_eq!(
            (
                progress.done_files,
                progress.repaired,
                progress.failures.len()
            ),
            (2, 0, 0)
        );
        Ok(())
    }

    #[test]
    fn repair_keeps_a_damaged_file_whose_backup_copy_is_damaged_or_missing() -> TestResult {
        let saved: Saved = Saved::new()?;
        let blob: PathBuf = saved.vault.blob_path(&saved.first.id);
        flip_last_byte(&blob)?;
        flip_last_byte(&saved.vault.blob_path(&saved.second.id))?;
        let damaged: Vec<u8> = fs::read(&blob)?;
        flip_last_byte(&saved.held(&saved.first))?;
        fs::remove_file(saved.held(&saved.second))?;
        let progress: ImportProgress = saved.repaired()?;
        let mut found: Vec<(&str, bool, bool)> = progress
            .failures
            .iter()
            .map(|failure| {
                (
                    failure.path.as_str(),
                    failure.reason.ends_with(DAMAGED_TOO),
                    failure.reason.ends_with(NOT_HELD),
                )
            })
            .collect();
        found.sort_unstable();
        assert_eq!(found, [("a.txt", true, false), ("b.txt", false, true)]);
        assert_eq!(fs::read(&blob)?, damaged);
        assert!(!blob.with_extension("tmp").exists());
        Ok(())
    }

    #[test]
    fn repair_stops_when_the_backup_or_the_vault_goes_away() -> TestResult {
        let saved: Saved = Saved::new()?;
        fs::remove_file(saved.vault.blob_path(&saved.first.id))?;
        let held: PathBuf = saved.drive.join(VAULT_FOLDER_NAME).join(BLOBS_DIR);
        let away: PathBuf = saved.scratch.0.join("Unplugged");
        fs::rename(&held, &away)?;
        let without_backup: ImportProgress = saved.repaired()?;
        fs::rename(&away, &held)?;
        fs::rename(saved.vault.root().join(BLOBS_DIR), &away)?;
        let without_vault: ImportProgress = saved.repaired()?;
        for progress in [without_backup, without_vault] {
            let reasons: Vec<&str> = progress
                .failures
                .iter()
                .map(|failure| failure.reason.as_str())
                .collect();
            assert_eq!(reasons.len(), 1);
            assert!(reasons[0].contains("can no longer be found"));
        }
        Ok(())
    }

    #[test]
    fn repair_of_an_unreadable_file_needs_a_hash_to_check_its_copy() -> TestResult {
        let saved: Saved = Saved::new()?;
        let source: BackupTarget = saved.vault.repair_source(&saved.drive)?;
        let key: MasterKey = saved.vault.key()?;
        let unreadable: BlobProblem = BlobProblem::Unreadable("a bad sector".to_owned());
        let hash = blake3::hash(b"first").to_hex();
        let restore = |hash: Option<&str>| {
            let file: ListedFile<'_> = ListedFile {
                node: &saved.first,
                size: 5,
                hash,
            };
            saved.vault.restore_blob(&key, &source, &file, &unreadable)
        };
        let refused: Option<String> = restore(None).err().map(|error| error.to_string());
        restore(Some(hash.as_str()))?;
        assert_eq!(refused.as_deref(), Some(MAY_BE_SOUND));
        Ok(())
    }

    #[test]
    fn repair_from_a_folder_without_this_vaults_backup_is_refused() -> TestResult {
        let saved: Saved = Saved::new()?;
        let empty: PathBuf = saved.scratch.0.join("Empty");
        fs::create_dir_all(&empty)?;
        let other: PathBuf = saved.scratch.0.join("Other");
        Vault::new(other.clone(), FAST_KDF).create(PASSWORD)?;
        let from_empty: Option<String> = refusal(saved.vault.repair_source(&empty));
        let from_other: Option<String> = refusal(saved.vault.repair_source(&other));
        let from_itself: Option<String> = refusal(saved.vault.repair_source(saved.vault.root()));
        assert_eq!(from_empty.as_deref(), Some(NO_VAULT));
        assert_eq!(fs::read_dir(&empty)?.count(), 0);
        assert_eq!(from_other.as_deref(), Some(NOT_ITS_BACKUP));
        assert!(from_itself.is_some());
        Ok(())
    }
}
