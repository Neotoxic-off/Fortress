//! Re-key Vault: a new vault key replaces the old one, so an old password or recovery key kept
//! with an old copy of the header (a backup, a synced history) no longer opens the files.
//! The header holds both keys until every encrypted file was rewritten with the new key, one at a
//! time through a checked copy, so a run that stops anywhere leaves a vault that opens with the
//! password and the recovery key, and the next run takes up where it stopped.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use zeroize::Zeroizing;

use super::pending_exports::EXPORTS_FILE;
use super::{
    BLOBS_DIR, META_EXTENSION, STAGING_EXTENSION, THUMBS_DIR, Vault, VaultError, remove_leftover,
    save_index,
};
use crate::crypto::{BlobReader, BlobWriter, MasterKey};
use crate::index::{Index, NodeId};
use crate::repair;
use crate::task::Task;

/// A re-encrypted copy waits under this extension until it decrypts whole.
pub const REKEY_EXTENSION: &str = "rekey";
const NOT_PENDING: &str = "No re-key is under way.";
const INCOMPLETE: &str = "Some files could not be re-encrypted, so the vault still opens with its previous key as well. Keep your current recovery key and try Re-key Vault again.";

/// An encrypted file of the vault with its size on disk.
struct EncryptedFile {
    path: PathBuf,
    size: u64,
}

/// The plain size of the encrypted file at `path`; `None` once it is gone.
fn plain_size_of(path: &Path) -> Result<Option<u64>> {
    let length = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(repair::plain_size(length).context("too short")?))
}

/// True when `key` alone opens the first chunk: the file was written with it.
fn opens_with(key: &MasterKey, path: &Path, size: u64) -> bool {
    File::open(path)
        .map_err(anyhow::Error::from)
        .and_then(|file| BlobReader::open(file, key, size)?.read_chunk(0))
        .is_ok()
}

fn reencrypt(mut reader: BlobReader<File>, key: &MasterKey, target: &Path) -> Result<()> {
    let mut writer = BlobWriter::new(BufWriter::new(File::create(target)?), key)?;
    let last = reader.chunk_count() - 1;
    for index in 0..=last {
        writer.write_chunk(&Zeroizing::new(reader.read_chunk(index)?), index == last)?;
    }
    let (buffered, _) = writer.finish()?;
    buffered
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(())
}

/// Rewrites the file at `path` with the current key of `key` unless that key opens it already.
/// The file is only ever replaced, by a rename, with a copy flushed to disk that decrypts whole.
fn rekey_file(key: &MasterKey, path: &Path) -> Result<()> {
    let current = key.current();
    let Some(size) = plain_size_of(path)? else {
        return Ok(());
    };
    if opens_with(&current, path, size) {
        return Ok(());
    }
    let previous = key.previous().context(NOT_PENDING)?;
    let temp = path.with_extension(REKEY_EXTENSION);
    let rewritten = BlobReader::open(File::open(path)?, &previous, size)
        .and_then(|reader| reencrypt(reader, &current, &temp))
        .and_then(|()| BlobReader::open(File::open(&temp)?, &current, size)?.verify_all())
        .and_then(|()| Ok(fs::rename(&temp, path)?));
    if rewritten.is_err() {
        remove_leftover(&temp);
    }
    rewritten
}

/// The name of the item a file belongs to, else the file's own name.
fn label(index: &Index, path: &Path) -> String {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let stem = name.split('.').next().unwrap_or_default().to_owned();
    NodeId::try_from(stem)
        .ok()
        .and_then(|id| index.get(&id).ok().map(|node| node.name.clone()))
        .unwrap_or(name)
}

impl Vault {
    /// Starts a re-key, or takes up an unfinished one: from now on files are written with the
    /// new key. The current recovery key keeps working until `rekey` finishes.
    pub fn begin_rekey(&self, password: &str) -> Result<(), VaultError> {
        self.require_unlocked()?;
        let key = self.start_rekey_header(password)?;
        self.set_key(key)
    }

