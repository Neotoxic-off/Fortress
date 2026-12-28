//! Items sent from "Add to Fortress" in Explorer. Explorer starts one process per selected item;
//! each leaves its path in a spool folder, and the one process that holds the window lock gathers
//! them into batches the page asks about. Any program of the same user can write to the spool, so
//! a path found there is only ever a question for the user. Log lines never hold those paths.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirEntry, File, Metadata, TryLockError};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Error, Result, anyhow};

use fortress_core::crypto::{random_bytes, to_hex};
use fortress_core::journal;
use fortress_core::path_text::plain_path;

pub const ADD_ARGUMENT: &str = "--add";
const ENTRY_EXTENSION: &str = "path";
const TEMP_EXTENSION: &str = "tmp";
/// An entry is named after 16 random bytes in hex.
const ENTRY_NAME_DIGITS: usize = 32;
/// The longest Windows path is 32,767 UTF-16 units, each at most three bytes in UTF-8.
const MAX_ENTRY_BYTES: usize = 3 * 32_767;
/// The most items that may wait at once, over all batches.
const MAX_ITEMS: usize = 1000;
const MAX_ENTRY_AGE: Duration = Duration::from_hours(1);
/// A selection is complete once no new item arrived for this long.
const QUIET: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(250);
/// How long a process waits for the open window to take its item, and how often it looks.
const HAND_OVER_LIMIT: Duration = Duration::from_secs(2);
const HAND_OVER_CHECK: Duration = Duration::from_millis(100);
const NOT_A_FOLDER: &str = "the folder for items from Explorer is a link or not a folder";
const LINK: &str = "Links are not imported.";
const NOWHERE: &str = "Only items on a drive or a network share can be added.";

/// The item in `fortress.exe --add <item>`; `None` for a plain start.
pub fn added_item(arguments: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    let mut arguments = arguments.into_iter().skip(1);
    if arguments.next()? != ADD_ARGUMENT {
        return None;
    }
    arguments.next().map(PathBuf::from)
}

/// True for an absolute path to a named item on a drive or a network share, which are what the
/// import button gives too. Refuses roots (they have no name), device paths and `..`.
fn is_importable(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some()
        && path.components().all(|component| match component {
            Component::Prefix(prefix) => {
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(..))
            }
            Component::ParentDir => false,
            _ => true,
        })
}

/// Where an item really is, links in its path followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub folder: bool,
}

/// An item as Explorer sent it, with what it was when it arrived, or why it cannot be added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub target: Result<Target, String>,
}

impl Item {
    #[must_use]
    pub fn resolve(path: String) -> Self {
        let target: Result<Target, String> = find_target(Path::new(&path));
        Self { path, target }
    }
}

fn find_target(path: &Path) -> Result<Target, String> {
    let unreadable = |error: io::Error| format!("It could not be read: {error}");
    if fs::symlink_metadata(path).map_err(unreadable)?.is_symlink() {
        return Err(LINK.to_owned());
    }
    let real: PathBuf = path.canonicalize().map_err(unreadable)?;
    let folder: bool = fs::metadata(&real).map_err(unreadable)?.is_dir();
    plain_path(&real)
        .filter(|plain| is_importable(Path::new(plain)))
        .map(|path| Target { path, folder })
        .ok_or_else(|| NOWHERE.to_owned())
}

/// Sleeps between looks at the spool; false once a sender has waited long enough.
pub fn patience() -> impl FnMut() -> bool {
    let start: Instant = Instant::now();
    move || {
        thread::sleep(HAND_OVER_CHECK);
        start.elapsed() < HAND_OVER_LIMIT
    }
}

/// Where senders leave their items, and the lock of the process that shows the window.
#[derive(Clone)]
pub struct Spool {
    pub folder: PathBuf,
    pub lock_path: PathBuf,
}

impl Spool {
    /// Through a link, taking entries would delete files of the folder it points to.
    fn check_folder(&self) -> io::Result<()> {
        let parent: Option<&Path> = self.folder.parent();
        for folder in parent.into_iter().chain([self.folder.as_path()]) {
            if !fs::symlink_metadata(folder)?.is_dir() {
                return Err(io::Error::other(NOT_A_FOLDER));
            }
        }
        Ok(())
    }

