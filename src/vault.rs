//! A vault on disk: a header with the wrapped key, the encrypted index,
//! one encrypted blob per file and encrypted thumbnails.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::blob_meta::{self, BlobMeta};
use crate::crypto::{
    BlobReader, BlobWriter, CHUNK_SIZE, KdfParams, MasterKey, WrappedKey, decrypt_bytes,
    derive_key, encrypt_bytes, random_bytes, unwrap_key, wrap_key,
};
use crate::export_list::{self, PendingExport};
use crate::index::{ExportItem, Index, IndexError, Node, NodeId, NodeKind};
use crate::journal;
use crate::password;
use crate::recovery;
use crate::repair;
use crate::thumbnail;

mod backup;
mod check;

pub const MIN_PASSWORD_CHARS: usize = 15;
const HEADER_FILE: &str = "vault.json";
const INDEX_FILE: &str = "index.bin";
const LOCK_FILE: &str = "vault.lock";
/// Encrypted list of exports in progress, so a crash's plaintext leftovers are found again.
const EXPORTS_FILE: &str = "exports.bin";
const EXPORTS_PAUSED: &str = "Fortress could not read its list of unfinished exports, so exporting is paused. Lock the vault and unlock it again to retry.";
const BLOBS_DIR: &str = "blobs";
/// A blob is written under this extension until the index save that lists it succeeds.
const STAGING_EXTENSION: &str = "part";
/// The encrypted sidecar next to a blob, holding the file's name for the Recovered folder.
const META_EXTENSION: &str = "meta";
const NOT_SAVED: &str = "Fortress could not finish saving it in the vault, so it was left out and the original was kept.";
const THUMBS_DIR: &str = "thumbs";
const RECOVERED_FOLDER: &str = "Recovered";
const OPEN_ELSEWHERE: &str = "This vault is open in another Fortress window.";
const FORMAT_VERSION: u32 = 1;
const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 96 * 1024 * 1024;
const THUMBNAIL_SOURCE_TYPES: [&str; 5] = [
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "image/bmp",
];

#[derive(Debug)]
pub enum VaultError {
    NotInitialized,
    AlreadyInitialized,
    Locked,
    WrongPassword,
    WeakPassword,
    Index(IndexError),
    Rejected(String),
    Internal(anyhow::Error),
}

impl fmt::Display for VaultError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInitialized => formatter.write_str("No vault exists at this location yet."),
            Self::AlreadyInitialized => {
                formatter.write_str("A vault already exists at this location.")
            }
            Self::Locked => formatter.write_str("The vault is locked."),
            Self::WrongPassword => formatter.write_str("Wrong password."),
            Self::WeakPassword => {
                write!(formatter, "Use at least {MIN_PASSWORD_CHARS} characters.")
            }
            Self::Index(error) => error.fmt(formatter),
            Self::Rejected(reason) => formatter.write_str(reason),
            Self::Internal(error) => write!(formatter, "{error:#}"),
        }
    }
}

impl std::error::Error for VaultError {}

impl From<IndexError> for VaultError {
    fn from(error: IndexError) -> Self {
        Self::Index(error)
    }
}

impl From<anyhow::Error> for VaultError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<io::Error> for VaultError {
    fn from(error: io::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<serde_json::Error> for VaultError {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.into())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    version: u32,
    #[serde(flatten)]
    password: KeySlot,
    /// Absent in vaults made before recovery keys existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<KeySlot>,
}

/// The vault key wrapped by a key derived from a secret: the password or the recovery key.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeySlot {
    kdf: KdfParams,
    salt: Vec<u8>,
    wrapped_key: WrappedKey,
}

impl KeySlot {
    /// A new salt each time, so no two slots share a derived key.
    fn seal(secret: &str, key: &MasterKey, kdf: KdfParams) -> Result<Self, VaultError> {
        let salt = random_bytes::<16>()?;
        let secret_key = derive_key(secret, &salt, kdf)?;
        Ok(Self {
            kdf,
            salt: salt.to_vec(),
            wrapped_key: wrap_key(key, &secret_key)?,
        })
    }

    fn open(&self, secret: &str) -> Result<MasterKey, VaultError> {
        let secret_key = derive_key(secret, &self.salt, self.kdf)?;
        unwrap_key(&self.wrapped_key, &secret_key).map_err(|_| VaultError::WrongPassword)
    }
}

/// Applies to new passwords only: a vault keeps unlocking with the password it has.
fn check_strength(password: &str) -> Result<(), VaultError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(VaultError::WeakPassword);
    }
    match password::weakness(password) {
        Some(reason) => Err(VaultError::Rejected(reason.to_owned())),
        None => Ok(()),
    }
}

/// A file encrypted into the vault's blob folder but not yet listed in the index.
pub struct StagedFile {
    id: NodeId,
    size: u64,
}

pub struct NewFile {
    pub parent: Option<NodeId>,
    pub name: String,
    pub staged: StagedFile,
    /// The original's last change; the commit time when unknown.
    pub modified: Option<SystemTime>,
}

impl StagedFile {
    /// Plain bytes that were encrypted.
    pub fn size(&self) -> u64 {
        self.size
    }
}

/// The original's last change in seconds, or `time` when it is unknown.
fn modified_secs(file: &NewFile, time: u64) -> u64 {
    file.modified
        .and_then(|original| original.duration_since(UNIX_EPOCH).ok())
        .map_or(time, |elapsed| elapsed.as_secs())
}

fn mime_of(name: &str) -> String {
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_owned()
}

fn file_kind(name: &str, size: u64) -> NodeKind {
    NodeKind::File {
        size,
        mime: mime_of(name),
    }
}

/// A blob the index does not list that opens with the vault key.
struct UnlistedBlob {
    id: NodeId,
    /// Plain bytes it holds.
    size: u64,
}

pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub mime: String,
}

struct Session {
    key: MasterKey,
    index: Index,
    /// `None` while the saved list cannot be read: exports then wait rather than lose it.
    pending_exports: Option<Vec<PendingExport>>,
    /// Exclusive lock on `vault.lock`, held while unlocked; closing the handle releases it.
    _writer_lock: File,
}

pub struct Vault {
    root: PathBuf,
    kdf: KdfParams,
    session: Mutex<Option<Session>>,
    /// Held while the header is read, changed and written back, so no change is lost.
    header_change: Mutex<()>,
}

fn now() -> Result<u64, VaultError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|error| {
            VaultError::Internal(anyhow!("the system clock is set before 1970: {error}"))
        })
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    write_synced(&temp, bytes)?;
    fs::rename(&temp, path)
}

fn backup_of(path: &Path) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(".bak");
    PathBuf::from(name)
}

/// Like `write_atomic`, but a copy of the replaced file is kept as `<name>.bak`;
/// `path` itself never goes missing.
fn write_keeping_backup(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    write_synced(&temp, bytes)?;
    match fs::copy(path, backup_of(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(&temp, path)
}

/// True when `copy` is a file that does not hold `bytes`, or that cannot be read to tell.
fn is_stale_copy(copy: &Path, bytes: &[u8]) -> bool {
    copy.is_file() && !fs::read(copy).is_ok_and(|held| held == bytes)
}

/// Replaces the header copy with `bytes`, or removes it when that fails: a stale copy would
/// keep the previous secrets working.
fn update_header_copy(copy: &Path, bytes: &[u8]) {
    if let Err(error) = write_atomic(copy, bytes) {
        journal::error(&format!("could not update {}: {error}", copy.display()));
        remove_leftover(copy);
    }
}

/// The header's bytes; `None` when it is missing, or unreadable, which is logged.
fn read_header_bytes(path: &Path) -> Option<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            journal::error(&format!("could not read {}: {error}", path.display()));
            None
        }
    }
}

/// One writer per vault: two windows would each save their own index over the other's.
fn acquire_writer_lock(root: &Path) -> Result<File, VaultError> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(VaultError::Rejected(OPEN_ELSEWHERE.to_owned())),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Saves the index encrypted into `root`, keeping the previous save as `index.bin.bak`.
fn save_index(root: &Path, key: &MasterKey, index: &Index) -> Result<(), VaultError> {
    let plain = Zeroizing::new(serde_json::to_vec(index)?);
    let blob = encrypt_bytes(key, &plain)?;
    Ok(write_keeping_backup(&root.join(INDEX_FILE), &blob)?)
}

fn decode_index(key: &MasterKey, bytes: &[u8]) -> anyhow::Result<Index> {
    let plain = Zeroizing::new(decrypt_bytes(key, bytes)?);
    Ok(serde_json::from_slice(&plain)?)
}

