//! Re-key Vault: a new vault key replaces the old one, so an old password or recovery key kept
//! with an old copy of the header (a backup, a synced history) no longer opens the files.
//! The header holds both keys until every encrypted file was rewritten with the new key, each
//! through its own checked copy, so a run that stops anywhere leaves a vault that opens with the
//! password and the recovery key, and the next run takes up where it stopped.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::{Context, Result, bail};
use zeroize::Zeroizing;

use super::pending_exports::{EXPORTS_FILE, set_aside};
use super::settings::SETTINGS_FILE;
use super::{
    BLOBS_DIR, INDEX_FILE, META_EXTENSION, STAGING_EXTENSION, Session, THUMBS_DIR, Vault,
    VaultError, backup_of, create_replacing, load_index, remove_leftover, save_index, write_atomic,
};
use crate::blob_meta::{self, BlobMeta};
use crate::crypto::{BlobReader, BlobWriter, MasterKey};
use crate::index::{Index, Node, NodeId, NodeKind};
use crate::parallel;
use crate::repair;
use crate::task::Task;
use crate::trusted_file::TrustedFile;

/// A re-encrypted copy waits under this extension until it decrypts whole.
pub const REKEY_EXTENSION: &str = "rekey";
const NOT_PENDING: &str = "No re-key is under way.";
pub(super) const INCOMPLETE: &str = "Some files could not be re-encrypted, so the vault still opens with its previous key as well. Keep your current recovery key and try Re-key Vault again.";
const DAMAGED: &str = "It was damaged before the re-key: no key opens it. Its encrypted file was left as it is. If an older backup holds it, open that backup with the password it had, export the file, then import it here.";
const PARTLY_DAMAGED: &str = "Part of it is damaged, and only the previous key opens the rest. If an older backup holds it, export it from there and import it here. Then delete the damaged one for good and run Re-key Vault again.";
const UNLISTED: &str = "The vault does not list this encrypted file and no key opens it. It was left as it is in the vault's blobs folder.";

/// What an encrypted file holds, which decides what becomes of one no key opens.
#[derive(Clone, Copy)]
enum Role {
    ExportList,
    Settings,
    Blob,
    Sidecar,
    Thumbnail,
}

