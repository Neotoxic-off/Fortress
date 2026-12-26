//! A vault on disk: a header with the wrapped key, the encrypted index,
//! one encrypted blob per file and encrypted thumbnails.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufWriter, Read, Write};
use std::mem;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow};
use zeroize::Zeroizing;

use crate::blob_meta::{self, BlobMeta};
use crate::crypto::{
    BlobReader, BlobWriter, CHUNK_SIZE, ContentCheck, KdfParams, MasterKey, NONCE_PREFIX_SIZE,
    OtherContent, chunks_at_once, decrypt_bytes, encrypt_bytes,
};
use crate::export_list::PendingExport;
use crate::index::{ExportItem, Index, IndexError, Node, NodeId, NodeKind, RecordKind};
use crate::journal;
use crate::oplog::{DeviceId, Origin, SecretProtector};
use crate::parallel;
use crate::thumbnail;
use crate::trusted_file::TrustedFile;
use crate::zone::{self, Zone};
use crate::{exif, index};

mod activity;
mod adoption;
mod backup;
mod check;
mod devices;
mod exchange;
mod header;
mod join;
mod log_backup;
mod log_rekey;
mod log_session;
pub mod logins;
pub mod marks;
mod migrate;
#[cfg(test)]
mod past_releases;
mod pending_exports;
pub mod records;
mod rekey;
mod repair;
mod restore;
mod rollback;
mod settings;
mod shared;
mod shares;
mod stamped;

pub use activity::Deed;
pub use backup::BackupTarget;
pub use devices::KnownDevice;
pub use exchange::{LogEnd, MissingBlob};
pub use join::{JoinFiles, Joined};
pub use rollback::{OlderCopy, RollbackRecords};
pub use shared::{SHARED_KDF, SharedFiles, SharedFolder, forget_shared};
pub use shares::{Share, new_share_secret, share_location};

use header::Unlocking;
use header::check_strength;
use log_session::LogSession;
use rollback::{CreatorLog, Found, Tracked};

pub const MIN_PASSWORD_CHARS: usize = 15;
const HEADER_FILE: &str = "vault.json";
const INDEX_FILE: &str = "index.bin";
const LOCK_FILE: &str = "vault.lock";
const BLOBS_DIR: &str = "blobs";
/// A blob is written under this extension until the index save that lists it succeeds.
const STAGING_EXTENSION: &str = "part";
/// The encrypted sidecar next to a blob, holding the file's name for the Recovered folder.
const META_EXTENSION: &str = "meta";
const NOT_HERE_YET: &str = "This file is not on this device. It may still arrive with a sync, once a device that has it is on.";
const NOT_SAVED: &str = "Fortress could not finish saving it in the vault, so it was left out and the original was kept.";
const THUMBS_DIR: &str = "thumbs";
const OPEN_ELSEWHERE: &str = "This vault is open in another Fortress window.";
/// The format `create` writes: the index in `index.bin`.
const FORMAT_VERSION: u32 = 1;
/// The format whose index is merged from each device's log in `log/`.
const LOG_FORMAT_VERSION: u32 = 3;
/// The same format for a folder shared between people, whose header holds its keys and which no
/// older Fortress opens.
const SHARED_FORMAT_VERSION: u32 = 4;
/// The same format as the prerelease of Fortress 1.0 wrote it. That build would show a vault whose
/// logs name devices as empty, so the header is raised to `LOG_FORMAT_VERSION`, which it refuses.
const PREVIEW_LOG_FORMAT_VERSION: u32 = 2;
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
    /// The vault was saved by a newer Fortress, whose format this build cannot read.
    NewerFormat,
    /// A file of the vault is older than this machine last saw it; the message names them.
    OlderCopy(String),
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
            Self::NewerFormat => formatter.write_str(
                "A newer version of Fortress has upgraded this vault. Update Fortress to open it.",
            ),
            Self::OlderCopy(message) | Self::Rejected(message) => formatter.write_str(message),
            Self::Index(error) => error.fmt(formatter),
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

/// A file encrypted into the vault's blob folder but not yet listed in the index.
pub struct StagedFile {
    id: NodeId,
    content: Content,
}

/// What staging learns from the plain bytes on its one read of the original.
struct Content {
    size: u64,
    /// BLAKE3, as hex.
    hash: String,
    /// When a photo was taken, from the Exif block in its first chunk.
    taken: Option<String>,
    /// The original's Mark of the Web.
    zone: Option<Zone>,
}

pub struct NewFile {
    /// The file this one is a new version of: it takes its folder and its name, whatever `parent`
    /// is, and that one goes to the Trash.
    pub replaces: Option<NodeId>,
    pub parent: Option<NodeId>,
    pub name: String,
    pub staged: StagedFile,
    /// The original's last change; the commit time when unknown.
    pub modified: Option<SystemTime>,
}

impl StagedFile {
    /// Plain bytes that were encrypted.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.content.size
    }

    /// BLAKE3 of the plain bytes, as hex.
    #[must_use]
    pub fn hash(&self) -> &str {
        &self.content.hash
    }

    /// The file, with `zone` as the Mark of the Web it keeps.
    #[must_use]
    pub fn with_zone(mut self, zone: Option<Zone>) -> Self {
        self.content.zone = zone;
        self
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
        taken: None,
        hash: None,
        zone: None,
    }
}

/// The type a file is listed with: that of the record it is, else the one its name tells.
fn type_of(name: &str, record: Option<RecordKind>) -> String {
    record.map_or_else(|| mime_of(name), |kind| kind.mime().to_owned())
}

fn staged_kind(mime: String, content: Content) -> NodeKind {
    NodeKind::File {
        size: content.size,
        mime,
        taken: content.taken,
        hash: Some(content.hash),
        zone: content.zone,
    }
}

pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// BLAKE3 of the plain content, as hex; files imported before hashes have none.
    pub hash: Option<String>,
}

struct Session {
    key: MasterKey,
    index: Index,
    /// This device's log in a vault of format 2; `None` when the index is kept in `index.bin`.
    log: Option<LogSession>,
    /// `None` while the saved list cannot be read: exports then wait rather than lose it.
    pending_exports: Option<Vec<PendingExport>>,
    /// The nonce prefix of each blob compared with its hash since unlock, and whether its
    /// content matched: a blob with the same prefix is the same container, so it needs no second
    /// read.
    checked: HashMap<NodeId, ([u8; NONCE_PREFIX_SIZE], bool)>,
    /// Exclusive lock on `vault.lock`, held while unlocked; closing the handle releases it.
    _writer_lock: File,
}

/// Where the key of `session` lies in memory. A session stays at one place in its vault until
/// locked, and a re-key writes its new key over the old one, at the same place.
fn key_region(session: &Session) -> Range<usize> {
    let start: usize = (&raw const session.key).expose_provenance();
    start..start + size_of::<MasterKey>()
}

/// Keeps the unlocked vault's key out of the page file. This crate makes no OS call: the app
/// passes one (`VirtualLock` on Windows). A failure only means the key may be paged out.
pub trait KeyMemory: Send + Sync {
    /// The key lies in `region` of this process's memory until `release` of the same region.
    fn keep(&self, region: &Range<usize>);
    /// The key that lay in `region` is wiped.
    fn release(&self, region: &Range<usize>);
}

