//! Back Up Vault: a mirror of the vault in another folder, which opens as the same vault with the
//! same password and recovery key. Each run copies what the backup lacks and checks that every
//! copied blob decrypts, removes what the vault no longer lists, then writes the index and the
//! header last, so a run that stops halfway leaves the previous backup openable.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::check::{announce, count_done, file_nodes};
use super::{
    BLOBS_DIR, HEADER_FILE, INDEX_FILE, META_EXTENSION, THUMBS_DIR, Vault, VaultError,
    acquire_writer_lock, backup_of, load_index, remove_leftover, save_index, write_atomic,
};
use crate::config::vault_root;
use crate::crypto::{BlobReader, MasterKey};
use crate::index::{Index, NodeId};
use crate::repair;
use crate::task::Task;

const INSIDE_VAULT: &str = "Choose a folder outside the Fortress vault.";
const AROUND_VAULT: &str = "Choose a folder that does not hold the Fortress vault.";
const OTHER_VAULT: &str =
    "That folder holds another Fortress vault, which a backup would erase. Choose another folder.";
const INCOMPLETE: &str =
    "Some files could not be copied, so the backup was left as it was. Try again.";
const COPY_FAILED: &str = "Its encrypted file could not be copied";

/// A checked backup folder, locked like an open vault until the backup ends, so Fortress
/// cannot open it meanwhile.
pub struct BackupTarget {
    root: PathBuf,
    _writer_lock: File,
}

/// `path` with links resolved; a missing last part is joined to its resolved parent.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    match (path.canonicalize(), path.parent(), path.file_name()) {
        (Err(error), Some(parent), Some(name)) if error.kind() == io::ErrorKind::NotFound => {
            Ok(parent.canonicalize()?.join(name))
        }
        (resolved, _, _) => resolved,
    }
}

fn unusable(error: &io::Error) -> VaultError {
    VaultError::Rejected(format!("The backup folder can't be used: {error}"))
}

/// Copies `source` to a temporary name, flushed to disk, then renames it once `check` passes.
fn copy_checked(
    source: &Path,
    target: &Path,
    check: impl FnOnce(File) -> Result<()>,
) -> Result<()> {
    let temp = target.with_extension("tmp");
    let copied = fs::copy(source, &temp)
        .and_then(|_| File::options().write(true).open(&temp)?.sync_all())
        .context(COPY_FAILED)
        .and_then(|()| check(File::open(&temp)?))
        .and_then(|()| Ok(fs::rename(&temp, target)?));
    if copied.is_err() {
        remove_leftover(&temp);
    }
    copied
}

/// A sidecar or thumbnail is copied once; a file without one has nothing to copy.
fn copy_if_missing(source: &Path, target: &Path) -> Result<()> {
    if target.exists() || !source.exists() {
        return Ok(());
    }
    copy_checked(source, target, |_| Ok(()))
}

fn same_length(source: &Path, target: &Path) -> bool {
    let length = |path: &Path| fs::metadata(path).map(|metadata| metadata.len()).ok();
    length(target).is_some_and(|copied| length(source) == Some(copied))
}

/// Mirror: what the vault no longer lists leaves the backup too, overwritten with zeros first.
fn remove_unlisted(root: &Path, index: &Index) -> io::Result<()> {
    let blobs = root.join(BLOBS_DIR);
    let thumbs = root.join(THUMBS_DIR);
    for (directory, extension) in [(&blobs, ""), (&blobs, META_EXTENSION), (&thumbs, "")] {
        for id in repair::ids_named(directory, extension)? {
            if index.get(&id).is_err() {
                repair::wipe_file(&directory.join(id.as_str()).with_extension(extension))?;
            }
        }
    }
    repair::remove_temp_files(&blobs)?;
    repair::remove_temp_files(&thumbs)?;
    Ok(())
}