/// Reads an index file with its encrypted bytes; `None` when it is missing or damaged.
/// Any other read error is returned: it says nothing about the file's content.
fn load_index(key: &MasterKey, path: &Path) -> io::Result<Option<(Index, Vec<u8>)>> {
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match decode_index(key, &bytes) {
        Ok(index) => Ok(Some((index, bytes))),
        Err(error) => {
            journal::error(&format!("{} is damaged: {error:#}", path.display()));
            Ok(None)
        }
    }
}

/// Plain size of a blob that opens and authenticates with this key.
fn readable_size(key: &MasterKey, path: &Path) -> Option<u64> {
    let opened = File::open(path)
        .map_err(anyhow::Error::from)
        .and_then(|file| {
            let size = repair::plain_size(file.metadata()?.len()).context("blob is too short")?;
            BlobReader::open(file, key, size)?.read_chunk(0)?;
            Ok(size)
        });
    match opened {
        Ok(size) => Some(size),
        Err(error) => {
            journal::error(&format!("{} stays unlisted: {error:#}", path.display()));
            None
        }
    }
}

/// Cleanup after a failed or finished operation; a file already gone is fine.
pub fn remove_leftover(path: &Path) {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            journal::error(&format!("could not remove {}: {error}", path.display()));
        }
        _ => {}
    }
}

/// Like `remove_leftover`, but the bytes are overwritten with zeros first. A blob left behind is
/// no longer listed, so the next unlock wipes it.
fn wipe_leftover(path: &Path) {
    match repair::wipe_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            journal::error(&format!("could not wipe {}: {error}", path.display()));
        }
        _ => {}
    }
}

/// Moves a damaged file to `<name>.bad`; false, logged, when that fails.
fn set_aside(path: &Path) -> bool {
    let mut aside = OsString::from(path.as_os_str());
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
            journal::error(&format!(
                "could not clean {}: {error}",
                entry.part.display()
            ));
            true
        }
    }
}

