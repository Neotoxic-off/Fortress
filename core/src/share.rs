//! Sealed share packages: a selection of the vault in one `.fortress-share` file that opens with
//! the passphrase Fortress shows once when it seals it. The layout is in docs/FORMAT.md.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto::{
    BlobReader, BlobWriter, CheckedReader, KdfParams, MasterKey, WrappedKey, decrypt_bytes,
    derive_key, encrypt_bytes, encrypted_size, random_bytes, unwrap_key, wrap_key,
};
use crate::exporter::{reserve, safe_name};
use crate::index::{ExportItem, IndexError, NodeId, NodeKind, validate_name};
use crate::recovery;
use crate::task::Task;
use crate::vault::{FileInfo, NewFile, StagedFile, Vault, VaultError, remove_leftover};
use crate::zone::{self, Zone};

pub const EXTENSION: &str = "fortress-share";
const MAGIC: &[u8; 4] = b"FTSP";
const VERSION: u32 = 1;
const SALT_SIZE: usize = 16;
const MAX_HEADER_BYTES: u32 = 4096;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 64;
/// Names across every path, so a manifest of deep folders cannot flood the index.
const MAX_SEGMENTS: usize = 200_000;
/// Distinct folders one package may create.
const MAX_FOLDERS: usize = 100_000;
/// The file name when the selection holds more than one item.
const SEVERAL_ITEMS: &str = "Fortress Share";
const NOT_A_PACKAGE: &str = "This file is not a Fortress share package.";
const NEWER_PACKAGE: &str =
    "This share package was made by a newer Fortress. Update Fortress to open it.";
const DAMAGED: &str = "This share package is damaged or incomplete.";
const WRONG_PASSPHRASE: &str = "That passphrase does not open this share package.";
const NOT_A_PASSPHRASE: &str = "That is not a share passphrase. Check it for typos.";

/// Readable before the passphrase is known; every field is checked or authenticated later.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Header {
    kdf: KdfParams,
    salt: Vec<u8>,
    /// The manifest key, wrapped with the key derived from the passphrase.
    key: WrappedKey,
    manifest_size: u64,
}

/// A folder (no `file`) or a file of the package, by its path from the top of the package.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    path: Vec<String>,
    modified: u64,
    file: Option<SealedFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SealedFile {
    size: u64,
    /// This file's own key, wrapped with the passphrase key, so blobs cannot be swapped.
    key: WrappedKey,
}

fn part_path(path: &Path) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// The most a package is sealed with: the passphrase holds 256 random bits, so more buys nothing,
/// and earlier releases refuse a package asking for more.
const MOST_KDF: KdfParams = KdfParams {
    memory_kib: 64 * 1024,
    iterations: 3,
    parallelism: 1,
};

/// The vault's cost, lowered to `MOST_KDF` where it asks for more.
fn sealing_kdf(kdf: KdfParams) -> KdfParams {
    KdfParams {
        memory_kib: kdf.memory_kib.min(MOST_KDF.memory_kib),
        iterations: kdf.iterations.min(MOST_KDF.iterations),
        parallelism: kdf.parallelism.min(MOST_KDF.parallelism),
    }
}

/// A package asking for more than `MOST_KDF` only makes the reader spend memory and time.
fn affordable(kdf: KdfParams) -> bool {
    let most: KdfParams = MOST_KDF;
    kdf.memory_kib <= most.memory_kib
        && kdf.iterations <= most.iterations
        && kdf.parallelism <= most.parallelism
}

fn rejected(reason: &str) -> VaultError {
    VaultError::Rejected(reason.to_owned())
}

/// A package cut short reads as damaged; any other read error is the disk's.
fn read_error(error: io::Error) -> VaultError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        rejected(DAMAGED)
    } else {
        error.into()
    }
}

pub(crate) fn counter(task: &Task) -> impl FnMut(u64) -> io::Result<()> + '_ {
    move |bytes| {
        task.update(|progress| progress.done_bytes += bytes)
            .map_err(io::Error::other)
    }
}

/// A new random passphrase, written like a recovery key: 13 groups of 4 letters and digits.
pub fn new_passphrase() -> Result<Zeroizing<String>> {
    Ok(recovery::format(&*recovery::generate()?))
}

/// The passphrase as it was sealed with, whatever case, spaces and dashes it was typed with.
fn canonical(text: &str) -> Result<Zeroizing<String>, VaultError> {
    let bytes: Zeroizing<[u8; 32]> =
        recovery::parse(text).map_err(|_| rejected(NOT_A_PASSPHRASE))?;
    Ok(recovery::format(&bytes))
}

/// Seals an export plan of `vault` into a new package in `folder`.
pub struct SealJob {
    pub vault: Arc<Vault>,
    pub items: Vec<ExportItem>,
    pub kdf: KdfParams,
    pub folder: PathBuf,
    pub passphrase: Zeroizing<String>,
}