impl Vault {
    /// Checks the folder the user picked: the backup goes into it when it already holds this
    /// vault's backup, else into a "Fortress Vault" folder inside it, which is created.
    pub fn backup_target(&self, picked: &Path) -> Result<BackupTarget, VaultError> {
        let root = [picked.to_path_buf(), vault_root(picked)]
            .into_iter()
            .find(|candidate| Self::exists_at(candidate))
            .unwrap_or_else(|| vault_root(picked));
        self.refuse_overlap(&root)?;
        if Self::exists_at(&root) {
            self.require_same_vault(&root)?;
        }
        for folder in [BLOBS_DIR, THUMBS_DIR] {
            fs::create_dir_all(root.join(folder)).map_err(|error| unusable(&error))?;
        }
        let writer_lock = acquire_writer_lock(&root)?;
        Ok(BackupTarget {
            root,
            _writer_lock: writer_lock,
        })
    }

    fn refuse_overlap(&self, target: &Path) -> Result<(), VaultError> {
        let vault = self.root.canonicalize()?;
        let target = canonical(target).map_err(|error| unusable(&error))?;
        if target.starts_with(&vault) {
            return Err(VaultError::Rejected(INSIDE_VAULT.to_owned()));
        }
        if vault.starts_with(&target) {
            return Err(VaultError::Rejected(AROUND_VAULT.to_owned()));
        }
        Ok(())
    }

    /// Mirroring removes whatever this vault does not list, so a folder holding a vault this key
    /// does not open is refused.
    fn require_same_vault(&self, root: &Path) -> Result<(), VaultError> {
        let key = self.key()?;
        let index = root.join(INDEX_FILE);
        for path in [backup_of(&index), index] {
            if load_index(&key, &path)?.is_some() {
                return Ok(());
            }
        }
        Err(VaultError::Rejected(OTHER_VAULT.to_owned()))
    }

    fn header_bytes(&self) -> Result<Vec<u8>, VaultError> {
        let _changing = self.header_change()?;
        Ok(fs::read(self.root.join(HEADER_FILE))?)
    }

    /// Mirrors the vault into `target`; a file that could not be copied is listed as a failure
    /// of `task`, and the backup then stays as it was before this run.
    pub fn back_up(&self, target: &BackupTarget, task: &Task) -> Result<()> {
        let (key, index) = self.snapshot()?;
        let header = self.header_bytes()?;
        let files = file_nodes(&index);
        announce(task, &files)?;
        let mut complete = true;
        for (node, size) in files {
            task.update(|progress| progress.current = Some(node.name.clone()))?;
            if let Err(error) = self.copy_item(&key, &target.root, (&node.id, size)) {
                task.fail(&node.name, &format!("{error:#}"))?;
                complete = false;
            }
            count_done(task, size)?;
        }
        if !complete {
            bail!(INCOMPLETE);
        }
        remove_unlisted(&target.root, &index)?;
        save_index(&target.root, &key, &index)?;
        let header_path = target.root.join(HEADER_FILE);
        write_atomic(&header_path, &header)?;
        write_atomic(&backup_of(&header_path), &header)?;
        Ok(())
    }