    /// Re-encrypts every file the vault folder holds with the new key, then drops the old one
    /// from the header and returns the new recovery key; a file that fails is listed in `task`
    /// and the old key stays.
    pub fn rekey(&self, task: &Task) -> Result<Zeroizing<String>> {
        let key = self.key()?;
        if key.previous().is_none() {
            bail!(NOT_PENDING);
        }
        self.save_index_with_session_key()?;
        if !self.rekey_files(&key, task)? {
            bail!(INCOMPLETE);
        }
        self.finish_rekey(&key)
    }

    /// Drops the old key only once every encrypted file the folder holds now opens with the new
    /// one: a file written with the old key while the run went on is re-encrypted first, and one
    /// that still does not open keeps the old key in the header.
    fn finish_rekey(&self, key: &MasterKey) -> Result<Zeroizing<String>> {
        for file in self.encrypted_files()? {
            rekey_file(key, &file.path).context(INCOMPLETE)?;
        }
        let recovery_key = self.finish_rekey_header(key)?;
        self.set_key(key.current())?;
        Ok(recovery_key)
    }

    fn rekey_files(&self, key: &MasterKey, task: &Task) -> Result<bool> {
        let files = self.encrypted_files()?;
        let (_, index) = self.snapshot()?;
        task.update(|progress| {
            progress.total_files = files.len() as u64;
            progress.total_bytes = files.iter().map(|file| file.size).sum();
        })?;
        let mut complete = true;
        for file in &files {
            let name = label(&index, &file.path);
            task.update(|progress| progress.current = Some(name.clone()))?;
            if let Err(error) = rekey_file(key, &file.path) {
                task.fail(&name, &format!("{error:#}"))?;
                complete = false;
            }
            task.update(|progress| {
                progress.done_files += 1;
                progress.done_bytes += file.size;
            })?;
        }
        Ok(complete)
    }

    /// Every file of the vault folder encrypted with the vault key, but the index and header.
    fn encrypted_files(&self) -> io::Result<Vec<EncryptedFile>> {
        let blobs = self.root.join(BLOBS_DIR);
        let thumbs = self.root.join(THUMBS_DIR);
        let mut paths = vec![self.root.join(EXPORTS_FILE)];
        for (directory, extension) in [
            (&blobs, ""),
            (&blobs, STAGING_EXTENSION),
            (&blobs, META_EXTENSION),
            (&thumbs, ""),
        ] {
            let ids = repair::ids_named(directory, extension)?;
            paths.extend(
                ids.iter()
                    .map(|id| directory.join(id.as_str()).with_extension(extension)),
            );
        }
        let mut files = Vec::new();
        for path in paths {
            match fs::metadata(&path) {
                Ok(metadata) => files.push(EncryptedFile {
                    size: metadata.len(),
                    path,
                }),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(files)
    }

    /// Saves the index with the session's key twice, so `index.bin.bak` opens with it too.
    fn save_index_with_session_key(&self) -> Result<(), VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        save_index(&self.root, &session.key, &session.index)?;
        save_index(&self.root, &session.key, &session.index)
    }

    fn set_key(&self, key: MasterKey) -> Result<(), VaultError> {
        self.session()?.as_mut().ok_or(VaultError::Locked)?.key = key;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{decrypt_bytes, encrypt_bytes};
    use crate::index::Node;
    use crate::vault::backup::OTHER_VAULT;
    use crate::vault::tests::{
        FAST_KDF, PASSWORD, ScratchDir, TestResult, import, read_back, reopened,
    };
    use crate::vault::{HEADER_FILE, INDEX_FILE, backup_of, load_index};

    const NEW_PASSWORD: &str = "a different long passphrase";

    /// A vault holding two files, one with a thumbnail, and its first recovery key.
    struct Fixture {
        scratch: ScratchDir,
        vault: Vault,
        nodes: [Node; 2],
        recovery_key: Zeroizing<String>,
    }

    impl Fixture {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let scratch = ScratchDir::new()?;
            let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
            let recovery_key = vault.create(PASSWORD)?;
            let nodes = [
                import(&vault, &scratch, "alpha.txt", b"alpha")?,
                import(&vault, &scratch, "beta.txt", b"beta")?,
            ];
            let thumbnail = encrypt_bytes(&vault.key()?, b"thumbnail")?;
            fs::write(vault.thumbnail_path(&nodes[0].id), thumbnail)?;
            Ok(Self {
                scratch,
                vault,
                nodes,
                recovery_key,
            })
        }

        /// Both files read back from a fresh window unlocked with `password`.
        fn contents(&self, password: &str) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
            let window = reopened(&self.scratch);
            window.unlock(password)?;
            Ok(vec![
                read_back(&window, &self.nodes[0])?,
                read_back(&window, &self.nodes[1])?,
            ])
        }

        /// Starts a re-key and rewrites only the first `done` files, as a crash would leave it.
        fn crash_after(&self, done: usize) -> TestResult {
            self.vault.begin_rekey(PASSWORD)?;
            let key = self.vault.key()?;
            let files = self.vault.encrypted_files()?;
            files
                .iter()
                .take(done)
                .try_for_each(|file| rekey_file(&key, &file.path))?;
            self.vault.lock()?;
            Ok(())
        }

        /// A full run in a fresh window, as Re-key Vault after a restart does.
        fn resume(&self) -> Result<Zeroizing<String>, Box<dyn std::error::Error>> {
            let window = reopened(&self.scratch);
            window.unlock(PASSWORD)?;
            window.begin_rekey(PASSWORD)?;
            let recovery_key = window.rekey(&Task::new("rekey"))?;
            window.lock()?;
            Ok(recovery_key)
        }
    }