pub struct Vault {
    root: PathBuf,
    kdf: KdfParams,
    session: Mutex<Option<Session>>,
    /// Held while the header is read, changed and written back, so no change is lost.
    header_change: Mutex<()>,
    /// Held while a part of a file from another device is added and checked, so no two calls write
    /// the same file.
    receiving: Mutex<()>,
    /// Held while records are read, changed and written back (`records`).
    record_change: Mutex<()>,
    /// Where this device keeps its key for each vault of format 2 (`oplog::Devices`).
    devices_folder: Option<PathBuf>,
    /// What this device calls itself in the logs of a vault of format 2.
    device_name: Option<String>,
    /// Seals the device keys in `devices_folder`.
    device_protector: Option<Arc<dyn SecretProtector>>,
    key_memory: Option<Arc<dyn KeyMemory>>,
    /// Where this machine records the generations it saw of the vault's files.
    rollback_records: Option<RollbackRecords>,
    /// One lock per container being compared with its hash, by nonce prefix.
    check_gates: Mutex<CheckGates>,
    /// How many containers were read whole to compare them with their hash.
    content_checks: AtomicUsize,
}

type CheckGates = HashMap<[u8; NONCE_PREFIX_SIZE], Arc<Mutex<()>>>;

fn now() -> Result<u64, VaultError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|error| {
            VaultError::Internal(anyhow!("the system clock is set before 1970: {error}"))
        })
}