    /// Copies a file's blob unless the backup holds it already, then its sidecar and thumbnail.
    fn copy_item(&self, key: &MasterKey, target: &Path, (id, size): (&NodeId, u64)) -> Result<()> {
        let blob = target.join(BLOBS_DIR).join(id.as_str());
        if !same_length(&self.blob_path(id), &blob) {
            copy_checked(&self.blob_path(id), &blob, |copy| {
                BlobReader::open(copy, key, size)?
                    .verify_all()
                    .context("The copy does not decrypt")
            })?;
        }
        copy_if_missing(&self.meta_path(id), &blob.with_extension(META_EXTENSION))?;
        copy_if_missing(
            &self.thumbnail_path(id),
            &target.join(THUMBS_DIR).join(id.as_str()),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::VAULT_FOLDER_NAME;
    use crate::importer::ImportProgress;
    use crate::index::Node;
    use crate::task::tests::wait;
    use crate::vault::OPEN_ELSEWHERE;
    use crate::vault::tests::{
        FAST_KDF, PASSWORD, ScratchDir, TestResult, import, new_vault, read_back,
    };

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn backed_up(vault: &Arc<Vault>, picked: &Path) -> Fallible<ImportProgress> {
        let target = vault.backup_target(picked)?;
        let task = Task::new("backup");
        let job = Arc::clone(vault);
        task.start(move |task| job.back_up(&target, task))?;
        wait(&task)
    }

    fn drive(scratch: &ScratchDir) -> Fallible<PathBuf> {
        let drive = scratch.0.join("Backup drive");
        fs::create_dir_all(&drive)?;
        Ok(drive)
    }

    fn refusal(result: Result<BackupTarget, VaultError>) -> Option<String> {
        match result {
            Err(VaultError::Rejected(reason)) => Some(reason),
            _ => None,
        }
    }

    fn trashed_and_purged(vault: &Vault, node: &Node) -> TestResult {
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        Ok(())
    }

    #[test]
    fn back_up_writes_a_vault_that_opens_with_the_same_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Arc::new(new_vault(&scratch)?);
        let node = import(&vault, &scratch, "notes.txt", b"backed up")?;
        let drive = drive(&scratch)?;
        let progress = backed_up(&vault, &drive)?;
        let copy = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        copy.unlock(PASSWORD)?;
        assert_eq!(progress.failures.len(), 0);
        assert_eq!(read_back(&copy, &node)?, b"backed up");
        Ok(())
    }

    #[test]
    fn back_up_again_removes_files_deleted_for_good_and_adds_new_ones() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Arc::new(new_vault(&scratch)?);
        let deleted = import(&vault, &scratch, "old.txt", b"old")?;
        let drive = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        trashed_and_purged(&vault, &deleted)?;
        let added = import(&vault, &scratch, "new.txt", b"new")?;
        backed_up(&vault, &drive)?;
        let blobs = drive.join(VAULT_FOLDER_NAME).join(BLOBS_DIR);
        assert_eq!(
            (
                blobs.join(deleted.id.as_str()).exists(),
                blobs
                    .join(deleted.id.as_str())
                    .with_extension(META_EXTENSION)
                    .exists(),
                blobs.join(added.id.as_str()).exists()
            ),
            (false, false, true)
        );
        Ok(())
    }

    #[test]
    fn back_up_into_the_backup_folder_itself_updates_it() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Arc::new(new_vault(&scratch)?);
        let drive = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let target = vault.backup_target(&drive.join(VAULT_FOLDER_NAME))?;
        assert_eq!(target.root, drive.join(VAULT_FOLDER_NAME));
        Ok(())
    }

    #[test]
    fn back_up_of_a_damaged_blob_lists_it_and_writes_no_vault() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Arc::new(new_vault(&scratch)?);
        let node = import(&vault, &scratch, "photo.jpg", b"picture")?;
        let mut bytes = fs::read(vault.blob_path(&node.id))?;
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(vault.blob_path(&node.id), bytes)?;
        let drive = drive(&scratch)?;
        let progress = backed_up(&vault, &drive)?;
        let paths: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.path.as_str())
            .collect();
        assert_eq!(paths, ["photo.jpg", "Vault backup"]);
        assert!(!Vault::exists_at(&drive.join(VAULT_FOLDER_NAME)));
        Ok(())
    }

    #[test]
    fn backup_target_inside_the_vault_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let inside = vault.root().join(BLOBS_DIR);
        assert_eq!(
            refusal(vault.backup_target(&inside)).as_deref(),
            Some(INSIDE_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_holding_the_vault_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Vault::new(scratch.0.join(VAULT_FOLDER_NAME).join("inner"), FAST_KDF);
        vault.create(PASSWORD)?;
        assert_eq!(
            refusal(vault.backup_target(&scratch.0)).as_deref(),
            Some(AROUND_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_holding_another_vault_is_refused_and_left_alone() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let drive = drive(&scratch)?;
        let other = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        other.create(PASSWORD)?;
        other.lock()?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OTHER_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_open_in_another_window_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Arc::new(new_vault(&scratch)?);
        let drive = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        copy.unlock(PASSWORD)?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OPEN_ELSEWHERE)
        );
        Ok(())
    }
}
