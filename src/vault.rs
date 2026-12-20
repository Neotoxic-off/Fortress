//! A vault on disk: a header with the wrapped key, the encrypted index,
//! one encrypted blob per file and encrypted thumbnails.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow};
use serde::{Deserialize, Serialize};

use crate::crypto::{
    BlobReader, BlobWriter, CHUNK_SIZE, KdfParams, MasterKey, WrappedKey, decrypt_bytes,
    derive_key, encrypt_bytes, random_bytes, unwrap_key, wrap_key,
};
use crate::index::{Index, IndexError, Node, NodeId, NodeKind};
use crate::journal;
use crate::thumbnail;

pub const MIN_PASSWORD_CHARS: usize = 15;
const HEADER_FILE: &str = "vault.json";
const INDEX_FILE: &str = "index.bin";
const BLOBS_DIR: &str = "blobs";
const THUMBS_DIR: &str = "thumbs";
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
    kdf: KdfParams,
    salt: Vec<u8>,
    wrapped_key: WrappedKey,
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
}

impl StagedFile {
    /// Plain bytes that were encrypted.
    pub fn size(&self) -> u64 {
        self.size
    }
}

fn file_kind(name: &str, size: u64) -> NodeKind {
    let mime = mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    NodeKind::File { size, mime }
}

pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub mime: String,
}

struct Session {
    key: MasterKey,
    index: Index,
}

pub struct Vault {
    root: PathBuf,
    kdf: KdfParams,
    session: Mutex<Option<Session>>,
}

fn now() -> Result<u64, VaultError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|error| {
            VaultError::Internal(anyhow!("the system clock is set before 1970: {error}"))
        })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    let mut file = File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp, path)
}

/// Cleanup after a failed or finished operation; a file already gone is fine.
fn remove_leftover(path: &Path) {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            journal::error(&format!("could not remove {}: {error}", path.display()));
        }
        _ => {}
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

    fn write_index(&self, key: &MasterKey, index: &Index) -> Result<(), VaultError> {
        let blob = encrypt_bytes(key, &serde_json::to_vec(index)?)?;
        Ok(write_atomic(&self.root.join(INDEX_FILE), &blob)?)
    }

    pub fn create(&self, password: &str) -> Result<(), VaultError> {
        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(VaultError::WeakPassword);
        }
        if self.is_initialized() {
            return Err(VaultError::AlreadyInitialized);
        }
        fs::create_dir_all(self.root.join(BLOBS_DIR))?;
        fs::create_dir_all(self.root.join(THUMBS_DIR))?;
        let key = MasterKey::generate()?;
        let salt = random_bytes::<16>()?;
        let password_key = derive_key(password, &salt, self.kdf)?;
        let wrapped_key = wrap_key(&key, &password_key)?;
        let index = Index::default();
        self.write_index(&key, &index)?;
        let header = Header {
            version: FORMAT_VERSION,
            kdf: self.kdf,
            salt: salt.to_vec(),
            wrapped_key,
        };
        write_atomic(
            &self.root.join(HEADER_FILE),
            &serde_json::to_vec_pretty(&header)?,
        )?;
        *self.session()? = Some(Session { key, index });
        Ok(())
    }

    pub fn unlock(&self, password: &str) -> Result<(), VaultError> {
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
        let password_key = derive_key(password, &header.salt, header.kdf)?;
        let key = unwrap_key(&header.wrapped_key, &password_key)
            .map_err(|_| VaultError::WrongPassword)?;
        let index_bytes = decrypt_bytes(&key, &fs::read(self.root.join(INDEX_FILE))?)?;
        let index: Index = serde_json::from_slice(&index_bytes)?;
        *self.session()? = Some(Session { key, index });
        Ok(())
    }

    pub fn lock(&self) -> Result<(), VaultError> {
        *self.session()? = None;
        Ok(())
    }

    pub fn nodes(&self) -> Result<Vec<Node>, VaultError> {
        let guard = self.session()?;
        let session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.index.nodes().cloned().collect())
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
        let time = now()?;
        self.mutate(|index| index.rename(id, name, time))
    }

    pub fn move_nodes(&self, ids: &[NodeId], parent: Option<&NodeId>) -> Result<(), VaultError> {
        let time = now()?;
        self.mutate(|index| {
            ids.iter()
                .try_for_each(|id| index.move_node(id, parent, time))
        })
    }

    pub fn delete(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        for id in self.mutate(|index| index.remove(ids))? {
            remove_leftover(&self.blob_path(&id));
            remove_leftover(&self.thumbnail_path(&id));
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

    /// Encrypts `source` into a blob and authenticates every chunk of it.
    pub fn stage_file(
        &self,
        source: &Path,
        progress: &mut dyn FnMut(u64),
    ) -> Result<StagedFile, VaultError> {
        let key = self.key()?;
        let id = NodeId::generate()?;
        let temp = self.blob_path(&id).with_extension("part");
        let sealed = encrypt_file(&key, source, &temp, progress).and_then(|size| {
            BlobReader::open(File::open(&temp)?, &key, size)?.verify_all()?;
            fs::rename(&temp, self.blob_path(&id))?;
            Ok(size)
        });
        match sealed {
            Ok(size) => Ok(StagedFile { id, size }),
            Err(error) => {
                remove_leftover(&temp);
                Err(error.into())
            }
        }
    }

    /// Lists staged files in the index with one write; a rejected file's blob is removed.
    pub fn commit_files(
        &self,
        files: Vec<NewFile>,
    ) -> Result<Vec<Result<Node, IndexError>>, VaultError> {
        let blobs: Vec<PathBuf> = files
            .iter()
            .map(|file| self.blob_path(&file.staged.id))
            .collect();
        let committed = now().and_then(|time| {
            self.mutate(|index| {
                let added = files.into_iter().map(|file| {
                    let kind = file_kind(&file.name, file.staged.size);
                    index.add_file(file.staged.id, file.parent.as_ref(), &file.name, kind, time)
                });
                Ok(added.collect::<Vec<_>>())
            })
        });
        let rejected = |index: usize| {
            committed.as_ref().map_or(true, |results| {
                results.get(index).is_none_or(Result::is_err)
            })
        };
        for (index, blob) in blobs.iter().enumerate() {
            if rejected(index) {
                remove_leftover(blob);
            }
        }
        committed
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
        let source = BlobReader::open(File::open(self.blob_path(id))?, &key, info.size)?
            .read_range(0, info.size - 1)?;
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
        let jpeg = thumbnail::from_image_bytes(image).map_err(|error| {
            VaultError::Rejected(format!("The thumbnail is not a valid image: {error}"))
        })?;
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

    fn new_vault(scratch: &ScratchDir) -> Result<Vault, Box<dyn std::error::Error>> {
        let vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        vault.create(PASSWORD)?;
        Ok(vault)
    }

    fn import(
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
        let bad_blob = vault.blob_path(&bad.id);
        let results = vault.commit_files(vec![
            NewFile {
                parent: None,
                name: "a.txt".to_owned(),
                staged: good,
            },
            NewFile {
                parent: None,
                name: "../a.txt".to_owned(),
                staged: bad,
            },
        ])?;
        assert_eq!((results[0].is_ok(), results[1].is_err()), (true, true));
        assert!(!bad_blob.exists());
        Ok(())
    }

    #[test]
    fn delete_removes_the_blob() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = new_vault(&scratch)?;
        let node = import(&vault, &scratch, "notes.txt", b"bye")?;
        vault.delete(std::slice::from_ref(&node.id))?;
        assert!(!vault.blob_path(&node.id).exists());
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
}