/// A file re-keyed: its name as the progress shows it, and why it is listed, when it is.
type Rekeyed = (String, Result<Option<&'static str>>);

/// An encrypted file of the vault with its size on disk.
struct EncryptedFile {
    role: Role,
    path: PathBuf,
    size: u64,
}

impl EncryptedFile {
    /// The item the file is named after; none for the export list.
    fn id(&self) -> Option<NodeId> {
        let stem: &str = self.path.file_stem()?.to_str()?;
        NodeId::try_from(stem.to_owned()).ok()
    }
}

/// `None` when the content was read and is damaged. A read that failed, for an antivirus lock or
/// a missing drive say, tells nothing about the content, so it stays an error.
fn unless_damaged<T>(outcome: Result<T>) -> Result<Option<T>> {
    match outcome {
        Err(error) if !is_io(&error) => Ok(None),
        other => other.map(Some),
    }
}

fn is_io(error: &anyhow::Error) -> bool {
    error.chain().any(<dyn std::error::Error>::is::<io::Error>)
}

fn open_reader(key: &MasterKey, path: &Path, size: u64) -> Result<BlobReader<File>> {
    BlobReader::open(File::open(path)?, key, size)
}

/// True when `key` alone opens the first chunk: the file was written with it.
fn opens_with(key: &MasterKey, path: &Path, size: u64) -> Result<bool> {
    let first: Result<Vec<u8>> =
        open_reader(key, path, size).and_then(|mut reader| reader.read_chunk(0));
    Ok(unless_damaged(first)?.is_some())
}

/// True when `key` alone opens any chunk, so dropping it would lose something.
fn opens_a_part(key: &MasterKey, path: &Path, size: u64) -> Result<bool> {
    let Some(mut reader): Option<BlobReader<File>> = unless_damaged(open_reader(key, path, size))?
    else {
        return Ok(false);
    };
    for index in 0..reader.chunk_count() {
        if unless_damaged(reader.read_chunk(index))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Copies `reader` into `target` under `key`, flushed to disk.
fn reencrypt(mut reader: BlobReader<File>, key: &MasterKey, target: &Path) -> Result<()> {
    let mut writer: BlobWriter<BufWriter<File>> =
        BlobWriter::new(BufWriter::new(create_replacing(target)?), key)?;
    let last: u64 = reader.chunk_count() - 1;
    for index in 0..=last {
        let plain: Vec<u8> = unless_damaged(reader.read_chunk(index))?.context(PARTLY_DAMAGED)?;
        writer.write_chunk(&Zeroizing::new(plain), index == last)?;
    }
    let (buffered, _): (BufWriter<File>, u64) = writer.finish()?;
    buffered
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(())
}

/// Rewrites the file at `path` with the current key of `key` unless that key opens it already.
/// The file is only ever replaced, by a rename, with a copy flushed to disk that decrypts whole.
/// False, with the file untouched, when neither key opens any of it.
fn rekey_file(key: &MasterKey, path: &Path) -> Result<bool> {
    let current: MasterKey = key.current();
    let previous: MasterKey = key.previous().context(NOT_PENDING)?;
    let length: u64 = match fs::metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        other => other?.len(),
    };
    let Some(size): Option<u64> = repair::plain_size(length) else {
        return Ok(false);
    };
    if opens_with(&current, path, size)? {
        return Ok(true);
    }
    if !opens_a_part(&previous, path, size)? {
        return Ok(false);
    }
    let temp: PathBuf = path.with_extension(REKEY_EXTENSION);
    let rewritten: Result<()> = open_reader(&previous, path, size)
        .and_then(|reader| reencrypt(reader, &current, &temp))
        .and_then(|()| open_reader(&current, &temp, size)?.verify_all())
        .and_then(|()| Ok(fs::rename(&temp, path)?));
    if rewritten.is_err() {
        remove_leftover(&temp);
    }
    rewritten.map(|()| true)
}

/// `work` applied to each file, several files at once, the results in the order of `files`.
/// Files that share a temporary name (`blobs/<id>`, its `.part` and its `.meta`) are handled one
/// after the other, so no two rewrites ever write the same `.rekey` file.
fn each_file<R: Send>(
    files: &[EncryptedFile],
    work: impl Fn(&EncryptedFile) -> R + Sync,
) -> Vec<R> {
    let mut groups: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (position, file) in files.iter().enumerate() {
        groups
            .entry(file.path.with_extension(REKEY_EXTENSION))
            .or_default()
            .push(position);
    }
    let mut results: Vec<(usize, R)> = parallel::map(groups.into_values(), |group| {
        group
            .into_iter()
            .map(|position| (position, work(&files[position])))
            .collect::<Vec<(usize, R)>>()
    })
    .into_iter()
    .flatten()
    .collect();
    results.sort_unstable_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, result)| result).collect()
}

/// The name of the item a file belongs to, else the file's own name.
fn label(index: &Index, file: &EncryptedFile) -> String {
    file.id()
        .and_then(|id| index.get(&id).ok().map(|node| node.name.clone()))
        .unwrap_or_else(|| {
            let name: &OsStr = file.path.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        })
}

/// Seals the file at `path` again when `role` proves it is one Fortress wrote there: its proof is
/// made with the key too.
fn reseal(key: &MasterKey, role: TrustedFile, path: &Path) -> Result<()> {
    let bytes: Vec<u8> = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    match role.resealed(key, &bytes)? {
        Some(sealed) => Ok(write_atomic(path, &sealed)?),
        None => Ok(()),
    }
}

/// Re-encrypts `file`. When no key opens it, what can be made again is, and the reason to
/// report anything else is returned: its bytes stay, as only the user may delete them.
fn rekey_or_settle(
    key: &MasterKey,
    index: &Index,
    file: &EncryptedFile,
) -> Result<Option<&'static str>> {
    match file.role {
        Role::ExportList => reseal(key, TrustedFile::ExportList, &file.path)?,
        Role::Settings => reseal(key, TrustedFile::Settings, &file.path)?,
        Role::Blob | Role::Sidecar | Role::Thumbnail => {}
    }
    if rekey_file(key, &file.path)? {
        return Ok(None);
    }
    let node: Option<&Node> = file.id().and_then(|id| index.get(&id).ok());
    match (file.role, node) {
        // The next view of the item makes a new one.
        (Role::Thumbnail, _) => fs::remove_file(&file.path)?,
        (Role::ExportList | Role::Settings, _) if set_aside(&file.path) => {}
        (Role::ExportList | Role::Settings, _) => bail!(INCOMPLETE),
        (Role::Sidecar, Some(node)) => write_atomic(&file.path, &sidecar_of(key, node)?)?,
        (_, Some(_)) => return Ok(Some(DAMAGED)),
        (_, None) => return Ok(Some(UNLISTED)),
    }
    Ok(None)
}

