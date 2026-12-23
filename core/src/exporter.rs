//! Copies items out of the vault on a background thread. Folders are recreated with
//! everything inside them; each file is decrypted into a temporary name, then renamed.
//! Nothing that already exists is overwritten: a taken name becomes "name (2).ext".

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use zeroize::Zeroizing;

use crate::crypto::{BlobReader, CHUNK_SIZE};
use crate::export_list::PendingExport;
use crate::importer::{ImportFailure, ImportProgress, is_inside_vault};
use crate::index::{ExportItem, Node, NodeId, NodeKind, split_extension};
use crate::journal;
use crate::photo_metadata::{self, PHOTO_TYPES};
use crate::repair;
use crate::vault::{FileInfo, Vault, VaultError};

const MAX_NAME_ATTEMPTS: u32 = 10_000;
/// Windows limit for one path component, in UTF-16 units.
const MAX_NAME_UNITS: usize = 255;
/// A longer "extension" is part of the name, so shortening keeps some of what the user typed.
const MAX_EXTENSION_UNITS: usize = 32;
const RESERVED_CHARACTERS: &str = "<>:\"/\\|?*";
/// The marks that make text read right to left from where they stand, until their end: in a
/// name they can show "photo<RLO>gpj.exe" as "photoexe.jpg".
const DIRECTION_OVERRIDES: [std::ops::RangeInclusive<char>; 2] =
    ['\u{202A}'..='\u{202E}', '\u{2066}'..='\u{2069}'];
/// Device names Windows opens instead of a file, with or without an extension: the list in
/// Microsoft's "Naming Files, Paths, and Namespaces", which counts the superscript digits ¹, ²
/// and ³ as digits, plus the console's `CONIN$` and `CONOUT$`.
const DEVICE_NAMES: [&str; 32] = [
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³", "CONIN$", "CONOUT$",
];
const FOLDER_MISSING: &str = "Its folder could not be created.";
const STILL_CANCELLING: &str = "Wait for the cancelled export to stop first.";
const NOT_CLEANED: &str = "Exported, but its location and camera details could not be removed: Fortress could not read the photo to its end.";
const TOO_LARGE_TO_CLEAN: &str = "Exported, but its location and camera details were not removed: Fortress cleans photos up to 256 MB.";
const CANNOT_CLEAN: &str = "Exported with its location and camera details: Fortress cannot remove them from this file type.";
/// Photos are cleaned in memory, so a larger one is exported as it is and reported.
const MAX_CLEAN_BYTES: u64 = 256 * 1024 * 1024;

/// Where an export goes, and whether photos lose their location and camera details on the way.
pub struct ExportTarget {
    pub folder: PathBuf,
    pub clean_photos: bool,
}

struct Job {
    vault: Arc<Vault>,
    items: Vec<ExportItem>,
    destination: PathBuf,
    clean_photos: bool,
}

/// What writing one item made.
enum Written {
    Folder(PathBuf),
    File,
    /// A photo or video that was to be cleaned, exported as it is, and why.
    Uncleaned(&'static str),
}

impl Written {
    fn into_folder(self) -> Option<PathBuf> {
        match self {
            Self::Folder(path) => Some(path),
            Self::File | Self::Uncleaned(_) => None,
        }
    }
}

/// Same shape as an import's progress, so the page shows both the same way.
#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    progress: ImportProgress,
}