    /// Leaves `item`, renamed into place so a reader never sees half a path; returns its entry.
    fn leave(&self, item: &Path) -> Result<PathBuf> {
        let text: &str = item
            .to_str()
            .filter(|_| is_importable(item))
            .ok_or_else(|| anyhow!("This item can't be added to Fortress."))?;
        fs::create_dir_all(&self.folder)?;
        self.check_folder()?;
        let entry: PathBuf = self.folder.join(to_hex(&random_bytes::<16>()?));
        let temp: PathBuf = entry.with_extension(TEMP_EXTENSION);
        let complete: PathBuf = entry.with_extension(ENTRY_EXTENSION);
        fs::write(&temp, text)?;
        fs::rename(&temp, &complete)?;
        Ok(complete)
    }

    /// The window lock; `None` while another process holds it. The system releases it when that
    /// process ends, however it ends.
    pub fn window_lock(&self) -> Result<Option<File>> {
        if let Some(folder) = self.lock_path.parent() {
            fs::create_dir_all(folder)?;
        }
        let file: File = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Hands `item` to the open window, or returns the lock when this process must open it. The
    /// window may be closing, so the sender waits, as long as `pause` says, until the item is
    /// taken; one nobody took stays for the window to find.
    pub fn hand_over(&self, item: &Path, mut pause: impl FnMut() -> bool) -> Result<Option<File>> {
        let entry: PathBuf = self.leave(item)?;
        loop {
            if let Some(lock) = self.window_lock()? {
                // The window that took the item closed before it could ask about it.
                if !entry.exists() {
                    self.leave(item)?;
                }
                return Ok(Some(lock));
            }
            if !entry.exists() || !pause() {
                return Ok(None);
            }
        }
    }

    fn take_arrivals(&self, now: SystemTime) -> io::Result<Arrivals> {
        let mut arrivals: Arrivals = Arrivals::default();
        match self.check_folder() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(arrivals),
            checked => checked?,
        }
        for entry in fs::read_dir(&self.folder)? {
            if arrivals.paths.len() == MAX_ITEMS {
                break;
            }
            match entry.and_then(|entry| take_entry(&entry, now)) {
                Ok(path) => arrivals.paths.extend(path),
                Err(error) => arrivals.problem = Some(error),
            }
        }
        Ok(arrivals)
    }
}

/// Whether this names an entry, finished or not; `None` for any other file, which is not ours.
fn finished_entry(name: &OsStr) -> Option<bool> {
    let (digits, extension): (&str, &str) = name.to_str()?.split_once('.')?;
    let ours: bool = digits.len() == ENTRY_NAME_DIGITS
        && digits
            .bytes()
            .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f'));
    match extension {
        ENTRY_EXTENSION if ours => Some(true),
        TEMP_EXTENSION if ours => Some(false),
        _ => None,
    }
}

