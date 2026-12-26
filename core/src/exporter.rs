//! Copies items out of the vault on a background thread. Folders are recreated with
//! everything inside them; each file is decrypted into a temporary name, then renamed.
//! Nothing that already exists is overwritten: a taken name becomes "name (2).ext".

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use zeroize::Zeroizing;

use crate::crypto::{BlobReader, CHUNK_SIZE, CheckedReader};
use crate::export_list::PendingExport;
use crate::importer::{ImportFailure, ImportProgress, is_inside_vault};
use crate::index::{ExportItem, Node, NodeId, NodeKind, split_extension};
use crate::journal;
use crate::photo_metadata::{self, PHOTO_TYPES};
use crate::repair;
use crate::vault::{FileInfo, Vault, VaultError};
use crate::zone;

const MAX_NAME_ATTEMPTS: u32 = 10_000;
/// Files listed in the vault at once before they are written, so a crash leaves at most this many
/// entries to check at the next unlock.
const LISTED_AT_ONCE: usize = 256;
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
const MARK_NOT_KEPT: &str = "Exported, but without the mark Windows gave it when it was downloaded: the export folder's drive cannot keep it, so Windows will not warn before opening it.";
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
    listing: Mutex<Listing>,
}

/// The vault's list of the files being written, kept for a run of files: each change of the list
/// is a flushed write, so a run is listed in one before its first file and forgotten in one after
/// its last, rather than two per file.
#[derive(Default)]
struct Listing {
    /// Files of the run not written yet, in plan order, each with what was listed for it.
    ahead: VecDeque<(NodeId, PendingExport)>,
    /// Files written or cleaned up, to forget once the run ends.
    done: Vec<PendingExport>,
}