impl SealJob {
    /// Writes `<name>.fortress-share` next to what is in the folder, never over it; a package
    /// that could not be finished is removed.
    pub fn run(&self, task: &Task) -> Result<()> {
        self.announce(task)?;
        let name: String = safe_name(&format!("{}.{EXTENSION}", self.package_name()));
        let path: PathBuf = reserve(&self.folder, &name, |path| File::create_new(path).map(drop))?;
        let part: PathBuf = part_path(&path);
        let written: Result<()> = self
            .write_file(&part, task)
            .and_then(|()| Ok(fs::rename(&part, &path)?));
        if written.is_err() {
            remove_leftover(&part);
            remove_leftover(&path);
        }
        written
    }

    /// Writes the package under its `.part` name, which is renamed once complete.
    fn write_file(&self, path: &Path, task: &Task) -> Result<()> {
        let mut output: BufWriter<File> = BufWriter::new(File::create_new(path)?);
        self.write(&mut output, task)?;
        output
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?
            .sync_all()?;
        Ok(())
    }

    fn package_name(&self) -> &str {
        let mut top = self.items.iter().filter(|item| item.parent.is_none());
        match (top.next(), top.next()) {
            (Some(only), None) => &only.node.name,
            _ => SEVERAL_ITEMS,
        }
    }

    fn announce(&self, task: &Task) -> Result<()> {
        let sizes: Vec<u64> = self
            .items
            .iter()
            .filter_map(|item| match item.node.kind {
                NodeKind::File { size, .. } => Some(size),
                NodeKind::Folder => None,
            })
            .collect();
        task.update(|progress| {
            progress.total_files = sizes.len() as u64;
            progress.total_bytes = sizes.iter().sum();
        })
    }

    /// Header, encrypted manifest, then each file re-encrypted under its own key.
    fn write(&self, output: &mut impl Write, task: &Task) -> Result<()> {
        let salt: [u8; 16] = random_bytes::<SALT_SIZE>()?;
        let kdf: KdfParams = sealing_kdf(self.kdf);
        let passphrase_key: Zeroizing<[u8; 32]> = derive_key(&self.passphrase, &salt, kdf)?;
        let (entries, keys): (Vec<Entry>, Vec<Option<MasterKey>>) =
            self.entries(&passphrase_key)?;
        let manifest_key: MasterKey = MasterKey::generate()?;
        let manifest: Vec<u8> = encrypt_bytes(
            &manifest_key,
            &Zeroizing::new(serde_json::to_vec(&entries)?),
        )?;
        let header: Vec<u8> = serde_json::to_vec(&Header {
            kdf,
            salt: salt.to_vec(),
            key: wrap_key(&manifest_key, &passphrase_key)?,
            manifest_size: manifest.len() as u64,
        })?;
        output.write_all(MAGIC)?;
        output.write_all(&VERSION.to_le_bytes())?;
        output.write_all(&u32::try_from(header.len())?.to_le_bytes())?;
        output.write_all(&header)?;
        output.write_all(&manifest)?;
        self.write_files(&keys, output, task)?;
        Ok(output.flush()?)
    }

    /// One entry per item, paths built from the parents that come before their children, and a
    /// fresh key for each file.
    fn entries(&self, passphrase_key: &[u8; 32]) -> Result<(Vec<Entry>, Vec<Option<MasterKey>>)> {
        let (mut entries, mut keys): (Vec<Entry>, Vec<Option<MasterKey>>) =
            (Vec::new(), Vec::new());
        for item in &self.items {
            let parent: Option<&Entry> = item.parent.and_then(|position| entries.get(position));
            let mut path: Vec<String> =
                parent.map_or_else(Vec::new, |entry: &Entry| entry.path.clone());
            path.push(item.node.name.clone());
            let (file, key): (Option<SealedFile>, Option<MasterKey>) = match item.node.kind {
                NodeKind::File { size, .. } => {
                    let key: MasterKey = MasterKey::generate()?;
                    let wrapped: WrappedKey = wrap_key(&key, passphrase_key)?;
                    (Some(SealedFile { size, key: wrapped }), Some(key))
                }
                NodeKind::Folder => (None, None),
            };
            entries.push(Entry {
                path,
                modified: item.node.modified,
                file,
            });
            keys.push(key);
        }
        Ok((entries, keys))
    }

    fn write_files(
        &self,
        keys: &[Option<MasterKey>],
        output: &mut impl Write,
        task: &Task,
    ) -> Result<()> {
        let mut progress = counter(task);
        for (item, key) in self.items.iter().zip(keys) {
            let Some(key): &Option<MasterKey> = key else {
                continue;
            };
            let (blob, info): (BlobReader<File>, FileInfo) = self.vault.open_blob(&item.node.id)?;
            let mut reader: CheckedReader<File> = CheckedReader::new(blob, info.hash.as_deref());
            let mut writer = BlobWriter::new(&mut *output, key)?;
            let chunks: u64 = reader.chunk_count();
            for index in 0..chunks {
                let chunk: Zeroizing<Vec<u8>> = Zeroizing::new(reader.read_chunk(index)?);
                writer.write_chunk(&chunk, index + 1 == chunks)?;
                progress(chunk.len() as u64)?;
            }
            // A blob swapped with another file's fails the seal, which removes the package.
            reader.finish()?;
            writer.finish()?;
            task.update(|progress| progress.done_files += 1)?;
        }
        Ok(())
    }
}