fn read_up_to_chunk(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::with_capacity(CHUNK_SIZE);
    input
        .by_ref()
        .take(CHUNK_SIZE as u64)
        .read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn encrypt_file(
    key: &MasterKey,
    source: &Path,
    target: &Path,
    progress: &mut dyn FnMut(u64),
) -> anyhow::Result<u64> {
    let mut input =
        File::open(source).with_context(|| format!("cannot open {}", source.display()))?;
    let mut writer = BlobWriter::new(BufWriter::new(File::create(target)?), key)?;
    let mut current = read_up_to_chunk(&mut input)?;
    loop {
        let next = if current.len() == CHUNK_SIZE {
            read_up_to_chunk(&mut input)?
        } else {
            Vec::new()
        };
        let last = next.is_empty();
        writer.write_chunk(&current, last)?;
        progress(current.len() as u64);
        if last {
            break;
        }
        current = next;
    }
    let (buffered, size) = writer.finish()?;
    buffered
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(size)
}

impl Vault {
    pub fn new(root: PathBuf, kdf: KdfParams) -> Self {
        Self {
            root,
            kdf,
            session: Mutex::new(None),
            header_change: Mutex::new(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn exists_at(root: &Path) -> bool {
        root.join(HEADER_FILE).is_file()
    }

    pub fn is_initialized(&self) -> bool {
        Self::exists_at(&self.root)
    }

    fn session(&self) -> Result<MutexGuard<'_, Option<Session>>, VaultError> {
        self.session
            .lock()
            .map_err(|_| VaultError::Internal(anyhow!("vault state lock poisoned")))
    }

    pub fn is_unlocked(&self) -> Result<bool, VaultError> {
        Ok(self.session()?.is_some())
    }

    fn blob_path(&self, id: &NodeId) -> PathBuf {
        self.root.join(BLOBS_DIR).join(id.as_str())
    }

    fn thumbnail_path(&self, id: &NodeId) -> PathBuf {
        self.root.join(THUMBS_DIR).join(id.as_str())
    }

    fn staging_path(&self, id: &NodeId) -> PathBuf {
        self.blob_path(id).with_extension(STAGING_EXTENSION)
    }

    fn meta_path(&self, id: &NodeId) -> PathBuf {
        self.blob_path(id).with_extension(META_EXTENSION)
    }

    fn write_index(&self, key: &MasterKey, index: &Index) -> Result<(), VaultError> {
        save_index(&self.root, key, index)
    }

    /// Writes the header and a copy of it as `vault.json.bak`. Returns the copy's path when it
    /// could be neither updated nor removed: it then still opens with the previous secrets.
    fn write_header(&self, header: &Header) -> Result<Option<PathBuf>, VaultError> {
        let bytes = serde_json::to_vec_pretty(header)?;
        let path = self.root.join(HEADER_FILE);
        self.heal_header_copy();
        write_atomic(&path, &bytes)?;
        // The change is saved by now; a stale copy must not keep the previous secrets working.
        let copy = backup_of(&path);
        update_header_copy(&copy, &bytes);
        Ok(is_stale_copy(&copy, &bytes).then_some(copy))
    }

    /// Self-heal of a header copy that an earlier write could not update: it gets the header's
    /// bytes, or is removed. `vault.json` itself is never written here. Callers hold the header
    /// lock and the writer lock, so no other window writes the header meanwhile.
    // shortcut: unlock opens only the password slot, so a recovery slot damaged on disk in
    // vault.json is copied over a good .bak; check both slots if such damage is ever reported.
    fn heal_header_copy(&self) {
        let path = self.root.join(HEADER_FILE);
        let copy = backup_of(&path);
        let Some(bytes) = read_header_bytes(&path) else {
            return;
        };
        if !is_stale_copy(&copy, &bytes) {
            return;
        }
        // Read again right before replacing the copy: it must get the header as it is now.
        let Some(current) = read_header_bytes(&path) else {
            return;
        };
        if current == bytes && is_stale_copy(&copy, &current) {
            update_header_copy(&copy, &current);
        }
    }

    /// `vault.json.bak` while it differs from `vault.json`: it still opens with the secrets it
    /// was written with.
    pub fn stale_header_copy(&self) -> Result<Option<PathBuf>, VaultError> {
        let _changing = self.header_change()?;
        let path = self.root.join(HEADER_FILE);
        let copy = backup_of(&path);
        Ok(is_stale_copy(&copy, &fs::read(&path)?).then_some(copy))
    }

    /// The writer lock for a header change made while locked; an unlocked vault already holds it.
    fn writer_lock_while_locked(&self) -> Result<Option<File>, VaultError> {
        if self.is_unlocked()? {
            return Ok(None);
        }
        acquire_writer_lock(&self.root).map(Some)
    }

    fn read_header(&self) -> Result<Header, VaultError> {
        let bytes = match fs::read(self.root.join(HEADER_FILE)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(VaultError::NotInitialized);
            }
            other => other?,
        };
        let header: Header = serde_json::from_slice(&bytes)?;
        if header.version != FORMAT_VERSION {
            return Err(VaultError::Internal(anyhow!(
                "vault format {} is not supported",
                header.version
            )));
        }
        Ok(header)
    }

    /// Loads `index.bin`, else an unfinished save, else the previous save.
    fn read_index(&self, key: &MasterKey) -> Result<Index, VaultError> {
        let path = self.root.join(INDEX_FILE);
        if let Some((index, _)) = load_index(key, &path)? {
            return Ok(index);
        }
        for older in [path.with_extension("tmp"), backup_of(&path)] {
            if let Some((index, bytes)) = load_index(key, &older)? {
                journal::error(&format!("vault index restored from {}", older.display()));
                // Put the good copy back first, so the next save keeps it as the backup.
                write_synced(&path, &bytes)?;
                return Ok(index);
            }
        }
        Err(VaultError::Internal(anyhow!(
            "the vault index and its backup are both unreadable"
        )))
    }

    /// Wraps a new master key with the password and a new recovery key, and writes the header.
    fn write_new_header(
        &self,
        password: &str,
        key: &MasterKey,
    ) -> Result<Zeroizing<String>, VaultError> {
        let (recovery, recovery_key) = self.new_recovery_slot(key)?;
        // A stale copy left in the folder is reported by the status once unlocked.
        self.write_header(&Header {
            version: FORMAT_VERSION,
            password: KeySlot::seal(password, key, self.kdf)?,
            recovery: Some(recovery),
        })?;
        Ok(recovery_key)
    }

    fn new_recovery_slot(
        &self,
        key: &MasterKey,
    ) -> Result<(KeySlot, Zeroizing<String>), VaultError> {
        let recovery_key = recovery::format(&*recovery::generate()?);
        Ok((KeySlot::seal(&recovery_key, key, self.kdf)?, recovery_key))
    }

    fn header_change(&self) -> Result<MutexGuard<'_, ()>, VaultError> {
        self.header_change
            .lock()
            .map_err(|_| VaultError::Internal(anyhow!("vault header lock poisoned")))
    }

    fn require_unlocked(&self) -> Result<(), VaultError> {
        if self.is_unlocked()? {
            Ok(())
        } else {
            Err(VaultError::Locked)
        }
    }

    /// Wraps the same vault key with the new password, so no file is encrypted again.
    /// Returns the header copy that still opens with the previous password, if any.
    pub fn change_password(
        &self,
        current: &str,
        password: &str,
    ) -> Result<Option<PathBuf>, VaultError> {
        self.require_unlocked()?;
        check_strength(password)?;
        let _changing = self.header_change()?;
        let mut header = self.read_header()?;
        let key = header.password.open(current)?;
        header.password = KeySlot::seal(password, &key, self.kdf)?;
        self.write_header(&header)
    }

    /// Returns a new recovery key; the previous one stops working, except in the header copy
    /// returned with it, which could be neither updated nor removed.
    pub fn replace_recovery_key(
        &self,
        password: &str,
    ) -> Result<(Zeroizing<String>, Option<PathBuf>), VaultError> {
        self.require_unlocked()?;
        let _changing = self.header_change()?;
        let mut header = self.read_header()?;
        let key = header.password.open(password)?;
        let (slot, recovery_key) = self.new_recovery_slot(&key)?;
        header.recovery = Some(slot);
        let stale_copy = self.write_header(&header)?;
        Ok((recovery_key, stale_copy))
    }

    /// Sets a new password with the recovery key. A wrong key fails like a wrong password; a vault
    /// open in another window is refused.
    pub fn recover_password(&self, recovery_key: &str, password: &str) -> Result<(), VaultError> {
        check_strength(password)?;
        let canonical = recovery::format(&*recovery::parse(recovery_key)?);
        let _changing = self.header_change()?;
        // Another window must not unlock, and heal the copy, while the header changes.
        let _writer_lock = self.writer_lock_while_locked()?;
        let mut header = self.read_header()?;
        let key = header
            .recovery
            .as_ref()
            .ok_or(VaultError::WrongPassword)?
            .open(&canonical)?;
        header.password = KeySlot::seal(password, &key, self.kdf)?;
        // The unlock that follows heals a stale copy or reports it in the status.
        self.write_header(&header)?;
        Ok(())
    }

    pub fn has_recovery_key(&self) -> Result<bool, VaultError> {
        Ok(self.read_header()?.recovery.is_some())
    }

    /// Returns the recovery key, which is shown once and never stored in plain text.
    pub fn create(&self, password: &str) -> Result<Zeroizing<String>, VaultError> {
        check_strength(password)?;
        if self.is_unlocked()? {
            return Err(VaultError::AlreadyInitialized);
        }
        fs::create_dir_all(self.root.join(BLOBS_DIR))?;
        fs::create_dir_all(self.root.join(THUMBS_DIR))?;
        // Lock first: two windows must not both find the folder empty and create a vault in it.
        let writer_lock = acquire_writer_lock(&self.root)?;
        if self.is_initialized() {
            return Err(VaultError::AlreadyInitialized);
        }
        let key = MasterKey::generate()?;
        let index = Index::default();
        self.write_index(&key, &index)?;
        let recovery_key = self.write_new_header(password, &key)?;
        *self.session()? = Some(Session {
            key,
            index,
            pending_exports: Some(Vec::new()),
            _writer_lock: writer_lock,
        });
        Ok(recovery_key)
    }

    /// Unlocking an unlocked vault changes nothing: an import may be running in it.
    pub fn unlock(&self, password: &str) -> Result<(), VaultError> {
        let key = self.read_header()?.password.open(password)?;
        if self.is_unlocked()? {
            return Ok(());
        }
        let writer_lock = acquire_writer_lock(&self.root)?;
        let changing = self.header_change()?;
        self.heal_header_copy();
        drop(changing);
        let loaded = self.read_index(&key)?;
        let index = self.repair(&key, loaded);
        let pending_exports = self.clean_interrupted_exports(&key);
        *self.session()? = Some(Session {
            key,
            index,
            pending_exports,
            _writer_lock: writer_lock,
        });
        Ok(())
    }

    fn write_pending_exports(
        &self,
        key: &MasterKey,
        pending: &[PendingExport],
    ) -> Result<(), VaultError> {
        let bytes = export_list::encode(key, pending)?;
        Ok(write_atomic(&self.root.join(EXPORTS_FILE), &bytes)?)
    }

    /// The saved list; `None` when it cannot be read, so exports pause rather than lose it.
    /// A damaged list is set aside as `exports.bin.bad` and a fresh one starts.
    fn load_pending_exports(&self, key: &MasterKey) -> Option<Vec<PendingExport>> {
        let path = self.root.join(EXPORTS_FILE);
        let bytes = match fs::read(&path) {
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
    fn clean_interrupted_exports(&self, key: &MasterKey) -> Option<Vec<PendingExport>> {
        let pending = self.load_pending_exports(key)?;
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
        let mut guard = self.session()?;
        let session = guard.as_mut().ok_or(VaultError::Locked)?;
        let mut next = session
            .pending_exports
            .clone()
            .ok_or_else(|| VaultError::Rejected(EXPORTS_PAUSED.to_owned()))?;
        change(&mut next);
        self.write_pending_exports(&session.key, &next)?;
        session.pending_exports = Some(next);
        Ok(())
    }

    /// Records files about to be written outside the vault, before any of them exists.
    pub fn begin_export(&self, entry: &PendingExport) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| pending.push(entry.clone()))
    }

    /// Lists `to` in place of `from`, when the reserved name turned out to be another one.
    pub fn move_export(&self, from: &PendingExport, to: &PendingExport) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| {
            pending.retain(|listed| listed != from);
            pending.push(to.clone());
        })
    }

    /// Forgets files that were renamed into place or cleaned up.
    pub fn end_export(&self, entry: &PendingExport) -> Result<(), VaultError> {
        self.change_pending_exports(|pending| pending.retain(|listed| listed != entry))
    }

    #[cfg(test)]
    pub fn pending_exports(&self) -> Result<Vec<PendingExport>, VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.pending_exports.clone().unwrap_or_default())
    }

    /// Dropping the session closes the lock file, which releases the writer lock.
    pub fn lock(&self) -> Result<(), VaultError> {
        *self.session()? = None;
        Ok(())
    }

    /// Unlock-time repair, before anyone can change the index; a failure never blocks unlocking.
    /// The index may be older than the blobs (a vault folder restored from a backup), so an
    /// unlisted blob is wiped only when the index says it was deleted for good.
    fn repair(&self, key: &MasterKey, index: Index) -> Index {
        self.promote_listed_staging(&index);
        self.remove_interrupted_writes(&index);
        let mut repaired = index.clone();
        if let Err(error) = self.settle_unlisted_blobs(key, &mut repaired) {
            journal::error(&format!("could not settle unlisted blobs: {error}"));
        }
        self.wipe_orphan_sidecars(&repaired);
        repaired.forget_purged(|id| self.blob_path(id).exists() || self.meta_path(id).exists());
        if repaired == index {
            return index;
        }
        match self.write_index(key, &repaired) {
            Ok(()) => repaired,
            Err(error) => {
                journal::error(&format!("could not save the repaired index: {error}"));
                index
            }
        }
    }

    /// Ids of `blobs/<id>[.<extension>]` files the index does not list.
    fn unlisted(&self, extension: &str, index: &Index) -> io::Result<Vec<NodeId>> {
        let named = repair::ids_named(&self.root.join(BLOBS_DIR), extension)?;
        Ok(named
            .into_iter()
            .filter(|id| index.get(id).is_err())
            .collect())
    }

    /// A staged blob the index lists was committed, but its rename after the save never ran.
    fn promote_listed_staging(&self, index: &Index) {
        match repair::ids_named(&self.root.join(BLOBS_DIR), STAGING_EXTENSION) {
            Ok(staged) => {
                for id in staged.iter().filter(|id| index.get(id).is_ok()) {
                    if let Err(error) = self.promote(id) {
                        journal::error(&format!(
                            "blob {} stays staged until the next unlock: {error}",
                            id.as_str()
                        ));
                    }
                }
            }
            Err(error) => journal::error(&format!("could not look for staged blobs: {error}")),
        }
    }

    /// Gives a committed blob its final name; a failure leaves it staged, and listed, so the
    /// next unlock tries again and never removes it.
    fn promote(&self, id: &NodeId) -> io::Result<()> {
        fs::rename(self.staging_path(id), self.blob_path(id))
    }

    /// An unlisted blob deleted for good is wiped; any other is listed under "Recovered".
    fn settle_unlisted_blobs(&self, key: &MasterKey, index: &mut Index) -> Result<(), VaultError> {
        let (purged, lost): (Vec<NodeId>, Vec<NodeId>) = self
            .unlisted("", index)?
            .into_iter()
            .partition(|id| index.is_purged(id));
        for id in &purged {
            self.wipe_item_files(id);
        }
        if !purged.is_empty() {
            journal::error(&format!(
                "wiped {} blobs of files deleted for good",
                purged.len()
            ));
        }
        let recovered = self.recover_unlisted_blobs(key, index, lost)?;
        if recovered > 0 {
            journal::error(&format!(
                "listed {recovered} unlisted files under \u{201c}{RECOVERED_FOLDER}\u{201d}"
            ));
        }
        Ok(())
    }

    /// An unlisted sidecar without its blob belongs to an import that never committed.
    fn wipe_orphan_sidecars(&self, index: &Index) {
        match self.unlisted(META_EXTENSION, index) {
            Ok(orphans) => {
                for id in orphans.iter().filter(|id| !self.blob_path(id).exists()) {
                    wipe_leftover(&self.meta_path(id));
                }
            }
            Err(error) => journal::error(&format!("could not look for sidecars: {error}")),
        }
    }

    /// Overwrites with zeros, then removes, everything a file keeps in the vault folder.
    fn wipe_item_files(&self, id: &NodeId) {
        for path in [
            self.blob_path(id),
            self.meta_path(id),
            self.thumbnail_path(id),
        ] {
            wipe_leftover(&path);
        }
    }

    /// Removes unfinished writes, except a staged blob the index lists: it is a committed file.
    fn remove_interrupted_writes(&self, index: &Index) {
        let listed_staging = |path: &Path| {
            path.extension() == Some(OsStr::new(STAGING_EXTENSION))
                && path
                    .file_stem()
                    .and_then(OsStr::to_str)
                    .and_then(|stem| NodeId::try_from(stem.to_owned()).ok())
                    .is_some_and(|id| index.get(&id).is_ok())
        };
        for directory in [
            self.root.clone(),
            self.root.join(BLOBS_DIR),
            self.root.join(THUMBS_DIR),
        ] {
            if let Err(error) = repair::remove_temp_files(&directory, listed_staging) {
                journal::error(&format!("could not clean {}: {error}", directory.display()));
            }
        }
    }

    /// Lists blobs the index lost under "Recovered"; a blob is never deleted here.
    fn recover_unlisted_blobs(
        &self,
        key: &MasterKey,
        index: &mut Index,
        unlisted: Vec<NodeId>,
    ) -> Result<usize, VaultError> {
        let readable: Vec<UnlistedBlob> = unlisted
            .into_iter()
            .filter_map(|id| {
                readable_size(key, &self.blob_path(&id)).map(|size| UnlistedBlob { id, size })
            })
            .collect();
        if readable.is_empty() {
            return Ok(0);
        }
        let time = now()?;
        let folder_path = [RECOVERED_FOLDER.to_owned()];
        let folder =
            index.ensure_folder_path(None, &folder_path, vec![NodeId::generate()?], time)?;
        for blob in &readable {
            let (name, kind, modified) = self.recovered_entry(key, blob, time);
            let id = blob.id.clone();
            index
                .add_file(id.clone(), folder.as_ref(), &name, kind.clone(), modified)
                .or_else(|_| {
                    index.add_file(id.clone(), folder.as_ref(), id.as_str(), kind, time)
                })?;
        }
        Ok(readable.len())
    }

    /// Name, kind and date of a recovered blob: from its sidecar, else its id and `time`.
    fn recovered_entry(
        &self,
        key: &MasterKey,
        blob: &UnlistedBlob,
        time: u64,
    ) -> (String, NodeKind, u64) {
        match self.read_meta(key, &blob.id) {
            Some(meta) => (
                meta.name,
                NodeKind::File {
                    size: blob.size,
                    mime: meta.mime,
                },
                meta.modified,
            ),
            None => (
                blob.id.as_str().to_owned(),
                file_kind(blob.id.as_str(), blob.size),
                time,
            ),
        }
    }

    /// The sidecar of `id`; `None` when it is missing, or unreadable, which is logged.
    fn read_meta(&self, key: &MasterKey, id: &NodeId) -> Option<BlobMeta> {
        let path = self.meta_path(id);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                journal::error(&format!("could not read {}: {error}", path.display()));
                return None;
            }
        };
        blob_meta::decode(key, &bytes)
            .inspect_err(|error| {
                journal::error(&format!("{} is damaged: {error:#}", path.display()));
            })
            .ok()
    }

    /// The vault key and a copy of the index, for a job that reads the vault on its own thread.
    fn snapshot(&self) -> Result<(MasterKey, Index), VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok((session.key.clone(), session.index.clone()))
    }

    pub fn nodes(&self) -> Result<Vec<Node>, VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.index.nodes().cloned().collect())
    }

    /// What exporting `ids` writes; a trashed item is not found.
    pub fn export_plan(&self, ids: &[NodeId]) -> Result<Vec<ExportItem>, VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.index.export_plan(ids)?)
    }

    /// Applies a change to a copy of the index and keeps it only once it is saved.
    fn mutate<T>(
        &self,
        change: impl FnOnce(&mut Index) -> Result<T, IndexError>,
    ) -> Result<T, VaultError> {
        let mut guard = self.session()?;
        let session = guard.as_mut().ok_or(VaultError::Locked)?;
        let mut next = session.index.clone();
        let result = change(&mut next)?;
        if next != session.index {
            self.write_index(&session.key, &next)?;
            session.index = next;
        }
        Ok(result)
    }

    pub fn create_folder(&self, parent: Option<&NodeId>, name: &str) -> Result<Node, VaultError> {
        let (id, time) = (NodeId::generate()?, now()?);
        self.mutate(|index| index.create_folder(id, parent, name, time))
    }

    /// Creates every missing folder of every path in one index write.
    pub fn ensure_folder_paths(
        &self,
        parent: Option<&NodeId>,
        paths: &[Vec<String>],
    ) -> Result<Vec<Result<Option<NodeId>, IndexError>>, VaultError> {
        let time = now()?;
        let fresh_ids = paths
            .iter()
            .map(|segments| segments.iter().map(|_| NodeId::generate()).collect())
            .collect::<anyhow::Result<Vec<Vec<NodeId>>>>()?;
        self.mutate(|index| {
            Ok(paths
                .iter()
                .zip(fresh_ids)
                .map(|(segments, ids)| index.ensure_folder_path(parent, segments, ids, time))
                .collect())
        })
    }

    pub fn rename(&self, id: &NodeId, name: &str) -> Result<Node, VaultError> {
        self.mutate(|index| index.rename(id, name))
    }

    pub fn move_nodes(&self, ids: &[NodeId], parent: Option<&NodeId>) -> Result<(), VaultError> {
        self.mutate(|index| ids.iter().try_for_each(|id| index.move_node(id, parent)))
    }

    pub fn trash(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        let time = now()?;
        self.mutate(|index| index.trash(ids, time))
    }

    pub fn restore(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        self.mutate(|index| index.restore(ids))
    }

    /// Deletes trashed items for good: blobs, sidecars and thumbnails are overwritten with zeros,
    /// then removed. The index keeps their ids, so the next unlock wipes whatever is left.
    pub fn purge(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        for id in self.mutate(|index| index.purge(ids))? {
            self.wipe_item_files(&id);
        }
        Ok(())
    }

    fn key(&self) -> Result<MasterKey, VaultError> {
        Ok(self
            .session()?
            .as_ref()
            .ok_or(VaultError::Locked)?
            .key
            .clone())
    }

    fn key_and_file(&self, id: &NodeId) -> Result<(MasterKey, FileInfo), VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        let node = session.index.get(id)?;
        match &node.kind {
            NodeKind::File { size, mime } => Ok((
                session.key.clone(),
                FileInfo {
                    name: node.name.clone(),
                    size: *size,
                    mime: mime.clone(),
                },
            )),
            NodeKind::Folder => Err(VaultError::Rejected(
                "A folder has no content to read.".to_owned(),
            )),
        }
    }

    /// Encrypts `source` into a staged blob and authenticates every chunk of it. The blob keeps
    /// its staging name until `commit_files` lists it, so an unlock in between may wipe it.
    pub fn stage_file(
        &self,
        source: &Path,
        progress: &mut dyn FnMut(u64),
    ) -> Result<StagedFile, VaultError> {
        let key = self.key()?;
        let id = NodeId::generate()?;
        let staging = self.staging_path(&id);
        let sealed = encrypt_file(&key, source, &staging, progress).and_then(|size| {
            BlobReader::open(File::open(&staging)?, &key, size)?.verify_all()?;
            Ok(size)
        });
        match sealed {
            Ok(size) => Ok(StagedFile { id, size }),
            Err(error) => {
                remove_leftover(&staging);
                Err(error.into())
            }
        }
    }

    /// Lists staged files in the index with one write, then gives their blobs the final name;
    /// a rejected file's blob and sidecar are removed. A file whose blob keeps its staging name
    /// fails, so its original is kept; the next unlock finishes it.
    pub fn commit_files(
        &self,
        files: Vec<NewFile>,
    ) -> Result<Vec<Result<Node, VaultError>>, VaultError> {
        let ids: Vec<NodeId> = files.iter().map(|file| file.staged.id.clone()).collect();
        let committed = now().and_then(|time| {
            self.write_sidecars(&files, time)?;
            self.list_files(files, time)
        });
        let results = match committed {
            Ok(results) => results,
            Err(error) => {
                for id in &ids {
                    self.discard_staged(id);
                }
                return Err(error);
            }
        };
        let mut unrenamed = Vec::new();
        let outcomes = ids
            .iter()
            .zip(results)
            .map(|(id, listed)| {
                let outcome = self.settle_commit(id, listed);
                if matches!(outcome, Err(VaultError::Rejected(_))) {
                    unrenamed.push(id.clone());
                }
                outcome
            })
            .collect();
        self.unlist(&unrenamed);
        Ok(outcomes)
    }

    fn discard_staged(&self, id: &NodeId) {
        remove_leftover(&self.staging_path(id));
        remove_leftover(&self.meta_path(id));
    }

    /// A listed file whose blob kept its staging name fails: its original stays on disk.
    fn settle_commit(
        &self,
        id: &NodeId,
        listed: Result<Node, IndexError>,
    ) -> Result<Node, VaultError> {
        let node = listed.inspect_err(|_| self.discard_staged(id))?;
        self.promote(id).map_err(|error| {
            journal::error(&format!(
                "blob {} kept its staging name: {error}",
                id.as_str()
            ));
            VaultError::Rejected(format!("{NOT_SAVED} ({error})"))
        })?;
        Ok(node)
    }

    /// Takes failed files out of the index again, then removes their staged blobs. If that save
    /// fails they stay listed, and the next unlock gives their blobs the final name.
    fn unlist(&self, ids: &[NodeId]) {
        if ids.is_empty() {
            return;
        }
        match self.mutate(|index| index.unlist(ids)) {
            Ok(()) => ids.iter().for_each(|id| self.discard_staged(id)),
            Err(error) => journal::error(&format!("failed imports stay listed: {error}")),
        }
    }

    /// Written before the index save, so a listed blob always has its name next to it.
    fn write_sidecars(&self, files: &[NewFile], time: u64) -> Result<(), VaultError> {
        let key = self.key()?;
        for file in files {
            let meta = BlobMeta {
                name: file.name.clone(),
                mime: mime_of(&file.name),
                modified: modified_secs(file, time),
                size: file.staged.size,
            };
            write_atomic(
                &self.meta_path(&file.staged.id),
                &blob_meta::encode(&key, &meta)?,
            )?;
        }
        Ok(())
    }

    fn list_files(
        &self,
        files: Vec<NewFile>,
        time: u64,
    ) -> Result<Vec<Result<Node, IndexError>>, VaultError> {
        self.mutate(|index| {
            let added = files.into_iter().map(|file| {
                let kind = file_kind(&file.name, file.staged.size);
                let modified = modified_secs(&file, time);
                let parent = file.parent.as_ref();
                index.add_file(file.staged.id, parent, &file.name, kind, modified)
            });
            Ok(added.collect::<Vec<_>>())
        })
    }

    pub fn open_file(&self, id: &NodeId) -> Result<(BlobReader<File>, FileInfo), VaultError> {
        let (key, info) = self.key_and_file(id)?;
        let reader = BlobReader::open(File::open(self.blob_path(id))?, &key, info.size)?;
        Ok((reader, info))
    }

    /// Returns the stored thumbnail, making one from the image itself when possible.
    pub fn thumbnail(&self, id: &NodeId) -> Result<Option<Vec<u8>>, VaultError> {
        let (key, info) = self.key_and_file(id)?;
        let path = self.thumbnail_path(id);
        match fs::read(&path) {
            Ok(blob) => return Ok(Some(decrypt_bytes(&key, &blob)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let can_render = THUMBNAIL_SOURCE_TYPES.contains(&info.mime.as_str())
            && info.size > 0
            && info.size <= MAX_THUMBNAIL_SOURCE_BYTES;
        if !can_render {
            return Ok(None);
        }
        let source = Zeroizing::new(
            BlobReader::open(File::open(self.blob_path(id))?, &key, info.size)?
                .read_range(0, info.size - 1)?,
        );
        match thumbnail::from_image_bytes(&source) {
            Ok(jpeg) => {
                write_atomic(&path, &encrypt_bytes(&key, &jpeg)?)?;
                Ok(Some(jpeg))
            }
            Err(error) => {
                journal::error(&format!("no thumbnail for item {}: {error}", id.as_str()));
                Ok(None)
            }
        }
    }

    pub fn store_thumbnail(&self, id: &NodeId, image: &[u8]) -> Result<(), VaultError> {
        let (key, _) = self.key_and_file(id)?;
        let jpeg = Zeroizing::new(thumbnail::from_image_bytes(image).map_err(|error| {
            VaultError::Rejected(format!("The thumbnail is not a valid image: {error}"))
        })?);
        Ok(write_atomic(
            &self.thumbnail_path(id),
            &encrypt_bytes(&key, &jpeg)?,
        )?)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::crypto::to_hex;

    pub type TestResult = Result<(), Box<dyn std::error::Error>>;

    pub const FAST_KDF: KdfParams = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };
    pub const PASSWORD: &str = "correct horse battery staple";

    /// A scratch directory removed when the test ends.
    pub struct ScratchDir(pub PathBuf);

    impl ScratchDir {
        pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let path = std::env::temp_dir()
                .join(format!("fortress-test-{}", to_hex(&random_bytes::<8>()?)));
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                eprintln!("could not remove {}: {error}", self.0.display());
            }
        }
    }

    pub fn new_vault(scratch: &ScratchDir) -> Result<Vault, Box<dyn std::error::Error>> {
        let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        vault.create(PASSWORD)?;
        Ok(vault)
    }

    pub fn import(
        vault: &Vault,
        scratch: &ScratchDir,
        name: &str,
        content: &[u8],
    ) -> Result<Node, Box<dyn std::error::Error>> {
        let source = scratch.0.join(name);
        fs::write(&source, content)?;
        let staged = vault.stage_file(&source, &mut |_| {})?;
        let mut results = vault.commit_files(vec![NewFile {
            parent: None,
            name: name.to_owned(),
            staged,
            modified: None,
        }])?;
        Ok(results.pop().ok_or("nothing committed")??)
    }

    #[test]
    fn create_with_a_short_password_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            vault.create("too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    fn is_rejected_as(result: &Result<impl Sized, VaultError>, reason: &str) -> bool {
        matches!(result, Err(VaultError::Rejected(message)) if message == reason)
    }

    #[test]
    fn create_with_one_repeated_character_is_rejected() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let result = vault.create("zzzzzzzzzzzzzzzz");
        assert!(is_rejected_as(&result, password::PATTERN));
        assert!(!vault.is_initialized());
        Ok(())
    }

    #[test]
    fn change_password_to_a_falling_run_is_rejected() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let result = vault.change_password(PASSWORD, "zyxwvutsrqponmlk");
        assert!(is_rejected_as(&result, password::PATTERN));
        Ok(())
    }

    #[test]
    fn recover_password_to_a_straight_run_is_rejected() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let recovery_key = vault.create(PASSWORD)?;
        vault.lock()?;
        let result = vault.recover_password(&recovery_key, "abcdefghijklmnopq");
        assert!(is_rejected_as(&result, password::PATTERN));
        Ok(())
    }

    /// The rules only apply to new passwords: a vault made before them keeps opening.
    #[test]
    fn unlock_with_a_password_the_rules_now_refuse_still_works() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let weak = "aaaaaaaaaaaaaaaa";
        let mut header = vault.read_header()?;
        let key = header.password.open(PASSWORD)?;
        header.password = KeySlot::seal(weak, &key, FAST_KDF)?;
        vault.write_header(&header)?;
        vault.lock()?;
        let reopened = Vault::new(scratch.0.join("vault"), FAST_KDF);
        reopened.unlock(weak)?;
        assert!(reopened.is_unlocked()?);
        Ok(())
    }

    #[test]
    fn create_twice_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.create(PASSWORD),
            Err(VaultError::AlreadyInitialized)
        ));
        Ok(())
    }

    #[test]
    fn unlock_with_a_wrong_password_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?;
        let reopened = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            reopened.unlock("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn unlock_without_a_vault_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = Vault::new(scratch.0.join("missing"), FAST_KDF);
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::NotInitialized)
        ));
        Ok(())
    }

    #[test]
    fn nodes_while_locked_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(vault.nodes(), Err(VaultError::Locked)));
        Ok(())
    }

    #[test]
    fn import_file_then_reopen_returns_the_same_content() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"hello vault")?;
        vault.lock()?;
        let reopened = Vault::new(scratch.0.join("vault"), FAST_KDF);
        reopened.unlock(PASSWORD)?;
        let (mut reader, info) = reopened.open_file(&node.id)?;
        assert_eq!(
            (info.name.as_str(), info.mime.as_str()),
            ("notes.txt", "text/plain")
        );
        assert_eq!(reader.read_range(0, info.size - 1)?, b"hello vault");
        Ok(())
    }

    #[test]
    fn import_file_does_not_store_plaintext() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "secret.txt", b"plaintext marker 4242")?;
        let stored = fs::read(vault.blob_path(&node.id))?;
        assert!(
            !stored
                .windows(21)
                .any(|window| window == b"plaintext marker 4242")
        );
        Ok(())
    }

    #[test]
    fn stage_missing_source_fails_and_leaves_no_blob() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert!(
            vault
                .stage_file(&scratch.0.join("ghost.txt"), &mut |_| {})
                .is_err()
        );
        assert_eq!(
            fs::read_dir(scratch.0.join("vault").join(BLOBS_DIR))?.count(),
            0
        );
        Ok(())
    }

    #[test]
    fn commit_with_an_invalid_name_rejects_only_that_file() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let source = scratch.0.join("a.txt");
        fs::write(&source, b"a")?;
        let good = vault.stage_file(&source, &mut |_| {})?;
        let bad = vault.stage_file(&source, &mut |_| {})?;
        let bad_blob = vault.staging_path(&bad.id);
        let results = vault.commit_files(vec![
            NewFile {
                parent: None,
                name: "a.txt".to_owned(),
                staged: good,
                modified: None,
            },
            NewFile {
                parent: None,
                name: "../a.txt".to_owned(),
                staged: bad,
                modified: None,
            },
        ])?;
        assert_eq!((results[0].is_ok(), results[1].is_err()), (true, true));
        assert!(!bad_blob.exists());
        Ok(())
    }

    #[test]
    fn trash_keeps_the_blob_listed_through_the_unlock_repair() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"later")?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        let (mut reader, _) = vault.open_file(&node.id)?;
        assert_eq!(reader.read_chunk(0)?, b"later");
        assert!(vault.nodes()?.iter().all(|listed| listed.trashed.is_some()));
        Ok(())
    }

    #[test]
    fn purge_removes_the_blob_and_the_thumbnail() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"bye")?;
        fs::write(vault.thumbnail_path(&node.id), b"thumbnail")?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        assert!(!vault.blob_path(&node.id).exists());
        assert!(!vault.thumbnail_path(&node.id).exists());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn purge_of_an_item_not_in_the_trash_is_refused_and_keeps_the_blob() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"stay")?;
        assert!(matches!(
            vault.purge(std::slice::from_ref(&node.id)),
            Err(VaultError::Index(IndexError::NotFound))
        ));
        assert!(vault.blob_path(&node.id).exists());
        Ok(())
    }

    /// An export into `scratch/SecretDestination`, recorded as begun.
    fn begun_export(
        vault: &Vault,
        scratch: &ScratchDir,
    ) -> Result<PendingExport, Box<dyn std::error::Error>> {
        let folder = scratch.0.join("SecretDestination");
        fs::create_dir_all(&folder)?;
        let entry = PendingExport::start(&folder, "notes.txt")?;
        vault.begin_export(&entry)?;
        Ok(entry)
    }

    fn relock(vault: &Vault) -> TestResult {
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn begin_export_lists_the_files_encrypted_and_end_export_forgets_them() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
        let saved = fs::read(vault.root().join(EXPORTS_FILE))?;
        assert_eq!(vault.pending_exports()?, std::slice::from_ref(&entry));
        assert!(
            !saved
                .windows(17)
                .any(|window| window == b"SecretDestination")
        );
        vault.end_export(&entry)?;
        relock(&vault)?;
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn unlock_after_an_interrupted_export_wipes_the_part_and_the_empty_placeholder() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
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
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        fs::write(&entry.placeholder, b"the user's own file")?;
        relock(&vault)?;
        assert!(!entry.part.exists());
        assert_eq!(fs::read(&entry.placeholder)?, b"the user's own file");
        Ok(())
    }

    #[test]
    fn unlock_after_a_finished_empty_export_keeps_the_exported_file() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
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
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        let held = File::options()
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
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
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
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = PendingExport::start(&scratch.0, "victim.txt")?;
        fs::write(&entry.part, b"not an export")?;
        let plain = serde_json::to_vec(&serde_json::json!({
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
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::create_dir(vault.root().join(EXPORTS_FILE))?;
        vault.unlock(PASSWORD)?;
        let folder = scratch.0.join("Out");
        let refused = vault.begin_export(&PendingExport::start(&folder, "a.txt")?);
        assert!(matches!(refused, Err(VaultError::Rejected(_))));
        assert!(vault.root().join(EXPORTS_FILE).is_dir());
        Ok(())
    }

    #[test]
    fn unlock_whose_list_cannot_be_saved_still_unlocks_and_cleans() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let entry = begun_export(&vault, &scratch)?;
        fs::write(&entry.part, b"plaintext")?;
        vault.lock()?;
        fs::create_dir(vault.root().join("exports.tmp"))?;
        vault.unlock(PASSWORD)?;
        assert!(!entry.part.exists());
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn thumbnail_of_a_text_file_is_none() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"text")?;
        assert_eq!(vault.thumbnail(&node.id)?, None);
        Ok(())
    }

    #[test]
    fn store_thumbnail_with_garbage_is_rejected() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "clip.mp4", b"not really a video")?;
        assert!(matches!(
            vault.store_thumbnail(&node.id, b"garbage"),
            Err(VaultError::Rejected(_))
        ));
        Ok(())
    }

    fn names(vault: &Vault) -> Result<Vec<String>, VaultError> {
        Ok(vault.nodes()?.into_iter().map(|node| node.name).collect())
    }

    #[test]
    fn unlock_while_another_vault_holds_the_lock_is_refused_until_it_locks() -> TestResult {
        let scratch = ScratchDir::new()?;
        let first = new_vault(&scratch)?;
        let second = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let refused = second.unlock(PASSWORD);
        first.lock()?;
        second.unlock(PASSWORD)?;
        assert!(
            matches!(refused, Err(VaultError::Rejected(ref reason)) if reason == OPEN_ELSEWHERE)
        );
        assert!(second.is_unlocked()?);
        Ok(())
    }

    #[test]
    fn unlock_of_an_unlocked_vault_leaves_a_running_import_alone() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let source = scratch.0.join("a.txt");
        fs::write(&source, b"a")?;
        let staged = vault.stage_file(&source, &mut |_| {})?;
        let staging = vault.blob_path(&NodeId::generate()?).with_extension("part");
        fs::write(&staging, b"being encrypted")?;
        vault.unlock(PASSWORD)?;
        let committed = vault.commit_files(vec![NewFile {
            parent: None,
            name: "a.txt".to_owned(),
            staged,
            modified: None,
        }])?;
        assert_eq!((committed.len(), committed[0].is_ok()), (1, true));
        assert!(staging.exists());
        Ok(())
    }

    #[test]
    fn create_while_another_vault_holds_the_lock_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let _first = new_vault(&scratch)?;
        let second = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            second.create(PASSWORD),
            Err(VaultError::Rejected(ref reason)) if reason == OPEN_ELSEWHERE
        ));
        Ok(())
    }

    #[test]
    fn save_keeps_the_previous_index_as_backup_and_no_temp_file() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        let index = vault.root().join(INDEX_FILE);
        let previous = fs::read(&index)?;
        vault.create_folder(None, "Photos")?;
        assert_eq!(fs::read(backup_of(&index))?, previous);
        assert!(!index.with_extension("tmp").exists());
        Ok(())
    }

    #[test]
    fn unlock_with_a_missing_index_uses_the_unfinished_save() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"newest")?;
        vault.lock()?;
        let index = vault.root().join(INDEX_FILE);
        fs::rename(&index, index.with_extension("tmp"))?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["notes.txt"]);
        assert!(index.exists());
        Ok(())
    }

    #[test]
    fn unlock_with_an_index_that_cannot_be_read_fails_without_using_the_backup() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        vault.lock()?;
        let index = vault.root().join(INDEX_FILE);
        fs::remove_file(&index)?;
        fs::create_dir(&index)?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::Internal(_))
        ));
        assert!(!vault.is_unlocked()?);
        Ok(())
    }

    #[test]
    fn create_keeps_a_copy_of_the_header() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let header = vault.root().join(HEADER_FILE);
        assert_eq!(fs::read(backup_of(&header))?, fs::read(header)?);
        Ok(())
    }

    #[test]
    fn unlock_with_a_corrupt_index_uses_and_restores_the_backup() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        vault.create_folder(None, "Lost in the damage")?;
        vault.lock()?;
        let index = vault.root().join(INDEX_FILE);
        fs::write(&index, b"damaged")?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["notes.txt"]);
        assert_eq!(fs::read(&index)?, fs::read(backup_of(&index))?);
        Ok(())
    }

    #[test]
    fn unlock_with_a_corrupt_index_and_no_backup_fails_and_stays_locked() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILE), b"damaged")?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::Internal(_))
        ));
        assert!(!vault.is_unlocked()?);
        Ok(())
    }

    #[test]
    fn unlock_with_a_wrong_password_and_a_corrupt_index_fails_as_wrong_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILE), b"damaged")?;
        assert!(matches!(
            vault.unlock("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    /// Saves once more, then damages the newest index so unlock falls back to the backup.
    fn lose_newest_index(vault: &Vault) -> TestResult {
        vault.create_folder(None, "Newest")?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILE), b"damaged")?;
        Ok(())
    }

    /// The node of `id` and the name of its parent folder.
    fn listed_with_folder(
        vault: &Vault,
        id: &NodeId,
    ) -> Result<(Node, String), Box<dyn std::error::Error>> {
        let nodes = vault.nodes()?;
        let node = nodes
            .iter()
            .find(|node| node.id == *id)
            .ok_or("not listed")?;
        let folder = nodes
            .iter()
            .find(|folder| Some(&folder.id) == node.parent.as_ref())
            .ok_or("not in a folder")?;
        Ok((node.clone(), folder.name.clone()))
    }

    #[test]
    fn unlock_from_an_older_index_keeps_later_imports_under_recovered_with_their_names()
    -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        import(&vault, &scratch, "before.txt", b"in the backup")?;
        let index = vault.root().join(INDEX_FILE);
        let older = fs::read(&index)?;
        let later = import(&vault, &scratch, "after.txt", b"imported after the backup")?;
        vault.lock()?;
        fs::write(&index, &older)?;
        fs::write(backup_of(&index), &older)?;
        vault.unlock(PASSWORD)?;
        let (node, folder) = listed_with_folder(&vault, &later.id)?;
        assert_eq!(
            (node.name.as_str(), folder.as_str(), node.modified),
            ("after.txt", RECOVERED_FOLDER, later.modified)
        );
        assert_eq!(read_back(&vault, &node)?, b"imported after the backup");
        Ok(())
    }

    #[test]
    fn unlock_names_a_recovered_blob_without_a_sidecar_after_its_id() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let source = scratch.0.join("lost.txt");
        fs::write(&source, b"lost bytes")?;
        let id = vault.stage_file(&source, &mut |_| {})?.id;
        fs::rename(vault.staging_path(&id), vault.blob_path(&id))?;
        relock(&vault)?;
        let (node, folder) = listed_with_folder(&vault, &id)?;
        assert_eq!(
            (node.name.as_str(), folder.as_str()),
            (id.as_str(), RECOVERED_FOLDER)
        );
        assert_eq!(read_back(&vault, &node)?, b"lost bytes");
        Ok(())
    }

    #[test]
    fn unlock_from_the_backup_keeps_an_unreadable_unlisted_blob_unlisted() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let stranger = vault.blob_path(&NodeId::generate()?);
        fs::write(&stranger, b"not a blob of this vault")?;
        lose_newest_index(&vault)?;
        vault.unlock(PASSWORD)?;
        assert!(stranger.exists());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn unlock_wipes_a_staged_blob_that_was_never_committed_and_its_sidecar() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let source = scratch.0.join("pending.txt");
        fs::write(&source, b"original still on disk")?;
        let id = vault.stage_file(&source, &mut |_| {})?.id;
        fs::write(vault.meta_path(&id), b"sidecar")?;
        relock(&vault)?;
        assert_eq!(
            (
                vault.staging_path(&id).exists(),
                vault.blob_path(&id).exists(),
                vault.meta_path(&id).exists()
            ),
            (false, false, false)
        );
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn unlock_finishes_a_commit_whose_blob_kept_its_staging_name() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"committed")?;
        fs::rename(vault.blob_path(&node.id), vault.staging_path(&node.id))?;
        relock(&vault)?;
        assert_eq!(read_back(&vault, &node)?, b"committed");
        Ok(())
    }

    #[test]
    fn commit_whose_rename_fails_fails_cleanly_and_leaves_nothing_behind() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let source = scratch.0.join("notes.txt");
        fs::write(&source, b"original")?;
        let staged = vault.stage_file(&source, &mut |_| {})?;
        let id = staged.id.clone();
        // A folder under the final name makes every rename onto it fail.
        fs::create_dir(vault.blob_path(&id))?;
        let results = vault.commit_files(vec![NewFile {
            parent: None,
            name: "notes.txt".to_owned(),
            staged,
            modified: None,
        }])?;
        let listed = names(&vault)?;
        relock(&vault)?;
        assert!(
            matches!(results[0], Err(VaultError::Rejected(ref reason)) if reason.starts_with(NOT_SAVED))
        );
        assert_eq!(listed, Vec::<String>::new());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        assert_eq!(fs::read(&source)?, b"original");
        assert!(!vault.staging_path(&id).exists());
        Ok(())
    }

    #[test]
    fn unlock_keeps_a_listed_staged_blob_it_cannot_rename_and_finishes_it_later() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"committed")?;
        fs::rename(vault.blob_path(&node.id), vault.staging_path(&node.id))?;
        fs::create_dir(vault.blob_path(&node.id))?;
        relock(&vault)?;
        let survived = vault.staging_path(&node.id).exists();
        fs::remove_dir(vault.blob_path(&node.id))?;
        relock(&vault)?;
        assert!(survived);
        assert_eq!(read_back(&vault, &node)?, b"committed");
        Ok(())
    }

    #[test]
    fn unlock_wipes_a_blob_left_by_a_purge_and_then_forgets_its_tombstone() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "deleted.txt", b"must not come back")?;
        let blob = fs::read(vault.blob_path(&node.id))?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        fs::write(vault.blob_path(&node.id), blob)?;
        relock(&vault)?;
        let (_, index) = vault.snapshot()?;
        assert!(!vault.blob_path(&node.id).exists());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        assert!(!index.is_purged(&node.id));
        Ok(())
    }

    #[test]
    fn purge_wipes_the_sidecar_and_keeps_a_tombstone_until_the_next_unlock() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"bye")?;
        assert!(vault.meta_path(&node.id).exists());
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        let (_, index) = vault.snapshot()?;
        assert!(!vault.meta_path(&node.id).exists());
        assert!(index.is_purged(&node.id));
        Ok(())
    }

    #[test]
    fn import_writes_an_encrypted_sidecar_with_the_name() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "Secret plan.txt", b"x")?;
        let sidecar = fs::read(vault.meta_path(&node.id))?;
        let meta = blob_meta::decode(&vault.key()?, &sidecar)?;
        assert_eq!(
            (meta.name.as_str(), meta.mime.as_str(), meta.size),
            ("Secret plan.txt", "text/plain", 1)
        );
        assert!(!sidecar.windows(11).any(|window| window == b"Secret plan"));
        Ok(())
    }

    #[test]
    fn unlock_removes_interrupted_writes() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let id = NodeId::generate()?;
        let staging = vault.blob_path(&id).with_extension("part");
        let thumbnail = vault.thumbnail_path(&id).with_extension("tmp");
        fs::write(&staging, b"half a blob")?;
        fs::write(&thumbnail, b"half a thumbnail")?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!((staging.exists(), thumbnail.exists()), (false, false));
        Ok(())
    }

    const NEW_PASSWORD: &str = "a brand new and longer passphrase";

    fn reopened(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF)
    }

    pub fn read_back(vault: &Vault, node: &Node) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let (mut reader, info) = vault.open_file(&node.id)?;
        Ok(reader.read_range(0, info.size - 1)?)
    }

    #[test]
    fn change_password_opens_the_same_files_with_the_new_password_only() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"kept as is")?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        let reopened = reopened(&scratch);
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        assert_eq!(read_back(&reopened, &node)?, b"kept as is");
        Ok(())
    }

    #[test]
    fn change_password_rewrites_the_header_backup_too() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert_eq!(vault.change_password(PASSWORD, NEW_PASSWORD)?, None);
        vault.lock()?;
        let header = scratch.0.join("vault").join(HEADER_FILE);
        fs::copy(backup_of(&header), &header)?;
        let reopened = reopened(&scratch);
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_with_a_wrong_current_password_fails_and_keeps_the_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.change_password("not the right password at all", NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        vault.lock()?;
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_to_a_short_password_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.change_password(PASSWORD, "too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    #[test]
    fn change_password_while_locked_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(
            vault.change_password(PASSWORD, NEW_PASSWORD),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn recover_with_the_key_from_create_sets_a_new_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = reopened(&scratch);
        let recovery_key = vault.create(PASSWORD)?;
        let node = import(&vault, &scratch, "notes.txt", b"still here")?;
        assert!(vault.has_recovery_key()?);
        vault.lock()?;
        let reopened = reopened(&scratch);
        reopened.recover_password(&recovery_key.to_lowercase(), NEW_PASSWORD)?;
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        assert_eq!(read_back(&reopened, &node)?, b"still here");
        Ok(())
    }

    #[test]
    fn recover_with_another_key_fails_as_a_wrong_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let other_key = recovery::format(&*recovery::generate()?);
        assert!(matches!(
            reopened(&scratch).recover_password(&other_key, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn recover_with_a_garbled_key_is_rejected() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        assert!(matches!(
            reopened(&scratch).recover_password("not-a-key", NEW_PASSWORD),
            Err(VaultError::Rejected(_))
        ));
        Ok(())
    }

    #[test]
    fn replace_recovery_key_makes_the_previous_key_fail() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = reopened(&scratch);
        let first = vault.create(PASSWORD)?;
        let (second, stale_copy) = vault.replace_recovery_key(PASSWORD)?;
        assert_eq!(stale_copy, None);
        vault.lock()?;
        let reopened = reopened(&scratch);
        assert!(matches!(
            reopened.recover_password(&first, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.recover_password(&second, NEW_PASSWORD)?;
        reopened.unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn replace_recovery_key_with_a_wrong_password_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.replace_recovery_key("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn unlock_of_a_header_without_a_recovery_key_works() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let path = scratch.0.join("vault").join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header
            .as_object_mut()
            .ok_or("the header is not an object")?
            .remove("recovery")
            .ok_or("the header has no recovery slot")?;
        fs::write(&path, serde_json::to_vec(&header)?)?;
        let vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert!(!vault.has_recovery_key()?);
        Ok(())
    }

    #[test]
    fn recover_password_without_a_recovery_slot_fails_as_a_wrong_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let path = scratch.0.join("vault").join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header
            .as_object_mut()
            .ok_or("the header is not an object")?
            .remove("recovery");
        fs::write(&path, serde_json::to_vec(&header)?)?;
        let any_key = ["0000"; 13].join("-");
        assert!(matches!(
            reopened(&scratch).recover_password(&any_key, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn recover_password_with_a_short_password_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = reopened(&scratch);
        let recovery_key = vault.create(PASSWORD)?;
        vault.lock()?;
        assert!(matches!(
            reopened(&scratch).recover_password(&recovery_key, "too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    #[test]
    fn change_password_when_the_header_copy_cannot_be_written_succeeds_and_removes_the_copy()
    -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let header = scratch.0.join("vault").join(HEADER_FILE);
        // The copy's own temp file is a folder, so writing the copy fails.
        fs::create_dir(backup_of(&header).with_extension("tmp"))?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        assert!(!backup_of(&header).exists());
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_when_the_stale_header_copy_cannot_be_removed_still_succeeds() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let header = scratch.0.join("vault").join(HEADER_FILE);
        fs::remove_file(backup_of(&header))?;
        // A folder in the copy's place can be neither replaced nor removed as a file.
        fs::create_dir(backup_of(&header))?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        assert!(backup_of(&header).is_dir());
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }

    /// Others may read a file held with this, but nothing may replace or remove it.
    #[cfg(windows)]
    pub const SHARE_READ: u32 = 0x1;
    /// Nothing may even read a file held with this.
    #[cfg(windows)]
    pub const SHARE_NOTHING: u32 = 0x0;

    /// Holds `path` open the way another program can, until the handle closes.
    #[cfg(windows)]
    pub fn hold_open(path: &Path, share_mode: u32) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        File::options().read(true).share_mode(share_mode).open(path)
    }

    /// A locked vault whose header copy differs from the header, as a failed update leaves it.
    fn vault_with_a_stale_header_copy(
        scratch: &ScratchDir,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        new_vault(scratch)?.lock()?;
        let copy = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        fs::write(&copy, b"{\"stale\": true}")?;
        Ok(copy)
    }

    #[test]
    fn unlock_rewrites_a_header_copy_that_differs_from_the_header() -> TestResult {
        let scratch = ScratchDir::new()?;
        let copy = vault_with_a_stale_header_copy(&scratch)?;
        let vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        let header = fs::read(scratch.0.join("vault").join(HEADER_FILE))?;
        assert_eq!(fs::read(&copy)?, header);
        assert_eq!(vault.stale_header_copy()?, None);
        Ok(())
    }

    #[test]
    fn unlock_leaves_a_header_copy_identical_to_the_header() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let copy = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        // A rewrite would fail on this folder and then remove the copy.
        fs::create_dir(copy.with_extension("tmp"))?;
        reopened(&scratch).unlock(PASSWORD)?;
        assert!(copy.is_file());
        Ok(())
    }

    #[test]
    fn unlock_removes_a_differing_header_copy_it_cannot_rewrite() -> TestResult {
        let scratch = ScratchDir::new()?;
        let copy = vault_with_a_stale_header_copy(&scratch)?;
        fs::create_dir(copy.with_extension("tmp"))?;
        let vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert!(!copy.exists());
        assert_eq!(vault.stale_header_copy()?, None);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_reports_a_differing_header_copy_it_can_neither_rewrite_nor_remove() -> TestResult {
        let scratch = ScratchDir::new()?;
        let copy = vault_with_a_stale_header_copy(&scratch)?;
        let _other_program = hold_open(&copy, SHARE_READ)?;
        let vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert_eq!(fs::read(&copy)?, b"{\"stale\": true}");
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn change_password_reports_a_header_copy_it_can_neither_update_nor_remove() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let copy = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program = hold_open(&copy, SHARE_READ)?;
        assert_eq!(vault.change_password(PASSWORD, NEW_PASSWORD)?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_reports_a_header_copy_it_cannot_read() -> TestResult {
        let scratch = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let copy = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program = hold_open(&copy, SHARE_NOTHING)?;
        let vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn stale_header_copy_counts_a_copy_it_cannot_read_as_stale() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let copy = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program = hold_open(&copy, SHARE_NOTHING)?;
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[test]
    fn change_password_heals_a_differing_header_copy_before_writing_the_header() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let header = scratch.0.join("vault").join(HEADER_FILE);
        fs::write(backup_of(&header), b"{\"stale\": true}")?;
        // The header's own temp file is a folder, so writing the header fails after the heal.
        fs::create_dir(header.with_extension("tmp"))?;
        assert!(vault.change_password(PASSWORD, NEW_PASSWORD).is_err());
        assert_eq!(fs::read(backup_of(&header))?, fs::read(&header)?);
        Ok(())
    }

    #[test]
    fn recover_while_another_window_has_the_vault_open_is_refused() -> TestResult {
        let scratch = ScratchDir::new()?;
        let first = reopened(&scratch);
        let recovery_key = first.create(PASSWORD)?;
        let refused = reopened(&scratch).recover_password(&recovery_key, NEW_PASSWORD);
        assert!(
            matches!(refused, Err(VaultError::Rejected(ref reason)) if reason == OPEN_ELSEWHERE)
        );
        first.lock()?;
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn recover_while_this_window_has_the_vault_open_sets_the_new_password() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = reopened(&scratch);
        let recovery_key = vault.create(PASSWORD)?;
        vault.recover_password(&recovery_key, NEW_PASSWORD)?;
        vault.lock()?;
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }
}