/// What writing one item made.
enum Written {
    Folder(PathBuf),
    File,
    /// A file exported with a note, which lists it: a photo or video that was to be cleaned,
    /// exported as it is, or a file whose Mark of the Web could not be kept, and why.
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
    reader: &mut CheckedReader<File>,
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
    reader: &mut CheckedReader<File>,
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

/// Gives the copy the Mark of the Web its original had, so Windows warns before opening a
/// downloaded file again. A drive that cannot keep the mark (FAT, say) is reported, not fatal.
fn mark(kind: &NodeKind, part: &Path, written: Written) -> Written {
    let NodeKind::File {
        zone: Some(zone), ..
    } = kind
    else {
        return written;
    };
    match zone::write(part, zone) {
        Ok(()) => written,
        Err(error) => {
            journal::error(&format!("an exported file lost its mark: {error}"));
            match written {
                Written::File => Written::Uncleaned(MARK_NOT_KEPT),
                other => other,
            }
        }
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

    fn listing(&self) -> MutexGuard<'_, Listing> {
        // Nothing panics while holding it: a poisoned lock still holds a whole list.
        self.listing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn directory_of(&self, item: &ExportItem, folders: &[Option<PathBuf>]) -> Option<PathBuf> {
        match item.parent {
            None => Some(self.destination.clone()),
            Some(position) => folders.get(position).cloned().flatten(),
        }
    }

    /// Lists the run of files that starts at `position` in the vault, once the last run is all
    /// written. Their folders come earlier in the plan, so `folders` knows them all.
    fn list_from(&self, position: usize, folders: &[Option<PathBuf>]) {
        if !self.listing().ahead.is_empty() {
            return;
        }
        self.forget_listed();
        let run: Vec<(NodeId, PendingExport)> = self.items[position..]
            .iter()
            .take_while(|item| file_size(item).is_some())
            .take(LISTED_AT_ONCE)
            .filter_map(|item| {
                let directory: PathBuf = self.directory_of(item, folders)?;
                let pending: Result<PendingExport> =
                    PendingExport::start(&directory, &safe_name(&item.node.name));
                Some(pending.map(|pending| (item.node.id.clone(), pending)))
            })
            .collect::<Result<Vec<(NodeId, PendingExport)>>>()
            .unwrap_or_default();
        let entries: Vec<PendingExport> = run.iter().map(|(_, entry)| entry.clone()).collect();
        if entries.is_empty() {
            return;
        }
        // A run the vault cannot list is not: each of its files is then listed on its own, and
        // one that cannot be fails with the vault's reason.
        if self.vault.begin_exports(&entries).is_ok() {
            self.listing().ahead = run.into_iter().collect();
        }
    }

    /// The entry listed for `node`; a file outside any listed run is listed on its own.
    fn take_listed(&self, node: &Node, directory: &Path) -> Result<PendingExport> {
        let mut listing: MutexGuard<'_, Listing> = self.listing();
        if listing.ahead.front().is_some_and(|(id, _)| *id == node.id)
            && let Some((_, pending)) = listing.ahead.pop_front()
        {
            return Ok(pending);
        }
        drop(listing);
        let pending: PendingExport = PendingExport::start(directory, &safe_name(&node.name))?;
        self.vault.begin_exports(std::slice::from_ref(&pending))?;
        Ok(pending)
    }

    /// Forgets the files of the run: those written or cleaned up, and those it never reached.
    fn forget_listed(&self) {
        let mut listing: MutexGuard<'_, Listing> = self.listing();
        let mut entries: Vec<PendingExport> = std::mem::take(&mut listing.done);
        entries.extend(listing.ahead.drain(..).map(|(_, entry)| entry));
        drop(listing);
        if entries.is_empty() {
            return;
        }
        if let Err(error) = self.vault.end_exports(&entries) {
            journal::error(&format!(
                "exports stay listed for the next unlock: {}",
                journal::reason(&error.into())
            ));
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
        let pending: PendingExport = self.take_listed(node, directory)?;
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
        let (blob, info): (BlobReader<File>, FileInfo) = self.vault.open_blob(&node.id)?;
        let mut reader: CheckedReader<File> = CheckedReader::new(blob, info.hash.as_deref());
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
        // A blob swapped with another file's is caught only once read whole: its copy is not
        // renamed into place, and the failed write removes it.
        reader.finish()?;
        let written: Written = mark(&node.kind, &part, written);
        // A date no clock shows, which someone else may have written, is left out.
        if let Some(modified) = UNIX_EPOCH.checked_add(Duration::from_secs(node.modified)) {
            file.set_modified(modified)?;
        }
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

    /// Cleans up what a failed write created; the files are forgotten with their run, unless
    /// something is left, which stays listed.
    fn settle(&self, export: &FileExport, written: bool) {
        let cleaned: io::Result<()> = if written { Ok(()) } else { export.clean_up() };
        match cleaned {
            Ok(()) => self.listing().done.push(export.pending.clone()),
            // The log is not encrypted: it names neither the export folder nor the file.
            Err(error) => journal::error(&format!(
                "an export stays listed for the next unlock: {}",
                journal::reason(&error.into())
            )),
        }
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
            listing: Mutex::default(),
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
        let exported: Result<()> = job
            .items
            .iter()
            .enumerate()
            .try_for_each(|(position, item)| {
                if self.is_cancelled()? {
                    return Ok(());
                }
                if file_size(item).is_some() {
                    job.list_from(position, &folders);
                }
                let directory: Option<PathBuf> = job.directory_of(item, &folders);
                folders.push(self.export_item(job, item, directory)?);
                Ok(())
            });
        job.forget_listed();
        exported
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
    #[cfg(windows)]
    use crate::zone::Zone;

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
            replaces: None,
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
            listing: Mutex::default(),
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
    fn export_of_many_files_writes_each_lists_the_missing_ones_in_order_and_leaves_nothing_listed()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let notes: Node = vault.create_folder(None, "Notes")?;
        let inner: Node = vault.create_folder(Some(&notes.id), "Inner")?;
        let files: Vec<NewFile> = (0..150)
            .map(|number| {
                let name: String = format!("{number:03}.txt");
                let source: PathBuf = scratch.0.join(&name);
                fs::write(&source, &name)?;
                let parent: &Node = if number % 3 == 0 { &inner } else { &notes };
                Ok(NewFile {
                    replaces: None,
                    parent: Some(parent.id.clone()),
                    staged: vault.stage_file(&source, &mut |_| Ok(()))?,
                    name,
                    modified: None,
                })
            })
            .collect::<Fallible<Vec<NewFile>>>()?;
        let stored: Vec<Node> = vault
            .commit_files(files)?
            .into_iter()
            .collect::<Result<Vec<Node>, VaultError>>()?;
        stored.iter().step_by(41).try_for_each(|node| {
            fs::remove_file(vault.root().join("blobs").join(node.id.as_str()))
        })?;
        let plan: Vec<ExportItem> = vault.export_plan(std::slice::from_ref(&notes.id))?;
        let missing: Vec<String> = plan
            .iter()
            .filter(|item| {
                matches!(item.node.kind, NodeKind::File { .. })
                    && !vault
                        .root()
                        .join("blobs")
                        .join(item.node.id.as_str())
                        .exists()
            })
            .map(|item| item.path.clone())
            .collect();
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress = export(&vault, &[notes.id], &target)?;
        let failed: Vec<String> = progress
            .failures
            .iter()
            .map(|failure| failure.path.clone())
            .collect();
        let written: usize = listing(&target)?
            .iter()
            .filter(|path| Path::new(path).extension().is_some())
            .count();
        assert_eq!(failed, missing);
        assert_eq!((written, missing.len()), (146, 4));
        assert_eq!(fs::read(target.join("Notes/001.txt"))?, b"001.txt");
        assert_eq!(fs::read(target.join("Notes/Inner/003.txt"))?, b"003.txt");
        assert_eq!(
            (progress.done_files, vault.pending_exports()?),
            (150, Vec::new())
        );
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

    /// Imports `name` holding `content`, with `stream` as its `Zone.Identifier`.
    #[cfg(windows)]
    fn store_marked(vault: &Vault, name: &str, stream: &[u8]) -> Fallible<Node> {
        let source: PathBuf = vault.root().with_file_name(name);
        fs::write(&source, name)?;
        let mut marked: std::ffi::OsString = source.clone().into_os_string();
        marked.push(":Zone.Identifier");
        fs::write(PathBuf::from(marked), stream)?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let mut results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            replaces: None,
            parent: None,
            name: name.to_owned(),
            staged,
            modified: None,
        }])?;
        Ok(results.pop().ok_or("nothing committed")??)
    }

    #[cfg(windows)]
    #[test]
    fn export_writes_back_the_mark_an_original_had_internet_for_one_not_understood_and_none_otherwise()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let marked: Node = store_marked(
            &vault,
            "download.txt",
            b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a.txt\r\n",
        )?;
        let malformed: Node = store_marked(&vault, "odd.txt", b"[ZoneTransfer]\r\nZoneId=9\r\n")?;
        let plain: Node = store(&vault, None, "plain.txt")?;
        let target: PathBuf = destination(&scratch)?;
        let progress: ImportProgress =
            export(&vault, &[marked.id, malformed.id, plain.id], &target)?;
        let zones: [Option<Zone>; 3] =
            ["download.txt", "odd.txt", "plain.txt"].map(|name| zone::read(&target.join(name)));
        let internet: Zone = Zone {
            zone_id: 3,
            referrer_url: None,
            host_url: Some("https://example.com/a.txt".to_owned()),
        };
        assert_eq!(progress.failures.len(), 0);
        let unread: Zone = Zone {
            host_url: None,
            ..internet.clone()
        };
        assert_eq!(zones, [Some(internet), Some(unread), None]);
        Ok(())
    }

    /// Exports two photos whose blobs were swapped on disk; returns what the destination holds
    /// and the reasons listed.
    fn export_swapped(clean_photos: bool) -> Fallible<(Vec<String>, Vec<String>)> {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        // The content is the name, so both blobs have one size.
        let first: Node = store(&vault, None, "first.jpg")?;
        let other: Node = store(&vault, None, "other.jpg")?;
        let blobs: PathBuf = vault.root().join("blobs");
        let held: PathBuf = blobs.join("held");
        fs::rename(blobs.join(first.id.as_str()), &held)?;
        fs::rename(blobs.join(other.id.as_str()), blobs.join(first.id.as_str()))?;
        fs::rename(&held, blobs.join(other.id.as_str()))?;
        let target: PathBuf = destination(&scratch)?;
        let exporter: Exporter = Exporter::default();
        exporter.process(&Job {
            vault: Arc::clone(&vault),
            items: vault.export_plan(&[first.id, other.id])?,
            destination: target.clone(),
            clean_photos,
            listing: Mutex::default(),
        })?;
        let reasons: Vec<String> = exporter
            .progress()?
            .failures
            .into_iter()
            .map(|failure| failure.reason)
            .collect();
        assert_eq!(vault.pending_exports()?, []);
        Ok((listing(&target)?, reasons))
    }

    #[test]
    fn export_of_blobs_swapped_on_disk_writes_neither_and_lists_both() -> TestResult {
        let other_content: String = crate::crypto::OtherContent.to_string();
        let expected: (Vec<String>, Vec<String>) =
            (Vec::new(), vec![other_content.clone(), other_content]);
        assert_eq!(export_swapped(false)?, expected);
        Ok(())
    }

    #[test]
    fn export_cleaning_photos_of_blobs_swapped_on_disk_writes_neither_and_lists_both() -> TestResult
    {
        let other_content: String = crate::crypto::OtherContent.to_string();
        let expected: (Vec<String>, Vec<String>) =
            (Vec::new(), vec![other_content.clone(), other_content]);
        assert_eq!(export_swapped(true)?, expected);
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
    fn run_that_cannot_be_listed_fails_only_the_file_that_cannot_be_and_exports_the_next()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let ids: [NodeId; 2] = [
            store(&vault, None, "a.txt")?.id,
            store(&vault, None, "b.txt")?.id,
        ];
        let folder: PathBuf = destination(&scratch)?;
        let job: Job = Job {
            vault: Arc::clone(&vault),
            items: vault.export_plan(&ids)?,
            destination: folder.clone(),
            clean_photos: false,
            listing: Mutex::default(),
        };
        // The list is saved through exports.tmp: a folder there makes every save fail.
        let blocker: PathBuf = vault.root().join("exports.tmp");
        fs::create_dir(&blocker)?;
        let exporter: Exporter = Exporter::default();
        let first: &ExportItem = job.items.first().ok_or("empty plan")?;
        job.list_from(0, &[]);
        exporter.export_item(&job, first, Some(folder.clone()))?;
        fs::remove_dir(&blocker)?;
        let second: &ExportItem = job.items.get(1).ok_or("short plan")?;
        job.list_from(1, &[]);
        exporter.export_item(&job, second, Some(folder.clone()))?;
        job.forget_listed();
        let progress: ImportProgress = exporter.progress()?;
        let failed: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.path.as_str())
            .collect();
        assert_eq!(failed, [first.path.as_str()]);
        assert_eq!(listing(&folder)?, [second.node.name.as_str()]);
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
            listing: Mutex::default(),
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
            listing: Mutex::default(),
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
            listing: Mutex::default(),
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
            listing: Mutex::default(),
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
    fn crash_before_a_listed_file_is_written_leaves_the_files_already_there_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let ids: [NodeId; 2] = [
            store(&vault, None, "a.txt")?.id,
            store(&vault, None, "b.txt")?.id,
        ];
        let folder: PathBuf = destination(&scratch)?;
        fs::write(folder.join("a.txt"), b"")?;
        fs::write(folder.join("b.txt"), b"mine")?;
        let job: Job = Job {
            vault: Arc::clone(&vault),
            items: vault.export_plan(&ids)?,
            destination: folder.clone(),
            clean_photos: false,
            listing: Mutex::default(),
        };
        job.list_from(0, &[]);
        assert_eq!(vault.pending_exports()?.len(), 2);
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.pending_exports()?, []);
        assert_eq!(listing(&folder)?, ["a.txt", "b.txt"]);
        assert_eq!(fs::read(folder.join("b.txt"))?, b"mine");
        Ok(())
    }

    #[test]
    fn export_of_more_files_than_listed_at_once_writes_them_all_and_forgets_them() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let ids: [NodeId; 2] = [
            store(&vault, None, "a.txt")?.id,
            store(&vault, None, "b.txt")?.id,
        ];
        let folder: PathBuf = destination(&scratch)?;
        let mut doubled: Vec<ExportItem> = Vec::new();
        for _ in 0..=LISTED_AT_ONCE / 2 {
            doubled.extend(vault.export_plan(&ids)?);
        }
        let exporter: Exporter = Exporter::default();
        exporter.process(&Job {
            vault: Arc::clone(&vault),
            items: doubled,
            destination: folder.clone(),
            clean_photos: false,
            listing: Mutex::default(),
        })?;
        let progress: ImportProgress = exporter.progress()?;
        assert_eq!(listing(&folder)?.len(), LISTED_AT_ONCE + 2);
        assert_eq!(progress.failures, []);
        assert_eq!(vault.pending_exports()?, []);
        Ok(())
    }

    #[test]
    fn settle_never_touches_a_part_file_this_run_did_not_create() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(&scratch)?;
        let export: FileExport = failed_write(&scratch, false)?;
        vault.begin_exports(std::slice::from_ref(&export.pending))?;
        let job: Job = Job {
            vault: Arc::clone(&vault),
            items: Vec::new(),
            destination: scratch.0.clone(),
            clean_photos: false,
            listing: Mutex::default(),
        };
        job.settle(&export, false);
        job.forget_listed();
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
            listing: Mutex::default(),
        })?;
        assert_eq!(listing(&target)?, Vec::<String>::new());
        Ok(())
    }

    fn store_bytes(vault: &Vault, name: &str, bytes: &[u8]) -> Fallible<Node> {
        let source: PathBuf = vault.root().with_file_name("source");
        fs::write(&source, bytes)?;
        let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
        let mut results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
            replaces: None,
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
            listing: Mutex::default(),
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
            listing: Mutex::default(),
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
                hash: None,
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
