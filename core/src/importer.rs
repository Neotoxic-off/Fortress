//! Moves files and folders from disk into the vault on a background thread:
//! each file is encrypted, verified and listed in the index, then its original is wiped and deleted.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirEntry, File, Metadata, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, WaitTimeoutResult};
use std::thread;
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow, bail};
use serde::Serialize;

use crate::index::{IndexError, Node, NodeId};
use crate::journal;
use crate::parallel;
use crate::vault::{NewFile, StagedFile, Vault, VaultError};

// Originals are deleted only once their batch is saved in the index.
const BATCH_FILES: usize = 1000;
/// Files up to this size are encrypted several at once: most of their time goes to waiting for
/// the disk and the antivirus.
const SMALL_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Small files encrypted between two looks at whether the user cancelled.
const GROUP_FILES: usize = 64;
const BATCH_BYTES: u64 = 1024 * 1024 * 1024;
const WIPE_BUFFER_BYTES: usize = 1024 * 1024;
const CHANGED_DURING_IMPORT: &str = "It changed while it was being imported, so the original was kept. The vault holds the earlier version.";
const REPLACED_BEFORE_DELETION: &str = "It is safe in the vault, and its original was overwritten with zeros, but another file took the original's name before it was deleted. That file was left as it is.";
const NOT_WIPED: &str = "It is safe in the vault, and its original was deleted, but not overwritten with zeros first: Windows keeps that file compressed, sparse or through another program, so zeros would not reach its old bytes. Encrypt the drive with BitLocker to protect what is left there.";
const NAMED_ELSEWHERE: &str = "It is safe in the vault, and the original was deleted, but the same file has another name on this drive (a hard link): its content is still readable there, outside the vault. Find that other copy and delete it.";
#[cfg(windows)]
const FILE_SHARE_READ: u32 = 0x1;
const NOT_ONE_FILE: &str = "Choose one file as the new version.";
const STILL_CANCELLING: &str = "Wait for the cancelled import to stop first.";
const CANCELLED: &str = "The run was cancelled.";
// The page asks only while the run waits, so a late answer means the question timed out.
const NO_QUESTION: &str =
    "The question timed out, so those files were skipped and their originals kept.";
/// An unanswered question about duplicates skips them, so a closed page never holds the run.
const ANSWER_TIMEOUT: Duration = Duration::from_mins(15);
/// How long a lock waits for a cancelled run to stop before it is refused.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const QUEUE_POISONED: &str = "import queue lock poisoned";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    pub running: bool,
    pub total_files: u64,
    pub done_files: u64,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub current: Option<String>,
    pub failures: Vec<ImportFailure>,
    /// Set once the run was asked to stop: the file in hand stops at its next chunk.
    pub cancelled: bool,
    /// Files whose content the vault already holds; while non-zero, the run waits for the
    /// answer to "Skip them?".
    pub duplicates: u64,
    /// Files skipped because the vault already held them: done, but not imported.
    pub skipped: u64,
    /// Files Repair from Backup put back.
    pub repaired: u64,
    /// Test hook: the run is cancelled once this many bytes are done.
    #[cfg(test)]
    #[serde(skip)]
    pub cancel_at_bytes: Option<u64>,
}

impl ImportProgress {
    /// Counts the bytes of a chunk just handled; fails once the run is cancelled, so the
    /// caller drops the file in hand.
    pub fn count_chunk(&mut self, bytes: u64) -> io::Result<()> {
        if self.cancelled {
            return Err(io::Error::new(io::ErrorKind::Interrupted, CANCELLED));
        }
        self.done_bytes += bytes;
        #[cfg(test)]
        if self
            .cancel_at_bytes
            .is_some_and(|limit| self.done_bytes >= limit)
        {
            self.cancelled = true;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportFailure {
    pub path: String,
    pub reason: String,
}

struct Job {
    vault: Arc<Vault>,
    /// The file the source is a new version of.
    replaces: Option<NodeId>,
    parent: Option<NodeId>,
    source: PathBuf,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    progress: ImportProgress,
    /// Encrypted files the vault already holds, kept unlisted until the user answers.
    held: Vec<Held>,
    /// The answer: `Some(true)` imports the held files anyway.
    import_duplicates: Option<bool>,
    /// Test hook: how long the run waits for the answer; `None` is `ANSWER_TIMEOUT`.
    answer_timeout: Option<Duration>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    answered: Condvar,
    /// Signalled when a run ends.
    stopped: Condvar,
}

/// One job's staged files whose content the vault already holds.
struct Held {
    vault: Arc<Vault>,
    files: Vec<(PlannedFile, NewFile)>,
    /// The job's source folders, deepest first, removed once an import empties them.
    directories: Vec<PathBuf>,
}

fn held_files(held: &[Held]) -> u64 {
    held.iter().map(|group| group.files.len() as u64).sum()
}

/// Drops staged copies that will not be listed; their originals stay where they are.
fn discard_held(held: Vec<Held>) {
    for group in held {
        for (_, new_file) in group.files {
            group.vault.discard(&new_file.staged);
        }
    }
}

/// A staged file with the planned file it came from.
type Staged<'a> = (&'a PlannedFile, NewFile);

#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    folders: Vec<Vec<String>>,
    files: Vec<PlannedFile>,
    /// Source folders, deepest first, removed once they are empty.
    directories: Vec<PathBuf>,
    skipped: Vec<(PathBuf, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlannedFile {
    source: PathBuf,
    relative: Vec<String>,
    size: u64,
    modified: Option<SystemTime>,
}

impl PlannedFile {
    fn new(source: PathBuf, relative: Vec<String>, metadata: &Metadata) -> Self {
        Self {
            source,
            relative,
            size: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }

    /// The original may be deleted only if it is still exactly what was encrypted.
    fn is_unchanged(&self, original: &File, encrypted_size: u64) -> io::Result<bool> {
        let metadata: Metadata = original.metadata()?;
        Ok(metadata.len() == self.size
            && encrypted_size == self.size
            && metadata.modified().ok() == self.modified)
    }
}

fn file_name(path: &Path) -> Result<String> {
    let name: &OsStr = path
        .file_name()
        .ok_or_else(|| anyhow!("{} has no name", path.display()))?;
    name.to_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("{} has a name that is not valid Unicode", path.display()))
}

/// True when `path` is the vault folder or inside it, links resolved.
pub fn is_inside_vault(path: &Path, vault_root: &Path) -> io::Result<bool> {
    Ok(path.canonicalize()?.starts_with(vault_root))
}

/// Walks a dropped folder. Unreadable items and the vault itself are skipped,
/// never fatal, so one bad entry does not block the rest.
struct Walker<'a> {
    vault_root: &'a Path,
    plan: Plan,
    pending: Vec<(PathBuf, Vec<String>)>,
}

impl Walker<'_> {
    fn visit(&mut self, directory: PathBuf, relative: Vec<String>) {
        match fs::read_dir(&directory) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => self.entry(&entry, &relative),
                        Err(error) => {
                            self.skip(&directory, format!("An item could not be read: {error}"));
                        }
                    }
                }
            }
            Err(error) => self.skip(&directory, format!("The folder could not be read: {error}")),
        }
        self.plan.folders.push(relative);
        self.plan.directories.push(directory);
    }

    fn entry(&mut self, entry: &DirEntry, parent: &[String]) {
        if let Err(reason) = self.plan_entry(entry, parent) {
            self.skip(&entry.path(), reason);
        }
    }

    fn plan_entry(&mut self, entry: &DirEntry, parent: &[String]) -> Result<(), String> {
        let path: PathBuf = entry.path();
        let unreadable = |error: io::Error| format!("It could not be read: {error}");
        let file_type: fs::FileType = entry.file_type().map_err(unreadable)?;
        let relative: Vec<String> = [
            parent,
            &[file_name(&path).map_err(|error| error.to_string())?],
        ]
        .concat();
        if file_type.is_dir() {
            if is_inside_vault(&path, self.vault_root).map_err(unreadable)? {
                return Err("This is the Fortress vault, so it was left in place.".to_owned());
            }
            self.pending.push((path, relative));
        } else if file_type.is_file() {
            let metadata: Metadata = entry.metadata().map_err(unreadable)?;
            self.plan
                .files
                .push(PlannedFile::new(path, relative, &metadata));
        } else {
            return Err("Links are not imported.".to_owned());
        }
        Ok(())
    }

    fn skip(&mut self, path: &Path, reason: String) {
        self.plan.skipped.push((path.to_path_buf(), reason));
    }
}