/// The text of an entry; `None` when it is too long or not UTF-8.
fn read_entry(path: &Path) -> io::Result<Option<String>> {
    let mut bytes: Vec<u8> = Vec::new();
    File::open(path)?
        .take(MAX_ENTRY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ENTRY_BYTES {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

/// Reads and deletes one entry; one that is stale or holds no usable path is deleted unused. An
/// entry that cannot be deleted is not used either, or it would be asked about again and again.
fn take_entry(entry: &DirEntry, now: SystemTime) -> io::Result<Option<String>> {
    let Some(finished) = finished_entry(&entry.file_name()) else {
        return Ok(None);
    };
    let metadata: Metadata = entry.metadata()?;
    let stale: bool = now
        .duration_since(metadata.modified()?)
        .is_ok_and(|age| age > MAX_ENTRY_AGE);
    if !metadata.is_file() || !(finished || stale) {
        return Ok(None);
    }
    let path: PathBuf = entry.path();
    let text: Option<String> = if stale { None } else { read_entry(&path)? };
    fs::remove_file(&path)?;
    Ok(text.filter(|text| is_importable(Path::new(text))))
}

#[derive(Default)]
struct Arrivals {
    paths: Vec<String>,
    /// The last entry that could not be read or deleted; it is tried again at the next poll.
    problem: Option<io::Error>,
}

/// The items of one selection, waiting for the user's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub id: String,
    pub items: Vec<Item>,
}

#[derive(Default)]
struct Queue {
    gathering: Vec<Item>,
    last_arrival: Option<Instant>,
    batches: VecDeque<Batch>,
}

impl Queue {
    fn add(&mut self, arrived: Vec<Item>) {
        let waiting: usize = self.batches.iter().map(|batch| batch.items.len()).sum();
        for item in arrived {
            if self.gathering.iter().any(|known| known.path == item.path) {
                continue;
            }
            if waiting + self.gathering.len() >= MAX_ITEMS {
                journal::error("items from Explorer ignored: too many are waiting");
                return;
            }
            self.gathering.push(item);
        }
    }
}

/// The batches waiting for an answer, shared by the spool's watcher and the server.
#[derive(Clone, Default)]
pub struct Handoffs(Arc<Mutex<Queue>>);

impl Handoffs {
    fn queue(&self) -> Result<MutexGuard<'_, Queue>> {
        self.0.lock().map_err(|_| anyhow!("handoff lock poisoned"))
    }

    /// Adds what just arrived. Once nothing has for `QUIET`, everything gathered becomes one
    /// batch, and the answer is true.
    pub fn gather(&self, arrived: Vec<Item>, now: Instant) -> Result<bool> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        if !arrived.is_empty() {
            queue.last_arrival = Some(now);
            queue.add(arrived);
        }
        let complete: bool = queue
            .last_arrival
            .is_some_and(|last| now.saturating_duration_since(last) >= QUIET);
        if !complete || queue.gathering.is_empty() {
            return Ok(false);
        }
        let id: String = to_hex(&random_bytes::<16>()?);
        queue.last_arrival = None;
        let items: Vec<Item> = std::mem::take(&mut queue.gathering);
        queue.batches.push_back(Batch { id, items });
        Ok(true)
    }

    /// The batch to ask about next.
    pub fn next(&self) -> Result<Option<Batch>> {
        Ok(self.queue()?.batches.front().cloned())
    }

    /// Takes the batch off the queue; `None` unless `id` names the one being asked about.
    pub fn take(&self, id: &str) -> Result<Option<Batch>> {
        let mut queue: MutexGuard<'_, Queue> = self.queue()?;
        Ok(queue.batches.pop_front_if(|batch| batch.id == id))
    }

    /// Asks about `batch` next, as after a confirmed import that could not start.
    pub fn put_back(&self, batch: Batch) -> Result<()> {
        self.queue()?.batches.push_front(batch);
        Ok(())
    }
}

/// Watches the spool while it holds the window lock and the Explorer menu is on.
pub struct Watcher {
    spool: Spool,
    handoffs: Handoffs,
    enabled: Arc<AtomicBool>,
    /// `None` until this process holds the lock: another window may be open.
    pub lock: Option<File>,
    /// The spool was emptied since the menu was turned off.
    swept: bool,
}

impl Watcher {
    pub fn new(spool: Spool, handoffs: Handoffs, enabled: Arc<AtomicBool>) -> Self {
        Self {
            spool,
            handoffs,
            enabled,
            lock: None,
            swept: false,
        }
    }

    /// True while this process holds the window lock, taking it when it is free.
    pub fn take_lock(&mut self) -> Result<bool> {
        if self.lock.is_none() {
            self.lock = self
                .spool
                .window_lock()
                .context("cannot take the window lock")?;
        }
        Ok(self.lock.is_some())
    }

    /// While the menu is off the spool is not read, except once to delete what was left there.
    fn arrivals(&mut self, now: SystemTime) -> Result<Arrivals> {
        let enabled: bool = self.enabled.load(Ordering::Relaxed);
        if !enabled && self.swept {
            return Ok(Arrivals::default());
        }
        let mut arrivals: Arrivals = self
            .spool
            .take_arrivals(now)
            .context("cannot read the items sent from Explorer")?;
        self.swept = !enabled;
        if !enabled {
            arrivals.paths.clear();
        }
        Ok(arrivals)
    }