/// The sidecar an import would write for a listed file.
fn sidecar_of(key: &MasterKey, node: &Node) -> Result<Vec<u8>> {
    blob_meta::encode(key, &meta_of(node)?)
}

/// What the sidecar of a listed file says.
pub(super) fn meta_of(node: &Node) -> Result<BlobMeta> {
    let NodeKind::File { size, mime, .. }: &NodeKind = &node.kind else {
        bail!("a folder has no sidecar");
    };
    Ok(BlobMeta {
        name: node.name.clone(),
        mime: mime.clone(),
        modified: node.modified,
        size: *size,
    })
}

impl Vault {
    /// Starts a re-key, or takes up an unfinished one: from now on files are written with the
    /// new key. The current recovery key keeps working until `rekey` finishes.
    pub fn begin_rekey(&self, password: &str) -> Result<(), VaultError> {
        self.require_unlocked()?;
        self.start_rekey_header(password)
    }

    /// Re-encrypts every file the vault folder holds with the new key, then drops the old one
    /// from the header and returns the new recovery key. A file that fails is listed in `task`;
    /// the old key stays if it could still open any of it.
    pub fn rekey(&self, task: &Task) -> Result<Zeroizing<String>> {
        let key: MasterKey = self.key()?;
        if key.previous().is_none() {
            bail!(NOT_PENDING);
        }
        if !self.is_upgraded()? {
            self.save_index_with_session_key()?;
        }
        if !self.rekey_files(&key, task)? {
            bail!(INCOMPLETE);
        }
        self.finish_rekey(&key)
    }

    /// Drops the old key only once it opens nothing the new one does not: a file written with the
    /// old key while the run went on is re-encrypted first, and both copies of the index are read
    /// back, or in format 2 the new log. Anything else keeps the old key in the header.
    fn finish_rekey(&self, key: &MasterKey) -> Result<Zeroizing<String>> {
        let (_, index): (MasterKey, Index) = self.snapshot()?;
        let files: Vec<EncryptedFile> = self.encrypted_files()?;
        for settled in each_file(&files, |file| rekey_or_settle(key, &index, file)) {
            // What no key opens was reported by the first pass.
            settled.context(INCOMPLETE)?;
        }
        if self.is_upgraded()? {
            return self.finish_log_rekey(key);
        }
        self.require_index_opens(&key.current())?;
        let changing: MutexGuard<'_, ()> = self.header_change()?;
        let recovery_key: Zeroizing<String> = self.finish_rekey_header(key, None)?;
        drop(changing);
        self.set_key(key.current())?;
        Ok(recovery_key)
    }

    /// Under the session lock, so no save is halfway through writing a copy.
    fn require_index_opens(&self, key: &MasterKey) -> Result<()> {
        let _saving: MutexGuard<'_, Option<Session>> = self.session()?;
        let index: PathBuf = self.root.join(INDEX_FILE);
        for path in [backup_of(&index), index] {
            if load_index(key, &path)?.is_none() {
                bail!(INCOMPLETE);
            }
        }
        Ok(())
    }

    /// False when a file still needs the old key; each is listed in `task`, as is each damaged
    /// file, which no key can help and which therefore does not stop the re-key.
    fn rekey_files(&self, key: &MasterKey, task: &Task) -> Result<bool> {
        let files: Vec<EncryptedFile> = self.encrypted_files()?;
        let (_, index): (MasterKey, Index) = self.snapshot()?;
        task.update(|progress| {
            progress.total_files = files.len() as u64;
            progress.total_bytes = files.iter().map(|file| file.size).sum();
        })?;
        let outcomes: Vec<Result<Rekeyed>> = each_file(&files, |file| {
            let name: String = label(&index, file);
            task.update(|progress| progress.current = Some(name.clone()))?;
            let outcome: Result<Option<&'static str>> = rekey_or_settle(key, &index, file);
            task.update(|progress| {
                progress.done_files += 1;
                progress.done_bytes += file.size;
            })?;
            Ok((name, outcome))
        });
        let mut complete: bool = true;
        for outcome in outcomes {
            match outcome? {
                (_, Ok(None)) => {}
                (name, Ok(Some(reason))) => task.fail(&name, reason)?,
                (name, Err(error)) => {
                    task.fail(&name, &format!("{error:#}"))?;
                    complete = false;
                }
            }
        }
        Ok(complete)
    }