impl Queue {
    /// Adds a job and its totals; true when the queue was idle, so a worker must start.
    fn add(&mut self, job: Job) -> bool {
        let idle: bool = !self.progress.running;
        if idle {
            self.progress = ImportProgress {
                running: true,
                ..ImportProgress::default()
            };
        }
        let sizes: Vec<u64> = job.items.iter().filter_map(file_size).collect();
        self.progress.total_files += sizes.len() as u64;
        self.progress.total_bytes += sizes.iter().sum::<u64>();
        self.jobs.push_back(job);
        idle
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `stem` cut so that stem, suffix and extension fit in one file name.
fn fit(stem: &str, suffix: &str, extension: &str) -> String {
    let room: usize = MAX_NAME_UNITS.saturating_sub(units(suffix) + units(extension));
    let mut used: usize = 0;
    let cut: String = stem
        .chars()
        .take_while(|character| {
            used += character.len_utf16();
            used <= room
        })
        .collect();
    format!("{cut}{suffix}{extension}")
}

/// "photo.jpg", then "photo (2).jpg", "photo (3).jpg"…, each short enough for Windows.
#[must_use]
pub fn numbered(name: &str, attempt: u32) -> String {
    let suffix: String = if attempt <= 1 {
        String::new()
    } else {
        format!(" ({attempt})")
    };
    let (stem, extension): (&str, &str) = match split_extension(name) {
        (_, extension) if units(extension) > MAX_EXTENSION_UNITS => (name, ""),
        parts => parts,
    };
    fit(stem, &suffix, extension)
}

fn is_device(name: &str) -> bool {
    let stem: &str = name
        .split_once('.')
        .map_or(name, |(stem, _)| stem)
        .trim_end();
    DEVICE_NAMES
        .iter()
        .any(|device| device.eq_ignore_ascii_case(stem))
}

/// A name Windows stores as given, inside the chosen folder: reserved and control characters and
/// direction overrides become "_", trailing dots and spaces go, a device name gets a "_" in
/// front, and it fits.
#[must_use]
pub fn safe_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|character| {
            if character.is_control()
                || RESERVED_CHARACTERS.contains(character)
                || DIRECTION_OVERRIDES
                    .iter()
                    .any(|marks| marks.contains(&character))
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    let trimmed: &str = replaced.trim_end_matches(['.', ' ']);
    let named: String = if trimmed.is_empty() || is_device(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    numbered(&named, 1)
}

/// Creates `name` in `directory` with `create`, or the first free numbered name; never replaces.
pub fn reserve(
    directory: &Path,
    name: &str,
    create: impl Fn(&Path) -> io::Result<()>,
) -> Result<PathBuf> {
    for attempt in 1..=MAX_NAME_ATTEMPTS {
        let candidate: PathBuf = directory.join(numbered(name, attempt));
        match create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    bail!(
        "Every name from “{name}” to “{}” is taken.",
        numbered(name, MAX_NAME_ATTEMPTS)
    )
}

/// Decrypts every chunk into `file`, a new file this export created.
fn decrypt_into(
    reader: &mut BlobReader<File>,
    mut file: &File,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> Result<()> {
    for index in 0..reader.chunk_count() {
        let chunk: Zeroizing<Vec<u8>> = Zeroizing::new(reader.read_chunk(index)?);
        file.write_all(&chunk)?;
        progress(chunk.len() as u64)?;
    }
    Ok(())
}

/// What an export that removes details does with one file.
#[derive(Debug, PartialEq, Eq)]
enum Cleaning {
    Clean,
    /// Written as it is, and listed with this reason so nobody takes it for cleaned.
    Keep(&'static str),
    /// Not a photo or a video: nothing to remove.
    NotNeeded,
}

fn cleaning(info: &FileInfo) -> Cleaning {
    let mime: &str = info.mime.as_str();
    if PHOTO_TYPES.contains(&mime) {
        if info.size > MAX_CLEAN_BYTES {
            Cleaning::Keep(TOO_LARGE_TO_CLEAN)
        } else {
            Cleaning::Clean
        }
    } else if mime.starts_with("image/") || mime.starts_with("video/") {
        Cleaning::Keep(CANNOT_CLEAN)
    } else {
        Cleaning::NotNeeded
    }
}

/// Decrypts the photo into memory and writes it without its metadata; one that cannot be read
/// to its end is written as it is.
fn clean_into(
    reader: &mut BlobReader<File>,
    mut file: &File,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> Result<Written> {
    let chunks: u64 = reader.chunk_count();
    let mut photo: Zeroizing<Vec<u8>> =
        Zeroizing::new(Vec::with_capacity(usize::try_from(chunks)? * CHUNK_SIZE));
    for index in 0..chunks {
        let chunk: Zeroizing<Vec<u8>> = Zeroizing::new(reader.read_chunk(index)?);
        photo.extend_from_slice(&chunk);
        progress(chunk.len() as u64)?;
    }
    if let Some(cleaned) = photo_metadata::strip(&photo).map(Zeroizing::new) {
        file.write_all(&cleaned)?;
        Ok(Written::File)
    } else {
        file.write_all(&photo)?;
        Ok(Written::Uncleaned(NOT_CLEANED))
    }
}

/// One file being exported: what the vault lists, and what this run created on disk, which is
/// all a failed write may clean up.
struct FileExport {
    pending: PendingExport,
    /// The empty file this run created to hold the final name.
    reserved: Option<PathBuf>,
    /// True once this run created the partial copy; a file already there is never ours.
    part_created: bool,
}

impl FileExport {
    fn clean_up(&self) -> io::Result<()> {
        if self.part_created {
            repair::remove_part(&self.pending.part)?;
        }
        match &self.reserved {
            Some(reserved) => repair::remove_if_empty(reserved),
            None => Ok(()),
        }
    }
}
/// The destination must be a folder outside the vault, links resolved.
pub fn check_destination(destination: &Path, vault_root: &Path) -> Result<(), VaultError> {
    let root: PathBuf = vault_root.canonicalize()?;
    let inside: bool = is_inside_vault(destination, &root).map_err(|error| {
        VaultError::Rejected(format!("The export folder can't be used: {error}"))
    })?;
    if inside {
        return Err(VaultError::Rejected(
            "Choose a folder outside the Fortress vault.".to_owned(),
        ));
    }
    Ok(())
}

fn file_size(item: &ExportItem) -> Option<u64> {
    match item.node.kind {
        NodeKind::File { size, .. } => Some(size),
        NodeKind::Folder => None,
    }
}

impl Job {
    /// Writes one item into `directory`; returns the folder it created, if it is one.
    fn write(
        &self,
        item: &ExportItem,
        directory: Option<PathBuf>,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> Result<Written> {
        let directory: PathBuf = directory.ok_or_else(|| anyhow!(FOLDER_MISSING))?;
        match item.node.kind {
            NodeKind::Folder => {
                let name: String = safe_name(&item.node.name);
                Ok(Written::Folder(reserve(&directory, &name, |path| {
                    fs::create_dir(path)
                })?))
            }
            NodeKind::File { .. } => self.write_file(&item.node, &directory, progress),
        }
    }

    /// Lists the files in the vault first, so a crash's leftovers are wiped at the next unlock;
    /// then reserves the final name with an empty file, decrypts next to it and renames over it.
    fn write_file(
        &self,
        node: &Node,
        directory: &Path,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> Result<Written> {
        let pending: PendingExport = PendingExport::start(directory, &safe_name(&node.name))?;
        self.vault.begin_export(&pending)?;
        let mut export: FileExport = FileExport {
            pending,
            reserved: None,
            part_created: false,
        };
        let written: Result<Written> = self.fill(node, &mut export, progress);
        self.settle(&export, written.is_ok());
        written
    }

    fn fill(
        &self,
        node: &Node,
        export: &mut FileExport,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> Result<Written> {
        let (mut reader, info): (BlobReader<File>, FileInfo) = self.vault.open_file(&node.id)?;
        let target: PathBuf = self.claim_name(export)?;
        let part: PathBuf = export.pending.part.clone();
        let file: File = File::create_new(&part)?;
        export.part_created = true;
        let written: Written = match self.clean_photos.then(|| cleaning(&info)) {
            Some(Cleaning::Clean) => clean_into(&mut reader, &file, progress)?,
            Some(Cleaning::Keep(reason)) => {
                decrypt_into(&mut reader, &file, progress)?;
                Written::Uncleaned(reason)
            }
            Some(Cleaning::NotNeeded) | None => {
                decrypt_into(&mut reader, &file, progress)?;
                Written::File
            }
        };
        file.set_modified(UNIX_EPOCH + Duration::from_secs(node.modified))?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part, &target)?;
        Ok(written)
    }

    /// Reserves the first free name next to the recorded one and lists that name instead.
    fn claim_name(&self, export: &mut FileExport) -> Result<PathBuf> {
        let recorded: PendingExport = export.pending.clone();
        let (directory, name): (&Path, &str) = recorded
            .placeholder_parts()
            .ok_or_else(|| anyhow!(FOLDER_MISSING))?;
        let target: PathBuf = reserve(directory, name, |path| File::create_new(path).map(drop))?;
        export.reserved = Some(target.clone());
        if target != recorded.placeholder {
            let moved: PendingExport = PendingExport {
                placeholder: target.clone(),
                ..recorded.clone()
            };
            self.vault.move_export(&recorded, &moved)?;
            export.pending = moved;
        }
        Ok(target)
    }

    /// Cleans up what a failed write created, then forgets the files; what is left stays listed.
    fn settle(&self, export: &FileExport, written: bool) {
        let cleaned: io::Result<()> = if written { Ok(()) } else { export.clean_up() };
        let settled: Result<(), VaultError> = cleaned
            .map_err(VaultError::from)
            .and_then(|()| self.vault.end_export(&export.pending));
        // The log is not encrypted: it names neither the export folder nor the file.
        let reason: String = match settled {
            Ok(()) => return,
            Err(VaultError::Internal(cause)) => journal::reason(&cause),
            Err(other) => journal::reason(&other.into()),
        };
        journal::error(&format!(
            "an export stays listed for the next unlock: {reason}"
        ));
    }
}

#[derive(Clone, Default)]
pub struct Exporter(Arc<Mutex<Queue>>);

impl Exporter {
    fn queue(&self) -> Result<MutexGuard<'_, Queue>> {
        self.0
            .lock()
            .map_err(|_| anyhow!("export queue lock poisoned"))
    }

    pub fn progress(&self) -> Result<ImportProgress> {
        Ok(self.queue()?.progress.clone())
    }

    pub fn is_running(&self) -> Result<bool> {
        Ok(self.queue()?.progress.running)
    }

    /// Holds the exporter busy, as a long export would, without a worker.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_running(&self) -> Result<()> {
        self.queue()?.progress.running = true;
        Ok(())
    }

    /// Plans the export at once, so a missing or trashed item or a bad folder is refused first.
    pub fn enqueue(
        &self,
        vault: &Arc<Vault>,
        ids: &[NodeId],
        target: ExportTarget,
    ) -> Result<(), VaultError> {
        let items: Vec<ExportItem> = vault.export_plan(ids)?;
        check_destination(&target.folder, vault.root())?;
        let vault: Arc<Vault> = Arc::clone(vault);
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.cancelled && queue.progress.running {
            return Err(VaultError::Rejected(STILL_CANCELLING.to_owned()));
        }
        let idle: bool = queue.add(Job {
            vault,
            items,
            destination: target.folder,
            clean_photos: target.clean_photos,
        });
        drop(queue);
        if idle && let Err(error) = self.spawn_worker() {
            self.stop(&error);
            return Err(error.into());
        }
        Ok(())
    }

    /// Drops the queued exports and stops the run after the file in hand, which is written or
    /// cleaned up as usual. Does nothing when no export runs.
    pub fn cancel(&self) -> Result<ImportProgress> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.running {
            queue.jobs.clear();
            queue.progress.cancelled = true;
        }
        Ok(queue.progress.clone())
    }

    fn is_cancelled(&self) -> Result<bool> {
        Ok(self.queue()?.progress.cancelled)
    }

    fn spawn_worker(&self) -> Result<()> {
        let exporter: Exporter = self.clone();
        thread::Builder::new()
            .name("fortress-export".to_owned())
            .spawn(move || {
                if let Err(error) = crate::task::unless_panics(|| exporter.run()) {
                    exporter.0.clear_poison();
                    journal::error(&format!("export stopped: {}", journal::reason(&error)));
                    exporter.stop(&error);
                }
            })?;
        Ok(())
    }

    /// Ends a run that cannot go on, so the page stops waiting and a new export can start.
    fn stop(&self, error: &anyhow::Error) {
        match self.queue() {
            Ok(mut queue) => {
                queue.jobs.clear();
                queue.progress.failures.push(ImportFailure {
                    path: "Export".to_owned(),
                    reason: format!("The export stopped: {error:#}"),
                });
                queue.progress.running = false;
                queue.progress.current = None;
            }
            Err(lock_error) => journal::error(&format!("export state lost: {lock_error:#}")),
        }
    }

    fn run(&self) -> Result<()> {
        while let Some(job) = self.next_job()? {
            self.process(&job)?;
        }
        Ok(())
    }

    fn next_job(&self) -> Result<Option<Job>> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        let job: Option<Job> = queue.jobs.pop_front();
        if job.is_none() {
            queue.progress.running = false;
            queue.progress.current = None;
        }
        Ok(job)
    }

    fn update(&self, change: impl FnOnce(&mut ImportProgress)) -> Result<()> {
        change(&mut self.queue()?.progress);
        Ok(())
    }

    fn fail(&self, path: &str, reason: &dyn fmt::Display) -> Result<()> {
        let failure: ImportFailure = ImportFailure {
            path: path.to_owned(),
            reason: reason.to_string(),
        };
        self.update(|progress| progress.failures.push(failure))
    }

    fn process(&self, job: &Job) -> Result<()> {
        let mut folders: Vec<Option<PathBuf>> = Vec::with_capacity(job.items.len());
        for item in &job.items {
            if self.is_cancelled()? {
                break;
            }
            let directory: Option<PathBuf> = match item.parent {
                None => Some(job.destination.clone()),
                Some(position) => folders.get(position).cloned().flatten(),
            };
            folders.push(self.export_item(job, item, directory)?);
        }
        Ok(())
    }

    /// Counts a chunk in the progress; fails once the run is cancelled.
    fn count_chunk(&self, bytes: u64) -> io::Result<()> {
        match self.queue() {
            Ok(mut queue) => queue.progress.count_chunk(bytes),
            Err(error) => {
                journal::error(&format!("export progress not updated: {error:#}"));
                Ok(())
            }
        }
    }

    /// Writes one item; a failure is listed and never stops the others. A file stopped by a
    /// cancel is cleaned up like a failure, without being listed as one.
    fn export_item(
        &self,
        job: &Job,
        item: &ExportItem,
        directory: Option<PathBuf>,
    ) -> Result<Option<PathBuf>> {
        self.update(|progress| progress.current = Some(item.path.clone()))?;
        let (written, counted): (Result<Written>, u64) = self.write_counted(job, item, directory);
        if let Some(size) = file_size(item) {
            self.update(|progress| {
                progress.done_files += 1;
                progress.done_bytes += size.saturating_sub(counted);
            })?;
        }
        match written {
            Ok(Written::Uncleaned(reason)) => {
                self.fail(&item.path, &reason)?;
                Ok(None)
            }
            Ok(written) => Ok(written.into_folder()),
            Err(_) if self.is_cancelled()? => Ok(None),
            Err(error) => {
                self.fail(&item.path, &format!("{error:#}"))?;
                Ok(None)
            }
        }
    }

    /// Writes one item while counting its bytes in the progress; returns the bytes counted.
    fn write_counted(
        &self,
        job: &Job,
        item: &ExportItem,
        directory: Option<PathBuf>,
    ) -> (Result<Written>, u64) {
        let mut counted: u64 = 0_u64;
        let written: Result<Written> = job.write(item, directory, &mut |bytes| {
            counted += bytes;
            self.count_chunk(bytes)
        });
        (written, counted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::CHUNK_SIZE;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult};
    use crate::vault::{NewFile, StagedFile};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn unlocked_vault(scratch: &ScratchDir) -> Fallible<Arc<Vault>> {
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        vault.create(PASSWORD)?;
        Ok(Arc::new(vault))
    }

    /// Imports a file whose content is its own name.
    fn store(vault: &Vault, parent: Option<&NodeId>, name: &str) -> Fallible<Node> {
        let source: PathBuf = vault.root().with_file_name("source");
        fs::write(&source, name)?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let mut results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            parent: parent.cloned(),
            name: name.to_owned(),
            staged,
            modified: Some(UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
        }])?;
        Ok(results.pop().ok_or("nothing committed")??)
    }

    fn destination(scratch: &ScratchDir) -> Fallible<PathBuf> {
        let folder: PathBuf = scratch.0.join("Desktop");
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    fn target(scratch: &ScratchDir) -> Fallible<ExportTarget> {
        Ok(ExportTarget {
            folder: destination(scratch)?,
            clean_photos: false,
        })
    }

    fn export(vault: &Arc<Vault>, ids: &[NodeId], destination: &Path) -> Fallible<ImportProgress> {
        let exporter: Exporter = Exporter::default();
        let items: Vec<ExportItem> = vault.export_plan(ids)?;
        exporter.process(&Job {
            vault: Arc::clone(vault),
            items,
            destination: destination.to_path_buf(),
            clean_photos: false,
        })?;
        Ok(exporter.progress()?)
    }

    /// Every file and folder under `root`, as sorted "a/b" paths.
    fn listing(root: &Path) -> Fallible<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory)? {
                let path: PathBuf = entry?.path();
                let relative: String = path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push(relative);
                if path.is_dir() {
                    pending.push(path);
                }
            }
        }
        found.sort();
        Ok(found)
    }

    #[test]
    fn numbered_keeps_the_extension_and_a_leading_dot() {
        let names: Vec<String> = [
            ("photo.jpg", 1),
            ("photo.jpg", 2),
            ("Trips", 3),
            (".env", 2),
        ]
        .iter()
        .map(|(name, attempt)| numbered(name, *attempt))
        .collect();
        assert_eq!(
            names,
            ["photo.jpg", "photo (2).jpg", "Trips (3)", ".env (2)"]
        );
    }

    #[test]
    fn safe_name_replaces_the_marks_that_reverse_how_a_name_reads() {
        // "photo<RLO>gpj.exe" reads "photoexe.jpg" in Explorer but runs as a program.
        let names: [&str; 3] = [
            "photo\u{202E}gpj.exe",
            "a\u{202A}\u{202B}\u{202C}\u{202D}.txt",
            "b\u{2066}\u{2067}\u{2068}\u{2069}.txt",
        ];
        assert_eq!(
            names.map(safe_name),
            ["photo_gpj.exe", "a____.txt", "b____.txt"]
        );
    }

    #[test]
    fn safe_name_makes_every_name_usable_on_windows() {
        let cases: [(&str, &str); 25] = [
            ("photo.jpg", "photo.jpg"),
            ("NUL", "_NUL"),
            ("nul.txt", "_nul.txt"),
            ("Com1.log", "_Com1.log"),
            ("lpt9", "_lpt9"),
            ("COM0", "_COM0"),
            ("lpt0.txt", "_lpt0.txt"),
            ("COM¹", "_COM¹"),
            ("com².log", "_com².log"),
            ("COM³", "_COM³"),
            ("LPT¹.txt", "_LPT¹.txt"),
            ("lpt²", "_lpt²"),
            ("LPT³", "_LPT³"),
            ("COM⁴", "COM⁴"),
            ("CON .txt", "_CON .txt"),
            ("CONSOLE.txt", "CONSOLE.txt"),
            ("notes.", "notes"),
            ("notes. . ", "notes"),
            ("a?b*c<d>e|f\"g", "a_b_c_d_e_f_g"),
            ("tab\there", "tab_here"),
            ("C:evil.txt", "C_evil.txt"),
            ("a/b\\c", "a_b_c"),
            ("..", "_"),
            (".", "_"),
            ("", "_"),
        ];
        let made: Vec<(&str, String)> = cases
            .iter()
            .map(|(name, _)| (*name, safe_name(name)))
            .collect();
        let expected: Vec<(&str, String)> = cases
            .iter()
            .map(|(name, safe)| (*name, (*safe).to_owned()))
            .collect();
        assert_eq!(made, expected);
    }

    #[test]
    fn numbered_and_safe_name_shorten_long_names_to_255_units_keeping_the_extension() {
        let long: String = format!("{}.jpg", "é".repeat(300));
        let second: String = numbered(&long, 2);
        let safe: String = safe_name(&long);
        assert_eq!((units(&second), second.ends_with("é (2).jpg")), (255, true));
        assert_eq!((units(&safe), safe.ends_with("é.jpg")), (255, true));
    }

    #[test]
    fn numbered_treats_a_very_long_extension_as_part_of_the_name() {
        let name: String = format!("a.{}", "x".repeat(300));
        let second: String = numbered(&name, 2);
        assert_eq!((units(&second), second.ends_with("x (2)")), (255, true));
    }

    #[test]
    fn export_of_a_folder_writes_its_whole_tree_and_no_temporary_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let trips: Node = vault.create_folder(None, "Trips")?;
        let rome: Node = vault.create_folder(Some(&trips.id), "Rome")?;
        vault.create_folder(Some(&trips.id), "Empty")?;
        store(&vault, Some(&rome.id), "notes.txt")?;
        store(&vault, Some(&trips.id), "beach.jpg")?;
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress = export(&vault, &[trips.id], &target)?;
        assert_eq!(
            listing(&target)?,
            [
                "Trips",
                "Trips/Empty",
                "Trips/Rome",
                "Trips/Rome/notes.txt",
                "Trips/beach.jpg"
            ]
        );
        assert_eq!(fs::read(target.join("Trips/Rome/notes.txt"))?, b"notes.txt");
        assert_eq!((progress.done_files, progress.failures.len()), (2, 0));
        Ok(())
    }

    #[test]
    fn export_onto_a_taken_name_writes_a_numbered_copy_and_never_overwrites() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let notes: Node = store(&vault, None, "notes.txt")?;
        let target: PathBuf = destination(&scratch)?;
        fs::write(target.join("notes.txt"), b"mine")?;
        fs::write(target.join("notes (2).txt"), b"mine too")?;
        export(&vault, &[notes.id], &target)?;
        assert_eq!(fs::read(target.join("notes.txt"))?, b"mine");
        assert_eq!(fs::read(target.join("notes (2).txt"))?, b"mine too");
        assert_eq!(fs::read(target.join("notes (3).txt"))?, b"notes.txt");
        Ok(())
    }