    fn expected() -> Vec<Vec<u8>> {
        vec![b"alpha".to_vec(), b"beta".to_vec()]
    }

    macro_rules! crash_tests {
        ($($name:ident: $done:expr,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                let fixture = Fixture::new()?;
                fixture.crash_after($done)?;
                let during = fixture.contents(PASSWORD)?;
                fixture.resume()?;
                assert_eq!(during, expected());
                assert_eq!(fixture.contents(PASSWORD)?, expected());
                assert!(!reopened(&fixture.scratch).rekey_pending()?);
                Ok(())
            }
        )*};
    }

    crash_tests! {
        crash_before_any_file_is_rewritten_keeps_every_file_and_the_next_run_finishes: 0,
        crash_after_one_file_is_rewritten_keeps_every_file_and_the_next_run_finishes: 1,
        crash_after_every_file_is_rewritten_keeps_every_file_and_the_next_run_finishes: usize::MAX,
    }

    #[test]
    fn rekey_writes_every_encrypted_file_with_a_key_the_old_header_cannot_open() -> TestResult {
        let fixture = Fixture::new()?;
        let old_key = fixture.vault.key()?;
        let old_header = fs::read(fixture.vault.root().join(HEADER_FILE))?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let files = fixture.vault.encrypted_files()?;
        let readable = files
            .iter()
            .filter(|file| {
                fs::read(&file.path).is_ok_and(|bytes| decrypt_bytes(&old_key, &bytes).is_ok())
            })
            .count();
        fixture.vault.lock()?;
        fs::write(fixture.vault.root().join(HEADER_FILE), old_header)?;
        let old_header_unlocks = reopened(&fixture.scratch).unlock(PASSWORD).is_ok();
        assert_eq!(files.len(), 5);
        assert_eq!(readable, 0);
        assert!(!old_header_unlocks);
        Ok(())
    }

    #[test]
    fn rekey_leaves_an_index_backup_that_opens_with_the_new_key() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let key = fixture.vault.key()?;
        let backup = backup_of(&fixture.vault.root().join(INDEX_FILE));
        assert!(key.previous().is_none());
        assert!(load_index(&key, &backup)?.is_some());
        Ok(())
    }

    #[test]
    fn recovery_key_given_by_the_rekey_opens_the_vault_once_it_finished() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let recovery_key = fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        let old_key_refused = reopened(&fixture.scratch)
            .recover_password(&fixture.recovery_key, NEW_PASSWORD)
            .is_err();
        reopened(&fixture.scratch).recover_password(&recovery_key, NEW_PASSWORD)?;
        assert!(old_key_refused);
        assert_eq!(fixture.contents(NEW_PASSWORD)?, expected());
        Ok(())
    }

    #[test]
    fn recovery_key_held_before_an_unfinished_rekey_still_opens_the_vault() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.crash_after(1)?;
        let window = reopened(&fixture.scratch);
        window.unlock(PASSWORD)?;
        let unconfirmed = window.recovery_key_unconfirmed()?;
        window.lock()?;
        reopened(&fixture.scratch).recover_password(&fixture.recovery_key, NEW_PASSWORD)?;
        assert!(!unconfirmed);
        assert_eq!(fixture.contents(NEW_PASSWORD)?, expected());
        Ok(())
    }

    #[test]
    fn rekey_that_ends_before_its_key_is_confirmed_leaves_it_unconfirmed() -> TestResult {
        let fixture = Fixture::new()?;
        let before = fixture.vault.recovery_key_unconfirmed()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let during = fixture.vault.recovery_key_unconfirmed()?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        // The window closes, or crashes, before the page showed the key.
        fixture.vault.lock()?;
        let window = reopened(&fixture.scratch);
        window.unlock(PASSWORD)?;
        let after_restart = window.recovery_key_unconfirmed()?;
        let (fresh_key, _) = window.replace_recovery_key(PASSWORD)?;
        let after_replace = window.recovery_key_unconfirmed()?;
        window.confirm_recovery_key()?;
        let after_confirm = window.recovery_key_unconfirmed()?;
        window.lock()?;
        reopened(&fixture.scratch).recover_password(&fresh_key, NEW_PASSWORD)?;
        assert_eq!(
            [before, during, after_restart, after_replace, after_confirm],
            [false, false, true, true, false]
        );
        Ok(())
    }

    #[test]
    fn file_written_with_the_old_key_after_the_pass_is_rewritten_before_the_old_key_goes()
    -> TestResult {
        let fixture = Fixture::new()?;
        let blob = fixture.vault.blob_path(&fixture.nodes[0].id);
        let under_old_key = fs::read(&blob)?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let key = fixture.vault.key()?;
        fixture.vault.save_index_with_session_key()?;
        fixture.vault.rekey_files(&key, &Task::new("rekey"))?;
        // A job that staged it with the old key promotes it now.
        fs::write(&blob, under_old_key)?;
        fixture.vault.finish_rekey(&key)?;
        fixture.vault.lock()?;
        assert_eq!(fixture.contents(PASSWORD)?, expected());
        Ok(())
    }

    #[test]
    fn file_that_does_not_open_after_the_pass_keeps_the_old_key() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let key = fixture.vault.key()?;
        fixture.vault.rekey_files(&key, &Task::new("rekey"))?;
        fs::write(fixture.vault.blob_path(&fixture.nodes[1].id), [0_u8; 64])?;
        let finished = fixture.vault.finish_rekey(&key);
        assert!(finished.is_err());
        assert!(fixture.vault.rekey_pending()?);
        assert!(fixture.vault.key()?.previous().is_some());
        assert_eq!(read_back(&fixture.vault, &fixture.nodes[0])?, b"alpha");
        Ok(())
    }

    #[test]
    fn backup_folder_from_before_a_rekey_is_refused_with_what_to_do_instead() -> TestResult {
        let fixture = Fixture::new()?;
        let drive = fixture.scratch.0.join("Drive");
        fs::create_dir_all(&drive)?;
        let target = fixture.vault.backup_target(&drive)?;
        fixture.vault.back_up(&target, &Task::new("backup"))?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let refused = fixture.vault.backup_target(&drive);
        assert!(matches!(refused, Err(VaultError::Rejected(message)) if message == OTHER_VAULT));
        assert!(OTHER_VAULT.contains("new, empty folder"));
        assert!(OTHER_VAULT.contains("delete the old backup folder yourself"));
        Ok(())
    }

    #[test]
    fn thumbnail_written_during_a_rekey_opens_once_it_finished() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture
            .vault
            .write_thumbnail(&fixture.nodes[1].id, b"thumbnail")?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let thumbnail = fixture.vault.thumbnail(&fixture.nodes[1].id)?;
        assert_eq!(thumbnail.as_deref(), Some(&b"thumbnail"[..]));
        Ok(())
    }

    #[test]
    fn password_changed_during_an_unfinished_rekey_opens_the_vault_after_it() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.crash_after(1)?;
        let window = reopened(&fixture.scratch);
        window.unlock(PASSWORD)?;
        window.change_password(PASSWORD, NEW_PASSWORD)?;
        window.begin_rekey(NEW_PASSWORD)?;
        window.rekey(&Task::new("rekey"))?;
        window.lock()?;
        assert_eq!(fixture.contents(NEW_PASSWORD)?, expected());
        assert!(fixture.contents(PASSWORD).is_err());
        Ok(())
    }

    #[test]
    fn rekey_with_a_leftover_partial_copy_replaces_it() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let blob = fixture.vault.blob_path(&fixture.nodes[1].id);
        fs::write(blob.with_extension(REKEY_EXTENSION), b"half written")?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        assert_eq!(fixture.contents(PASSWORD)?, expected());
        assert!(!blob.with_extension(REKEY_EXTENSION).exists());
        Ok(())
    }

    #[test]
    fn rekey_with_a_damaged_file_keeps_the_old_key_and_lists_the_file() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fs::write(fixture.vault.blob_path(&fixture.nodes[1].id), [0_u8; 64])?;
        let task = Task::new("rekey");
        let outcome = fixture.vault.rekey(&task);
        let failed: Vec<String> = task
            .progress()?
            .failures
            .into_iter()
            .map(|failure| failure.path)
            .collect();
        assert!(outcome.is_err());
        assert_eq!(failed, ["beta.txt"]);
        assert!(fixture.vault.rekey_pending()?);
        assert_eq!(read_back(&fixture.vault, &fixture.nodes[0])?, b"alpha");
        Ok(())
    }

    #[test]
    fn rekey_without_a_started_rekey_is_refused() -> TestResult {
        let fixture = Fixture::new()?;
        assert!(fixture.vault.rekey(&Task::new("rekey")).is_err());
        Ok(())
    }

    #[test]
    fn begin_rekey_with_a_wrong_password_changes_nothing() -> TestResult {
        let fixture = Fixture::new()?;
        let header = fs::read(fixture.vault.root().join(HEADER_FILE))?;
        let result = fixture.vault.begin_rekey("not the password at all");
        assert!(matches!(result, Err(VaultError::WrongPassword)));
        assert_eq!(fs::read(fixture.vault.root().join(HEADER_FILE))?, header);
        Ok(())
    }

    #[test]
    fn files_imported_during_a_rekey_open_once_it_finished() -> TestResult {
        let fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let added = import(&fixture.vault, &fixture.scratch, "gamma.txt", b"gamma")?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        assert_eq!(read_back(&fixture.vault, &added)?, b"gamma");
        Ok(())
    }

    #[test]
    fn label_of_a_sidecar_is_the_name_of_its_item() -> TestResult {
        let fixture = Fixture::new()?;
        let (_, index) = fixture.vault.snapshot()?;
        let sidecar = fixture.vault.meta_path(&fixture.nodes[0].id);
        assert_eq!(label(&index, &sidecar), "alpha.txt");
        assert_eq!(label(&index, Path::new("exports.bin")), "exports.bin");
        Ok(())
    }
}
