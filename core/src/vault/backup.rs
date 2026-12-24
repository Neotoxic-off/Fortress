//! Back Up Vault: a mirror of the vault in another folder, which opens as the same vault with the
//! same password and recovery key. Each run checks every blob the backup holds, copies what it
//! lacks or what is damaged there and checks each copy, writes the index and the header, and only
//! then removes what the vault no longer lists, so a run that stops halfway leaves a backup that
//! opens.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::{Context, Result, bail};

use super::check::{ListedFile, announce, blob_problem, file_nodes, for_each_file};
use super::log_backup::{
    ListedLog, copy_logs, listed_logs, log_files, logs_mark, remove_other_indexes,
};
use super::{
    BLOBS_DIR, HEADER_FILE, INDEX_FILE, META_EXTENSION, NOT_HERE_YET, Session, THUMBS_DIR, Vault,
    VaultError, acquire_writer_lock, backup_of, copy_synced, load_index, remove_leftover,
    save_index, write_atomic,
};
use crate::blob_meta;
use crate::config::vault_root;
use crate::crypto::{BlobReader, MasterKey, decrypt_bytes};
use crate::index::{Index, NodeId};
use crate::oplog::log_folder;
use crate::repair;
use crate::task::Task;

const INSIDE_VAULT: &str = "Choose a folder outside the Fortress vault.";
const AROUND_VAULT: &str = "Choose a folder that does not hold the Fortress vault.";
/// A backup made before a re-key no longer opens with the vault's key, so it is refused the same.
pub(super) const OTHER_VAULT: &str = "That folder holds another Fortress vault, or a backup made before this vault was re-keyed, and backing up there would erase it. Back up into a new, empty folder and check that backup. Then delete the old backup folder yourself: it still opens with the old password and recovery key.";
const HOLDS_MORE: &str = "The backup in that folder was opened as a vault and files were added to it since, and backing up there would erase them. Open that vault and export what you want to keep, or back up into another folder.";
/// BLAKE3 of the `index.bin`, or of the logs, the last backup wrote: others there mean that the
/// backup was used as a vault since.
const MARK_FILE: &str = "backup.mark";
/// The mark while a backup with logs is being written: it matches none, so a backup that stopped
/// there is compared with the vault before the next run.
pub(super) const UNFINISHED: &str = "unfinished";
const INCOMPLETE: &str =
    "Some files could not be copied, so the backup was left as it was. Try again.";
const COPY_FAILED: &str = "Its encrypted file could not be copied";
const COPY_UNREADABLE: &str = "Its copy in the backup could not be read";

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

/// Refuses a backup whose folders are links or junctions, which a crafted one may hold: the
/// backup would write to, and remove from, wherever they point.
fn refuse_links(root: &Path) -> Result<(), VaultError> {
    for folder in [
        root.join(BLOBS_DIR),
        root.join(THUMBS_DIR),
        log_folder(root),
    ] {
        if fs::symlink_metadata(&folder).is_ok_and(|found| found.is_symlink()) {
            return Err(VaultError::Rejected(format!(
                "{} is a link to another folder, so nothing was backed up there. Choose another folder.",
                folder.display()
            )));
        }
    }
    Ok(())
}

fn unusable(error: &io::Error) -> VaultError {
    VaultError::Rejected(format!("The backup folder can't be used: {error}"))
}

/// Copies `source` to a temporary name, flushed to disk, then renames it once `check` passes.
pub(super) fn copy_checked(
    source: &Path,
    target: &Path,
    check: impl FnOnce(File) -> Result<()>,
) -> Result<()> {
    let temp: PathBuf = target.with_extension("tmp");
    let copied: Result<()> = copy_synced(source, &temp)
        .context(COPY_FAILED)
        .and_then(|()| check(File::open(&temp)?))
        .and_then(|()| Ok(fs::rename(&temp, target)?));
    if copied.is_err() {
        remove_leftover(&temp);
    }
    copied
}

/// Copies a sidecar or thumbnail unless the backup's copy `opens`. One that does not, left from
/// before a re-key say, is replaced, or removed when the vault has none. A copy that cannot be
/// read tells nothing about its content, so it stays and fails the item.
fn copy_unless_open(
    source: &Path,
    target: &Path,
    opens: impl Fn(&Path) -> io::Result<bool>,
) -> Result<()> {
    let held: bool = target.try_exists().context(COPY_UNREADABLE)?;
    if held && opens(target).context(COPY_UNREADABLE)? {
        return Ok(());
    }
    if source.try_exists().context(COPY_FAILED)? {
        return copy_checked(source, target, |_| Ok(()));
    }
    if held {
        fs::remove_file(target)?;
    }
    Ok(())
}