    #[test]
    fn export_of_a_folder_onto_a_taken_name_creates_a_numbered_folder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let trips: Node = vault.create_folder(None, "Trips")?;
        store(&vault, Some(&trips.id), "beach.jpg")?;
        let target: PathBuf = destination(&scratch)?;
        fs::create_dir(target.join("Trips"))?;
        export(&vault, &[trips.id], &target)?;
        assert_eq!(
            listing(&target)?,
            ["Trips", "Trips (2)", "Trips (2)/beach.jpg"]
        );
        Ok(())
    }

    #[test]
    fn export_with_one_unreadable_file_writes_the_others_and_lists_the_failure() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let broken: Node = store(&vault, None, "broken.txt")?;
        let fine: Node = store(&vault, None, "fine.txt")?;
        fs::remove_file(vault.root().join("blobs").join(broken.id.as_str()))?;
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress = export(&vault, &[broken.id, fine.id], &target)?;
        let failed: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.path.as_str())
            .collect();
        assert_eq!(listing(&target)?, ["fine.txt"]);
        assert_eq!(failed, ["broken.txt"]);
        assert_eq!(progress.done_files, 2);
        Ok(())
    }

    #[test]
    fn export_of_names_windows_reserves_writes_safe_names() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let ids: Vec<NodeId> = ["NUL", "notes.", "a?b.txt"]
            .iter()
            .map(|name| Ok(store(&vault, None, name)?.id))
            .collect::<Fallible<Vec<NodeId>>>()?;
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress = export(&vault, &ids, &target)?;
        assert_eq!(listing(&target)?, ["_NUL", "a_b.txt", "notes"]);
        assert_eq!(progress.failures.len(), 0);
        Ok(())
    }

    #[test]
    fn export_of_a_255_unit_name_onto_a_taken_name_writes_a_shortened_numbered_copy() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let name: String = format!("{}.txt", "n".repeat(251));
        let node: Node = store(&vault, None, &name)?;
        let target: PathBuf = destination(&scratch)?;
        fs::write(target.join(&name), b"mine")?;
        let progress: ImportProgress = export(&vault, &[node.id], &target)?;
        let copy: String = format!("{} (2).txt", "n".repeat(247));
        assert_eq!(progress.failures.len(), 0);
        assert_eq!(fs::read(target.join(&name))?, b"mine");
        assert_eq!(fs::read(target.join(copy))?, name.as_bytes());
        Ok(())
    }

    #[test]
    fn export_that_succeeded_or_failed_leaves_nothing_listed_and_no_leftover() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let broken: Node = store(&vault, None, "broken.txt")?;
        let fine: Node = store(&vault, None, "fine.txt")?;
        fs::remove_file(vault.root().join("blobs").join(broken.id.as_str()))?;
        let target: PathBuf = destination(&scratch)?;
        export(&vault, &[broken.id, fine.id], &target)?;
        assert_eq!(listing(&target)?, ["fine.txt"]);
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn export_that_cannot_be_recorded_writes_no_plaintext_and_no_placeholder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let notes: Node = store(&vault, None, "notes.txt")?;
        let items: Vec<ExportItem> = vault.export_plan(&[notes.id])?;
        vault.lock()?;
        let target: PathBuf = destination(&scratch)?;
        let exporter: Exporter = Exporter::default();
        exporter.process(&Job {
            vault: Arc::clone(&vault),
            items,
            destination: target.clone(),
            clean_photos: false,
        })?;
        assert_eq!(listing(&target)?, Vec::<String>::new());
        assert_eq!(exporter.progress()?.failures.len(), 1);
        Ok(())
    }

    /// A failed write's files: a partial copy and the reserved name, both with content.
    fn failed_write(scratch: &ScratchDir, part_created: bool) -> Fallible<FileExport> {
        let folder: PathBuf = destination(scratch)?;
        let pending: PendingExport = PendingExport::start(&folder, "notes.txt")?;
        fs::write(&pending.part, b"plaintext")?;
        fs::write(&pending.placeholder, b"")?;
        Ok(FileExport {
            reserved: Some(pending.placeholder.clone()),
            pending,
            part_created,
        })
    }

    #[test]
    fn settle_after_a_failure_cleans_up_even_when_the_list_cannot_be_saved() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let export: FileExport = failed_write(&scratch, true)?;
        vault.lock()?;
        let job: Job = Job {
            vault,
            items: Vec::new(),
            destination: scratch.0.clone(),
            clean_photos: false,
        };
        job.settle(&export, false);
        assert!(!export.pending.part.exists());
        assert!(!export.pending.placeholder.exists());
        Ok(())
    }

    #[test]
    fn settle_after_a_failure_keeps_a_reserved_name_someone_wrote_into() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let export: FileExport = failed_write(&scratch, true)?;
        fs::write(&export.pending.placeholder, b"the user's notes")?;
        let job: Job = Job {
            vault,
            items: Vec::new(),
            destination: scratch.0.clone(),
            clean_photos: false,
        };
        job.settle(&export, false);
        assert!(!export.pending.part.exists());
        assert_eq!(fs::read(&export.pending.placeholder)?, b"the user's notes");
        Ok(())
    }

    #[test]
    fn export_into_a_taken_name_lists_the_new_name_and_keeps_the_old_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let node: Node = store(&vault, None, "notes.txt")?;
        let folder: PathBuf = destination(&scratch)?;
        fs::write(folder.join("notes.txt"), b"the user's notes")?;
        let job: Job = Job {
            vault: Arc::clone(&vault),
            items: Vec::new(),
            destination: folder.clone(),
            clean_photos: false,
        };
        let mut listed: Vec<Result<Vec<PathBuf>, VaultError>> = Vec::new();
        job.write_file(&node, &folder, &mut |_| {
            listed.push(vault.pending_exports().map(|pending| {
                pending
                    .into_iter()
                    .map(|entry| entry.placeholder)
                    .collect::<Vec<PathBuf>>()
            }));
            Ok(())
        })?;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed.pop().transpose()?,
            Some(vec![folder.join("notes (2).txt")])
        );
        assert_eq!(fs::read(folder.join("notes.txt"))?, b"the user's notes");
        assert_eq!(fs::read(folder.join("notes (2).txt"))?, b"notes.txt");
        Ok(())
    }

    #[test]
    fn settle_never_touches_a_part_file_this_run_did_not_create() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let export: FileExport = failed_write(&scratch, false)?;
        vault.begin_export(&export.pending)?;
        let job: Job = Job {
            vault: Arc::clone(&vault),
            items: Vec::new(),
            destination: scratch.0.clone(),
            clean_photos: false,
        };
        job.settle(&export, false);
        assert_eq!(fs::read(&export.pending.part)?, b"plaintext");
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn export_restores_the_original_modified_date() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let notes: Node = store(&vault, None, "notes.txt")?;
        let target: PathBuf = destination(&scratch)?;
        export(&vault, &[notes.id], &target)?;
        assert_eq!(
            fs::metadata(target.join("notes.txt"))?.modified()?,
            UNIX_EPOCH + Duration::from_secs(1_000_000_000)
        );
        Ok(())
    }

    #[test]
    fn plan_of_a_folder_and_a_file_inside_it_lists_the_file_once() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let trips: Node = vault.create_folder(None, "Trips")?;
        let beach: Node = store(&vault, Some(&trips.id), "beach.jpg")?;
        let items: Vec<ExportItem> = vault.export_plan(&[beach.id, trips.id])?;
        let paths: Vec<&str> = items.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, ["Trips", "Trips/beach.jpg"]);
        Ok(())
    }

    #[test]
    fn plan_of_an_unknown_item_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        assert!(matches!(
            vault.export_plan(&[NodeId::generate()?]),
            Err(VaultError::Index(crate::index::IndexError::NotFound))
        ));
        Ok(())
    }

    #[test]
    fn check_destination_inside_the_vault_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        assert!(matches!(
            check_destination(&vault.root().join("blobs"), vault.root()),
            Err(VaultError::Rejected(_))
        ));
        assert!(check_destination(&destination(&scratch)?, vault.root()).is_ok());
        Ok(())
    }

    #[test]
    fn cancel_while_no_export_runs_changes_nothing() -> TestResult {
        let exporter: Exporter = Exporter::default();
        assert_eq!(exporter.cancel()?, ImportProgress::default());
        Ok(())
    }

    #[test]
    fn cancel_of_a_running_export_drops_the_queued_exports_and_ends_the_run_as_cancelled()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let node: Node = store(&vault, None, "a.txt")?;
        let exporter: Exporter = Exporter::default();
        exporter.mark_running()?;
        exporter.enqueue(&vault, &[node.id], target(&scratch)?)?;
        assert!(exporter.cancel()?.cancelled);
        assert!(exporter.next_job()?.is_none());
        let progress: ImportProgress = exporter.progress()?;
        assert!(progress.cancelled && !progress.running);
        Ok(())
    }

    #[test]
    fn enqueue_while_a_cancelled_export_is_stopping_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let node: Node = store(&vault, None, "a.txt")?;
        let exporter: Exporter = Exporter::default();
        exporter.mark_running()?;
        exporter.cancel()?;
        let result: Result<(), VaultError> =
            exporter.enqueue(&vault, &[node.id], target(&scratch)?);
        assert!(
            matches!(result, Err(VaultError::Rejected(ref reason)) if reason == STILL_CANCELLING)
        );
        Ok(())
    }

    #[test]
    fn process_after_cancel_writes_no_further_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let node: Node = store(&vault, None, "a.txt")?;
        let target: PathBuf = destination(&scratch)?;
        let exporter: Exporter = Exporter::default();
        exporter.mark_running()?;
        exporter.cancel()?;
        exporter.process(&Job {
            vault: Arc::clone(&vault),
            items: vault.export_plan(&[node.id])?,
            destination: target.clone(),
            clean_photos: false,
        })?;
        assert_eq!(listing(&target)?, Vec::<String>::new());
        Ok(())
    }

    fn store_bytes(vault: &Vault, name: &str, bytes: &[u8]) -> Fallible<Node> {
        let source: PathBuf = vault.root().with_file_name("source");
        fs::write(&source, bytes)?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let mut results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            parent: None,
            name: name.to_owned(),
            staged,
            modified: None,
        }])?;
        Ok(results.pop().ok_or("nothing committed")??)
    }

    fn export_cancelled_at(
        vault: &Arc<Vault>,
        ids: &[NodeId],
        (destination, bytes): (&Path, u64),
    ) -> Fallible<ImportProgress> {
        let exporter: Exporter = Exporter::default();
        exporter.queue()?.progress.cancel_at_bytes = Some(bytes);
        exporter.process(&Job {
            vault: Arc::clone(vault),
            items: vault.export_plan(ids)?,
            destination: destination.to_path_buf(),
            clean_photos: false,
        })?;
        Ok(exporter.progress()?)
    }

    #[test]
    fn cancel_after_the_first_file_writes_it_and_not_the_next() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let ids: [NodeId; 2] = [
            store(&vault, None, "a.txt")?.id,
            store(&vault, None, "b.txt")?.id,
        ];
        let plan: Vec<ExportItem> = vault.export_plan(&ids)?;
        let first: String = plan.into_iter().next().ok_or("empty plan")?.node.name;
        let target: PathBuf = destination(&scratch)?;
        export_cancelled_at(&vault, &ids, (&target, 5))?;
        assert_eq!(listing(&target)?, [first]);
        Ok(())
    }

    #[test]
    fn cancel_in_the_middle_of_a_file_cleans_its_part_and_lists_no_failure() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let video: Node = store_bytes(&vault, "video.mp4", &vec![7_u8; CHUNK_SIZE + 1])?;
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress = export_cancelled_at(&vault, &[video.id], (&target, 1))?;
        assert_eq!(listing(&target)?, Vec::<String>::new());
        assert_eq!(vault.pending_exports()?, []);
        assert_eq!(progress.failures, []);
        Ok(())
    }

    /// Exports `bytes` stored as `name` with photo cleaning on; returns what was written.
    fn export_cleaned(name: &str, bytes: &[u8]) -> Fallible<(Vec<u8>, ImportProgress)> {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let node: Node = store_bytes(&vault, name, bytes)?;
        let folder: PathBuf = destination(&scratch)?;
        let exporter: Exporter = Exporter::default();
        exporter.process(&Job {
            vault: Arc::clone(&vault),
            items: vault.export_plan(&[node.id])?,
            destination: folder.clone(),
            clean_photos: true,
        })?;
        Ok((fs::read(folder.join(name))?, exporter.progress()?))
    }

    /// A JPEG holding a comment and nothing else.
    const COMMENTED_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xFE, 0x00, 0x06, b'h', b'o', b'm', b'e', 0xFF, 0xD9,
    ];

    #[test]
    fn export_with_cleaning_writes_the_photo_without_its_metadata() -> TestResult {
        let (written, progress): (Vec<u8>, ImportProgress) =
            export_cleaned("photo.jpg", COMMENTED_JPEG)?;
        assert_eq!(written, [0xFF, 0xD8, 0xFF, 0xD9]);
        assert_eq!(progress.failures.len(), 0);
        Ok(())
    }

    #[test]
    fn export_with_cleaning_of_a_damaged_photo_writes_it_unchanged_and_lists_it() -> TestResult {
        let damaged: &[u8] = &COMMENTED_JPEG[..8];
        let (written, progress): (Vec<u8>, ImportProgress) = export_cleaned("photo.jpg", damaged)?;
        let reasons: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.reason.as_str())
            .collect();
        assert_eq!(written, damaged);
        assert_eq!(reasons, [NOT_CLEANED]);
        assert_eq!(progress.done_files, 1);
        Ok(())
    }

    #[test]
    fn export_with_cleaning_leaves_files_that_are_not_photos_alone() -> TestResult {
        let (written, progress): (Vec<u8>, ImportProgress) =
            export_cleaned("notes.txt", COMMENTED_JPEG)?;
        assert_eq!(written, COMMENTED_JPEG);
        assert_eq!(progress.failures.len(), 0);
        Ok(())
    }

    #[test]
    fn cleaning_cleans_photos_up_to_the_limit_and_reports_every_other_image_or_video() {
        let decisions: Vec<Cleaning> = [
            ("image/jpeg", MAX_CLEAN_BYTES),
            ("image/webp", MAX_CLEAN_BYTES + 1),
            ("image/heic", 10),
            ("image/tiff", 10),
            ("video/mp4", 10),
            ("text/plain", 10),
        ]
        .iter()
        .map(|(mime, size)| {
            cleaning(&FileInfo {
                name: String::new(),
                size: *size,
                mime: (*mime).to_owned(),
            })
        })
        .collect();
        assert_eq!(
            decisions,
            [
                Cleaning::Clean,
                Cleaning::Keep(TOO_LARGE_TO_CLEAN),
                Cleaning::Keep(CANNOT_CLEAN),
                Cleaning::Keep(CANNOT_CLEAN),
                Cleaning::Keep(CANNOT_CLEAN),
                Cleaning::NotNeeded,
            ]
        );
    }

    #[test]
    fn export_with_cleaning_of_a_video_writes_it_unchanged_and_lists_it() -> TestResult {
        let (written, progress): (Vec<u8>, ImportProgress) =
            export_cleaned("clip.mp4", b"video with gps")?;
        let reasons: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.reason.as_str())
            .collect();
        assert_eq!(written, b"video with gps");
        assert_eq!(reasons, [CANNOT_CLEAN]);
        Ok(())
    }
}