    /// Runs for the life of the app on its own thread; `notify` is called for each new batch.
    pub fn run(mut self, notify: impl Fn()) {
        let mut reported: String = String::new();
        loop {
            let (ready, problem): (bool, Option<Error>) =
                match self.poll(SystemTime::now(), Instant::now()) {
                    Ok(polled) => polled,
                    Err(error) => (false, Some(error)),
                };
            if ready {
                notify();
            }
            // The same trouble at every poll is logged once.
            let described: Option<String> = problem
                .map(|error| format!("Explorer hand-off failed: {}", journal::reason(&error)));
            if let Some(message) = described
                && message != reported
            {
                journal::error(&message);
                reported = message;
            }
            thread::sleep(POLL);
        }
    }

    /// True when a batch became ready, and what went wrong with an entry, if anything did.
    fn poll(&mut self, now: SystemTime, at: Instant) -> Result<(bool, Option<anyhow::Error>)> {
        if !self.take_lock()? {
            return Ok((false, None));
        }
        let arrivals: Arrivals = self.arrivals(now)?;
        let items: Vec<Item> = arrivals.paths.into_iter().map(Item::resolve).collect();
        let ready: bool = self.handoffs.gather(items, at)?;
        let problem: Option<Error> = arrivals
            .problem
            .map(|error| anyhow!("cannot take an item sent from Explorer: {error}"));
        Ok((ready, problem))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::process::Output;

    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    const ENTRY: &str = "0123456789abcdef0123456789abcdef";

    fn spool(scratch: &ScratchDir) -> Spool {
        Spool {
            folder: scratch.0.join("handoff"),
            lock_path: scratch.0.join("window.lock"),
        }
    }

    fn watcher(scratch: &ScratchDir, enabled: bool) -> Watcher {
        let switch: Arc<AtomicBool> = Arc::new(AtomicBool::new(enabled));
        Watcher::new(spool(scratch), Handoffs::default(), switch)
    }

    fn arguments(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    /// Items that were found where they were said to be.
    fn items(list: &[&str]) -> Vec<Item> {
        list.iter()
            .map(|path| Item {
                path: (*path).to_owned(),
                target: Ok(Target {
                    path: (*path).to_owned(),
                    folder: false,
                }),
            })
            .collect()
    }

    fn paths(batch: Option<Batch>) -> Vec<String> {
        batch
            .into_iter()
            .flat_map(|batch| batch.items)
            .map(|item| item.path)
            .collect()
    }

    fn entry_count(spool: &Spool) -> io::Result<usize> {
        Ok(fs::read_dir(&spool.folder)?.count())
    }

    fn write_entry(spool: &Spool, name: &str, content: &[u8]) -> io::Result<PathBuf> {
        fs::create_dir_all(&spool.folder)?;
        let path: PathBuf = spool.folder.join(name);
        fs::write(&path, content)?;
        Ok(path)
    }

    /// Later than any entry may be old.
    fn stale_time() -> SystemTime {
        SystemTime::now() + MAX_ENTRY_AGE + Duration::from_secs(1)
    }

    /// Makes a folder link that needs no administrator rights.
    #[cfg(windows)]
    pub fn junction(link: &Path, target: &Path) -> TestResult {
        let made: Output = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()?;
        if made.status.success() {
            Ok(())
        } else {
            Err("mklink could not make a junction".into())
        }
    }

    #[test]
    fn added_item_reads_only_the_add_argument() {
        let item: &str = r"C:\My Files\O'Brien & Co (50%).txt";
        assert_eq!(
            [
                added_item(arguments(&["fortress.exe", "--add", item])),
                added_item(arguments(&["fortress.exe"])),
                added_item(arguments(&["fortress.exe", "--add"])),
                added_item(arguments(&["fortress.exe", item])),
            ],
            [Some(PathBuf::from(item)), None, None, None]
        );
    }

    #[cfg(windows)]
    #[test]
    fn is_importable_accepts_only_named_items_on_a_drive_or_share() {
        let accepted: [&str; 3] = [r"C:\a.txt", r"C:\My Files\b", r"\\server\share\c.txt"];
        let refused: [&str; 11] = [
            "",
            "a.txt",
            r"..\a.txt",
            r"C:a.txt",
            r"\a.txt",
            r"C:\",
            r"\\server\share",
            r"\\server\share\",
            r"C:\Users\..\Windows",
            r"\\.\PhysicalDrive0",
            r"\\?\C:\a.txt",
        ];
        assert_eq!(
            accepted.map(|path| is_importable(Path::new(path))),
            [true; 3]
        );
        assert_eq!(
            refused.map(|path| is_importable(Path::new(path))),
            [false; 11]
        );
    }

    #[test]
    fn finished_entry_knows_only_the_names_senders_make() {
        let names: [String; 9] = [
            format!("{ENTRY}.path"),
            format!("{ENTRY}.tmp"),
            format!("{ENTRY}.txt"),
            format!("{ENTRY}.path.txt"),
            format!("{ENTRY}0.path"),
            "0123456789ABCDEF0123456789ABCDEF.path".to_owned(),
            "0123456789abcdef0123456789abcdeg.path".to_owned(),
            "report.path".to_owned(),
            ENTRY.to_owned(),
        ];
        let expected: [Option<bool>; 9] = [
            Some(true),
            Some(false),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        ];
        assert_eq!(
            names.map(|name| finished_entry(OsStr::new(&name))),
            expected
        );
    }

    #[test]
    fn leave_then_poll_offers_every_item_once_and_empties_the_spool() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let mut watcher: Watcher = watcher(&scratch, true);
        let sent: [PathBuf; 2] = ["it's two.txt", "one.txt"].map(|name| scratch.0.join(name));
        for item in &sent {
            watcher.spool.leave(item)?;
        }
        let start: Instant = Instant::now();
        let (early, _): (bool, Option<Error>) = watcher.poll(SystemTime::now(), start)?;
        let left: usize = entry_count(&watcher.spool)?;
        let (ready, _): (bool, Option<Error>) = watcher.poll(SystemTime::now(), start + QUIET)?;
        let mut offered: Vec<String> = paths(watcher.handoffs.next()?);
        offered.sort();
        assert_eq!((early, left, ready), (false, 0, true));
        assert_eq!(offered, sent.map(|path| path.display().to_string()));
        Ok(())
    }

    #[test]
    fn leave_refuses_a_relative_path_and_writes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        assert!(spool.leave(Path::new("notes.txt")).is_err());
        assert!(!spool.folder.exists());
        Ok(())
    }