fn plan_import(source: &Path, vault_root: &Path) -> Result<Plan> {
    let metadata: Metadata = fs::symlink_metadata(source)?;
    if is_inside_vault(source, vault_root)? {
        bail!("Items inside the Fortress vault folder can't be imported.");
    }
    let name: String = file_name(source)?;
    if metadata.is_file() {
        let file: PlannedFile = PlannedFile::new(source.to_path_buf(), vec![name], &metadata);
        return Ok(Plan {
            files: vec![file],
            ..Plan::default()
        });
    }
    if !metadata.is_dir() {
        bail!("Only files and folders can be imported.");
    }
    let mut walker: Walker<'_> = Walker {
        vault_root,
        plan: Plan::default(),
        pending: vec![(source.to_path_buf(), vec![name])],
    };
    while let Some((directory, relative)) = walker.pending.pop() {
        walker.visit(directory, relative);
    }
    let mut plan: Plan = walker.plan;
    plan.folders.sort();
    plan.directories
        .sort_by_key(|directory| Reverse(directory.components().count()));
    Ok(plan)
}

/// Vault folder for each relative source folder path; `None` is the vault root.
type Parents = HashMap<Vec<String>, Option<NodeId>>;

fn destination<'a>(
    file: &'a PlannedFile,
    parents: &'a Parents,
) -> Result<(&'a str, &'a Option<NodeId>)> {
    let (name, folders): (&String, &[String]) = file
        .relative
        .split_last()
        .ok_or_else(|| anyhow!("The file has no name."))?;
    let parent: &Option<NodeId> = parents
        .get(folders)
        .ok_or_else(|| anyhow!("Its folder could not be created in the vault."))?;
    Ok((name, parent))
}

#[derive(Clone, Default)]
pub struct Importer(Arc<Shared>);