/// One blob inside the package file, read as if it were a file of its own.
struct Section<'a> {
    file: &'a File,
    start: u64,
    length: u64,
    position: u64,
}

impl Read for Section<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left: usize =
            usize::try_from(self.length.saturating_sub(self.position)).unwrap_or(usize::MAX);
        let wanted: usize = buffer.len().min(left);
        let mut file: &File = self.file;
        file.seek(SeekFrom::Start(self.start + self.position))?;
        let read: usize = file.read(&mut buffer[..wanted])?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for Section<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target: Option<u64> = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.length.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = target.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "seek outside a package blob")
        })?;
        Ok(self.position)
    }
}

/// The plain content of a blob, each chunk authenticated before any of it is handed out.
pub(crate) struct Plain<R: Read + Seek> {
    reader: BlobReader<R>,
    next: u64,
    chunk: Zeroizing<Vec<u8>>,
    offset: usize,
}

impl<R: Read + Seek> Plain<R> {
    pub fn new(reader: BlobReader<R>) -> Self {
        Self {
            reader,
            next: 0,
            chunk: Zeroizing::default(),
            offset: 0,
        }
    }
}

impl<R: Read + Seek> Read for Plain<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.offset == self.chunk.len() {
            if self.next == self.reader.chunk_count() {
                return Ok(0);
            }
            self.chunk = Zeroizing::new(
                self.reader
                    .read_chunk(self.next)
                    .map_err(io::Error::other)?,
            );
            self.next += 1;
            self.offset = 0;
        }
        let count: usize = buffer.len().min(self.chunk.len() - self.offset);
        buffer[..count].copy_from_slice(&self.chunk[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

/// A package whose manifest opened with the passphrase and passed every check.
pub struct Package {
    file: File,
    entries: Vec<Entry>,
    passphrase_key: Zeroizing<[u8; 32]>,
    /// Where the first file's blob starts.
    data_start: u64,
    /// The package file's Mark of the Web, at least Internet: its files came from someone else.
    zone: Option<Zone>,
}

/// Opens the package at `path`; a wrong passphrase, another kind of file or a damaged package is
/// refused with a message that says which.
pub fn open(path: &Path, passphrase: &str) -> Result<Package, VaultError> {
    let passphrase: Zeroizing<String> = canonical(passphrase)?;
    let mut file: File = File::open(path)?;
    let length: u64 = file.metadata()?.len();
    let header: Header = read_header(&mut file)?;
    let passphrase_key: Zeroizing<[u8; 32]> =
        derive_key(&passphrase, &header.salt, header.kdf).map_err(|_| rejected(DAMAGED))?;
    let manifest_key: MasterKey =
        unwrap_key(&header.key, &passphrase_key).map_err(|_| rejected(WRONG_PASSPHRASE))?;
    let manifest_start: u64 = file.stream_position()?;
    let data_start: u64 = manifest_start + header.manifest_size;
    let room: u64 = length
        .checked_sub(data_start)
        .ok_or_else(|| rejected(DAMAGED))?;
    let entries: Vec<Entry> = read_manifest(&mut file, header.manifest_size, &manifest_key)?;
    check_entries(&entries, room)?;
    Ok(Package {
        file,
        entries,
        passphrase_key,
        data_start,
        zone: zone::read(path).map(Zone::from_elsewhere),
    })
}

fn read_u32(input: &mut impl Read) -> Result<u32, VaultError> {
    let mut raw: [u8; 4] = [0_u8; 4];
    input.read_exact(&mut raw).map_err(read_error)?;
    Ok(u32::from_le_bytes(raw))
}

fn read_header(file: &mut File) -> Result<Header, VaultError> {
    let mut magic: [u8; 4] = [0_u8; 4];
    file.read_exact(&mut magic)
        .map_err(|_| rejected(NOT_A_PACKAGE))?;
    if &magic != MAGIC {
        return Err(rejected(NOT_A_PACKAGE));
    }
    if read_u32(file)? != VERSION {
        return Err(rejected(NEWER_PACKAGE));
    }
    let length: u32 = read_u32(file)?;
    if length > MAX_HEADER_BYTES {
        return Err(rejected(DAMAGED));
    }
    let mut bytes: Vec<u8> = vec![0_u8; usize::try_from(length).map_err(anyhow::Error::from)?];
    file.read_exact(&mut bytes).map_err(read_error)?;
    let header: Header = serde_json::from_slice(&bytes).map_err(|_| rejected(DAMAGED))?;
    let usable: bool = header.salt.len() == SALT_SIZE
        && header.manifest_size <= MAX_MANIFEST_BYTES
        && affordable(header.kdf);
    if !usable {
        return Err(rejected(DAMAGED));
    }
    Ok(header)
}

fn read_manifest(file: &mut File, size: u64, key: &MasterKey) -> Result<Vec<Entry>, VaultError> {
    let mut sealed: Vec<u8> = vec![0_u8; usize::try_from(size).map_err(anyhow::Error::from)?];
    file.read_exact(&mut sealed).map_err(read_error)?;
    let plain: Zeroizing<Vec<u8>> =
        Zeroizing::new(decrypt_bytes(key, &sealed).map_err(|_| rejected(DAMAGED))?);
    serde_json::from_slice(&plain).map_err(|_| rejected(DAMAGED))
}

/// Every entry is checked before any blob is read: a bounded count and depth, names the vault
/// accepts (no separators, no `.` or `..`), and blobs that fill the rest of the file exactly.
fn check_entries(entries: &[Entry], room: u64) -> Result<(), VaultError> {
    if !within_limits(entries) {
        return Err(rejected(DAMAGED));
    }
    let mut needed: u64 = 0;
    for entry in entries {
        let named: bool = !entry.path.is_empty()
            && entry.path.len() <= MAX_DEPTH
            && entry.path.iter().all(|name| validate_name(name).is_ok());
        // A date the system cannot hold would stop the job halfway.
        let dated: bool = UNIX_EPOCH
            .checked_add(Duration::from_secs(entry.modified))
            .is_some();
        let size: u64 = entry.file.as_ref().map_or(0, |file| file.size);
        if !named || !dated || size > room {
            return Err(rejected(DAMAGED));
        }
        if entry.file.is_some() {
            needed = needed.saturating_add(encrypted_size(size));
        }
    }
    if needed == room {
        Ok(())
    } else {
        Err(rejected(DAMAGED))
    }
}

/// At most `MAX_ENTRIES` entries, `MAX_SEGMENTS` names in all and `MAX_FOLDERS` folders.
fn within_limits(entries: &[Entry]) -> bool {
    if entries.len() > MAX_ENTRIES
        || entries.iter().map(|entry| entry.path.len()).sum::<usize>() > MAX_SEGMENTS
    {
        return false;
    }
    let mut folders: HashSet<&[String]> = HashSet::new();
    for entry in entries {
        let depth: usize = entry
            .path
            .len()
            .saturating_sub(usize::from(entry.file.is_some()));
        folders.extend((1..=depth).filter_map(|end| entry.path.get(..end)));
    }
    folders.len() <= MAX_FOLDERS
}

/// A file's blob and where it starts in the package.
struct Placed<'a> {
    entry: &'a Entry,
    file: &'a SealedFile,
    start: u64,
}

fn discard_all(vault: &Vault, staged: Vec<Option<StagedFile>>) {
    staged
        .into_iter()
        .flatten()
        .for_each(|one| vault.discard(&one));
}

fn new_file(entry: &Entry, staged: StagedFile, parent: Option<NodeId>) -> NewFile {
    NewFile {
        replaces: None,
        parent,
        name: entry.path.last().cloned().unwrap_or_default(),
        staged,
        modified: Some(UNIX_EPOCH + Duration::from_secs(entry.modified)),
    }
}

impl Package {
    /// Decrypts every file into the vault, then lists the package's content in a new folder
    /// named `folder` at the top of the vault. Nothing is listed when one file fails to decrypt.
    pub fn add_to(&self, vault: &Vault, folder: &str, task: &Task) -> Result<()> {
        self.announce(task)?;
        let staged: Vec<Option<StagedFile>> = self.stage_all(vault, task)?;
        let placed: Result<Vec<Result<Option<NodeId>, IndexError>>, VaultError> = vault
            .create_folder(None, folder)
            .and_then(|top| vault.ensure_folder_paths(Some(&top.id), &self.folder_paths()));
        let parents: Vec<Result<Option<NodeId>, IndexError>> = match placed {
            Ok(parents) => parents,
            Err(error) => {
                discard_all(vault, staged);
                return Err(error.into());
            }
        };
        let mut files: Vec<(&Entry, NewFile)> = Vec::new();
        for ((entry, staged), parent) in self.entries.iter().zip(staged).zip(parents) {
            match (staged, parent) {
                (Some(staged), Ok(parent)) => files.push((entry, new_file(entry, staged, parent))),
                (staged, Err(error)) => {
                    discard_all(vault, vec![staged]);
                    task.fail(&entry.path.join("/"), &error.to_string())?;
                }
                (None, Ok(_)) => {}
            }
        }
        commit(vault, files, task)
    }

    fn announce(&self, task: &Task) -> Result<()> {
        let sizes: Vec<u64> = self
            .entries
            .iter()
            .filter_map(|entry| entry.file.as_ref().map(|file| file.size))
            .collect();
        task.update(|progress| {
            progress.total_files = sizes.len() as u64;
            progress.total_bytes = sizes.iter().sum();
        })
    }

    /// The folder each entry goes into, below the new top folder; a folder entry is its own.
    fn folder_paths(&self) -> Vec<Vec<String>> {
        self.entries
            .iter()
            .map(|entry| match (&entry.file, entry.path.split_last()) {
                (Some(_), Some((_, folders))) => folders.to_vec(),
                _ => entry.path.clone(),
            })
            .collect()
    }

    /// Stages every file in order; when one fails, those already staged are removed.
    fn stage_all(&self, vault: &Vault, task: &Task) -> Result<Vec<Option<StagedFile>>> {
        let mut staged: Vec<Option<StagedFile>> = Vec::with_capacity(self.entries.len());
        let mut start: u64 = self.data_start;
        for entry in &self.entries {
            let Some(file): &Option<SealedFile> = &entry.file else {
                staged.push(None);
                continue;
            };
            match self.stage_one(vault, &Placed { entry, file, start }, task) {
                Ok(one) => staged.push(Some(one)),
                Err(error) => {
                    discard_all(vault, staged);
                    return Err(error.into());
                }
            }
            start += encrypted_size(file.size);
        }
        Ok(staged)
    }

    /// Decrypts one blob, authenticating each chunk, and encrypts it again with the vault key.
    fn stage_one(
        &self,
        vault: &Vault,
        placed: &Placed<'_>,
        task: &Task,
    ) -> Result<StagedFile, VaultError> {
        task.update(|progress| progress.current = Some(placed.entry.path.join("/")))?;
        let key: MasterKey =
            unwrap_key(&placed.file.key, &self.passphrase_key).map_err(|_| rejected(DAMAGED))?;
        let section: Section<'_> = Section {
            file: &self.file,
            start: placed.start,
            length: encrypted_size(placed.file.size),
            position: 0,
        };
        let reader: BlobReader<Section<'_>> =
            BlobReader::open(section, &key, placed.file.size).map_err(|_| rejected(DAMAGED))?;
        let staged: StagedFile = vault
            .stage_stream(&mut Plain::new(reader), &mut counter(task))?
            .with_zone(self.zone.clone());
        task.update(|progress| progress.done_files += 1)?;
        Ok(staged)
    }
}