    /// Every file of the vault folder encrypted with the vault key, but the index, the logs and
    /// the header.
    fn encrypted_files(&self) -> io::Result<Vec<EncryptedFile>> {
        let blobs: PathBuf = self.root.join(BLOBS_DIR);
        let thumbs: PathBuf = self.root.join(THUMBS_DIR);
        let mut paths: Vec<(Role, PathBuf)> = vec![
            (Role::ExportList, self.root.join(EXPORTS_FILE)),
            (Role::Settings, self.root.join(SETTINGS_FILE)),
        ];
        for (role, directory, extension) in [
            (Role::Blob, &blobs, ""),
            (Role::Blob, &blobs, STAGING_EXTENSION),
            (Role::Sidecar, &blobs, META_EXTENSION),
            (Role::Thumbnail, &thumbs, ""),
        ] {
            paths.extend(repair::ids_named(directory, extension)?.iter().map(|id| {
                let path: PathBuf = directory.join(id.as_str()).with_extension(extension);
                (role, path)
            }));
        }
        let mut files: Vec<EncryptedFile> = Vec::new();
        for (role, path) in paths {
            match fs::metadata(&path) {
                Ok(metadata) => files.push(EncryptedFile {
                    role,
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
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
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
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::{Mutex, PoisonError};

    use super::*;
    use crate::config::Protection;
    use crate::crypto::{CHUNK_SIZE, decrypt_bytes, encrypt_bytes};
    use crate::importer::{ImportFailure, ImportProgress};
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, THUMBNAIL, TestResult, import};
    use crate::vault::backup::OTHER_VAULT;
    use crate::vault::tests::{read_back, reopened};
    use crate::vault::{BackupTarget, HEADER_FILE};

    const NEW_PASSWORD: &str = "a different long passphrase";

    /// Each call of `each_file`'s work: the file's temporary name, its position and its thread.
    type Call = (PathBuf, usize, std::thread::ThreadId);

    #[test]
    fn each_file_runs_the_files_of_one_temporary_name_in_order_on_one_thread() -> TestResult {
        let blobs: PathBuf = PathBuf::from("vault").join("blobs");
        let thumbs: PathBuf = PathBuf::from("vault").join("thumbs");
        let ids: Vec<String> = (0..12).map(|number| format!("{number:032x}")).collect();
        let files: Vec<EncryptedFile> = [("", Role::Blob), ("", Role::Thumbnail)]
            .into_iter()
            .chain([("part", Role::Blob), ("meta", Role::Sidecar)])
            .flat_map(|(extension, role)| ids.iter().map(move |id| (id.clone(), extension, role)))
            .map(|(id, extension, role)| EncryptedFile {
                path: match role {
                    Role::Thumbnail => thumbs.join(&id),
                    _ => blobs.join(&id).with_extension(extension),
                },
                role,
                size: 1,
            })
            .collect();
        let calls: Mutex<Vec<Call>> = Mutex::new(Vec::new());
        let results: Vec<usize> = each_file(&files, |file| {
            let position: usize = files
                .iter()
                .position(|listed| listed.path == file.path)
                .unwrap_or(usize::MAX);
            let call: Call = (
                file.path.with_extension(REKEY_EXTENSION),
                position,
                std::thread::current().id(),
            );
            calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(call);
            position
        });
        let calls: Vec<Call> = calls.into_inner().unwrap_or_else(PoisonError::into_inner);
        let mut by_name: BTreeMap<PathBuf, Vec<(usize, std::thread::ThreadId)>> = BTreeMap::new();
        for (name, position, thread) in calls {
            by_name.entry(name).or_default().push((position, thread));
        }
        assert_eq!(results, (0..files.len()).collect::<Vec<usize>>());
        assert_eq!(by_name.len(), 24);
        for runs in by_name.values() {
            let positions: Vec<usize> = runs.iter().map(|(position, _)| *position).collect();
            let mut sorted: Vec<usize> = positions.clone();
            sorted.sort_unstable();
            assert_eq!(positions, sorted);
            assert!(runs.iter().all(|(_, thread)| *thread == runs[0].1));
        }
        let one_blob: &Vec<(usize, std::thread::ThreadId)> = by_name
            .get(&blobs.join(&ids[0]).with_extension(REKEY_EXTENSION))
            .ok_or("no calls for the first blob")?;
        assert_eq!(one_blob.len(), 3);
        Ok(())
    }

    /// A vault holding two files, one with a thumbnail, and its first recovery key.
    struct Fixture {
        scratch: ScratchDir,
        vault: Vault,
        nodes: [Node; 2],
        recovery_key: Zeroizing<String>,
    }

    impl Fixture {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let scratch: ScratchDir = ScratchDir::new()?;
            let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
            let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
            let nodes: [Node; 2] = [
                import(&vault, &scratch, "alpha.txt", b"alpha")?,
                import(&vault, &scratch, "beta.txt", b"beta")?,
            ];
            let thumbnail: Vec<u8> = encrypt_bytes(&vault.key()?, b"thumbnail")?;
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
            let window: Vault = reopened(&self.scratch);
            window.unlock(password)?;
            Ok(vec![
                read_back(&window, &self.nodes[0])?,
                read_back(&window, &self.nodes[1])?,
            ])
        }

        /// Starts a re-key and rewrites only the first `done` files, as a crash would leave it.
        fn crash_after(&self, done: usize) -> TestResult {
            self.vault.begin_rekey(PASSWORD)?;
            let key: MasterKey = self.vault.key()?;
            let files: Vec<EncryptedFile> = self.vault.encrypted_files()?;
            files
                .iter()
                .take(done)
                .try_for_each(|file| rekey_file(&key, &file.path).map(|_| ()))?;
            self.vault.lock()?;
            Ok(())
        }

        /// A full run in a fresh window, as Re-key Vault after a restart does.
        fn resume(&self) -> Result<Zeroizing<String>, Box<dyn std::error::Error>> {
            let window: Vault = reopened(&self.scratch);
            window.unlock(PASSWORD)?;
            window.begin_rekey(PASSWORD)?;
            let recovery_key: Zeroizing<String> = window.rekey(&Task::new("rekey"))?;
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
                let fixture: Fixture = Fixture::new()?;
                fixture.crash_after($done)?;
                let during: Vec<Vec<u8>> = fixture.contents(PASSWORD)?;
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
        let fixture: Fixture = Fixture::new()?;
        let old_key: MasterKey = fixture.vault.key()?;
        let old_header: Vec<u8> = fs::read(fixture.vault.root().join(HEADER_FILE))?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let files: Vec<EncryptedFile> = fixture.vault.encrypted_files()?;
        let readable: usize = files
            .iter()
            .filter(|file| {
                fs::read(&file.path).is_ok_and(|bytes| decrypt_bytes(&old_key, &bytes).is_ok())
            })
            .count();
        fixture.vault.lock()?;
        fs::write(fixture.vault.root().join(HEADER_FILE), old_header)?;
        let old_header_unlocks: bool = reopened(&fixture.scratch).unlock(PASSWORD).is_ok();
        assert_eq!(files.len(), 5);
        assert_eq!(readable, 0);
        assert!(!old_header_unlocks);
        Ok(())
    }

    #[test]
    fn rekey_of_many_files_rewrites_each_blob_sidecar_and_thumbnail_and_counts_them() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        vault.create(PASSWORD)?;
        let nodes: Vec<Node> = (0..20)
            .map(|number| import(&vault, &scratch, &format!("{number}.txt"), &[number; 3]))
            .collect::<Result<Vec<Node>, Box<dyn std::error::Error>>>()?;
        let old_key: MasterKey = vault.key()?;
        nodes.iter().try_for_each(|node| {
            fs::write(
                vault.thumbnail_path(&node.id),
                encrypt_bytes(&old_key, b"thumbnail")?,
            )
            .map_err(anyhow::Error::from)
        })?;
        vault.begin_rekey(PASSWORD)?;
        let task: Task = Task::new("rekey");
        vault.rekey(&task)?;
        let new_key: MasterKey = vault.key()?;
        let opened: Vec<(bool, bool)> = vault
            .encrypted_files()?
            .iter()
            .map(|file| {
                let bytes: Vec<u8> = fs::read(&file.path)?;
                Ok((
                    decrypt_bytes(&new_key, &bytes).is_ok(),
                    decrypt_bytes(&old_key, &bytes).is_ok(),
                ))
            })
            .collect::<io::Result<Vec<(bool, bool)>>>()?;
        let progress: ImportProgress = task.progress()?;
        let contents: Vec<Vec<u8>> = nodes
            .iter()
            .map(|node| read_back(&vault, node))
            .collect::<Result<Vec<Vec<u8>>, Box<dyn std::error::Error>>>()?;
        assert_eq!(opened, vec![(true, false); 60]);
        assert_eq!((progress.done_files, progress.failures.len()), (60, 0));
        assert_eq!(
            contents,
            (0..20)
                .map(|number| vec![number; 3])
                .collect::<Vec<Vec<u8>>>()
        );
        Ok(())
    }

    #[test]
    fn rekey_leaves_an_index_backup_that_opens_with_the_new_key() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let key: MasterKey = fixture.vault.key()?;
        let backup: PathBuf = backup_of(&fixture.vault.root().join(INDEX_FILE));
        assert!(key.previous().is_none());
        assert!(load_index(&key, &backup)?.is_some());
        Ok(())
    }

    #[test]
    fn recovery_key_given_by_the_rekey_opens_the_vault_once_it_finished() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let recovery_key: Zeroizing<String> = fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        let old_key_refused: bool = reopened(&fixture.scratch)
            .recover_password(&fixture.recovery_key, NEW_PASSWORD)
            .is_err();
        reopened(&fixture.scratch).recover_password(&recovery_key, NEW_PASSWORD)?;
        assert!(old_key_refused);
        assert_eq!(fixture.contents(NEW_PASSWORD)?, expected());
        Ok(())
    }

    #[test]
    fn recovery_key_held_before_an_unfinished_rekey_still_opens_the_vault() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.crash_after(1)?;
        let window: Vault = reopened(&fixture.scratch);
        window.unlock(PASSWORD)?;
        let unconfirmed: bool = window.recovery_key_unconfirmed()?;
        window.lock()?;
        reopened(&fixture.scratch).recover_password(&fixture.recovery_key, NEW_PASSWORD)?;
        assert!(!unconfirmed);
        assert_eq!(fixture.contents(NEW_PASSWORD)?, expected());
        Ok(())
    }