impl Importer {
    fn queue(&self) -> Result<MutexGuard<'_, Queue>> {
        self.0.queue.lock().map_err(|_| anyhow!(QUEUE_POISONED))
    }

    pub fn progress(&self) -> Result<ImportProgress> {
        Ok(self.queue()?.progress.clone())
    }

    pub fn is_running(&self) -> Result<bool> {
        Ok(self.queue()?.progress.running)
    }

    /// Holds the importer busy, as a long import would, without a worker.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_running(&self) -> Result<()> {
        self.queue()?.progress.running = true;
        Ok(())
    }

    /// Test hook: imports `source` and leaves the files the vault already holds waiting for
    /// "Skip them?" on a worker, as a run does once its queue is empty.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_for_answer(&self, vault: &Arc<Vault>, source: PathBuf) -> Result<()> {
        self.process(&Job {
            vault: Arc::clone(vault),
            replaces: None,
            parent: None,
            source,
        })?;
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        queue.progress.running = true;
        queue.progress.duplicates = held_files(&queue.held);
        drop(queue);
        self.spawn_worker()
    }

    pub fn enqueue(
        &self,
        vault: &Arc<Vault>,
        parent: Option<&NodeId>,
        sources: Vec<PathBuf>,
    ) -> Result<(), VaultError> {
        self.enqueue_jobs(sources.into_iter().map(|source| Job {
            vault: Arc::clone(vault),
            replaces: None,
            parent: parent.cloned(),
            source,
        }))
    }

    /// Imports the file `source` as the new version of `old`, which then goes to the Trash.
    pub fn enqueue_version(
        &self,
        vault: &Arc<Vault>,
        old: NodeId,
        source: PathBuf,
    ) -> Result<(), VaultError> {
        if !source.is_file() {
            return Err(VaultError::Rejected(NOT_ONE_FILE.to_owned()));
        }
        self.enqueue_jobs([Job {
            vault: Arc::clone(vault),
            replaces: Some(old),
            parent: None,
            source,
        }])
    }

    /// Refused while a cancelled run is still stopping, which would drop the new sources too.
    fn enqueue_jobs(&self, jobs: impl IntoIterator<Item = Job>) -> Result<(), VaultError> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.cancelled && queue.progress.running {
            return Err(VaultError::Rejected(STILL_CANCELLING.to_owned()));
        }
        let idle: bool = !queue.progress.running;
        if idle {
            queue.progress = ImportProgress {
                running: true,
                ..ImportProgress::default()
            };
        }
        queue.jobs.extend(jobs);
        drop(queue);
        if idle && let Err(error) = self.spawn_worker() {
            self.stop(&error);
            return Err(error.into());
        }
        Ok(())
    }

    /// Drops the queued sources and stops the run after the file in hand; files already
    /// encrypted are listed in the vault as usual. Does nothing when no import runs.
    pub fn cancel(&self) -> Result<ImportProgress> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.running {
            queue.jobs.clear();
            queue.progress.cancelled = true;
            self.0.answered.notify_all();
        }
        Ok(queue.progress.clone())
    }

    /// Answers "Skip them?" for the files the vault already holds; refused when no run asks.
    pub fn answer_duplicates(&self, import: bool) -> Result<ImportProgress, VaultError> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.duplicates == 0 {
            return Err(VaultError::Rejected(NO_QUESTION.to_owned()));
        }
        queue.import_duplicates = Some(import);
        queue.progress.duplicates = 0;
        self.0.answered.notify_all();
        Ok(queue.progress.clone())
    }

    /// Before a lock: a run waiting for "Skip them?" is cancelled, which skips the held files and
    /// keeps their originals, and a cancelled run is awaited, so the vault never locks mid-commit.
    /// A run still busy after `STOP_TIMEOUT` is left running: the lock is then refused.
    pub fn skip_question(&self) -> Result<()> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if queue.progress.duplicates == 0 && !queue.progress.cancelled {
            return Ok(());
        }
        queue.jobs.clear();
        queue.progress.cancelled = true;
        self.0.answered.notify_all();
        drop(
            self.0
                .stopped
                .wait_timeout_while(queue, STOP_TIMEOUT, |queue| queue.progress.running)
                .map_err(|_| anyhow!(QUEUE_POISONED))?,
        );
        Ok(())
    }

    fn is_cancelled(&self) -> Result<bool> {
        Ok(self.queue()?.progress.cancelled)
    }

    fn spawn_worker(&self) -> Result<()> {
        let importer: Importer = self.clone();
        thread::Builder::new()
            .name("fortress-import".to_owned())
            .spawn(move || {
                if let Err(error) = crate::task::unless_panics(|| importer.run()) {
                    importer.0.queue.clear_poison();
                    journal::error(&format!("import stopped: {}", journal::reason(&error)));
                    importer.stop(&error);
                }
            })?;
        Ok(())
    }

    /// Ends a run that cannot go on, so the page stops waiting and a new import can start.
    fn stop(&self, error: &anyhow::Error) {
        match self.queue() {
            Ok(mut queue) => {
                let reason: String = format!("The import stopped: {error:#}");
                let failures: Vec<ImportFailure> = queue
                    .jobs
                    .drain(..)
                    .map(|job| ImportFailure {
                        path: job.source.display().to_string(),
                        reason: reason.clone(),
                    })
                    .collect();
                queue.progress.failures.extend(failures);
                queue.progress.running = false;
                queue.progress.current = None;
                discard_held(std::mem::take(&mut queue.held));
                self.0.stopped.notify_all();
            }
            Err(lock_error) => journal::error(&format!("import state lost: {lock_error:#}")),
        }
    }

    fn run(&self) -> Result<()> {
        while let Some(job) = self.next_job()? {
            self.process(&job)?;
        }
        Ok(())
    }

    /// The next job; once none is left, held duplicates are settled first, as the user says.
    fn next_job(&self) -> Result<Option<Job>> {
        loop {
            let mut queue: MutexGuard<'_, Queue> = self.queue()?;
            if let Some(job) = queue.jobs.pop_front() {
                return Ok(Some(job));
            }
            if queue.held.is_empty() {
                queue.progress.running = false;
                queue.progress.current = None;
                self.0.stopped.notify_all();
                return Ok(None);
            }
            drop(queue);
            self.settle_held()?;
        }
    }

    /// Imports the held files if the user says so; otherwise they are dropped and their
    /// originals stay where they are.
    fn settle_held(&self) -> Result<()> {
        let (held, import): (Vec<Held>, bool) = self.await_answer()?;
        if !import {
            discard_held(held);
            return Ok(());
        }
        for group in held {
            let (planned, new_files): (Vec<PlannedFile>, Vec<NewFile>) =
                group.files.into_iter().unzip();
            self.commit(&group.vault, planned.iter().zip(new_files).collect())?;
            self.remove_emptied(&group.vault, &group.directories)?;
        }
        Ok(())
    }

    /// Asks the page and waits; a cancel, or no answer in time, skips the held files.
    fn await_answer(&self) -> Result<(Vec<Held>, bool)> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        queue.progress.duplicates = held_files(&queue.held);
        queue.progress.current = None;
        let timeout: Duration = queue.answer_timeout.unwrap_or(ANSWER_TIMEOUT);
        let (mut queue, _): (MutexGuard<'_, Queue>, WaitTimeoutResult) = self
            .0
            .answered
            .wait_timeout_while(queue, timeout, |queue| {
                queue.import_duplicates.is_none() && !queue.progress.cancelled
            })
            .map_err(|_| anyhow!(QUEUE_POISONED))?;
        queue.progress.duplicates = 0;
        let import: bool =
            queue.import_duplicates.take() == Some(true) && !queue.progress.cancelled;
        if !import {
            queue.progress.skipped += held_files(&queue.held);
        }
        Ok((std::mem::take(&mut queue.held), import))
    }

    fn update(&self, change: impl FnOnce(&mut ImportProgress)) -> Result<()> {
        change(&mut self.queue()?.progress);
        Ok(())
    }

    fn fail(&self, path: &Path, reason: &dyn fmt::Display) -> Result<()> {
        let failure: ImportFailure = ImportFailure {
            path: path.display().to_string(),
            reason: reason.to_string(),
        };
        self.update(|progress| progress.failures.push(failure))
    }

    fn process(&self, job: &Job) -> Result<()> {
        let Some(plan): Option<Plan> = self.plan(job)? else {
            return Ok(());
        };
        self.update(|progress| {
            progress.total_files += plan.files.len() as u64;
            progress.total_bytes += plan.files.iter().map(|file| file.size).sum::<u64>();
        })?;
        for (path, reason) in &plan.skipped {
            self.fail(path, reason)?;
        }
        let parents: HashMap<Vec<String>, Option<NodeId>> = self.create_folders(job, &plan)?;
        let duplicates: Vec<Staged<'_>> = self.import_files(job, &plan, &parents)?;
        self.remove_emptied(&job.vault, &plan.directories)?;
        if !duplicates.is_empty() {
            let files: Vec<(PlannedFile, NewFile)> = duplicates
                .into_iter()
                .map(|(file, new_file)| (file.clone(), new_file))
                .collect();
            self.queue()?.held.push(Held {
                vault: Arc::clone(&job.vault),
                files,
                directories: plan.directories,
            });
        }
        Ok(())
    }

    /// Stages and commits the plan's files in batches; returns, uncommitted, those whose
    /// content the vault already held when the job started.
    fn import_files<'a>(
        &self,
        job: &Job,
        plan: &'a Plan,
        parents: &Parents,
    ) -> Result<Vec<Staged<'a>>> {
        // A locked vault refuses every file at staging, which reports each one.
        let known: HashSet<String> = job.vault.content_hashes().unwrap_or_default();
        let (mut batch, mut duplicates): (Vec<Staged<'a>>, Vec<Staged<'a>>) =
            (Vec::new(), Vec::new());
        let mut batch_bytes: u64 = 0_u64;
        for group in side_by_side(&plan.files) {
            if self.is_cancelled()? {
                break;
            }
            for staged in parallel::map(group, |file| self.stage(job, file, parents)) {
                match staged? {
                    Some(staged) if known.contains(staged.1.staged.hash()) => {
                        duplicates.push(staged);
                    }
                    Some(staged) => {
                        batch_bytes += staged.0.size;
                        batch.push(staged);
                    }
                    None => {}
                }
            }
            if batch.len() >= BATCH_FILES || batch_bytes >= BATCH_BYTES {
                self.commit(&job.vault, std::mem::take(&mut batch))?;
                batch_bytes = 0;
            }
        }
        self.commit(&job.vault, batch)?;
        Ok(duplicates)
    }

    /// Plans the job; None when it cannot be planned or the run was cancelled meanwhile, so a
    /// cancel during a long scan creates no folder.
    fn plan(&self, job: &Job) -> Result<Option<Plan>> {
        let planned: Result<Plan> = job
            .vault
            .root()
            .canonicalize()
            .map_err(anyhow::Error::from)
            .and_then(|root| plan_import(&job.source, &root));
        match planned {
            Ok(_) if self.is_cancelled()? => Ok(None),
            Ok(plan) => Ok(Some(plan)),
            Err(error) => self.fail(&job.source, &error).map(|()| None),
        }
    }

    /// Counts a chunk in the progress; fails once the run is cancelled.
    fn count_chunk(&self, bytes: u64) -> io::Result<()> {
        match self.queue() {
            Ok(mut queue) => queue.progress.count_chunk(bytes),
            Err(error) => {
                journal::error(&format!("import progress not updated: {error:#}"));
                Ok(())
            }
        }
    }

    /// Creates the whole folder tree in one index write and maps each relative path to its id.
    fn create_folders(&self, job: &Job, plan: &Plan) -> Result<Parents> {
        let mut parents: HashMap<Vec<String>, Option<NodeId>> =
            HashMap::from([(Vec::new(), job.parent.clone())]);
        let created: Vec<Result<Option<NodeId>, IndexError>> = match job
            .vault
            .ensure_folder_paths(job.parent.as_ref(), &plan.folders)
        {
            Ok(created) => created,
            Err(error) => {
                self.fail(&job.source, &error)?;
                return Ok(parents);
            }
        };
        for (folder, result) in plan.folders.iter().zip(created) {
            match result {
                Ok(id) => {
                    parents.insert(folder.clone(), id);
                }
                Err(error) => self.fail(&job.source, &error)?,
            }
        }
        Ok(parents)
    }

    /// Encrypts one file; it counts as done whether or not it worked. A file stopped by a cancel
    /// is dropped like a failure, without being listed as one: its original stays.
    fn stage<'a>(
        &self,
        job: &Job,
        file: &'a PlannedFile,
        parents: &Parents,
    ) -> Result<Option<Staged<'a>>> {
        let mut counted: u64 = 0_u64;
        let staged: Result<NewFile> = destination(file, parents).and_then(|(name, parent)| {
            self.update(|progress| progress.current = Some(name.to_owned()))?;
            let staged: StagedFile = job.vault.stage_file(&file.source, &mut |bytes| {
                counted += bytes;
                self.count_chunk(bytes)
            })?;
            Ok(NewFile {
                replaces: job.replaces.clone(),
                parent: parent.clone(),
                name: name.to_owned(),
                staged,
                modified: file.modified,
            })
        });
        self.update(|progress| {
            progress.done_files += 1;
            progress.done_bytes += file.size.saturating_sub(counted);
        })?;
        match staged {
            Ok(new_file) => Ok(Some((file, new_file))),
            Err(_) if self.is_cancelled()? => Ok(None),
            Err(error) => {
                self.fail(&file.source, &error)?;
                Ok(None)
            }
        }
    }

    /// Lists a batch in the index, then deletes the originals that made it in unchanged.
    /// In a shared folder they stay: a change made there no longer counts once its author turns
    /// out to have been removed, and the original would be the only copy left.
    fn commit(&self, vault: &Vault, batch: Vec<Staged<'_>>) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let encrypted: Vec<(&PlannedFile, u64)> = batch
            .iter()
            .map(|(file, new_file)| (*file, new_file.staged.size()))
            .collect();
        let new_files: Vec<NewFile> = batch.into_iter().map(|(_, new_file)| new_file).collect();
        let results: Vec<Result<Node, VaultError>> = match vault.commit_files(new_files) {
            Ok(results) => results,
            Err(error) => {
                let reason: String = error.to_string();
                return encrypted
                    .iter()
                    .try_for_each(|(file, _)| self.fail(&file.source, &reason));
            }
        };
        let keeps_originals: bool = keeps_originals(vault);
        let outcomes: Vec<Result<Removal, String>> =
            parallel::map(encrypted.iter().zip(results), |((file, size), result)| {
                result.map_err(|error| error.to_string()).and_then(|_| {
                    if keeps_originals {
                        Ok(Removal::Kept)
                    } else {
                        remove_original(file, *size)
                    }
                })
            });
        for ((file, _), outcome) in encrypted.into_iter().zip(outcomes) {
            match outcome {
                Ok(Removal::Deleted | Removal::DeletedFromCloud | Removal::Kept) => {}
                Ok(Removal::DeletedNotWiped) => self.fail(&file.source, &NOT_WIPED)?,
                Ok(Removal::NamedElsewhere) => self.fail(&file.source, &NAMED_ELSEWHERE)?,
                Err(reason) => self.fail(&file.source, &reason)?,
            }
        }
        Ok(())
    }

    fn remove_emptied(&self, vault: &Vault, directories: &[PathBuf]) -> Result<()> {
        if keeps_originals(vault) {
            return Ok(());
        }
        for directory in directories {
            match fs::remove_dir(directory) {
                // Gone already: a folder emptied by the first pass is removed then.
                Err(error)
                    if !matches!(
                        error.kind(),
                        io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::NotFound
                    ) =>
                {
                    self.fail(
                        directory,
                        &format!("The emptied folder could not be removed: {error}"),
                    )?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// True for a shared folder, and for a vault that was locked meanwhile: nothing tells which it is.
fn keeps_originals(vault: &Vault) -> bool {
    vault.is_shared().unwrap_or(true)
}

/// The files in groups to encrypt at once: small ones together, a large one alone since it uses
/// every core by itself.
fn side_by_side(files: &[PlannedFile]) -> impl Iterator<Item = &[PlannedFile]> {
    files
        .chunk_by(|left, right| left.size.max(right.size) <= SMALL_FILE_BYTES)
        .flat_map(|run| run.chunks(GROUP_FILES))
}

fn not_deleted(error: &io::Error) -> String {
    format!("Encrypted, but the original could not be deleted: {error}")
}

/// How an original left once its file was in the vault.
#[derive(Debug, PartialEq, Eq)]
enum Removal {
    /// It went into a shared folder.
    Kept,
    /// Overwritten with zeros first.
    Deleted,
    /// Other names share its bytes, which stay readable through them.
    NamedElsewhere,
    /// Windows keeps its bytes where zeros written over it would not reach them.
    DeletedNotWiped,
    /// A cloud file: its provider keeps its own copies, which the notice shown after an import
    /// from a cloud folder already tells about.
    DeletedFromCloud,
}

fn remove_original(file: &PlannedFile, encrypted_size: u64) -> Result<Removal, String> {
    let _folder: File = hold_folder(&file.source).map_err(|error| not_deleted(&error))?;
    let (original, removal): (FileIdentity, Removal) = wipe_original(file, encrypted_size)?;
    if delete_if_same(&file.source, original).map_err(|error| not_deleted(&error))? {
        Ok(removal)
    } else {
        Err(REPLACED_BEFORE_DELETION.to_owned())
    }
}

/// Checks and wipes the original through one handle, which no one can rename or write meanwhile.
fn wipe_original(
    file: &PlannedFile,
    encrypted_size: u64,
) -> Result<(FileIdentity, Removal), String> {
    let original: File = open_original(&file.source).map_err(|error| not_deleted(&error))?;
    if !file
        .is_unchanged(&original, encrypted_size)
        .map_err(|error| not_deleted(&error))?
    {
        return Err(CHANGED_DURING_IMPORT.to_owned());
    }
    let removal: Removal = wipe(&original, file.size)?;
    let identity: FileIdentity =
        FileIdentity::of(&original).map_err(|error| not_deleted(&error))?;
    Ok((identity, removal))
}

fn wipe(original: &File, size: u64) -> Result<Removal, String> {
    // Other hard links share these bytes outside the vault: removing this name leaves them intact.
    if link_count(original).map_err(|error| not_deleted(&error))? > 1 {
        return Ok(Removal::NamedElsewhere);
    }
    let metadata: Metadata = original.metadata().map_err(|error| not_deleted(&error))?;
    match storage(attributes_of(&metadata)) {
        Storage::InPlace => {}
        Storage::Elsewhere => return Ok(Removal::DeletedNotWiped),
        Storage::Cloud => return Ok(Removal::DeletedFromCloud),
    }
    overwrite_with_zeros(original, size).map_err(|error| {
        format!("It is safe in the vault, but the original could not be wiped or deleted: {error}")
    })?;
    Ok(Removal::Deleted)
}

/// Where zeros written over a file land.
#[derive(Debug, PartialEq, Eq)]
enum Storage {
    /// Over its own bytes.
    InPlace,
    /// In new clusters, for a sparse or compressed file: the old bytes stay on the drive.
    Elsewhere,
    /// Through the program that owns the file: a cloud provider, which keeps its own copies.
    Cloud,
}

#[cfg(windows)]
fn attributes_of(metadata: &Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes()
}

/// Only Windows has them.
#[cfg(not(windows))]
fn attributes_of(_metadata: &Metadata) -> u32 {
    0
}

fn storage(attributes: u32) -> Storage {
    const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x800;
    // Import refuses links and junctions, so a file left with a reparse point belongs to a
    // cloud provider such as OneDrive, even one kept on this device with none of the cloud
    // attributes set; reading its reparse tag would need unsafe code.
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Storage::Cloud
    } else if attributes & (FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_COMPRESSED) != 0 {
        Storage::Elsewhere
    } else {
        Storage::InPlace
    }
}

/// Others may still read the original, but no other program can write, rename or delete it
/// until the handle closes.
#[cfg(windows)]
fn open_original(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

#[cfg(not(windows))]
fn open_original(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

/// One file of one volume, whatever names lead to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

impl FileIdentity {
    #[cfg(windows)]
    fn of(file: &File) -> io::Result<Self> {
        let information: winapi_util::file::Information = winapi_util::file::information(file)?;
        Ok(Self {
            volume: information.volume_serial_number(),
            index: information.file_index(),
        })
    }

    #[cfg(unix)]
    fn of(file: &File) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata: Metadata = file.metadata()?;
        Ok(Self {
            volume: metadata.dev(),
            index: metadata.ino(),
        })
    }
}

/// Holds the original's folder until the original is deleted. While this handle is open, no
/// file can be moved or linked into the folder, which needs it opened for writing, and neither
/// the folder nor one above it can be renamed, so the original's path keeps leading into it.
#[cfg(windows)]
fn hold_folder(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let folder: &Path = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the file has no folder"))?;
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)
}

// shortcut: this handle guards nothing off Windows. Android only imports copies from the app's own
// folder, which no other app can reach; add a guard (openat and unlinkat) before importing others.
#[cfg(not(windows))]
fn hold_folder(path: &Path) -> io::Result<File> {
    let folder: &Path = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the file has no folder"))?;
    File::open(folder)
}

/// Deletes the file at `path` only while it is still `original`; false when another file took
/// its place, which is then kept.
///
/// Deleting through the handle that wiped it would need `unsafe` code, so the file is opened
/// again by its path. Delete-on-close is set when that handle opens and cannot be cancelled, so
/// a first handle that deletes nothing checks the name first. Between the two opens, with the
/// folder held, the name can only be taken by a new file made by whoever moved the original
/// away: a link or junction there is opened itself, never followed, and only loses its name.
#[cfg(windows)]
fn delete_if_same(path: &Path, original: FileIdentity) -> io::Result<bool> {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const DELETE: u32 = 0x0001_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    if FileIdentity::of(&open_name(path, FILE_READ_ATTRIBUTES, 0)?)? != original {
        return Ok(false);
    }
    let deleted: File = open_name(
        path,
        DELETE | FILE_READ_ATTRIBUTES,
        FILE_FLAG_DELETE_ON_CLOSE,
    )?;
    if FileIdentity::of(&deleted)? != original {
        return Err(io::Error::other(
            "another file took its place at the last moment and was deleted",
        ));
    }
    Ok(true)
}

/// Opens the file named `path` itself, a link or junction included, taking nothing from others.
#[cfg(windows)]
fn open_name(path: &Path, access: u32, flags: u32) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_ALL: u32 = 0x7;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_ALL)
        .custom_flags(flags | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

// shortcut: a swap between the check and the removal still goes through, see `hold_folder`.
#[cfg(not(windows))]
fn delete_if_same(path: &Path, original: FileIdentity) -> io::Result<bool> {
    if FileIdentity::of(&File::open(path)?)? != original {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

#[cfg(windows)]
pub fn link_count(file: &File) -> io::Result<u64> {
    Ok(winapi_util::file::information(file)?.number_of_links())
}

#[cfg(unix)]
pub fn link_count(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

/// SSD wear-levelling may keep the old blocks elsewhere: this wipe is thorough
/// on hard drives and only best-effort on SSDs.
pub fn overwrite_with_zeros(mut file: &File, length: u64) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut writer: BufWriter<&File> = BufWriter::with_capacity(WIPE_BUFFER_BYTES, file);
    io::copy(&mut io::repeat(0).take(length), &mut writer)?;
    writer.flush()?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::CHUNK_SIZE;
    use crate::index::NodeKind;
    use crate::testing::{self, FAST_KDF, PASSWORD, ScratchDir, TestResult};
    use crate::vault::marks::MarkChange;
    use std::time::{Duration, UNIX_EPOCH};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn names(vault: &Vault) -> Fallible<Vec<String>> {
        let mut names: Vec<String> = vault.nodes()?.into_iter().map(|node| node.name).collect();
        names.sort();
        Ok(names)
    }

    fn photo_folder(parent: &Path) -> Fallible<PathBuf> {
        let root: PathBuf = parent.join("Japan");
        fs::create_dir_all(root.join("Kyoto"))?;
        fs::create_dir_all(root.join("Empty"))?;
        fs::write(root.join("notes.md"), b"# Japan")?;
        fs::write(root.join("Kyoto").join("temple.jpg"), b"jpeg bytes")?;
        Ok(root)
    }

    fn unlocked_vault(root: PathBuf) -> Fallible<Arc<Vault>> {
        let vault: Vault = Vault::new(root, FAST_KDF);
        vault.create(PASSWORD)?;
        Ok(Arc::new(vault))
    }

    fn import(vault: &Arc<Vault>, source: PathBuf) -> Fallible<ImportProgress> {
        let importer: Importer = Importer::default();
        importer.process(&Job {
            vault: Arc::clone(vault),
            replaces: None,
            parent: None,
            source,
        })?;
        Ok(importer.progress()?)
    }

    fn reasons(progress: &ImportProgress) -> Vec<&str> {
        progress
            .failures
            .iter()
            .map(|failure| failure.reason.as_str())
            .collect()
    }

    #[test]
    fn plan_import_of_a_folder_lists_files_and_folders_with_relative_paths() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let root: PathBuf = photo_folder(&scratch.0)?;
        let plan: Plan = plan_import(&root, &scratch.0.join("vault"))?;
        let mut files: Vec<String> = plan
            .files
            .iter()
            .map(|file| file.relative.join("/"))
            .collect();
        files.sort();
        assert_eq!(files, ["Japan/Kyoto/temple.jpg", "Japan/notes.md"]);
        assert_eq!(
            plan.folders,
            [
                vec!["Japan"],
                vec!["Japan", "Empty"],
                vec!["Japan", "Kyoto"]
            ]
        );
        assert_eq!(plan.directories.last(), Some(&root));
        Ok(())
    }

    #[test]
    fn process_folder_imports_structure_and_deletes_originals() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let root: PathBuf = photo_folder(&scratch.0)?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, root.clone())?;
        assert_eq!(
            names(&vault)?,
            ["Empty", "Japan", "Kyoto", "notes.md", "temple.jpg"]
        );
        assert!(!root.exists());
        assert_eq!(
            (
                progress.done_files,
                progress.total_files,
                progress.failures.len()
            ),
            (2, 2, 0)
        );
        Ok(())
    }

    /// A folder from a download or an archive may hold a junction to the user's documents:
    /// importing it must neither take nor erase what the junction points to.
    #[cfg(windows)]
    #[test]
    fn process_folder_holding_a_junction_leaves_what_it_points_to() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let documents: PathBuf = scratch.0.join("Documents");
        fs::create_dir(&documents)?;
        fs::write(documents.join("thesis.docx"), b"years of work")?;
        let dropped: PathBuf = scratch.0.join("Dropped");
        fs::create_dir(&dropped)?;
        fs::write(dropped.join("photo.jpg"), b"jpeg")?;
        crate::testing::junction(&dropped.join("shortcut"), &documents)?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, dropped)?;
        assert_eq!(names(&vault)?, ["Dropped", "photo.jpg"]);
        assert_eq!(fs::read(documents.join("thesis.docx"))?, b"years of work");
        assert_eq!(progress.done_files, 1);
        Ok(())
    }

    #[test]
    fn process_single_file_keeps_its_size() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("clip.mp4");
        fs::write(&source, vec![7_u8; 3000])?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        import(&vault, source)?;
        let kinds: Vec<NodeKind> = vault.nodes()?.into_iter().map(|node| node.kind).collect();
        assert_eq!(
            kinds,
            [NodeKind::File {
                size: 3000,
                mime: "video/mp4".to_owned(),
                taken: None,
                hash: Some(blake3::hash(&[7_u8; 3000]).to_hex().to_string()),
                zone: None,
            }]
        );
        Ok(())
    }

    #[test]
    fn process_single_file_keeps_its_original_modified_date() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("old.txt");
        fs::write(&source, b"from 2001")?;
        let original_seconds: u64 = 1_000_000_000;
        File::options()
            .write(true)
            .open(&source)?
            .set_modified(UNIX_EPOCH + Duration::from_secs(original_seconds))?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        import(&vault, source)?;
        let dates: Vec<u64> = vault
            .nodes()?
            .into_iter()
            .map(|node| node.modified)
            .collect();
        assert_eq!(dates, [original_seconds]);
        Ok(())
    }

    #[test]
    fn process_with_a_locked_vault_keeps_originals_and_reports_failures() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let root: PathBuf = photo_folder(&scratch.0)?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        vault.lock()?;
        let progress: ImportProgress = import(&vault, root.clone())?;
        assert!(root.join("Kyoto").join("temple.jpg").exists());
        assert_eq!((progress.done_files, progress.failures.len()), (2, 3));
        Ok(())
    }

    #[test]
    fn process_missing_source_reports_one_failure() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, scratch.0.join("missing"))?;
        assert_eq!(progress.failures.len(), 1);
        Ok(())
    }

    #[test]
    fn process_folder_holding_the_vault_skips_the_vault_and_keeps_it_working() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let documents: PathBuf = scratch.0.join("Documents");
        fs::create_dir_all(&documents)?;
        fs::write(documents.join("letter.txt"), b"hello")?;
        let vault: Arc<Vault> = unlocked_vault(documents.join("Fortress Vault"))?;
        let progress: ImportProgress = import(&vault, documents.clone())?;
        assert_eq!(
            reasons(&progress),
            ["This is the Fortress vault, so it was left in place."]
        );
        assert!(Vault::exists_at(vault.root()));
        assert!(!documents.join("letter.txt").exists());
        vault.lock()?;
        let reopened: Vault = Vault::new(vault.root().to_path_buf(), FAST_KDF);
        reopened.unlock(PASSWORD)?;
        assert_eq!(names(&reopened)?, ["Documents", "letter.txt"]);
        Ok(())
    }

    #[test]
    fn process_a_file_inside_the_vault_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, vault.root().join("vault.json"))?;
        assert_eq!(
            reasons(&progress),
            ["Items inside the Fortress vault folder can't be imported."]
        );
        assert!(Vault::exists_at(vault.root()));
        Ok(())
    }

    #[test]
    fn remove_original_keeps_a_file_that_grew_after_encryption() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("download.crdownload");
        fs::write(&source, b"partial")?;
        let planned: PlannedFile = PlannedFile::new(
            source.clone(),
            vec!["download.crdownload".to_owned()],
            &fs::metadata(&source)?,
        );
        fs::write(&source, b"partial and then some more")?;
        assert_eq!(
            remove_original(&planned, 7),
            Err(CHANGED_DURING_IMPORT.to_owned())
        );
        assert!(source.exists());
        Ok(())
    }

    #[test]
    fn remove_original_deletes_an_unchanged_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("photo.jpg");
        fs::write(&source, b"jpeg")?;
        let planned: PlannedFile = PlannedFile::new(
            source.clone(),
            vec!["photo.jpg".to_owned()],
            &fs::metadata(&source)?,
        );
        assert_eq!(remove_original(&planned, 4), Ok(Removal::Deleted));
        assert!(!source.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn storage_tells_files_written_in_place_from_compressed_sparse_and_cloud_ones() {
        let attributes: [u32; 9] = [
            0x20,
            0x80,
            0x200,
            0x800,
            0x820,
            0x400,
            0x420,
            0x0008_0420,
            0x0040_0400,
        ];
        assert_eq!(
            attributes.map(storage),
            [
                Storage::InPlace,
                Storage::InPlace,
                Storage::Elsewhere,
                Storage::Elsewhere,
                Storage::Elsewhere,
                Storage::Cloud,
                Storage::Cloud,
                Storage::Cloud,
                Storage::Cloud,
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn process_of_a_compressed_file_imports_it_deletes_the_original_and_says_it_was_not_wiped()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("notes.txt");
        fs::write(&source, b"notes")?;
        let compressed: std::process::Output = std::process::Command::new("compact")
            .arg("/c")
            .arg(&source)
            .output()?;
        assert!(compressed.status.success());
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, source.clone())?;
        assert_eq!(names(&vault)?, ["notes.txt"]);
        assert_eq!(reasons(&progress), [NOT_WIPED]);
        assert!(!source.exists());
        Ok(())
    }

    #[test]
    fn delete_if_same_keeps_a_file_that_took_the_originals_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("photo.jpg");
        fs::write(&source, b"jpeg")?;
        let original: FileIdentity = FileIdentity::of(&File::open(&source)?)?;
        fs::rename(&source, scratch.0.join("moved away.jpg"))?;
        fs::write(&source, b"never imported")?;
        assert!(!delete_if_same(&source, original)?);
        assert_eq!(fs::read(&source)?, b"never imported");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn held_folder_takes_no_file_moved_or_linked_in_and_keeps_its_path() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let parent: PathBuf = scratch.0.join("Shared");
        let folder: PathBuf = parent.join("Photos");
        fs::create_dir_all(&folder)?;
        let source: PathBuf = folder.join("photo.jpg");
        fs::write(&source, b"jpeg")?;
        let victim: PathBuf = scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let held: File = hold_folder(&source)?;
        let refused: [bool; 4] = [
            fs::hard_link(&victim, folder.join("linked.docx")),
            fs::rename(&victim, folder.join("moved.docx")),
            fs::rename(&folder, parent.join("Renamed")),
            fs::rename(&parent, scratch.0.join("Renamed")),
        ]
        .map(|attempt| attempt.is_err());
        drop(held);
        assert_eq!(refused, [true; 4]);
        Ok(())
    }

    #[test]
    fn overwrite_with_zeros_keeps_the_length_and_zeroes_every_byte() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("diary.txt");
        fs::write(&source, b"my secret diary")?;
        let original: File = open_original(&source)?;
        overwrite_with_zeros(&original, 15)?;
        assert_eq!(fs::read(&source)?, vec![0_u8; 15]);
        Ok(())
    }

    #[test]
    fn open_original_of_a_missing_file_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        assert!(open_original(&scratch.0.join("missing")).is_err());
        Ok(())
    }

    #[test]
    fn remove_original_with_another_hard_link_removes_only_its_name_and_keeps_the_bytes()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("index.js");
        fs::write(&source, b"shared bytes")?;
        let other_link: PathBuf = scratch.0.join("store-index.js");
        fs::hard_link(&source, &other_link)?;
        let planned: PlannedFile = PlannedFile::new(
            source.clone(),
            vec!["index.js".to_owned()],
            &fs::metadata(&source)?,
        );
        assert_eq!(remove_original(&planned, 12), Ok(Removal::NamedElsewhere));
        assert!(!source.exists());
        assert_eq!(fs::read(&other_link)?, b"shared bytes");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn remove_original_keeps_a_file_another_program_holds_open_for_writing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let source: PathBuf = scratch.0.join("draft.docx");
        fs::write(&source, b"draft")?;
        let planned: PlannedFile = PlannedFile::new(
            source.clone(),
            vec!["draft.docx".to_owned()],
            &fs::metadata(&source)?,
        );
        let _other_program: File = OpenOptions::new().write(true).open(&source)?;
        assert!(remove_original(&planned, 5).is_err());
        assert_eq!(fs::read(&source)?, b"draft");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn process_of_many_files_deletes_every_original_but_those_another_program_holds() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let root: PathBuf = scratch.0.join("Many");
        fs::create_dir(&root)?;
        let paths: Vec<PathBuf> = (0..30)
            .map(|number| root.join(format!("{number:02}.txt")))
            .collect();
        paths
            .iter()
            .enumerate()
            .try_for_each(|(number, path)| fs::write(path, number.to_string()))?;
        let _other_programs: [File; 2] = [
            OpenOptions::new().write(true).open(&paths[3])?,
            OpenOptions::new().write(true).open(&paths[17])?,
        ];
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let progress: ImportProgress = import(&vault, root)?;
        let failed: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.path.as_str())
            .collect();
        let left: Vec<&PathBuf> = paths.iter().filter(|path| path.exists()).collect();
        assert_eq!(
            failed,
            [
                paths[3].display().to_string(),
                paths[17].display().to_string()
            ]
        );
        assert_eq!(left, [&paths[3], &paths[17]]);
        assert_eq!(names(&vault)?.len(), 31);
        Ok(())
    }

    fn version_job(vault: &Arc<Vault>, old: &NodeId, source: &Path) -> Job {
        Job {
            vault: Arc::clone(vault),
            replaces: Some(old.clone()),
            parent: None,
            source: source.to_path_buf(),
        }
    }

    fn file_named(vault: &Vault, name: &str) -> Fallible<Node> {
        let mut nodes = vault.nodes()?.into_iter();
        Ok(nodes.find(|node| node.name == name).ok_or("no such file")?)
    }

    #[test]
    fn a_new_version_takes_the_place_name_and_star_of_the_file_which_goes_to_the_trash()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let folder: NodeId = vault.create_folder(None, "Work")?.id;
        let old: NodeId = testing::import(&vault, &scratch, "report.txt", b"one")?.id;
        vault.move_nodes(std::slice::from_ref(&old), Some(&folder))?;
        vault.mark(std::slice::from_ref(&old), MarkChange::Star { on: true })?;
        let second: PathBuf = scratch.0.join("draft 7.MD");
        fs::write(&second, b"two")?;
        let importer: Importer = Importer::default();
        importer.process(&version_job(&vault, &old, &second))?;
        let new: Node = file_named(&vault, "report.MD")?;
        assert_eq!((new.parent, new.trashed), (Some(folder), None));
        assert!(
            vault
                .marks()?
                .get(&new.id)
                .is_some_and(|marks| marks.starred)
        );
        let earlier: Node = file_named(&vault, "report.txt")?;
        assert!(earlier.id == old && earlier.trashed.is_some());
        assert!(!second.exists());
        Ok(())
    }

    #[test]
    fn a_new_version_of_a_file_in_the_trash_is_refused_and_its_original_kept() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let old: NodeId = testing::import(&vault, &scratch, "a.txt", b"one")?.id;
        vault.trash(std::slice::from_ref(&old))?;
        let second: PathBuf = scratch.0.join("b.txt");
        fs::write(&second, b"two")?;
        let importer: Importer = Importer::default();
        importer.process(&version_job(&vault, &old, &second))?;
        assert_eq!(importer.progress()?.failures.len(), 1);
        assert!(second.exists());
        assert_eq!(names(&vault)?, ["a.txt"]);
        assert!(
            importer
                .enqueue_version(&vault, old, scratch.0.clone())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn stop_clears_queued_jobs_and_allows_a_new_run() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let importer: Importer = Importer::default();
        importer.queue()?.progress.running = true;
        importer.queue()?.jobs.push_back(Job {
            vault,
            replaces: None,
            parent: None,
            source: scratch.0.join("queued"),
        });
        importer.stop(&anyhow!("disk unplugged"));
        let progress: ImportProgress = importer.progress()?;
        assert!(!progress.running);
        assert_eq!(reasons(&progress), ["The import stopped: disk unplugged"]);
        Ok(())
    }

    #[test]
    fn cancel_while_no_import_runs_changes_nothing() -> TestResult {
        let importer: Importer = Importer::default();
        assert_eq!(importer.cancel()?, ImportProgress::default());
        Ok(())
    }

    #[test]
    fn cancel_of_a_running_import_drops_the_queued_sources_and_ends_the_run_as_cancelled()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        importer.enqueue(&vault, None, vec![photo_folder(&scratch.0)?])?;
        assert!(importer.cancel()?.cancelled);
        assert!(importer.next_job()?.is_none());
        let progress: ImportProgress = importer.progress()?;
        assert!(progress.cancelled && !progress.running);
        Ok(())
    }

    #[test]
    fn enqueue_while_a_cancelled_import_is_stopping_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        importer.cancel()?;
        let result: Result<(), VaultError> =
            importer.enqueue(&vault, None, vec![photo_folder(&scratch.0)?]);
        assert!(
            matches!(result, Err(VaultError::Rejected(ref reason)) if reason == STILL_CANCELLING)
        );
        Ok(())
    }

    #[test]
    fn process_after_cancel_imports_no_further_file_and_keeps_the_originals() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let root: PathBuf = photo_folder(&scratch.0)?;
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        importer.cancel()?;
        importer.process(&Job {
            vault: Arc::clone(&vault),
            replaces: None,
            parent: None,
            source: root.clone(),
        })?;
        assert!(root.join("notes.md").exists() && root.join("Kyoto").join("temple.jpg").exists());
        assert_eq!(importer.progress()?.done_files, 0);
        Ok(())
    }

    /// Imports `source` as one job of `importer`.
    fn process_source(importer: &Importer, vault: &Arc<Vault>, source: PathBuf) -> TestResult {
        importer.process(&Job {
            vault: Arc::clone(vault),
            replaces: None,
            parent: None,
            source,
        })?;
        Ok(())
    }

    #[test]
    fn process_cancelled_during_the_scan_creates_no_folder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        importer.cancel()?;
        process_source(&importer, &vault, photo_folder(&scratch.0)?)?;
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn cancel_after_the_first_file_keeps_it_in_the_vault_and_the_second_original_in_place()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let first: PathBuf = scratch.0.join("first.txt");
        let second: PathBuf = scratch.0.join("second.txt");
        fs::write(&first, b"0123456789")?;
        fs::write(&second, b"later")?;
        let importer: Importer = Importer::default();
        importer.queue()?.progress.cancel_at_bytes = Some(10);
        process_source(&importer, &vault, first.clone())?;
        process_source(&importer, &vault, second.clone())?;
        assert_eq!(names(&vault)?, ["first.txt"]);
        assert!(!first.exists() && second.exists());
        Ok(())
    }

    #[test]
    fn cancel_in_the_middle_of_a_file_drops_it_keeps_its_original_and_leaves_no_staged_blob()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let video: PathBuf = scratch.0.join("video.mp4");
        fs::write(&video, vec![7_u8; CHUNK_SIZE + 1])?;
        let importer: Importer = Importer::default();
        importer.queue()?.progress.cancel_at_bytes = Some(1);
        process_source(&importer, &vault, video.clone())?;
        assert_eq!(names(&vault)?, Vec::<String>::new());
        assert!(video.exists());
        assert_eq!(fs::read_dir(vault.root().join("blobs"))?.count(), 0);
        assert_eq!(importer.progress()?.failures, []);
        Ok(())
    }

    /// Runs one import to its end the way the worker does; `answer` is given before it asks,
    /// and an unanswered question times out at once.
    fn run_import(
        vault: &Arc<Vault>,
        source: PathBuf,
        answer: Option<bool>,
    ) -> Fallible<ImportProgress> {
        let importer: Importer = Importer::default();
        let mut queue: MutexGuard<'_, Queue> = importer.queue()?;
        queue.jobs.push_back(Job {
            vault: Arc::clone(vault),
            replaces: None,
            parent: None,
            source,
        });
        queue.progress.running = true;
        queue.import_duplicates = answer;
        queue.answer_timeout = Some(Duration::ZERO);
        drop(queue);
        importer.run()?;
        Ok(importer.progress()?)
    }

    fn staged_parts(vault: &Vault) -> Fallible<usize> {
        Ok(crate::repair::ids_named(&vault.root().join("blobs"), "part")?.len())
    }

    /// A vault holding "first.txt", and a second original with the same content.
    fn vault_and_copy(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, PathBuf)> {
        let vault: Arc<Vault> = unlocked_vault(scratch.0.join("vault"))?;
        let first: PathBuf = scratch.0.join("first.txt");
        fs::write(&first, b"same bytes")?;
        import(&vault, first)?;
        let copy: PathBuf = scratch.0.join("copy.txt");
        fs::write(&copy, b"same bytes")?;
        Ok((vault, copy))
    }

    #[test]
    fn process_holds_back_a_file_the_vault_already_holds_and_keeps_its_original() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let importer: Importer = Importer::default();
        process_source(&importer, &vault, copy.clone())?;
        assert_eq!(names(&vault)?, ["first.txt"]);
        assert!(copy.exists());
        assert_eq!(importer.queue()?.held.len(), 1);
        Ok(())
    }

    #[test]
    fn unanswered_duplicate_is_skipped_keeping_its_original_and_no_staged_blob() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let progress: ImportProgress = run_import(&vault, copy.clone(), None)?;
        assert_eq!(names(&vault)?, ["first.txt"]);
        assert!(copy.exists());
        let parts: Vec<NodeId> = crate::repair::ids_named(&vault.root().join("blobs"), "part")?;
        assert_eq!(
            (parts.len(), progress.duplicates, progress.running),
            (0, 0, false)
        );
        Ok(())
    }

    #[test]
    fn duplicate_imported_anyway_is_listed_and_its_original_deleted() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        run_import(&vault, copy.clone(), Some(true))?;
        assert_eq!(names(&vault)?, ["copy.txt", "first.txt"]);
        assert!(!copy.exists());
        Ok(())
    }

    #[test]
    fn skipped_duplicate_is_counted_as_skipped() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let progress: ImportProgress = run_import(&vault, copy, Some(false))?;
        assert_eq!((progress.done_files, progress.skipped), (1, 1));
        Ok(())
    }

    #[test]
    fn folder_with_an_emptied_subfolder_and_a_duplicate_imported_anyway_reports_no_failure()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let trip: PathBuf = scratch.0.join("Trip");
        fs::create_dir_all(trip.join("Day1"))?;
        fs::write(trip.join("Day1").join("new.txt"), b"new bytes")?;
        fs::rename(copy, trip.join("copy.txt"))?;
        let progress: ImportProgress = run_import(&vault, trip.clone(), Some(true))?;
        assert_eq!(progress.failures, []);
        assert!(!trip.exists());
        Ok(())
    }

    #[test]
    fn cancel_during_the_question_skips_the_duplicate_and_keeps_its_original() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        process_source(&importer, &vault, copy.clone())?;
        importer.cancel()?;
        importer.queue()?.import_duplicates = Some(true);
        importer.run()?;
        assert_eq!(names(&vault)?, ["first.txt"]);
        assert!(copy.exists());
        assert_eq!(staged_parts(&vault)?, 0);
        Ok(())
    }

    #[test]
    fn skip_question_ends_the_waiting_run_keeping_the_original_and_no_staged_blob() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let importer: Importer = Importer::default();
        importer.hold_for_answer(&vault, copy.clone())?;
        importer.skip_question()?;
        let progress: ImportProgress = importer.progress()?;
        assert_eq!((progress.running, progress.skipped), (false, 1));
        assert!(copy.exists());
        assert_eq!(staged_parts(&vault)?, 0);
        Ok(())
    }

    #[test]
    fn skip_question_without_a_question_leaves_the_run_going() -> TestResult {
        let importer: Importer = Importer::default();
        importer.mark_running()?;
        importer.skip_question()?;
        let progress: ImportProgress = importer.progress()?;
        assert!(progress.running && !progress.cancelled);
        Ok(())
    }

    #[test]
    fn stop_discards_the_held_duplicates() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, copy): (Arc<Vault>, PathBuf) = vault_and_copy(&scratch)?;
        let importer: Importer = Importer::default();
        process_source(&importer, &vault, copy)?;
        importer.stop(&anyhow!("disk unplugged"));
        assert_eq!(importer.queue()?.held.len(), 0);
        assert_eq!(staged_parts(&vault)?, 0);
        Ok(())
    }

    #[test]
    fn answer_duplicates_when_nothing_was_asked_is_refused() {
        let answered: Result<ImportProgress, VaultError> =
            Importer::default().answer_duplicates(true);
        assert!(matches!(answered, Err(VaultError::Rejected(ref reason)) if reason == NO_QUESTION));
    }

    #[test]
    fn answer_duplicates_records_the_answer_and_clears_the_question() -> TestResult {
        let importer: Importer = Importer::default();
        importer.queue()?.progress.duplicates = 2;
        let progress: ImportProgress = importer.answer_duplicates(false)?;
        assert_eq!(progress.duplicates, 0);
        assert_eq!(importer.queue()?.import_duplicates, Some(false));
        Ok(())
    }
}