fn commit(vault: &Vault, files: Vec<(&Entry, NewFile)>, task: &Task) -> Result<()> {
    let (entries, files): (Vec<&Entry>, Vec<NewFile>) = files.into_iter().unzip();
    for (entry, added) in entries.iter().zip(vault.commit_files(files)?) {
        if let Err(error) = added {
            task.fail(&entry.path.join("/"), &error.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::index::Node;
    use crate::testing::{FAST_KDF, ScratchDir, TestResult, import, new_vault};
    use crate::vault::tests::read_back;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    struct Shared {
        scratch: ScratchDir,
        vault: Arc<Vault>,
    }

    impl Shared {
        fn new() -> Fallible<Self> {
            let scratch: ScratchDir = ScratchDir::new()?;
            let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
            Ok(Self { scratch, vault })
        }

        fn file(&self, name: &str, content: &[u8]) -> Fallible<Node> {
            import(&self.vault, &self.scratch, name, content)
        }

        fn job(&self, ids: &[NodeId]) -> Fallible<SealJob> {
            Ok(SealJob {
                vault: Arc::clone(&self.vault),
                items: self.vault.export_plan(ids)?,
                kdf: FAST_KDF,
                folder: self.scratch.0.clone(),
                passphrase: new_passphrase()?,
            })
        }

        /// The package of `ids` and its passphrase.
        fn seal(&self, ids: &[NodeId]) -> Fallible<(Vec<u8>, Zeroizing<String>)> {
            let job: SealJob = self.job(ids)?;
            let mut package: Vec<u8> = Vec::new();
            job.write(&mut package, &Task::new("share package"))?;
            Ok((package, job.passphrase))
        }

        fn open(&self, package: &[u8], passphrase: &str) -> Fallible<Result<Package, VaultError>> {
            let path: PathBuf = self.scratch.0.join("received.fortress-share");
            fs::write(&path, package)?;
            Ok(open(&path, passphrase))
        }

        fn names(&self) -> Fallible<Vec<String>> {
            let mut names: Vec<String> = self
                .vault
                .nodes()?
                .into_iter()
                .map(|node| node.name)
                .collect();
            names.sort();
            Ok(names)
        }
    }

    fn reason(result: Result<Package, VaultError>) -> String {
        match result {
            Err(VaultError::Rejected(reason)) => reason,
            Err(error) => error.to_string(),
            Ok(_) => "opened".to_owned(),
        }
    }

    /// The zone of each file the package at `package` adds, in name order.
    fn zones_added(
        shared: &Shared,
        ids: &[NodeId],
        mark: Option<&Zone>,
    ) -> Fallible<Vec<Option<Zone>>> {
        let (package, passphrase): (Vec<u8>, Zeroizing<String>) = shared.seal(ids)?;
        let path: PathBuf = shared.scratch.0.join("received.fortress-share");
        fs::write(&path, &package)?;
        if let Some(zone) = mark {
            zone::write(&path, zone)?;
        }
        open(&path, &passphrase)?.add_to(&shared.vault, "Shared", &Task::new("share package"))?;
        let shared_folder: NodeId = shared
            .vault
            .nodes()?
            .into_iter()
            .find(|node| node.name == "Shared")
            .ok_or("no shared folder")?
            .id;
        Ok(shared
            .vault
            .nodes()?
            .into_iter()
            .filter(|node| node.parent.as_ref() == Some(&shared_folder))
            .map(|node| match node.kind {
                NodeKind::File { zone, .. } => zone,
                NodeKind::Folder => None,
            })
            .collect())
    }

    #[cfg(windows)]
    #[test]
    fn add_to_of_a_package_with_a_mark_of_the_web_marks_its_files_from_the_internet_at_least()
    -> TestResult {
        let shared: Shared = Shared::new()?;
        let photo: Node = shared.file("photo.jpg", b"pixels")?;
        let intranet: Zone = Zone {
            zone_id: 1,
            referrer_url: None,
            host_url: Some("https://share.example/p".to_owned()),
        };
        let zones: Vec<Option<Zone>> = zones_added(&shared, &[photo.id], Some(&intranet))?;
        assert_eq!(
            zones,
            [Some(Zone {
                zone_id: 3,
                ..intranet
            })]
        );
        Ok(())
    }

    #[test]
    fn add_to_of_a_package_without_a_mark_of_the_web_marks_nothing() -> TestResult {
        let shared: Shared = Shared::new()?;
        let photo: Node = shared.file("photo.jpg", b"pixels")?;
        assert_eq!(zones_added(&shared, &[photo.id], None)?, [None]);
        Ok(())
    }

    #[test]
    fn seal_of_a_file_whose_blob_was_swapped_with_another_fails() -> TestResult {
        let shared: Shared = Shared::new()?;
        let first: Node = shared.file("first.txt", b"alpha")?;
        let other: Node = shared.file("other.txt", b"bravo")?;
        let blobs: PathBuf = shared.vault.root().join("blobs");
        let held: PathBuf = blobs.join("held");
        fs::rename(blobs.join(first.id.as_str()), &held)?;
        fs::rename(blobs.join(other.id.as_str()), blobs.join(first.id.as_str()))?;
        fs::rename(&held, blobs.join(other.id.as_str()))?;
        let sealed: Fallible<(Vec<u8>, Zeroizing<String>)> = shared.seal(&[first.id]);
        assert!(
            sealed.is_err_and(|error| error.to_string() == crate::crypto::OtherContent.to_string())
        );
        Ok(())
    }

    #[test]
    fn add_to_of_a_sealed_package_recreates_its_folders_and_files_in_a_new_folder() -> TestResult {
        let shared: Shared = Shared::new()?;
        let trip: Node = shared.vault.create_folder(None, "Trip")?;
        shared.vault.create_folder(Some(&trip.id), "Empty")?;
        let photo: Node = shared.file("photo.jpg", b"pixels")?;
        shared.vault.move_nodes(&[photo.id], Some(&trip.id))?;
        let (package, passphrase): (Vec<u8>, Zeroizing<String>) =
            shared.seal(std::slice::from_ref(&trip.id))?;
        let task: Task = Task::new("share package");
        shared
            .open(&package, &passphrase)??
            .add_to(&shared.vault, "Shared", &task)?;
        let copy: Node = shared
            .vault
            .nodes()?
            .into_iter()
            .find(|node| node.name == "photo.jpg" && node.parent != Some(trip.id.clone()))
            .ok_or("no copy")?;
        assert_eq!(read_back(&shared.vault, &copy)?, b"pixels");
        assert_eq!(
            shared.names()?,
            [
                "Empty",
                "Empty",
                "Shared",
                "Trip",
                "Trip",
                "photo.jpg",
                "photo.jpg"
            ]
        );
        assert_eq!(task.progress()?.done_files, 1);
        Ok(())
    }

    #[test]
    fn open_with_the_passphrase_typed_in_lowercase_without_dashes_opens() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (package, passphrase): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        let typed: String = passphrase.replace('-', " ").to_lowercase();
        assert_eq!(reason(shared.open(&package, &typed)?), "opened");
        Ok(())
    }

    #[test]
    fn open_with_another_passphrase_is_refused_as_wrong() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (package, _): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        let other: Zeroizing<String> = new_passphrase()?;
        assert_eq!(reason(shared.open(&package, &other)?), WRONG_PASSPHRASE);
        Ok(())
    }

    #[test]
    fn open_with_text_that_is_no_passphrase_is_refused() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (package, _): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        assert_eq!(
            reason(shared.open(&package, "password123")?),
            NOT_A_PASSPHRASE
        );
        Ok(())
    }

    #[test]
    fn open_of_a_package_cut_short_or_with_bytes_added_is_refused_as_damaged() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (package, passphrase): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        let longer: Vec<u8> = [package.as_slice(), b"x"].concat();
        let reasons: [String; 3] = [
            reason(shared.open(&package[..package.len() - 1], &passphrase)?),
            reason(shared.open(&longer, &passphrase)?),
            reason(shared.open(&package[..40], &passphrase)?),
        ];
        assert_eq!(reasons, [DAMAGED; 3]);
        Ok(())
    }

    #[test]
    fn open_of_a_file_that_is_no_package_or_from_a_newer_version_is_refused() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (mut package, passphrase): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        let other: String = reason(shared.open(b"PK\x03\x04 a zip", &passphrase)?);
        package[4] = 2;
        let newer: String = reason(shared.open(&package, &passphrase)?);
        assert_eq!(
            [other.as_str(), newer.as_str()],
            [NOT_A_PACKAGE, NEWER_PACKAGE]
        );
        Ok(())
    }

    #[test]
    fn add_to_of_a_package_with_a_changed_byte_fails_and_lists_nothing() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let (mut package, passphrase): (Vec<u8>, Zeroizing<String>) = shared.seal(&[notes.id])?;
        let last: usize = package.len() - 1;
        package[last] ^= 1;
        let opened: Package = shared.open(&package, &passphrase)??;
        let added: Result<()> = opened.add_to(&shared.vault, "Shared", &Task::new("share package"));
        assert!(added.is_err());
        assert_eq!(shared.names()?, ["notes.txt"]);
        Ok(())
    }

    #[test]
    fn add_to_of_a_package_with_two_files_swapped_fails() -> TestResult {
        let shared: Shared = Shared::new()?;
        let first: Node = shared.file("a.txt", b"aaaa")?;
        let second: Node = shared.file("b.txt", b"bbbb")?;
        let (package, passphrase): (Vec<u8>, Zeroizing<String>) =
            shared.seal(&[first.id, second.id])?;
        let blob: usize = usize::try_from(encrypted_size(4))?;
        let (head, blobs): (&[u8], &[u8]) = package.split_at(package.len() - 2 * blob);
        let swapped: Vec<u8> = [head, &blobs[blob..], &blobs[..blob]].concat();
        let opened: Package = shared.open(&swapped, &passphrase)??;
        let added: Result<()> = opened.add_to(&shared.vault, "Shared", &Task::new("share package"));
        assert!(added.is_err());
        assert_eq!(shared.names()?, ["a.txt", "b.txt"]);
        Ok(())
    }

    fn entry(path: &[&str], size: Option<u64>) -> Fallible<Entry> {
        let key: WrappedKey = wrap_key(&MasterKey::generate()?, &[7; 32])?;
        Ok(Entry {
            path: path.iter().map(|name| (*name).to_owned()).collect(),
            modified: 0,
            file: size.map(|size| SealedFile { size, key }),
        })
    }

    #[test]
    fn check_entries_refuses_unsafe_paths_and_sizes_that_do_not_fill_the_package() -> TestResult {
        let room: u64 = encrypted_size(5);
        let deep: Vec<&str> = vec!["a"; MAX_DEPTH + 1];
        let cases: [(Entry, u64); 8] = [
            (entry(&["..", "x.txt"], Some(5))?, room),
            (entry(&["a/b.txt"], Some(5))?, room),
            (entry(&["C:\\Windows\\x.txt"], Some(5))?, room),
            (entry(&[], Some(5))?, room),
            (entry(&deep, None)?, 0),
            (entry(&["x.txt"], Some(5))?, room + 1),
            (entry(&["x.txt"], Some(u64::MAX))?, room),
            (dated(u64::MAX)?, room),
        ];
        let refused: usize = cases
            .iter()
            .filter(|(entry, room)| check_entries(slice_of(entry), *room).is_err())
            .count();
        assert_eq!(refused, cases.len());
        assert!(check_entries(&[entry(&["a", "x.txt"], Some(5))?], room).is_ok());
        Ok(())
    }

    fn dated(modified: u64) -> Fallible<Entry> {
        Ok(Entry {
            modified,
            ..entry(&["x.txt"], Some(5))?
        })
    }

    fn slice_of(entry: &Entry) -> &[Entry] {
        std::slice::from_ref(entry)
    }

    #[test]
    fn run_names_the_package_after_the_only_item_and_never_replaces_a_file() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let job: SealJob = shared.job(&[notes.id])?;
        fs::write(shared.scratch.0.join("notes.txt.fortress-share"), b"mine")?;
        job.run(&Task::new("share package"))?;
        let kept: Vec<u8> = fs::read(shared.scratch.0.join("notes.txt.fortress-share"))?;
        let sealed: PathBuf = shared.scratch.0.join("notes.txt (2).fortress-share");
        assert_eq!(kept, b"mine");
        assert_eq!(reason(open(&sealed, &job.passphrase)), "opened");
        Ok(())
    }

    #[test]
    fn package_name_of_several_items_is_generic() -> TestResult {
        let shared: Shared = Shared::new()?;
        let first: Node = shared.file("a.txt", b"a")?;
        let second: Node = shared.file("b.txt", b"b")?;
        assert_eq!(
            shared.job(&[first.id, second.id])?.package_name(),
            SEVERAL_ITEMS
        );
        Ok(())
    }

    fn folders(paths: impl Iterator<Item = Vec<String>>) -> Vec<Entry> {
        paths
            .map(|path| Entry {
                path,
                modified: 0,
                file: None,
            })
            .collect()
    }

    #[test]
    fn check_entries_refuses_too_many_entries_names_or_folders() {
        let too_many: Vec<Entry> = folders((0..=MAX_ENTRIES).map(|_| vec!["a".to_owned()]));
        let deep: Vec<String> = vec!["a".to_owned(); MAX_DEPTH];
        let too_many_names: Vec<Entry> =
            folders((0..=MAX_SEGMENTS / MAX_DEPTH).map(|_| deep.clone()));
        let too_many_folders: Vec<Entry> = folders((0..=MAX_FOLDERS / MAX_DEPTH).map(|index| {
            let mut path: Vec<String> = deep.clone();
            path[0] = format!("a{index}");
            path
        }));
        let refused: usize = [too_many, too_many_names, too_many_folders]
            .iter()
            .filter(|entries| check_entries(entries, 0).is_err())
            .count();
        assert_eq!(refused, 3);
        assert!(check_entries(&folders((0..MAX_DEPTH).map(|_| deep.clone())), 0).is_ok());
    }

    /// The first bytes of a package whose header is `header`, padded with spaces to `length`.
    fn header_only(header: &Header, length: usize) -> Fallible<Vec<u8>> {
        let mut json: Vec<u8> = serde_json::to_vec(header)?;
        json.resize(length.max(json.len()), b' ');
        let size: u32 = u32::try_from(json.len())?;
        Ok([
            MAGIC.as_slice(),
            &VERSION.to_le_bytes(),
            &size.to_le_bytes(),
            &json,
        ]
        .concat())
    }

    fn header(kdf: KdfParams, manifest_size: u64) -> Fallible<Header> {
        Ok(Header {
            kdf,
            salt: vec![1; SALT_SIZE],
            key: wrap_key(&MasterKey::generate()?, &[7; 32])?,
            manifest_size,
        })
    }

    #[test]
    fn open_refuses_a_header_past_its_limits_before_trying_the_passphrase() -> TestResult {
        let shared: Shared = Shared::new()?;
        let passphrase: Zeroizing<String> = new_passphrase()?;
        let costly: KdfParams = KdfParams {
            memory_kib: MOST_KDF.memory_kib + 1,
            ..MOST_KDF
        };
        let packages: [Vec<u8>; 4] = [
            header_only(&header(FAST_KDF, 10)?, MAX_HEADER_BYTES as usize + 1)?,
            header_only(&header(FAST_KDF, MAX_MANIFEST_BYTES + 1)?, 0)?,
            header_only(&header(costly, 10)?, 0)?,
            header_only(&header(FAST_KDF, 10)?, 0)?,
        ];
        let mut reasons: Vec<String> = Vec::new();
        for package in &packages {
            reasons.push(reason(shared.open(package, &passphrase)?));
        }
        assert_eq!(reasons, [DAMAGED, DAMAGED, DAMAGED, WRONG_PASSPHRASE]);
        Ok(())
    }

    #[test]
    fn sealing_kdf_lowers_a_costlier_vault_kdf_to_what_any_release_opens() {
        let costlier: KdfParams = KdfParams {
            memory_kib: MOST_KDF.memory_kib * 4,
            iterations: MOST_KDF.iterations + 1,
            parallelism: MOST_KDF.parallelism + 1,
        };
        let sealed: [KdfParams; 3] = [KdfParams::RECOMMENDED, costlier, FAST_KDF].map(sealing_kdf);
        assert_eq!(sealed, [MOST_KDF, MOST_KDF, FAST_KDF]);
    }

    #[test]
    fn run_that_fails_leaves_neither_the_package_nor_its_part() -> TestResult {
        let shared: Shared = Shared::new()?;
        let notes: Node = shared.file("notes.txt", b"words")?;
        let folder: PathBuf = shared.scratch.0.join("Desktop");
        fs::create_dir(&folder)?;
        let job: SealJob = SealJob {
            folder: folder.clone(),
            ..shared.job(std::slice::from_ref(&notes.id))?
        };
        fs::remove_file(shared.vault.root().join("blobs").join(notes.id.as_str()))?;
        assert!(job.run(&Task::new("share package")).is_err());
        assert_eq!(fs::read_dir(&folder)?.count(), 0);
        Ok(())
    }
}