    #[test]
    fn rekey_that_ends_before_its_key_is_confirmed_leaves_it_unconfirmed() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let before: bool = fixture.vault.recovery_key_unconfirmed()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let during: bool = fixture.vault.recovery_key_unconfirmed()?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        // The window closes, or crashes, before the page showed the key.
        fixture.vault.lock()?;
        let window: Vault = reopened(&fixture.scratch);
        window.unlock(PASSWORD)?;
        let after_restart: bool = window.recovery_key_unconfirmed()?;
        let (fresh_key, _): (Zeroizing<String>, Option<PathBuf>) =
            window.replace_recovery_key(PASSWORD)?;
        let after_replace: bool = window.recovery_key_unconfirmed()?;
        window.confirm_recovery_key()?;
        let after_confirm: bool = window.recovery_key_unconfirmed()?;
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
        let fixture: Fixture = Fixture::new()?;
        let blob: PathBuf = fixture.vault.blob_path(&fixture.nodes[0].id);
        let under_old_key: Vec<u8> = fs::read(&blob)?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let key: MasterKey = fixture.vault.key()?;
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
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let key: MasterKey = fixture.vault.key()?;
        fixture.vault.rekey_files(&key, &Task::new("rekey"))?;
        let holder: File = hold(&fixture.vault.blob_path(&fixture.nodes[1].id))?;
        let finished: Result<Zeroizing<String>> = fixture.vault.finish_rekey(&key);
        drop(holder);
        assert!(finished.is_err());
        assert!(fixture.vault.rekey_pending()?);
        assert!(fixture.vault.key()?.previous().is_some());
        assert_eq!(read_back(&fixture.vault, &fixture.nodes[0])?, b"alpha");
        Ok(())
    }

    #[test]
    fn backup_folder_from_before_a_rekey_is_refused_with_what_to_do_instead() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let drive: PathBuf = fixture.scratch.0.join("Drive");
        fs::create_dir_all(&drive)?;
        let target: BackupTarget = fixture.vault.backup_target(&drive)?;
        fixture.vault.back_up(&target, &Task::new("backup"))?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let refused: Result<BackupTarget, VaultError> = fixture.vault.backup_target(&drive);
        assert!(matches!(refused, Err(VaultError::Rejected(message)) if message == OTHER_VAULT));
        assert!(OTHER_VAULT.contains("new, empty folder"));
        assert!(OTHER_VAULT.contains("delete the old backup folder yourself"));
        Ok(())
    }

    #[test]
    fn thumbnail_written_during_a_rekey_opens_once_it_finished() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture
            .vault
            .write_thumbnail(&fixture.nodes[1].id, THUMBNAIL)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        let thumbnail: Option<Vec<u8>> = fixture.vault.thumbnail(&fixture.nodes[1].id)?;
        let bound: Zeroizing<Vec<u8>> =
            crate::thumbnail::bind(THUMBNAIL, fixture.nodes[1].id.as_str())?;
        assert_eq!(thumbnail.as_deref(), Some(&bound[..]));
        Ok(())
    }

    #[test]
    fn password_changed_during_an_unfinished_rekey_opens_the_vault_after_it() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.crash_after(1)?;
        let window: Vault = reopened(&fixture.scratch);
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
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let blob: PathBuf = fixture.vault.blob_path(&fixture.nodes[1].id);
        fs::write(blob.with_extension(REKEY_EXTENSION), b"half written")?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        assert_eq!(fixture.contents(PASSWORD)?, expected());
        assert!(!blob.with_extension(REKEY_EXTENSION).exists());
        Ok(())
    }

    #[test]
    fn rekey_never_writes_through_a_hard_link_planted_at_its_temp_name() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let victim: PathBuf = fixture.scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let blob: PathBuf = fixture.vault.blob_path(&fixture.nodes[1].id);
        fs::hard_link(&victim, blob.with_extension(REKEY_EXTENSION))?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        assert_eq!(fs::read(&victim)?, b"years of work");
        assert_eq!(fixture.contents(PASSWORD)?, expected());
        Ok(())
    }

    /// Flips the last byte, so the last chunk no longer authenticates.
    fn damage(path: &Path) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut bytes: Vec<u8> = fs::read(path)?;
        *bytes.last_mut().ok_or("empty file")? ^= 1;
        fs::write(path, &bytes)?;
        Ok(bytes)
    }

    fn failed(task: &Task) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        let failures: std::vec::IntoIter<ImportFailure> = task.progress()?.failures.into_iter();
        Ok(failures
            .map(|failure| (failure.path, failure.reason))
            .collect())
    }

    /// Another program holds the file without sharing it, as an antivirus scan may.
    fn hold(path: &Path) -> io::Result<File> {
        File::options().read(true).share_mode(0).open(path)
    }

    #[test]
    fn rekey_drops_a_thumbnail_no_key_opens() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let thumbnail: PathBuf = fixture.vault.thumbnail_path(&fixture.nodes[0].id);
        damage(&thumbnail)?;
        let task: Task = Task::new("rekey");
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&task)?;
        assert_eq!(failed(&task)?, []);
        assert!(!thumbnail.exists());
        Ok(())
    }

    #[test]
    fn rekey_rebuilds_a_sidecar_no_key_opens_from_the_index() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let node: &Node = &fixture.nodes[0];
        let sidecar: PathBuf = fixture.vault.meta_path(&node.id);
        let before: BlobMeta = blob_meta::decode(&fixture.vault.key()?, &fs::read(&sidecar)?)?;
        damage(&sidecar)?;
        let task: Task = Task::new("rekey");
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&task)?;
        let after: BlobMeta = blob_meta::decode(&fixture.vault.key()?, &fs::read(&sidecar)?)?;
        assert_eq!(failed(&task)?, []);
        assert_eq!(after, before);
        Ok(())
    }

    #[test]
    fn rekey_leaves_an_unlisted_blob_no_key_opens_and_reports_it() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let id: NodeId = NodeId::generate()?;
        let blob: PathBuf = fixture.vault.blob_path(&id);
        let bytes: Vec<u8> = encrypt_bytes(&MasterKey::generate()?, b"another vault's")?;
        fs::write(&blob, &bytes)?;
        let task: Task = Task::new("rekey");
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&task)?;
        assert_eq!(
            failed(&task)?,
            [(id.as_str().to_owned(), UNLISTED.to_owned())]
        );
        assert_eq!(fs::read(&blob)?, bytes);
        Ok(())
    }

    #[test]
    fn rekey_finishes_past_a_file_no_key_opens_and_names_it() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let blob: PathBuf = fixture.vault.blob_path(&fixture.nodes[1].id);
        let bytes: Vec<u8> = damage(&blob)?;
        let task: Task = Task::new("rekey");
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&task)?;
        assert_eq!(
            failed(&task)?,
            [("beta.txt".to_owned(), DAMAGED.to_owned())]
        );
        assert_eq!(fs::read(&blob)?, bytes);
        assert!(!fixture.vault.rekey_pending()?);
        assert_eq!(read_back(&fixture.vault, &fixture.nodes[0])?, b"alpha");
        Ok(())
    }

    #[test]
    fn rekey_sets_aside_an_export_list_no_key_opens() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let list: PathBuf = fixture.vault.root().join(EXPORTS_FILE);
        fs::write(&list, b"damaged")?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        assert_eq!(fs::read(list.with_extension("bin.bad"))?, b"damaged");
        Ok(())
    }

    #[test]
    fn rekey_keeps_the_vault_protection_readable_under_the_new_key() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let kept: Protection = Protection {
            check_updates: false,
            ..Protection::STRICTEST
        };
        fixture.vault.save_protection(kept)?;
        fixture.vault.begin_rekey(PASSWORD)?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        fixture.vault.lock()?;
        fixture.vault.unlock(PASSWORD)?;
        assert_eq!(fixture.vault.protection()?, Some(kept));
        Ok(())
    }
    #[test]
    fn rekey_keeps_the_old_key_while_it_still_opens_part_of_a_damaged_file() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let large: Vec<u8> = vec![7; CHUNK_SIZE + 5];
        let node: Node = import(&fixture.vault, &fixture.scratch, "film.mp4", &large)?;
        damage(&fixture.vault.blob_path(&node.id))?;
        let task: Task = Task::new("rekey");
        fixture.vault.begin_rekey(PASSWORD)?;
        let outcome: Result<Zeroizing<String>> = fixture.vault.rekey(&task);
        let failures: Vec<(String, String)> = failed(&task)?;
        assert!(outcome.is_err());
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].0, "film.mp4");
        assert!(failures[0].1.starts_with(PARTLY_DAMAGED));
        assert!(fixture.vault.rekey_pending()?);
        Ok(())
    }

    macro_rules! held_file_tests {
        ($($name:ident: $path:ident,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                let fixture: Fixture = Fixture::new()?;
                let path: PathBuf = fixture.vault.$path(&fixture.nodes[0].id);
                fixture.vault.begin_rekey(PASSWORD)?;
                let holder: File = hold(&path)?;
                let outcome: Result<Zeroizing<String>> = fixture.vault.rekey(&Task::new("rekey"));
                drop(holder);
                assert!(outcome.is_err());
                assert!(path.exists());
                assert!(fixture.vault.rekey_pending()?);
                fixture.vault.rekey(&Task::new("rekey"))?;
                fixture.vault.lock()?;
                assert_eq!(fixture.contents(PASSWORD)?, expected());
                Ok(())
            }
        )*};
    }

    held_file_tests! {
        blob_another_program_holds_keeps_both_keys_until_the_next_run: blob_path,
        sidecar_another_program_holds_keeps_both_keys_until_the_next_run: meta_path,
        thumbnail_another_program_holds_keeps_both_keys_until_the_next_run: thumbnail_path,
    }

    #[test]
    fn index_copy_that_does_not_open_with_the_new_key_keeps_the_old_key() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let key: MasterKey = fixture.vault.key()?;
        fixture.vault.save_index_with_session_key()?;
        fixture.vault.rekey_files(&key, &Task::new("rekey"))?;
        damage(&backup_of(&fixture.vault.root().join(INDEX_FILE)))?;
        assert!(fixture.vault.finish_rekey(&key).is_err());
        assert!(fixture.vault.rekey_pending()?);
        Ok(())
    }

    #[test]
    fn rekey_without_a_started_rekey_is_refused() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        assert!(fixture.vault.rekey(&Task::new("rekey")).is_err());
        Ok(())
    }

    #[test]
    fn begin_rekey_with_a_wrong_password_changes_nothing() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let header: Vec<u8> = fs::read(fixture.vault.root().join(HEADER_FILE))?;
        let result: Result<(), VaultError> = fixture.vault.begin_rekey("not the password at all");
        assert!(matches!(result, Err(VaultError::WrongPassword)));
        assert_eq!(fs::read(fixture.vault.root().join(HEADER_FILE))?, header);
        Ok(())
    }

    #[test]
    fn files_imported_during_a_rekey_open_once_it_finished() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        fixture.vault.begin_rekey(PASSWORD)?;
        let added: Node = import(&fixture.vault, &fixture.scratch, "gamma.txt", b"gamma")?;
        fixture.vault.rekey(&Task::new("rekey"))?;
        assert_eq!(read_back(&fixture.vault, &added)?, b"gamma");
        Ok(())
    }

    #[test]
    fn label_of_a_sidecar_is_the_name_of_its_item() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let (_, index): (MasterKey, Index) = fixture.vault.snapshot()?;
        let named = |path: PathBuf| {
            let (role, size): (Role, u64) = (Role::Sidecar, 0);
            label(&index, &EncryptedFile { role, path, size })
        };
        let sidecar: PathBuf = fixture.vault.meta_path(&fixture.nodes[0].id);
        assert_eq!(named(sidecar), "alpha.txt");
        assert_eq!(named(PathBuf::from("exports.bin")), "exports.bin");
        Ok(())
    }
}