/// True when every chunk of the blob at `path` decrypts with `key`, its size taken from the file's
/// length.
fn blob_decrypts(key: &MasterKey, path: &Path) -> bool {
    let verified: Result<()> = File::open(path)
        .map_err(anyhow::Error::from)
        .and_then(|file| {
            let size: u64 = repair::plain_size(file.metadata()?.len()).context("too short")?;
            BlobReader::open(file, key, size)?.verify_all()
        });
    verified.is_ok()
}

pub(super) fn sidecar_opens(key: &MasterKey, path: &Path) -> io::Result<bool> {
    Ok(blob_meta::decode(key, &fs::read(path)?).is_ok())
}

fn thumbnail_opens(key: &MasterKey, path: &Path) -> io::Result<bool> {
    Ok(decrypt_bytes(key, &fs::read(path)?).is_ok())
}

/// True when every file named after an id with `extension` in `directory` passes `opens`.
fn all_open(
    directory: &Path,
    extension: &str,
    opens: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    if !directory.is_dir() {
        return Ok(true);
    }
    for id in repair::ids_named(directory, extension)? {
        if !opens(&directory.join(id.as_str()).with_extension(extension))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A folder without an index (a first backup that stopped halfway, or a lost one) is this
/// vault's only when every blob, sidecar and thumbnail in it opens with `key`.
fn files_open(key: &MasterKey, root: &Path) -> io::Result<bool> {
    let blobs: PathBuf = root.join(BLOBS_DIR);
    let thumbs: PathBuf = root.join(THUMBS_DIR);
    Ok(all_open(&blobs, "", |path| Ok(blob_decrypts(key, path)))?
        && all_open(&blobs, META_EXTENSION, |path| sidecar_opens(key, path))?
        && all_open(&thumbs, "", |path| thumbnail_opens(key, path))?)
}

fn any_index_opens(key: &MasterKey, paths: &[PathBuf]) -> Result<bool, VaultError> {
    for path in paths {
        if load_index(key, path)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn index_mark(root: &Path) -> io::Result<String> {
    let index: Vec<u8> = fs::read(root.join(INDEX_FILE))?;
    Ok(blake3::hash(&index).to_hex().to_string())
}

/// True when the index or the logs in `root` are the ones the last backup wrote there. A backup
/// of format 1 made before marks existed has none, and nothing tells what happened to it.
fn index_is_marked(root: &Path) -> io::Result<bool> {
    let mark: PathBuf = root.join(MARK_FILE);
    if !mark.try_exists()? {
        return Ok(log_files(&log_folder(root))?.is_empty());
    }
    let marked: String = fs::read_to_string(mark)?;
    Ok(
        (root.join(INDEX_FILE).try_exists()? && marked == index_mark(root)?)
            || marked == logs_mark(root)?,
    )
}

/// Mirror: what the vault no longer lists leaves the backup too, overwritten with zeros first.
fn remove_unlisted(root: &Path, index: &Index) -> io::Result<()> {
    let blobs: PathBuf = root.join(BLOBS_DIR);
    let thumbs: PathBuf = root.join(THUMBS_DIR);
    for (directory, extension) in [(&blobs, ""), (&blobs, META_EXTENSION), (&thumbs, "")] {
        for id in repair::ids_named(directory, extension)? {
            if index.get(&id).is_err() {
                repair::wipe_file(&directory.join(id.as_str()).with_extension(extension))?;
            }
        }
    }
    repair::remove_temp_files(&blobs, |_| false)?;
    repair::remove_temp_files(&thumbs, |_| false)?;
    Ok(())
}

impl BackupTarget {
    pub(super) fn lock(root: PathBuf) -> Result<Self, VaultError> {
        let writer_lock: File = acquire_writer_lock(&root)?;
        Ok(Self {
            root,
            _writer_lock: writer_lock,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Vault {
    /// The vault in the folder the user picked, or in the "Fortress Vault" folder inside it.
    pub(super) fn held_backup(picked: &Path) -> Option<PathBuf> {
        [picked.to_path_buf(), vault_root(picked)]
            .into_iter()
            .find(|candidate| Self::exists_at(candidate))
    }

    /// The backup folder used last, only while it still holds this vault's backup: it is read
    /// from a plain settings file, so no folder is ever created there.
    pub fn known_backup_target(&self, folder: &Path) -> Result<BackupTarget, VaultError> {
        if Self::exists_at(folder) {
            return self.backup_target(folder);
        }
        Err(VaultError::Rejected(format!(
            "Your last backup is not at {}. Plug its drive in, or back up to another folder from Settings.",
            folder.display()
        )))
    }

    /// Checks the folder the user picked: the backup goes into it when it already holds this
    /// vault's backup, else into a "Fortress Vault" folder inside it, which is created.
    pub fn backup_target(&self, picked: &Path) -> Result<BackupTarget, VaultError> {
        let root: PathBuf = Self::held_backup(picked).unwrap_or_else(|| vault_root(picked));
        self.refuse_overlap(&root)?;
        refuse_links(&root)?;
        if root.exists() && !self.holds_same_vault(&root)? {
            return Err(VaultError::Rejected(OTHER_VAULT.to_owned()));
        }
        for folder in [BLOBS_DIR, THUMBS_DIR] {
            fs::create_dir_all(root.join(folder)).map_err(|error| unusable(&error))?;
        }
        let target: BackupTarget = BackupTarget::lock(root)?;
        if self.holds_more(&target.root)? {
            return Err(VaultError::Rejected(HOLDS_MORE.to_owned()));
        }
        Ok(target)
    }

    /// True when the backup in `root` was used as a vault since it was written, and lists a file
    /// this vault does not: mirroring would erase the only copy.
    fn holds_more(&self, root: &Path) -> Result<bool, VaultError> {
        if index_is_marked(root)? {
            return Ok(false);
        }
        let (key, ours): (MasterKey, Index) = self.snapshot()?;
        let index: PathBuf = root.join(INDEX_FILE);
        let held: Option<(Index, Vec<u8>)> = match load_index(&key, &index)? {
            None => load_index(&key, &backup_of(&index))?,
            opened => opened,
        };
        let held: [Option<Index>; 2] = [held.map(|(theirs, _)| theirs), self.merged_logs(root)?];
        Ok(held.iter().flatten().any(|theirs| {
            file_nodes(theirs)
                .iter()
                .any(|file| ours.get(&file.node.id).is_err() && !ours.is_purged(&file.node.id))
        }))
    }

    pub(super) fn refuse_overlap(&self, target: &Path) -> Result<(), VaultError> {
        let vault: PathBuf = self.root.canonicalize()?;
        let target: PathBuf = canonical(target).map_err(|error| unusable(&error))?;
        if target.starts_with(&vault) {
            return Err(VaultError::Rejected(INSIDE_VAULT.to_owned()));
        }
        if vault.starts_with(&target) {
            return Err(VaultError::Rejected(AROUND_VAULT.to_owned()));
        }
        Ok(())
    }

    /// Mirroring removes whatever this vault does not list, so the folder must hold this vault's
    /// files only: an index or a log there must open with this key, or with neither every file
    /// must.
    pub(super) fn holds_same_vault(&self, root: &Path) -> Result<bool, VaultError> {
        let key: MasterKey = self.key()?;
        let index: PathBuf = root.join(INDEX_FILE);
        let indexes: [PathBuf; 2] = [index.clone(), backup_of(&index)];
        let any_index: bool = indexes.iter().any(|path| path.exists());
        match self.logs_open(root)? {
            Some(true) => Ok(true),
            None if !any_index => files_open(&key, root).map_err(|error| unusable(&error)),
            _ => any_index_opens(&key, &indexes),
        }
    }

    pub(super) fn header_bytes(&self) -> Result<Vec<u8>, VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        Ok(fs::read(self.root.join(HEADER_FILE))?)
    }

    /// The key, the index and, in format 2, the logs that give it, all of one moment.
    fn backup_snapshot(&self) -> Result<(MasterKey, Index, Option<Vec<ListedLog>>), VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        let logs: Option<Vec<ListedLog>> = session.log.as_ref().map(listed_logs).transpose()?;
        Ok((session.key.clone(), session.index.clone(), logs))
    }

    /// Mirrors the vault into `target`; a file that could not be copied is listed as a failure
    /// of `task`, and the backup then stays as it was before this run.
    pub fn back_up(&self, target: &BackupTarget, task: &Task) -> Result<()> {
        let header: Vec<u8> = self.header_bytes()?;
        let (key, index, logs): (MasterKey, Index, Option<Vec<ListedLog>>) =
            self.backup_snapshot()?;
        let files: Vec<ListedFile<'_>> = file_nodes(&index);
        announce(task, &files)?;
        let copied: Vec<Result<()>> = for_each_file(task, &files, |file| {
            self.copy_item(&key, &target.root, file)
        })?;
        let mut complete: bool = true;
        for (file, copied) in files.iter().zip(copied) {
            if let Err(error) = copied {
                task.fail(&file.node.name, &format!("{error:#}"))?;
                complete = false;
            }
        }
        if !complete {
            bail!(INCOMPLETE);
        }
        let mark: PathBuf = target.root.join(MARK_FILE);
        if let Some(logs) = &logs {
            write_atomic(&mark, UNFINISHED.as_bytes())?;
            copy_logs(logs, &target.root)?;
        } else {
            save_index(&target.root, &key, &index)?;
            write_atomic(&mark, index_mark(&target.root)?.as_bytes())?;
        }
        let header_path: PathBuf = target.root.join(HEADER_FILE);
        write_atomic(&header_path, &header)?;
        write_atomic(&backup_of(&header_path), &header)?;
        remove_unlisted(&target.root, &index)?;
        if let Some(logs) = &logs {
            remove_other_indexes(logs, &target.root)?;
            // Last, as it covers every log left there.
            write_atomic(&mark, logs_mark(&target.root)?.as_bytes())?;
        }
        Ok(())
    }

    /// Copies a file's blob, sidecar and thumbnail, each unless the backup's copy is good.
    fn copy_item(&self, key: &MasterKey, target: &Path, file: &ListedFile<'_>) -> Result<()> {
        let id: &NodeId = &file.node.id;
        let blob: PathBuf = target.join(BLOBS_DIR).join(id.as_str());
        if blob_problem(key, &blob, file).is_some() {
            if self.awaits(id)? {
                bail!(NOT_HERE_YET);
            }
            copy_checked(&self.blob_path(id), &blob, |copy| {
                BlobReader::open(copy, key, file.size)?
                    .verify_content(file.hash)
                    .context("The copy is not the file the vault lists")
            })?;
        }
        copy_unless_open(
            &self.meta_path(id),
            &blob.with_extension(META_EXTENSION),
            |copy| sidecar_opens(key, copy),
        )?;
        copy_unless_open(
            &self.thumbnail_path(id),
            &target.join(THUMBS_DIR).join(id.as_str()),
            |copy| thumbnail_opens(key, copy),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::VAULT_FOLDER_NAME;
    use crate::importer::{ImportFailure, ImportProgress};
    use crate::index::{Node, NodeId};
    use crate::task::tests::wait;
    use crate::testing::{
        FAST_KDF, PASSWORD, ScratchDir, THUMBNAIL, TestResult, import, new_vault,
    };
    use crate::vault::OPEN_ELSEWHERE;
    use crate::vault::tests::read_back;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn backed_up(vault: &Arc<Vault>, picked: &Path) -> Fallible<ImportProgress> {
        let target: BackupTarget = vault.backup_target(picked)?;
        let task: Task = Task::new("backup");
        let job: Arc<Vault> = Arc::clone(vault);
        task.start(move |task| job.back_up(&target, task))?;
        wait(&task)
    }

    fn drive(scratch: &ScratchDir) -> Fallible<PathBuf> {
        let drive: PathBuf = scratch.0.join("Backup drive");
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "notes.txt", b"backed up")?;
        let drive: PathBuf = drive(&scratch)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        let copy: Vault = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        copy.unlock(PASSWORD)?;
        assert_eq!(progress.failures.len(), 0);
        assert_eq!(read_back(&copy, &node)?, b"backed up");
        Ok(())
    }

    #[test]
    fn back_up_again_removes_files_deleted_for_good_and_adds_new_ones() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let deleted: Node = import(&vault, &scratch, "old.txt", b"old")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        trashed_and_purged(&vault, &deleted)?;
        let added: Node = import(&vault, &scratch, "new.txt", b"new")?;
        backed_up(&vault, &drive)?;
        let blobs: PathBuf = drive.join(VAULT_FOLDER_NAME).join(BLOBS_DIR);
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
    fn back_up_with_a_hard_link_planted_as_an_unlisted_sidecar_keeps_its_target() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        import(&vault, &scratch, "notes.txt", b"notes")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let victim: PathBuf = scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let (planted, _): (PathBuf, PathBuf) = copies_of(&drive, &NodeId::generate()?);
        fs::hard_link(&victim, &planted)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        assert_eq!(progress.failures.len(), 0);
        assert!(!planted.exists());
        assert_eq!(fs::read(&victim)?, b"years of work");
        Ok(())
    }

    #[test]
    fn copy_checked_never_writes_through_a_hard_link_at_its_temp_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("blob");
        fs::write(&source, b"encrypted")?;
        let victim: PathBuf = scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let target: PathBuf = scratch.0.join("copy");
        fs::hard_link(&victim, target.with_extension("tmp"))?;
        copy_checked(&source, &target, |_| Ok(()))?;
        assert_eq!(fs::read(&target)?, b"encrypted");
        assert_eq!(fs::read(&victim)?, b"years of work");
        Ok(())
    }

    #[test]
    fn known_backup_target_takes_only_a_folder_that_still_holds_the_backup() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let drive: PathBuf = drive(&scratch)?;
        let away: Option<String> = refusal(vault.known_backup_target(&drive));
        let created: usize = fs::read_dir(&drive)?.count();
        backed_up(&vault, &drive)?;
        let folder: PathBuf = drive.join(VAULT_FOLDER_NAME);
        assert!(away.is_some_and(|reason| reason.starts_with("Your last backup is not at")));
        assert_eq!(created, 0);
        assert_eq!(vault.known_backup_target(&folder)?.root(), folder);
        Ok(())
    }

    #[test]
    fn back_up_over_a_backup_that_got_files_of_its_own_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        import(&vault, &scratch, "both.txt", b"both")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let folder: PathBuf = drive.join(VAULT_FOLDER_NAME);
        let copy: Vault = Vault::new(folder.clone(), FAST_KDF);
        copy.unlock(PASSWORD)?;
        let only_there: Node = import(&copy, &scratch, "only there.txt", b"added while away")?;
        copy.lock()?;
        drop(copy);
        let one_click: Option<String> = refusal(vault.known_backup_target(&folder));
        let picked: Option<String> = refusal(vault.backup_target(&drive));
        assert_eq!(one_click.as_deref(), Some(HOLDS_MORE));
        assert_eq!(picked.as_deref(), Some(HOLDS_MORE));
        assert!(folder.join(BLOBS_DIR).join(only_there.id.as_str()).exists());
        Ok(())
    }

    #[test]
    fn back_up_over_a_backup_that_was_only_reorganized_updates_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "both.txt", b"both")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy: Vault = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        copy.unlock(PASSWORD)?;
        copy.trash(std::slice::from_ref(&node.id))?;
        drop(copy);
        assert_eq!(backed_up(&vault, &drive)?.failures.len(), 0);
        Ok(())
    }

    #[test]
    fn back_up_into_the_backup_folder_itself_updates_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let target: BackupTarget = vault.backup_target(&drive.join(VAULT_FOLDER_NAME))?;
        assert_eq!(target.root, drive.join(VAULT_FOLDER_NAME));
        Ok(())
    }

    #[test]
    fn back_up_of_a_damaged_blob_lists_it_and_writes_no_vault() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "photo.jpg", b"picture")?;
        let mut bytes: Vec<u8> = fs::read(vault.blob_path(&node.id))?;
        let last: usize = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(vault.blob_path(&node.id), bytes)?;
        let drive: PathBuf = drive(&scratch)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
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
    fn back_up_again_replaces_a_damaged_copy_of_the_same_size() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "photo.jpg", b"picture")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy: PathBuf = drive
            .join(VAULT_FOLDER_NAME)
            .join(BLOBS_DIR)
            .join(node.id.as_str());
        let mut bytes: Vec<u8> = fs::read(&copy)?;
        let last: usize = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&copy, bytes)?;
        backed_up(&vault, &drive)?;
        assert_eq!(fs::read(&copy)?, fs::read(vault.blob_path(&node.id))?);
        Ok(())
    }

    /// Sidecar and thumbnail paths of `id` in the backup on `drive`.
    fn copies_of(drive: &Path, id: &NodeId) -> (PathBuf, PathBuf) {
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        let blob: PathBuf = root.join(BLOBS_DIR).join(id.as_str());
        (
            blob.with_extension(META_EXTENSION),
            root.join(THUMBS_DIR).join(id.as_str()),
        )
    }

    /// A vault holding one file with a thumbnail, backed up while its re-key is unfinished, then
    /// re-keyed. Those copies open with the old key only.
    fn backed_up_during_a_rekey(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, Node, PathBuf)> {
        let vault: Arc<Vault> = Arc::new(new_vault(scratch)?);
        let node: Node = import(&vault, scratch, "photo.jpg", b"picture")?;
        vault.write_thumbnail(&node.id, THUMBNAIL)?;
        let drive: PathBuf = drive(scratch)?;
        vault.begin_rekey(PASSWORD)?;
        backed_up(&vault, &drive)?;
        vault.rekey(&Task::new("rekey"))?;
        Ok((vault, node, drive))
    }

    #[test]
    fn back_up_after_a_rekey_replaces_sidecars_and_thumbnails_only_the_old_key_opens() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = backed_up_during_a_rekey(&scratch)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        let (sidecar, thumbnail): (PathBuf, PathBuf) = copies_of(&drive, &node.id);
        assert_eq!(progress.failures.len(), 0);
        assert_eq!(fs::read(sidecar)?, fs::read(vault.meta_path(&node.id))?);
        assert_eq!(
            fs::read(thumbnail)?,
            fs::read(vault.thumbnail_path(&node.id))?
        );
        Ok(())
    }

    #[test]
    fn back_up_after_a_rekey_removes_an_old_thumbnail_the_vault_no_longer_has() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = backed_up_during_a_rekey(&scratch)?;
        fs::remove_file(vault.thumbnail_path(&node.id))?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        assert_eq!(progress.failures.len(), 0);
        assert!(!copies_of(&drive, &node.id).1.exists());
        Ok(())
    }

    #[test]
    fn back_up_again_leaves_a_sidecar_that_opens_as_it_is() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "notes.txt", b"notes")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let (sidecar, _): (PathBuf, PathBuf) = copies_of(&drive, &node.id);
        let kept: Vec<u8> = fs::read(&sidecar)?;
        fs::write(vault.meta_path(&node.id), b"damaged")?;
        backed_up(&vault, &drive)?;
        assert_eq!(fs::read(sidecar)?, kept);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn back_up_with_a_sidecar_copy_it_cannot_read_lists_the_file_and_keeps_the_copy() -> TestResult
    {
        use crate::testing::{SHARE_NOTHING, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, node, drive): (Arc<Vault>, Node, PathBuf) = backed_up_during_a_rekey(&scratch)?;
        let (sidecar, _): (PathBuf, PathBuf) = copies_of(&drive, &node.id);
        let before: Vec<u8> = fs::read(&sidecar)?;
        let held: File = hold_open(&sidecar, SHARE_NOTHING)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        drop(held);
        let failure: &ImportFailure = progress.failures.first().ok_or("no failure listed")?;
        assert_eq!(failure.path, "photo.jpg");
        assert!(failure.reason.starts_with(COPY_UNREADABLE));
        assert_eq!(fs::read(sidecar)?, before);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn backup_target_with_a_sidecar_it_cannot_read_is_not_taken_for_another_vault() -> TestResult {
        use crate::testing::{SHARE_NOTHING, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"ours")?;
        let sidecar: PathBuf = vault.meta_path(&node.id);
        let drive: PathBuf =
            prepared_target(&scratch, |root| copy_into(&sidecar, &root.join(BLOBS_DIR)))?;
        let held: File = hold_open(&copies_of(&drive, &node.id).0, SHARE_NOTHING)?;
        let reason: String = refusal(vault.backup_target(&drive)).ok_or("not refused")?;
        drop(held);
        assert!(reason.starts_with("The backup folder can't be used"));
        Ok(())
    }

    /// The removal of a deleted file's copy fails: the new index is saved already.
    #[cfg(windows)]
    #[test]
    fn back_up_saves_the_new_index_before_removing_deleted_files() -> TestResult {
        use crate::testing::{SHARE_READ, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let deleted: Node = import(&vault, &scratch, "old.txt", b"old")?;
        import(&vault, &scratch, "kept.txt", b"kept")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        trashed_and_purged(&vault, &deleted)?;
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        let held: File = hold_open(&root.join(BLOBS_DIR).join(deleted.id.as_str()), SHARE_READ)?;
        let progress: ImportProgress = backed_up(&vault, &drive)?;
        drop(held);
        let copy: Vault = Vault::new(root, FAST_KDF);
        copy.unlock(PASSWORD)?;
        let names: Vec<String> = copy.nodes()?.into_iter().map(|node| node.name).collect();
        assert_eq!(progress.failures.len(), 1);
        assert_eq!(names, ["kept.txt"]);
        Ok(())
    }

    #[test]
    fn backup_target_inside_the_vault_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let inside: PathBuf = vault.root().join(BLOBS_DIR);
        assert_eq!(
            refusal(vault.backup_target(&inside)).as_deref(),
            Some(INSIDE_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_holding_the_vault_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join(VAULT_FOLDER_NAME).join("inner"), FAST_KDF);
        vault.create(PASSWORD)?;
        assert_eq!(
            refusal(vault.backup_target(&scratch.0)).as_deref(),
            Some(AROUND_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_holding_another_vault_is_refused_and_left_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let drive: PathBuf = drive(&scratch)?;
        let other: Vault = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        other.create(PASSWORD)?;
        other.lock()?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OTHER_VAULT)
        );
        Ok(())
    }

    /// A `Fortress Vault` folder on the drive holding the files `place` puts there.
    fn prepared_target(
        scratch: &ScratchDir,
        place: impl Fn(&Path) -> TestResult,
    ) -> Fallible<PathBuf> {
        let drive: PathBuf = drive(scratch)?;
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        fs::create_dir_all(root.join(BLOBS_DIR))?;
        place(&root)?;
        Ok(drive)
    }

    /// A blob, its sidecar and the index of a vault with another key.
    fn foreign_files(scratch: &ScratchDir) -> Fallible<(PathBuf, PathBuf, PathBuf)> {
        let other: Vault = Vault::new(scratch.0.join("Other"), FAST_KDF);
        other.create(PASSWORD)?;
        let node: Node = import(&other, scratch, "theirs.txt", b"not ours")?;
        Ok((
            other.blob_path(&node.id),
            other.meta_path(&node.id),
            other.root().join(INDEX_FILE),
        ))
    }

    fn copy_into(source: &Path, folder: &Path) -> TestResult {
        fs::copy(source, folder.join(source.file_name().ok_or("no name")?))?;
        Ok(())
    }

    #[test]
    fn backup_target_with_another_vaults_blobs_and_no_header_is_refused_and_left_alone()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let (blob, _, _): (PathBuf, PathBuf, PathBuf) = foreign_files(&scratch)?;
        let drive: PathBuf =
            prepared_target(&scratch, |root| copy_into(&blob, &root.join(BLOBS_DIR)))?;
        let kept: PathBuf = drive
            .join(VAULT_FOLDER_NAME)
            .join(BLOBS_DIR)
            .join(blob.file_name().ok_or("no name")?);
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OTHER_VAULT)
        );
        assert_eq!(fs::read(kept)?, fs::read(blob)?);
        Ok(())
    }

    #[test]
    fn backup_target_with_another_vaults_sidecar_only_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let (_, sidecar, _): (PathBuf, PathBuf, PathBuf) = foreign_files(&scratch)?;
        let drive: PathBuf =
            prepared_target(&scratch, |root| copy_into(&sidecar, &root.join(BLOBS_DIR)))?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OTHER_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_with_another_vaults_index_and_no_header_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let (_, _, index): (PathBuf, PathBuf, PathBuf) = foreign_files(&scratch)?;
        let drive: PathBuf = prepared_target(&scratch, |root| copy_into(&index, root))?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OTHER_VAULT)
        );
        Ok(())
    }

    #[test]
    fn backup_target_with_this_vaults_blobs_and_no_index_is_used() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        import(&vault, &scratch, "notes.txt", b"ours")?;
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let root: PathBuf = drive.join(VAULT_FOLDER_NAME);
        for name in ["index.bin", "index.bin.bak", "vault.json", "vault.json.bak"] {
            remove_leftover(&root.join(name));
        }
        assert!(vault.backup_target(&drive).is_ok());
        Ok(())
    }

    #[test]
    fn backup_target_open_in_another_window_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let drive: PathBuf = drive(&scratch)?;
        backed_up(&vault, &drive)?;
        let copy: Vault = Vault::new(drive.join(VAULT_FOLDER_NAME), FAST_KDF);
        copy.unlock(PASSWORD)?;
        assert_eq!(
            refusal(vault.backup_target(&drive)).as_deref(),
            Some(OPEN_ELSEWHERE)
        );
        Ok(())
    }
}