/// A new, empty file at `path`. Whatever had that name, a link planted there say, only loses
/// the name: it is never followed or written through.
pub(super) fn create_replacing(path: &Path) -> io::Result<File> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    File::create_new(path)
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file: File = create_replacing(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Copies `source` into a new file at `target`, as `create_replacing` makes it, flushed to disk.
fn copy_synced(source: &Path, target: &Path) -> io::Result<()> {
    let mut original: File = File::open(source)?;
    let mut copy: File = create_replacing(target)?;
    io::copy(&mut original, &mut copy)?;
    copy.sync_all()
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp: PathBuf = path.with_extension("tmp");
    write_synced(&temp, bytes)?;
    fs::rename(&temp, path)
}

fn backup_of(path: &Path) -> PathBuf {
    let mut name: OsString = OsString::from(path.as_os_str());
    name.push(".bak");
    PathBuf::from(name)
}

/// Like `write_atomic`, but a copy of the replaced file is kept as `<name>.bak`;
/// `path` itself never goes missing.
fn write_keeping_backup(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp: PathBuf = path.with_extension("tmp");
    write_synced(&temp, bytes)?;
    match copy_synced(path, &backup_of(path)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::rename(&temp, path)
}

/// One writer per vault: two windows would each save their own index over the other's.
fn acquire_writer_lock(root: &Path) -> Result<File, VaultError> {
    let file: File = File::options()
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
    let plain: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(index)?);
    let blob: Vec<u8> = TrustedFile::Index.seal(key, &plain)?;
    Ok(write_keeping_backup(&root.join(INDEX_FILE), &blob)?)
}

/// The inner result is the damage check; an index from a newer build fails the outer one. An index
/// without its proof counts as never saved: it may be an imported document put in its place.
fn decode_index(key: &MasterKey, bytes: &[u8]) -> Result<anyhow::Result<Index>, IndexError> {
    let plain: Zeroizing<Vec<u8>> = match decrypt_bytes(key, bytes) {
        Ok(plain) => Zeroizing::new(plain),
        Err(error) => return Ok(Err(error)),
    };
    index::check_version(&plain)?;
    let mut index: Index = match serde_json::from_slice(&plain) {
        Ok(index) => index,
        Err(error) => return Ok(Err(error.into())),
    };
    if !TrustedFile::Index.is_proved(key, &plain) {
        index.set_generation(0);
    }
    Ok(Ok(index))
}

/// Reads an index file with its encrypted bytes; `None` when it is missing or damaged.
/// Any other read error is returned: it says nothing about the file's content. So is an index
/// saved by a newer build: falling back to an older copy would lose its latest changes.
fn load_index(key: &MasterKey, path: &Path) -> Result<Option<(Index, Vec<u8>)>, VaultError> {
    let bytes: Vec<u8> = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match decode_index(key, &bytes)? {
        Ok(index) => Ok(Some((index, bytes))),
        Err(error) => {
            journal::error(&format!("{} is damaged: {error:#}", path.display()));
            Ok(None)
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
    match crate::repair::wipe_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            journal::error(&format!("could not wipe {}: {error}", path.display()));
        }
        _ => {}
    }
}

fn read_up_to_chunk(input: &mut impl Read) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut buffer: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(CHUNK_SIZE));
    input
        .by_ref()
        .take(CHUNK_SIZE as u64)
        .read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn encrypt_stream(
    key: &MasterKey,
    input: &mut impl Read,
    target: &Path,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> anyhow::Result<Content> {
    let mut writer: BlobWriter<BufWriter<File>> =
        BlobWriter::new(BufWriter::new(create_replacing(target)?), key)?;
    let mut next: Zeroizing<Vec<u8>> = read_up_to_chunk(input)?;
    let taken: Option<String> = exif::date_taken(&next);
    let mut hasher: blake3::Hasher = blake3::Hasher::new();
    let mut done: u64 = 0;
    let mut last: bool = false;
    while !last {
        let mut batch: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        while !last && batch.len() < chunks_at_once(done) {
            hasher.update(&next);
            let after: Zeroizing<Vec<u8>> = if next.len() == CHUNK_SIZE {
                read_up_to_chunk(input)?
            } else {
                Zeroizing::default()
            };
            last = after.is_empty();
            batch.push(mem::replace(&mut next, after));
        }
        writer.write_chunks(
            &batch
                .iter()
                .map(|chunk| chunk.as_slice())
                .collect::<Vec<&[u8]>>(),
            last,
        )?;
        for chunk in &batch {
            progress(chunk.len() as u64)?;
        }
        done += batch.len() as u64;
    }
    let (buffered, size): (BufWriter<File>, u64) = writer.finish()?;
    buffered
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?
        .sync_all()?;
    Ok(Content {
        size,
        hash: hasher.finalize().to_hex().to_string(),
        taken,
        zone: None,
    })
}

impl Vault {
    #[must_use]
    pub fn new(root: PathBuf, kdf: KdfParams) -> Self {
        Self {
            root,
            kdf,
            session: Mutex::new(None),
            header_change: Mutex::new(()),
            record_change: Mutex::new(()),
            devices_folder: None,
            receiving: Mutex::new(()),
            device_name: None,
            device_protector: None,
            key_memory: None,
            rollback_records: None,
            check_gates: Mutex::new(HashMap::new()),
            content_checks: AtomicUsize::new(0),
        }
    }

    /// The vault, keeping this device's keys for vaults of format 2 in `folder`; without it
    /// such a vault does not open.
    #[must_use]
    pub fn with_devices(self, folder: PathBuf) -> Self {
        Self {
            devices_folder: Some(folder),
            ..self
        }
    }

    /// The vault, calling this device `name` in the logs it opens from now on. A name a log may
    /// not hold is left out.
    #[must_use]
    pub fn with_device_name(self, name: String) -> Self {
        Self {
            device_name: Some(name),
            ..self
        }
    }

    /// The vault, sealing this device's keys with `protector` (see `with_devices`).
    #[must_use]
    pub fn with_device_protector(self, protector: Arc<dyn SecretProtector>) -> Self {
        Self {
            device_protector: Some(protector),
            ..self
        }
    }

    /// The vault, telling at unlock when one of its files is older than `records` says this
    /// machine last saw it.
    #[must_use]
    pub fn with_rollback_records(self, records: RollbackRecords) -> Self {
        Self {
            rollback_records: Some(records),
            ..self
        }
    }

    /// The vault, telling `memory` where its key lies while unlocked.
    #[must_use]
    pub fn with_key_memory(self, memory: Arc<dyn KeyMemory>) -> Self {
        Self {
            key_memory: Some(memory),
            ..self
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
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

    /// Saves `index` as the vault's index, one generation past both its last save and what this
    /// machine recorded, and records that generation.
    fn write_index(&self, key: &MasterKey, index: &mut Index) -> Result<(), VaultError> {
        let generation: u64 = self.next_generation(key, Tracked::Index, index.generation());
        index.set_generation(generation);
        save_index(&self.root, key, index)?;
        self.record_generation(key, Tracked::Index, generation);
        Ok(())
    }

    /// Loads `index.bin`, else an unfinished save, else the previous save. With a copy, also
    /// gives its bytes, which `restore_index` puts back as `index.bin` once unlock goes on.
    fn read_index(&self, key: &MasterKey) -> Result<(Index, Option<Vec<u8>>), VaultError> {
        let path: PathBuf = self.root.join(INDEX_FILE);
        if let Some((index, _)) = load_index(key, &path)? {
            return Ok((index, None));
        }
        for older in [path.with_extension("tmp"), backup_of(&path)] {
            if let Some((index, bytes)) = load_index(key, &older)? {
                journal::error(&format!("vault index read from {}", older.display()));
                return Ok((index, Some(bytes)));
            }
        }
        Err(VaultError::Internal(anyhow!(
            "the vault index and its backup are both unreadable"
        )))
    }

    /// Puts the good copy `read_index` found back as `index.bin` first, so the next save keeps
    /// it as the backup.
    fn restore_index(&self, copy: Option<&[u8]>) -> Result<(), VaultError> {
        match copy {
            Some(bytes) => Ok(write_synced(&self.root.join(INDEX_FILE), bytes)?),
            None => Ok(()),
        }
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

    /// Returns the recovery key, which is shown once and never stored in plain text.
    pub fn create(&self, password: &str) -> Result<Zeroizing<String>, VaultError> {
        check_strength(password)?;
        if self.is_unlocked()? {
            return Err(VaultError::AlreadyInitialized);
        }
        fs::create_dir_all(self.root.join(BLOBS_DIR))?;
        fs::create_dir_all(self.root.join(THUMBS_DIR))?;
        // Lock first: two windows must not both find the folder empty and create a vault in it.
        let writer_lock: File = acquire_writer_lock(&self.root)?;
        if self.is_initialized() {
            return Err(VaultError::AlreadyInitialized);
        }
        let key: MasterKey = MasterKey::generate()?;
        let mut index: Index = Index::default();
        self.write_index(&key, &mut index)?;
        let recovery_key: Zeroizing<String> = self.write_new_header(password, &key, None)?;
        self.start_session(Session {
            key,
            index,
            log: None,
            pending_exports: Some(Vec::new()),
            checked: HashMap::new(),
            _writer_lock: writer_lock,
        })?;
        Ok(recovery_key)
    }

    /// Unlocking an unlocked vault changes nothing: an import may be running in it. A vault
    /// older than this machine last saw is refused with `VaultError::OlderCopy`.
    pub fn unlock(&self, password: &str) -> Result<(), VaultError> {
        self.unlock_with(password, OlderCopy::Refuse)
    }

    /// Like `unlock`, opening a vault older than this machine last saw when `older` says so.
    pub fn unlock_with(&self, password: &str, older: OlderCopy) -> Result<(), VaultError> {
        let opened: Unlocking = self.open_for_unlock(password)?;
        if self.is_unlocked()? {
            return Ok(());
        }
        let writer_lock: File = acquire_writer_lock(&self.root)?;
        let changing: MutexGuard<'_, ()> = self.header_change()?;
        self.require_same_header(&opened)?;
        self.heal_header_copy();
        drop(changing);
        let (index, log): (Index, Option<LogSession>) = self.load(&opened, older)?;
        if opened.is_preview
            && let Err(error) = self.raise_header(&opened.key)
        {
            journal::error(&format!("could not raise the vault's format: {error}"));
        }
        let pending_exports: Option<Vec<PendingExport>> =
            self.clean_interrupted_exports(&opened.key);
        let key: MasterKey = log
            .as_ref()
            .map_or_else(|| opened.key.clone(), |log| log.leading(&opened.key));
        self.start_session(Session {
            key,
            index,
            log,
            pending_exports,
            checked: HashMap::new(),
            _writer_lock: writer_lock,
        })
    }

    fn start_session(&self, session: Session) -> Result<(), VaultError> {
        let mut slot: MutexGuard<'_, Option<Session>> = self.session()?;
        let started: &Session = slot.insert(session);
        if let Some(memory) = &self.key_memory {
            memory.keep(&key_region(started));
        }
        Ok(())
    }

    /// The repaired index: from `index.bin`, or merged from the logs of the vault the header
    /// names, with this device's place in its own log. Nothing is repaired, and no log written,
    /// before the vault's files are found no older than this machine last saw, or `older` opens
    /// them anyway; those are then written again past every generation seen here.
    fn load(
        &self,
        opened: &Unlocking,
        older: OlderCopy,
    ) -> Result<(Index, Option<LogSession>), VaultError> {
        let key: &MasterKey = &opened.key;
        self.adopt_files(key);
        let creator_log: Option<CreatorLog> = opened
            .origin
            .as_ref()
            .and_then(|origin| self.creator_log(key, origin));
        let found: Found = Found {
            creator_log,
            index: None,
            index_from_backup: false,
            settings: self.settings_generation(key),
            header: opened.generation,
        };
        let Some(origin): Option<&Origin> = opened.origin.as_ref() else {
            return Ok((self.load_index_file(key, found, older)?, None));
        };
        let stale: Vec<Tracked> = self.check_generations(key, &found, older)?;
        self.raise_stale(key, &stale);
        let (index, log): (Index, LogSession) = self.open_logs(key, origin, older)?;
        self.repair_files(&index);
        self.wipe_purged(&index);
        Ok((index, Some(log)))
    }

    /// The repaired index of a vault of format 1, from `index.bin`; see `load`.
    fn load_index_file(
        &self,
        key: &MasterKey,
        mut found: Found,
        older: OlderCopy,
    ) -> Result<Index, VaultError> {
        let (loaded, copy): (Index, Option<Vec<u8>>) = self.read_index(key)?;
        found.index = Some(loaded.generation());
        found.index_from_backup = copy.is_some();
        let stale: Vec<Tracked> = self.check_generations(key, &found, older)?;
        self.restore_index(copy.as_deref())?;
        self.raise_stale(key, &stale);
        let mut index: Index = self.repair(key, loaded);
        if stale.contains(&Tracked::Index) {
            self.raise_index(key, &mut index);
        }
        Ok(index)
    }

    /// Dropping the session closes the lock file, which releases the writer lock.
    /// The key is wiped as the session drops, before its memory is released, under the session
    /// lock so that no unlock can keep the same place meanwhile.
    pub fn lock(&self) -> Result<(), VaultError> {
        let mut slot: MutexGuard<'_, Option<Session>> = self.session()?;
        let Some(region): Option<Range<usize>> = slot.as_ref().map(key_region) else {
            return Ok(());
        };
        *slot = None;
        if let Some(memory) = &self.key_memory {
            memory.release(&region);
        }
        Ok(())
    }

    /// Ids of `blobs/<id>[.<extension>]` files the index does not list.
    fn unlisted(&self, extension: &str, index: &Index) -> io::Result<Vec<NodeId>> {
        let named: Vec<NodeId> = crate::repair::ids_named(&self.root.join(BLOBS_DIR), extension)?;
        Ok(named
            .into_iter()
            .filter(|id| index.get(id).is_err())
            .collect())
    }

    /// Gives a committed blob its final name; a failure leaves it staged, and listed, so the
    /// next unlock tries again and never removes it.
    fn promote(&self, id: &NodeId) -> io::Result<()> {
        fs::rename(self.staging_path(id), self.blob_path(id))
    }

    /// Overwrites with zeros, then removes, everything a file keeps in the vault folder.
    fn wipe_item_files(&self, id: &NodeId) {
        for path in [
            self.blob_path(id),
            self.meta_path(id),
            self.thumbnail_path(id),
            self.incoming_path(id),
        ] {
            wipe_leftover(&path);
        }
    }

    /// The vault key and a copy of the index, for a job that reads the vault on its own thread.
    fn snapshot(&self) -> Result<(MasterKey, Index), VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok((session.key.clone(), session.index.clone()))
    }

    /// True when the index lists at least one file, trashed or not.
    pub fn holds_files(&self) -> Result<bool, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session
            .index
            .nodes()
            .any(|node| matches!(node.kind, NodeKind::File { .. })))
    }

    /// Content hashes of the files outside the Trash, to spot an import the vault already holds.
    pub fn content_hashes(&self) -> Result<HashSet<String>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.index.content_hashes())
    }

    /// Every item of the user, the Trash included.
    pub fn nodes(&self) -> Result<Vec<Node>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session
            .index
            .nodes()
            .filter(|node| !node.is_record())
            .cloned()
            .collect())
    }

    /// What exporting `ids` writes; a trashed item is not found. In a shared folder, what someone
    /// else put there counts as downloaded, so Windows warns before opening it.
    pub fn export_plan(&self, ids: &[NodeId]) -> Result<Vec<ExportItem>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        session.index.require_items(ids)?;
        let mut plan: Vec<ExportItem> = session.index.export_plan(ids)?;
        if let Some(log) = session.log.as_ref().filter(|log| log.origin().is_shared) {
            let own: DeviceId = log.device_id();
            plan.iter_mut()
                .filter(|item| !item.node.id.is_made_by(own.as_str()))
                .for_each(|item| item.node.kind.came_from_elsewhere());
        }
        Ok(plan)
    }

    /// Applies a change to a copy of the index and keeps it only once it is saved.
    fn mutate<T>(
        &self,
        change: impl FnOnce(&mut Index) -> Result<T, IndexError>,
    ) -> Result<T, VaultError> {
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        let mut next: Index = session.index.clone();
        let result: T = change(&mut next)?;
        if next != session.index {
            match &mut session.log {
                None => self.write_index(&session.key, &mut next)?,
                Some(log) => log.record(&session.key, &session.index, &next)?,
            }
            session.index = next;
        }
        Ok(result)
    }

    pub fn create_folder(&self, parent: Option<&NodeId>, name: &str) -> Result<Node, VaultError> {
        let (id, time): (NodeId, u64) = (self.new_id()?, now()?);
        self.mutate(|index| index.create_folder(id, parent, name, time))
    }

    /// Creates every missing folder of every path in one index write.
    pub fn ensure_folder_paths(
        &self,
        parent: Option<&NodeId>,
        paths: &[Vec<String>],
    ) -> Result<Vec<Result<Option<NodeId>, IndexError>>, VaultError> {
        let time: u64 = now()?;
        let fresh_ids: Vec<Vec<NodeId>> = paths
            .iter()
            .map(|segments| segments.iter().map(|_| self.new_id()).collect())
            .collect::<Result<Vec<Vec<NodeId>>, VaultError>>()?;
        self.mutate(|index| {
            Ok(paths
                .iter()
                .zip(fresh_ids)
                .map(|(segments, ids)| index.ensure_folder_path(parent, segments, ids, time))
                .collect())
        })
    }

    pub fn rename(&self, id: &NodeId, name: &str) -> Result<Node, VaultError> {
        self.mutate(|index| {
            index.require_items(std::slice::from_ref(id))?;
            index.rename(id, name)
        })
    }

    pub fn move_nodes(&self, ids: &[NodeId], parent: Option<&NodeId>) -> Result<(), VaultError> {
        self.mutate(|index| {
            index.require_items(ids)?;
            ids.iter().try_for_each(|id| index.move_node(id, parent))
        })
    }

    pub fn trash(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        let time: u64 = now()?;
        self.mutate(|index| {
            index.require_items(ids)?;
            index.trash(ids, time)
        })
    }

    pub fn restore(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        self.mutate(|index| {
            index.require_items(ids)?;
            index.restore(ids)
        })
    }

    /// Deletes trashed items for good: blobs, sidecars and thumbnails are overwritten with zeros,
    /// then removed. The index keeps their ids, so the next unlock wipes whatever is left.
    pub fn purge(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        let purged: Vec<NodeId> = self.mutate(|index| {
            index.require_items(ids)?;
            index.purge(ids)
        })?;
        parallel::map(&purged, |id| self.wipe_item_files(id));
        Ok(())
    }

    /// The id of a new item: in a shared folder one that tells this device made it.
    fn new_id(&self) -> Result<NodeId, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(match &session.log {
            Some(log) if log.origin().is_shared => NodeId::generate_for(log.device_id().as_str())?,
            _ => NodeId::generate()?,
        })
    }

    fn key(&self) -> Result<MasterKey, VaultError> {
        Ok(self
            .session()?
            .as_ref()
            .ok_or(VaultError::Locked)?
            .key
            .clone())
    }

    /// Refuses a record: only `records` reads those.
    fn require_item(&self, id: &NodeId) -> Result<(), VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.index.item(id).map(drop)?)
    }

    fn key_and_file(&self, id: &NodeId) -> Result<(MasterKey, FileInfo), VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        let node: &Node = session.index.get(id)?;
        match &node.kind {
            NodeKind::File {
                size, mime, hash, ..
            } => Ok((
                session.key.clone(),
                FileInfo {
                    name: node.name.clone(),
                    size: *size,
                    mime: mime.clone(),
                    hash: hash.clone(),
                },
            )),
            NodeKind::Folder => Err(VaultError::Rejected(
                "A folder has no content to read.".to_owned(),
            )),
        }
    }

    /// Encrypts `source` into a staged blob and authenticates every chunk of it, keeping its Mark
    /// of the Web. The blob keeps its staging name until `commit_files` lists it, so an unlock in
    /// between may wipe it.
    pub fn stage_file(
        &self,
        source: &Path,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedFile, VaultError> {
        let mut input: File =
            File::open(source).with_context(|| format!("cannot open {}", source.display()))?;
        let mut zone: Option<Zone> = zone::read(source);
        if self.is_shared()? {
            // Where a file was downloaded from is nothing the others need to know.
            zone = zone.map(Zone::without_addresses);
        }
        Ok(self.stage_stream(&mut input, progress)?.with_zone(zone))
    }

    /// Like `stage_file`, for content read from `input` to its end.
    pub fn stage_stream(
        &self,
        input: &mut impl Read,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedFile, VaultError> {
        let key: MasterKey = self.key()?;
        let id: NodeId = self.new_id()?;
        let staging: PathBuf = self.staging_path(&id);
        let sealed: anyhow::Result<Content> = encrypt_stream(&key, input, &staging, progress)
            .and_then(|content| {
                BlobReader::open(File::open(&staging)?, &key, content.size)?.verify_all()?;
                Ok(content)
            });
        match sealed {
            Ok(content) => Ok(StagedFile { id, content }),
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
        let replaced: Vec<Option<NodeId>> =
            files.iter().map(|file| file.replaces.clone()).collect();
        let outcomes: Vec<Result<Node, VaultError>> = self.commit_as(files, None)?;
        for (old, outcome) in replaced.iter().zip(&outcomes) {
            if let (Some(old), Ok(new)) = (old, outcome)
                && let Err(error) = self.copy_marks(old, &new.id)
            {
                journal::error(&format!("a new version has no star or tag: {error}"));
            }
        }
        Ok(outcomes)
    }

    /// `commit_files`, for records of one kind when `record` names it.
    fn commit_as(
        &self,
        files: Vec<NewFile>,
        record: Option<RecordKind>,
    ) -> Result<Vec<Result<Node, VaultError>>, VaultError> {
        let ids: Vec<NodeId> = files.iter().map(|file| file.staged.id.clone()).collect();
        let committed: Result<Vec<Result<Node, IndexError>>, VaultError> = now().and_then(|time| {
            self.write_sidecars(&files, record, time)?;
            self.list_files(files, record, time)
        });
        let results: Vec<Result<Node, IndexError>> = match committed {
            Ok(results) => results,
            Err(error) => {
                for id in &ids {
                    self.discard_staged(id);
                }
                return Err(error);
            }
        };
        let outcomes: Vec<Result<Node, VaultError>> =
            parallel::map(ids.iter().zip(results), |(id, listed)| {
                self.settle_commit(id, listed)
            });
        let unrenamed: Vec<NodeId> = ids
            .iter()
            .zip(&outcomes)
            .filter(|(_, outcome)| matches!(outcome, Err(VaultError::Rejected(_))))
            .map(|(id, _)| id.clone())
            .collect();
        self.unlist(&unrenamed);
        Ok(outcomes)
    }

    /// Drops a staged file that will not be listed; its original was never touched.
    pub fn discard(&self, staged: &StagedFile) {
        self.discard_staged(&staged.id);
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
        let node: Node = listed.inspect_err(|_| self.discard_staged(id))?;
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
    fn write_sidecars(
        &self,
        files: &[NewFile],
        record: Option<RecordKind>,
        time: u64,
    ) -> Result<(), VaultError> {
        let key: MasterKey = self.key()?;
        let written: Vec<Result<(), VaultError>> = parallel::map(files, |file| {
            let meta: BlobMeta = BlobMeta {
                name: file.name.clone(),
                mime: type_of(&file.name, record),
                modified: modified_secs(file, time),
                size: file.staged.size(),
            };
            let sealed: Vec<u8> = blob_meta::encode(&key, &meta)?;
            Ok(write_atomic(&self.meta_path(&file.staged.id), &sealed)?)
        });
        written.into_iter().collect()
    }

    fn list_files(
        &self,
        files: Vec<NewFile>,
        record: Option<RecordKind>,
        time: u64,
    ) -> Result<Vec<Result<Node, IndexError>>, VaultError> {
        self.mutate(|index| {
            let added = files.into_iter().map(|file| {
                let modified: u64 = modified_secs(&file, time);
                let kind: NodeKind = staged_kind(type_of(&file.name, record), file.staged.content);
                let id: NodeId = file.staged.id;
                match &file.replaces {
                    Some(old) => index.replace_file(old, id, &file.name, kind, modified, time),
                    None => index.add_file(id, file.parent.as_ref(), &file.name, kind, modified),
                }
            });
            Ok(added.collect::<Vec<_>>())
        })
    }

    /// The file's content for viewing, once it was found to match its hash: a blob swapped with
    /// another of the same size is refused. A container is read whole once per unlock; its nonce
    /// prefix then marks it as checked, since no other container can share it.
    pub fn open_file(&self, id: &NodeId) -> Result<(BlobReader<File>, FileInfo), VaultError> {
        self.require_item(id)?;
        let (mut reader, info): (BlobReader<File>, FileInfo) = self.open_blob(id)?;
        if let Some(hash) = info.hash.as_deref() {
            self.check_once(id, &mut reader, hash)?;
        }
        Ok((reader, info))
    }

    /// Compares the container `reader` reads with `hash` once per unlock. Requests for the same
    /// container, the many range requests of a video say, wait for the one comparing it and
    /// take its outcome, so it is read whole once.
    fn check_once(
        &self,
        id: &NodeId,
        reader: &mut BlobReader<File>,
        hash: &str,
    ) -> Result<(), VaultError> {
        let prefix: [u8; NONCE_PREFIX_SIZE] = *reader.prefix();
        let gate: Arc<Mutex<()>> = self.check_gate(prefix)?;
        let outcome: Result<(), VaultError> = match gate.lock() {
            Ok(_turn) => self.check_in_turn(id, reader, hash),
            Err(_) => Err(VaultError::Internal(anyhow!("content check lock poisoned"))),
        };
        self.release_gate(prefix, &gate)?;
        outcome
    }

    /// The lock that lets one request at a time compare the container of nonce prefix `prefix`.
    fn check_gate(&self, prefix: [u8; NONCE_PREFIX_SIZE]) -> Result<Arc<Mutex<()>>, VaultError> {
        let mut gates: MutexGuard<'_, CheckGates> = self.check_gates()?;
        Ok(Arc::clone(gates.entry(prefix).or_default()))
    }

    /// Forgets the lock of `prefix` once no other request waits on it.
    fn release_gate(
        &self,
        prefix: [u8; NONCE_PREFIX_SIZE],
        gate: &Arc<Mutex<()>>,
    ) -> Result<(), VaultError> {
        let mut gates: MutexGuard<'_, CheckGates> = self.check_gates()?;
        // Held by the map and by this request alone.
        if Arc::strong_count(gate) == 2 {
            gates.remove(&prefix);
        }
        Ok(())
    }

    fn check_gates(&self) -> Result<MutexGuard<'_, CheckGates>, VaultError> {
        self.check_gates
            .lock()
            .map_err(|_| VaultError::Internal(anyhow!("content check gates poisoned")))
    }

    /// The comparison itself, or the outcome of the one made before for the same container.
    fn check_in_turn(
        &self,
        id: &NodeId,
        reader: &mut BlobReader<File>,
        hash: &str,
    ) -> Result<(), VaultError> {
        let prefix: [u8; NONCE_PREFIX_SIZE] = *reader.prefix();
        match self.checked(id, prefix)? {
            Some(true) => return Ok(()),
            Some(false) => return Err(content_error(OtherContent.into())),
            None => {}
        }
        self.content_checks.fetch_add(1, Ordering::Relaxed);
        let outcome: Result<(), VaultError> =
            reader.verify_content(Some(hash)).map_err(content_error);
        let passed: Option<bool> = match &outcome {
            Ok(()) => Some(true),
            Err(VaultError::Rejected(_)) => Some(false),
            Err(_) => None,
        };
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        if let Some(passed) = passed {
            session.checked.insert(id.clone(), (prefix, passed));
        }
        outcome
    }

    /// Whether the container of `prefix` held the content of `id` when compared since unlock;
    /// `None` when it was not, or `id` now has another container.
    fn checked(
        &self,
        id: &NodeId,
        prefix: [u8; NONCE_PREFIX_SIZE],
    ) -> Result<Option<bool>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session
            .checked
            .get(id)
            .filter(|(checked, _)| *checked == prefix)
            .map(|(_, passed)| *passed))
    }

    /// True when the encrypted file of `id` is not in the vault folder but may still arrive from
    /// another device of the vault.
    fn awaits(&self, id: &NodeId) -> Result<bool, VaultError> {
        if self.blob_path(id).try_exists()? {
            return Ok(false);
        }
        match self.sync_peers() {
            Ok(peers) => Ok(!peers.is_empty()),
            // Of format 1, or in the middle of a re-key: nothing arrives.
            Err(VaultError::Rejected(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn open_container(&self, id: &NodeId) -> Result<File, VaultError> {
        if self.awaits(id)? {
            return Err(VaultError::Rejected(NOT_HERE_YET.to_owned()));
        }
        Ok(File::open(self.blob_path(id))?)
    }

    /// The file's content, not yet compared with its hash: the caller feeds what it reads to a
    /// `ContentCheck` of `FileInfo::hash` and lets nothing out unless it passes.
    pub fn open_blob(&self, id: &NodeId) -> Result<(BlobReader<File>, FileInfo), VaultError> {
        let (key, info): (MasterKey, FileInfo) = self.key_and_file(id)?;
        let reader: BlobReader<File> = BlobReader::open(self.open_container(id)?, &key, info.size)?;
        Ok((reader, info))
    }

    /// The thumbnail made earlier, `None` when there is none yet, or when it is not bound to this
    /// item (made by an older Fortress, or moved from another item): it is then made again. Cheap,
    /// it decodes no image.
    pub fn cached_thumbnail(&self, id: &NodeId) -> Result<Option<Vec<u8>>, VaultError> {
        self.require_item(id)?;
        let (key, _): (MasterKey, FileInfo) = self.key_and_file(id)?;
        let jpeg: Vec<u8> = match fs::read(self.thumbnail_path(id)) {
            Ok(blob) => decrypt_bytes(&key, &blob)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok(thumbnail::is_bound(&jpeg, id.as_str()).then_some(jpeg))
    }

    /// The thumbnail made earlier, else one made now from the image and kept.
    pub fn thumbnail(&self, id: &NodeId) -> Result<Option<Vec<u8>>, VaultError> {
        if let Some(jpeg) = self.cached_thumbnail(id)? {
            return Ok(Some(jpeg));
        }
        let (key, info): (MasterKey, FileInfo) = self.key_and_file(id)?;
        let can_render: bool = THUMBNAIL_SOURCE_TYPES.contains(&info.mime.as_str())
            && info.size > 0
            && info.size <= MAX_THUMBNAIL_SOURCE_BYTES;
        if !can_render {
            return Ok(None);
        }
        let source: Zeroizing<Vec<u8>> = Zeroizing::new(
            BlobReader::open(self.open_container(id)?, &key, info.size)?
                .read_range(0, info.size - 1)?,
        );
        let mut check: ContentCheck = ContentCheck::new(info.hash.as_deref());
        check.update(&source);
        check.finish().map_err(content_error)?;
        match thumbnail::from_image_bytes(&source) {
            Ok(jpeg) => Ok(Some(self.write_thumbnail(id, &jpeg)?.to_vec())),
            Err(error) => {
                journal::error(&format!("no thumbnail for item {}: {error}", id.as_str()));
                Ok(None)
            }
        }
    }

    pub fn store_thumbnail(&self, id: &NodeId, image: &[u8]) -> Result<(), VaultError> {
        self.key_and_file(id)?;
        let jpeg: Zeroizing<Vec<u8>> =
            Zeroizing::new(thumbnail::from_image_bytes(image).map_err(|error| {
                VaultError::Rejected(format!("The thumbnail is not a valid image: {error}"))
            })?);
        self.write_thumbnail(id, &jpeg)?;
        Ok(())
    }

    /// Binds the thumbnail to its item, then encrypts and writes it under the session lock, so a
    /// re-key cannot switch keys in between and leave it under a key it is about to drop.
    /// Returns the JPEG as written.
    fn write_thumbnail(&self, id: &NodeId, jpeg: &[u8]) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        let bound: Zeroizing<Vec<u8>> = thumbnail::bind(jpeg, id.as_str())?;
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        let sealed: Vec<u8> = encrypt_bytes(&session.key, &bound)?;
        write_atomic(&self.thumbnail_path(id), &sealed)?;
        Ok(bound)
    }
}

/// A content that is not the file's is refused with a message the page shows; any other failure
/// stays internal.
fn content_error(error: anyhow::Error) -> VaultError {
    if error.is::<OtherContent>() {
        VaultError::Rejected(error.to_string())
    } else {
        VaultError::Internal(error)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::{
        FAST_KDF, PASSWORD, RecordedMemory, ScratchDir, THUMBNAIL, TestResult, import, new_vault,
    };

    #[test]
    fn key_memory_keeps_the_key_while_unlocked_and_releases_it_on_lock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let memory: Arc<RecordedMemory> = Arc::new(RecordedMemory::default());
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF)
            .with_key_memory(Arc::clone(&memory) as Arc<dyn KeyMemory>);
        vault.create(PASSWORD)?;
        vault.lock()?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        let calls: Vec<(&str, Range<usize>)> = memory.calls()?;
        let names: Vec<&str> = calls.iter().map(|(call, _)| *call).collect();
        assert_eq!(names, ["keep", "release", "keep"]);
        assert!(calls.iter().all(|(_, region)| *region == calls[0].1));
        assert_eq!(calls[0].1.len(), size_of::<MasterKey>());
        Ok(())
    }

    #[test]
    fn unlock_of_an_index_saved_by_a_newer_build_is_refused_and_keeps_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let key: MasterKey = vault.key()?;
        vault.lock()?;
        let index: PathBuf = vault.root.join(INDEX_FILE);
        let newer: Vec<u8> = encrypt_bytes(&key, br#"{"version":99,"nodes":[],"albums":[]}"#)?;
        fs::write(&index, &newer)?;
        let unlocked: Result<(), VaultError> = vault.unlock(PASSWORD);
        assert!(matches!(
            unlocked,
            Err(VaultError::Index(IndexError::NewerFormat))
        ));
        assert_eq!(fs::read(&index)?, newer);
        Ok(())
    }

    #[test]
    fn unlock_with_a_damaged_index_and_a_newer_unfinished_save_is_refused_without_the_backup()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        // A second save leaves an older copy that unlock must not fall back to.
        import(&vault, &scratch, "notes.txt", b"notes")?;
        let key: MasterKey = vault.key()?;
        vault.lock()?;
        let index: PathBuf = vault.root.join(INDEX_FILE);
        assert!(backup_of(&index).exists());
        fs::write(&index, b"damaged")?;
        let newer: Vec<u8> = encrypt_bytes(&key, br#"{"version":99,"nodes":[],"albums":[]}"#)?;
        fs::write(index.with_extension("tmp"), &newer)?;
        let unlocked: Result<(), VaultError> = vault.unlock(PASSWORD);
        assert!(matches!(
            unlocked,
            Err(VaultError::Index(IndexError::NewerFormat))
        ));
        assert_eq!(fs::read(&index)?, b"damaged");
        Ok(())
    }

    #[test]
    fn import_records_when_a_photo_was_taken_and_its_content_hash() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let photo: Vec<u8> = crate::exif::tests::photo();
        let node: Node = import(&vault, &scratch, "photo.jpg", &photo)?;
        let expected: NodeKind = NodeKind::File {
            size: photo.len() as u64,
            mime: "image/jpeg".to_owned(),
            taken: Some("2021-07-04T09:30:15".to_owned()),
            hash: Some(blake3::hash(&photo).to_hex().to_string()),
            zone: None,
        };
        assert_eq!(node.kind, expected);
        assert_eq!(vault.content_hashes()?.len(), 1);
        Ok(())
    }

    #[test]
    fn create_twice_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.create(PASSWORD),
            Err(VaultError::AlreadyInitialized)
        ));
        Ok(())
    }

    #[test]
    fn unlock_with_a_wrong_password_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?;
        let reopened: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            reopened.unlock("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn unlock_without_a_vault_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("missing"), FAST_KDF);
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::NotInitialized)
        ));
        Ok(())
    }

    #[test]
    fn nodes_while_locked_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(vault.nodes(), Err(VaultError::Locked)));
        Ok(())
    }

    #[test]
    fn import_file_then_reopen_returns_the_same_content() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"hello vault")?;
        vault.lock()?;
        let reopened: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        reopened.unlock(PASSWORD)?;
        let (mut reader, info): (BlobReader<File>, FileInfo) = reopened.open_file(&node.id)?;
        assert_eq!(
            (info.name.as_str(), info.mime.as_str()),
            ("notes.txt", "text/plain")
        );
        assert_eq!(reader.read_range(0, info.size - 1)?, b"hello vault");
        Ok(())
    }

    #[test]
    fn import_file_does_not_store_plaintext() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "secret.txt", b"plaintext marker 4242")?;
        let stored: Vec<u8> = fs::read(vault.blob_path(&node.id))?;
        assert!(
            !stored
                .windows(21)
                .any(|window| window == b"plaintext marker 4242")
        );
        Ok(())
    }

    #[test]
    fn stage_missing_source_fails_and_leaves_no_blob() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert!(
            vault
                .stage_file(&scratch.0.join("ghost.txt"), &mut |_| Ok(()))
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let source: PathBuf = scratch.0.join("a.txt");
        fs::write(&source, b"a")?;
        let good: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let bad: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let bad_blob: PathBuf = vault.staging_path(&bad.id);
        let results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![
            NewFile {
                replaces: None,
                parent: None,
                name: "a.txt".to_owned(),
                staged: good,
                modified: None,
            },
            NewFile {
                replaces: None,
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

    /// `count` files named `<number>.txt` holding their number, staged in that order.
    fn staged_files(
        vault: &Vault,
        scratch: &ScratchDir,
        count: usize,
    ) -> Result<Vec<NewFile>, Box<dyn std::error::Error>> {
        (0..count)
            .map(|number| {
                let name: String = format!("{number}.txt");
                let source: PathBuf = scratch.0.join(&name);
                fs::write(&source, number.to_string())?;
                let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
                Ok(NewFile {
                    replaces: None,
                    parent: None,
                    name,
                    staged,
                    modified: None,
                })
            })
            .collect()
    }

    #[test]
    fn commit_of_many_files_lists_each_in_order_with_its_content_and_sidecar() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let results: Vec<Result<Node, VaultError>> =
            vault.commit_files(staged_files(&vault, &scratch, 40)?)?;
        let nodes: Vec<Node> = results
            .into_iter()
            .collect::<Result<Vec<Node>, VaultError>>()?;
        let key: MasterKey = vault.key()?;
        let committed: Vec<(String, String, Vec<u8>)> = nodes
            .iter()
            .map(|node| {
                let meta: BlobMeta =
                    blob_meta::decode(&key, &fs::read(vault.meta_path(&node.id))?)?;
                Ok((node.name.clone(), meta.name, read_back(&vault, node)?))
            })
            .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
        let expected: Vec<(String, String, Vec<u8>)> = (0..40)
            .map(|number| {
                let name: String = format!("{number}.txt");
                (name.clone(), name, number.to_string().into_bytes())
            })
            .collect();
        assert_eq!(committed, expected);
        Ok(())
    }

    #[test]
    fn commit_whose_sidecar_cannot_be_written_lists_nothing_and_removes_every_staged_file()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let files: Vec<NewFile> = staged_files(&vault, &scratch, 3)?;
        let ids: Vec<NodeId> = files.iter().map(|file| file.staged.id.clone()).collect();
        // A folder where the sidecar's temporary file goes makes its write fail.
        fs::create_dir(vault.meta_path(&ids[1]).with_extension("tmp"))?;
        let committed: Result<Vec<Result<Node, VaultError>>, VaultError> =
            vault.commit_files(files);
        let left: Vec<bool> = ids
            .iter()
            .map(|id| vault.staging_path(id).exists() || vault.meta_path(id).exists())
            .collect();
        assert!(committed.is_err());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        assert_eq!(left, [false, false, false]);
        Ok(())
    }

    #[test]
    fn purge_of_many_files_wipes_every_blob_sidecar_and_thumbnail() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let results: Vec<Result<Node, VaultError>> =
            vault.commit_files(staged_files(&vault, &scratch, 20)?)?;
        let ids: Vec<NodeId> = results
            .into_iter()
            .map(|result| result.map(|node| node.id))
            .collect::<Result<Vec<NodeId>, VaultError>>()?;
        fs::write(vault.thumbnail_path(&ids[7]), b"thumbnail")?;
        vault.trash(&ids)?;
        vault.purge(&ids)?;
        let left: usize = ids
            .iter()
            .flat_map(|id| {
                [
                    vault.blob_path(id),
                    vault.meta_path(id),
                    vault.thumbnail_path(id),
                ]
            })
            .filter(|path| path.exists())
            .count();
        assert_eq!(left, 0);
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn trash_keeps_the_blob_listed_through_the_unlock_repair() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"later")?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        let (mut reader, _): (BlobReader<File>, FileInfo) = vault.open_file(&node.id)?;
        assert_eq!(reader.read_chunk(0)?, b"later");
        assert!(vault.nodes()?.iter().all(|listed| listed.trashed.is_some()));
        Ok(())
    }

    #[test]
    fn purge_removes_the_blob_and_the_thumbnail() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"bye")?;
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"stay")?;
        assert!(matches!(
            vault.purge(std::slice::from_ref(&node.id)),
            Err(VaultError::Index(IndexError::NotFound))
        ));
        assert!(vault.blob_path(&node.id).exists());
        Ok(())
    }

    pub(super) fn relock(vault: &Vault) -> TestResult {
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn write_keeping_backup_never_writes_through_hard_links_at_its_temp_and_backup_names()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let index: PathBuf = scratch.0.join(INDEX_FILE);
        fs::write(&index, b"old index")?;
        let victims: [PathBuf; 2] = [scratch.0.join("thesis.docx"), scratch.0.join("taxes.pdf")];
        for (victim, planted) in victims
            .iter()
            .zip([index.with_extension("tmp"), backup_of(&index)])
        {
            fs::write(victim, b"years of work")?;
            fs::hard_link(victim, planted)?;
        }
        write_keeping_backup(&index, b"new index")?;
        assert_eq!(
            (fs::read(&index)?, fs::read(backup_of(&index))?),
            (b"new index".to_vec(), b"old index".to_vec())
        );
        assert_eq!(
            (fs::read(&victims[0])?, fs::read(&victims[1])?),
            (b"years of work".to_vec(), b"years of work".to_vec())
        );
        Ok(())
    }

    #[test]
    fn thumbnail_of_a_text_file_is_none() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"text")?;
        assert_eq!(vault.thumbnail(&node.id)?, None);
        Ok(())
    }

    #[test]
    fn cached_thumbnail_is_none_until_one_is_made_then_gives_it_bound_to_its_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "photo.png", b"png")?;
        assert_eq!(vault.cached_thumbnail(&node.id)?, None);
        vault.write_thumbnail(&node.id, THUMBNAIL)?;
        let bound: Zeroizing<Vec<u8>> = thumbnail::bind(THUMBNAIL, node.id.as_str())?;
        assert_eq!(
            vault.cached_thumbnail(&node.id)?.as_deref(),
            Some(&bound[..])
        );
        assert_eq!(vault.thumbnail(&node.id)?.as_deref(), Some(&bound[..]));
        assert!(bound.ends_with(&THUMBNAIL[2..]));
        Ok(())
    }

    #[test]
    fn cached_thumbnail_moved_from_another_item_or_not_bound_is_not_given() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let first: Node = import(&vault, &scratch, "a.png", b"a")?;
        let second: Node = import(&vault, &scratch, "b.png", b"b")?;
        vault.write_thumbnail(&first.id, THUMBNAIL)?;
        fs::copy(
            vault.thumbnail_path(&first.id),
            vault.thumbnail_path(&second.id),
        )?;
        let older: Vec<u8> = encrypt_bytes(&vault.key()?, THUMBNAIL)?;
        fs::write(vault.thumbnail_path(&first.id), older)?;
        assert_eq!(
            (
                vault.cached_thumbnail(&first.id)?,
                vault.cached_thumbnail(&second.id)?
            ),
            (None, None)
        );
        Ok(())
    }

    /// Two files of one size, whose blobs are then swapped on disk.
    fn swapped(scratch: &ScratchDir) -> Result<(Vault, Node, Node), Box<dyn std::error::Error>> {
        let vault: Vault = new_vault(scratch)?;
        let first: Node = import(&vault, scratch, "first.png", b"first")?;
        let second: Node = import(&vault, scratch, "other.png", b"other")?;
        swap_blobs(&vault, &first, &second)?;
        Ok((vault, first, second))
    }

    fn swap_blobs(vault: &Vault, first: &Node, second: &Node) -> TestResult {
        let held: PathBuf = vault.blob_path(&first.id).with_extension("held");
        fs::rename(vault.blob_path(&first.id), &held)?;
        fs::rename(vault.blob_path(&second.id), vault.blob_path(&first.id))?;
        fs::rename(&held, vault.blob_path(&second.id))?;
        Ok(())
    }

    fn is_other_content<T>(result: &Result<T, VaultError>) -> bool {
        matches!(result, Err(VaultError::Rejected(reason)) if *reason == OtherContent.to_string())
    }

    #[test]
    fn open_file_of_a_blob_swapped_with_one_of_the_same_size_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, first, second): (Vault, Node, Node) = swapped(&scratch)?;
        assert!(is_other_content(&vault.open_file(&first.id)));
        assert!(is_other_content(&vault.open_file(&second.id)));
        Ok(())
    }

    #[test]
    fn open_file_by_many_requests_at_once_reads_the_container_whole_once() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let video: Node = import(&vault, &scratch, "video.mp4", &vec![7_u8; 8 << 20])?;
        let start: std::sync::Barrier = std::sync::Barrier::new(8);
        let opened: Vec<bool> = std::thread::scope(|scope| {
            let requests: Vec<std::thread::ScopedJoinHandle<'_, bool>> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        vault.open_file(&video.id).is_ok()
                    })
                })
                .collect();
            requests
                .into_iter()
                .map(|request| request.join().unwrap_or(false))
                .collect()
        });
        assert_eq!(opened, [true; 8]);
        assert_eq!(vault.content_checks.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn open_file_checked_once_is_refused_after_a_swap() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let first: Node = import(&vault, &scratch, "first.png", b"first")?;
        let second: Node = import(&vault, &scratch, "other.png", b"other")?;
        let before: Vec<u8> = read_back(&vault, &first)?;
        assert_eq!(read_back(&vault, &first)?, before);
        swap_blobs(&vault, &first, &second)?;
        assert!(is_other_content(&vault.open_file(&first.id)));
        Ok(())
    }

    #[test]
    fn thumbnail_of_a_swapped_blob_is_refused_and_none_is_kept() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, first, _): (Vault, Node, Node) = swapped(&scratch)?;
        assert!(is_other_content(&vault.thumbnail(&first.id)));
        assert!(!vault.thumbnail_path(&first.id).exists());
        Ok(())
    }
    #[test]
    fn store_thumbnail_with_garbage_is_rejected() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "clip.mp4", b"not really a video")?;
        assert!(matches!(
            vault.store_thumbnail(&node.id, b"garbage"),
            Err(VaultError::Rejected(_))
        ));
        Ok(())
    }

    pub(super) fn names(vault: &Vault) -> Result<Vec<String>, VaultError> {
        Ok(vault.nodes()?.into_iter().map(|node| node.name).collect())
    }

    #[test]
    fn unlock_while_another_vault_holds_the_lock_is_refused_until_it_locks() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let first: Vault = new_vault(&scratch)?;
        let second: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let refused: Result<(), VaultError> = second.unlock(PASSWORD);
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let source: PathBuf = scratch.0.join("a.txt");
        fs::write(&source, b"a")?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let staging: PathBuf = vault.blob_path(&NodeId::generate()?).with_extension("part");
        fs::write(&staging, b"being encrypted")?;
        vault.unlock(PASSWORD)?;
        let committed: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            replaces: None,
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let _first: Vault = new_vault(&scratch)?;
        let second: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            second.create(PASSWORD),
            Err(VaultError::Rejected(ref reason)) if reason == OPEN_ELSEWHERE
        ));
        Ok(())
    }

    #[test]
    fn save_keeps_the_previous_index_as_backup_and_no_temp_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        let index: PathBuf = vault.root().join(INDEX_FILE);
        let previous: Vec<u8> = fs::read(&index)?;
        vault.create_folder(None, "Photos")?;
        assert_eq!(fs::read(backup_of(&index))?, previous);
        assert!(!index.with_extension("tmp").exists());
        Ok(())
    }

    #[test]
    fn unlock_with_a_missing_index_uses_the_unfinished_save() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"newest")?;
        vault.lock()?;
        let index: PathBuf = vault.root().join(INDEX_FILE);
        fs::rename(&index, index.with_extension("tmp"))?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["notes.txt"]);
        assert!(index.exists());
        Ok(())
    }

    #[test]
    fn unlock_with_an_index_that_cannot_be_read_fails_without_using_the_backup() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        vault.lock()?;
        let index: PathBuf = vault.root().join(INDEX_FILE);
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
    fn unlock_with_a_corrupt_index_uses_and_restores_the_backup() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "notes.txt", b"kept")?;
        vault.create_folder(None, "Lost in the damage")?;
        vault.lock()?;
        let index: PathBuf = vault.root().join(INDEX_FILE);
        fs::write(&index, b"damaged")?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["notes.txt"]);
        assert_eq!(fs::read(&index)?, fs::read(backup_of(&index))?);
        Ok(())
    }

    #[test]
    fn unlock_with_a_corrupt_index_and_no_backup_fails_and_stays_locked() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILE), b"damaged")?;
        assert!(matches!(
            vault.unlock("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn commit_whose_rename_fails_fails_cleanly_and_leaves_nothing_behind() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let source: PathBuf = scratch.0.join("notes.txt");
        fs::write(&source, b"original")?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let id: NodeId = staged.id.clone();
        // A folder under the final name makes every rename onto it fail.
        fs::create_dir(vault.blob_path(&id))?;
        let results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            replaces: None,
            parent: None,
            name: "notes.txt".to_owned(),
            staged,
            modified: None,
        }])?;
        let listed: Vec<String> = names(&vault)?;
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
    fn purge_wipes_the_sidecar_and_keeps_a_tombstone_until_the_next_unlock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"bye")?;
        assert!(vault.meta_path(&node.id).exists());
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        let (_, index): (MasterKey, Index) = vault.snapshot()?;
        assert!(!vault.meta_path(&node.id).exists());
        assert!(index.is_purged(&node.id));
        Ok(())
    }

    #[test]
    fn import_writes_an_encrypted_sidecar_with_the_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "Secret plan.txt", b"x")?;
        let sidecar: Vec<u8> = fs::read(vault.meta_path(&node.id))?;
        let meta: BlobMeta = blob_meta::decode(&vault.key()?, &sidecar)?;
        assert_eq!(
            (meta.name.as_str(), meta.mime.as_str(), meta.size),
            ("Secret plan.txt", "text/plain", 1)
        );
        assert!(!sidecar.windows(11).any(|window| window == b"Secret plan"));
        Ok(())
    }

    pub(super) fn reopened(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF)
    }

    pub fn read_back(vault: &Vault, node: &Node) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let (mut reader, info): (BlobReader<File>, FileInfo) = vault.open_file(&node.id)?;
        Ok(reader.read_range(0, info.size - 1)?)
    }
}