    #[test]
    fn take_arrivals_deletes_unusable_entries_unused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let long: PathBuf = scratch.0.join("a".repeat(MAX_ENTRY_BYTES));
        write_entry(&spool, &format!("{}.path", "a".repeat(32)), b"notes.txt")?;
        write_entry(&spool, &format!("{}.path", "b".repeat(32)), &[0xFF, 0xFE])?;
        write_entry(
            &spool,
            &format!("{}.path", "c".repeat(32)),
            long.display().to_string().as_bytes(),
        )?;
        let arrivals: Arrivals = spool.take_arrivals(SystemTime::now())?;
        assert_eq!(arrivals.paths, Vec::<String>::new());
        assert_eq!(entry_count(&spool)?, 0);
        Ok(())
    }

    #[test]
    fn take_arrivals_drops_entries_older_than_an_hour_and_keeps_an_unfinished_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let item: String = scratch.0.join("a.txt").display().to_string();
        let unfinished: PathBuf = write_entry(&spool, &format!("{ENTRY}.tmp"), item.as_bytes())?;
        let fresh: Arrivals = spool.take_arrivals(SystemTime::now())?;
        let kept: bool = unfinished.exists();
        write_entry(&spool, &format!("{ENTRY}.path"), item.as_bytes())?;
        let stale: Arrivals = spool.take_arrivals(stale_time())?;
        assert!(kept);
        assert_eq!((fresh.paths, stale.paths), (Vec::new(), Vec::new()));
        assert_eq!(entry_count(&spool)?, 0);
        Ok(())
    }

    #[test]
    fn take_arrivals_never_touches_a_file_it_did_not_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let foreign: PathBuf = write_entry(&spool, "thesis.docx", b"years of work")?;
        let similar: PathBuf = write_entry(&spool, "thesis.path", b"C:\\a.txt")?;
        let arrivals: Arrivals = spool.take_arrivals(stale_time())?;
        assert_eq!(arrivals.paths, Vec::<String>::new());
        assert!(foreign.exists() && similar.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn spool_that_is_a_link_is_refused_and_its_target_left_alone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let documents: PathBuf = scratch.0.join("Documents");
        fs::create_dir_all(&documents)?;
        let file: PathBuf = documents.join(format!("{ENTRY}.path"));
        fs::write(&file, b"C:\\a.txt")?;
        junction(&spool.folder, &documents)?;
        let taken: io::Result<Arrivals> = spool.take_arrivals(stale_time());
        let left: Result<PathBuf> = spool.leave(&scratch.0.join("a.txt"));
        assert!(taken.is_err() && left.is_err());
        assert_eq!(fs::read_dir(&documents)?.count(), 1);
        assert!(file.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn spool_inside_a_linked_folder_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let elsewhere: PathBuf = scratch.0.join("elsewhere");
        let real: Spool = Spool {
            folder: elsewhere.join("handoff"),
            ..spool(&scratch)
        };
        let file: PathBuf = write_entry(&real, &format!("{ENTRY}.path"), b"C:\\a.txt")?;
        let app: PathBuf = scratch.0.join("Fortress");
        junction(&app, &elsewhere)?;
        let linked: Spool = Spool {
            folder: app.join("handoff"),
            ..real
        };
        assert!(linked.take_arrivals(stale_time()).is_err());
        assert!(file.exists());
        Ok(())
    }

    #[test]
    fn window_lock_goes_to_one_holder_until_released() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = Spool {
            lock_path: scratch.0.join("local").join("window.lock"),
            ..spool(&scratch)
        };
        let first: Option<File> = spool.window_lock()?;
        let second: Option<File> = spool.window_lock()?;
        assert!(first.is_some() && second.is_none());
        drop(first);
        assert!(spool.window_lock()?.is_some());
        Ok(())
    }

    #[test]
    fn hand_over_without_a_window_gives_the_lock_and_keeps_the_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let lock: Option<File> = spool.hand_over(&scratch.0.join("a.txt"), || false)?;
        assert!(lock.is_some());
        assert_eq!(entry_count(&spool)?, 1);
        Ok(())
    }

    #[test]
    fn hand_over_ends_once_the_window_took_the_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let _window: Option<File> = spool.window_lock()?;
        let mut pauses: i32 = 0;
        let lock: Option<File> = spool.hand_over(&scratch.0.join("a.txt"), || {
            pauses += 1;
            spool.take_arrivals(SystemTime::now()).is_ok()
        })?;
        assert!(lock.is_none());
        assert_eq!((pauses, entry_count(&spool)?), (1, 0));
        Ok(())
    }

    #[test]
    fn hand_over_to_a_window_that_closes_opens_a_new_one_with_the_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        for closing_window_took_it in [false, true] {
            let mut window: Option<File> = spool.window_lock()?;
            let lock: Option<File> = spool.hand_over(&scratch.0.join("a.txt"), || {
                window.take();
                !closing_window_took_it || spool.take_arrivals(SystemTime::now()).is_ok()
            })?;
            assert!(lock.is_some());
            assert_eq!(spool.take_arrivals(SystemTime::now())?.paths.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn hand_over_gives_up_when_the_window_never_answers() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let spool: Spool = spool(&scratch);
        let _window: Option<File> = spool.window_lock()?;
        let mut pauses: i32 = 0;
        let lock: Option<File> = spool.hand_over(&scratch.0.join("a.txt"), || {
            pauses += 1;
            pauses < 3
        })?;
        assert!(lock.is_none());
        assert_eq!((pauses, entry_count(&spool)?), (3, 1));
        Ok(())
    }

    #[test]
    fn poll_without_the_window_lock_leaves_the_spool_to_its_holder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let mut watcher: Watcher = watcher(&scratch, true);
        let holder: Option<File> = watcher.spool.window_lock()?;
        watcher.spool.leave(&scratch.0.join("a.txt"))?;
        watcher.poll(SystemTime::now(), Instant::now())?;
        let left_while_held: usize = entry_count(&watcher.spool)?;
        drop(holder);
        watcher.poll(SystemTime::now(), Instant::now())?;
        assert_eq!((left_while_held, entry_count(&watcher.spool)?), (1, 0));
        Ok(())
    }

    #[test]
    fn poll_follows_the_menu_as_it_is_turned_on_and_off() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let mut watcher: Watcher = watcher(&scratch, false);
        let (item, start): (PathBuf, Instant) = (scratch.0.join("a.txt"), Instant::now());
        watcher.spool.leave(&item)?;
        watcher.poll(SystemTime::now(), start)?;
        let left_from_before: usize = entry_count(&watcher.spool)?;
        watcher.spool.leave(&item)?;
        let (ready_off, _): (bool, Option<Error>) =
            watcher.poll(SystemTime::now(), start + QUIET)?;
        let left_while_off: usize = entry_count(&watcher.spool)?;
        watcher.enabled.store(true, Ordering::Relaxed);
        watcher.poll(SystemTime::now(), start + QUIET)?;
        let (ready_on, _): (bool, Option<Error>) =
            watcher.poll(SystemTime::now(), start + QUIET * 2)?;
        assert_eq!((left_from_before, left_while_off), (0, 1));
        assert_eq!((ready_off, ready_on), (false, true));
        Ok(())
    }

    #[test]
    fn item_resolve_tells_a_folder_from_a_file_and_a_missing_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let file: PathBuf = scratch.0.join("a.txt");
        fs::write(&file, b"a")?;
        let kinds: [Option<bool>; 3] = [&scratch.0, &file, &scratch.0.join("gone")]
            .map(|path| Item::resolve(path.display().to_string()))
            .map(|item| item.target.ok().map(|target| target.folder));
        assert_eq!(kinds, [Some(true), Some(false), None]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn item_resolve_refuses_a_link_and_follows_one_in_the_path() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let real: PathBuf = scratch.0.join("real");
        fs::create_dir_all(&real)?;
        fs::write(real.join("a.txt"), b"a")?;
        let link: PathBuf = scratch.0.join("link");
        junction(&link, &real)?;
        let through: Item = Item::resolve(link.join("a.txt").display().to_string());
        let direct: Item = Item::resolve(real.join("a.txt").display().to_string());
        assert_eq!(
            Item::resolve(link.display().to_string()).target,
            Err(LINK.to_owned())
        );
        assert!(direct.target.is_ok());
        assert_eq!(through.target, direct.target);
        Ok(())
    }

    #[test]
    fn gather_waits_for_a_quiet_second_after_the_last_item() -> TestResult {
        let handoffs: Handoffs = Handoffs::default();
        let start: Instant = Instant::now();
        let later: Instant = start + QUIET / 2;
        let ready: [bool; 5] = [
            handoffs.gather(items(&["a", "b"]), start)?,
            handoffs.gather(items(&["b", "c"]), later)?,
            handoffs.gather(Vec::new(), start + QUIET)?,
            handoffs.gather(Vec::new(), later + QUIET)?,
            handoffs.gather(Vec::new(), later + QUIET * 3)?,
        ];
        assert_eq!(ready, [false, false, false, true, false]);
        assert_eq!(paths(handoffs.next()?), ["a", "b", "c"]);
        Ok(())
    }

    #[test]
    fn gather_keeps_at_most_the_allowed_number_of_items_over_all_batches() -> TestResult {
        let handoffs: Handoffs = Handoffs::default();
        let start: Instant = Instant::now();
        let numbered = |from: usize| -> Vec<Item> {
            (from..=from + MAX_ITEMS)
                .flat_map(|number| items(&[&number.to_string()]))
                .collect()
        };
        handoffs.gather(numbered(0), start)?;
        handoffs.gather(Vec::new(), start + QUIET)?;
        handoffs.gather(numbered(MAX_ITEMS * 2), start + QUIET)?;
        let second: bool = handoffs.gather(Vec::new(), start + QUIET * 2)?;
        assert!(!second);
        assert_eq!(paths(handoffs.next()?).len(), MAX_ITEMS);
        Ok(())
    }

    #[test]
    fn take_gives_the_batch_once_and_put_back_asks_again() -> TestResult {
        let handoffs: Handoffs = Handoffs::default();
        let start: Instant = Instant::now();
        handoffs.gather(items(&["a"]), start)?;
        handoffs.gather(Vec::new(), start + QUIET)?;
        let batch: Batch = handoffs.next()?.ok_or("no batch")?;
        assert_eq!(handoffs.take("another id")?, None);
        assert_eq!(handoffs.take(&batch.id)?, Some(batch.clone()));
        assert_eq!(handoffs.next()?, None);
        handoffs.put_back(batch.clone())?;
        assert_eq!(handoffs.next()?, Some(batch));
        Ok(())
    }
}
