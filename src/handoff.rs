//! Items sent from "Add to Fortress" in Explorer. Explorer starts one process per selected item;
//! each leaves its path in a spool folder, and the one process that holds the window lock gathers
//! them into batches the page asks about. Any program of the same user can write to the spool, so
//! a path found there is only ever a question for the user. Log lines never hold those paths.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirEntry, File, TryLockError};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow};

use crate::crypto::{random_bytes, to_hex};
use crate::journal;

pub const ADD_ARGUMENT: &str = "--add";
const ENTRY_EXTENSION: &str = "path";
const TEMP_EXTENSION: &str = "tmp";
/// The longest Windows path is 32,767 UTF-16 units, each at most three bytes in UTF-8.
const MAX_ENTRY_BYTES: usize = 3 * 32_767;
/// The most items that may wait at once, over all batches.
const MAX_ITEMS: usize = 1000;
const MAX_ENTRY_AGE: Duration = Duration::from_hours(1);
/// A selection is complete once no new item arrived for this long.
const QUIET: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(250);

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

/// Leaves `item` in the spool, renamed into place so a reader never sees half a path.
pub fn leave(spool: &Path, item: &Path) -> Result<()> {
    let text = item
        .to_str()
        .filter(|_| is_importable(item))
        .ok_or_else(|| anyhow!("This item can't be added to Fortress."))?;
    fs::create_dir_all(spool)?;
    let entry = spool.join(to_hex(&random_bytes::<16>()?));
    let temp = entry.with_extension(TEMP_EXTENSION);
    fs::write(&temp, text)?;
    fs::rename(&temp, entry.with_extension(ENTRY_EXTENSION))?;
    Ok(())
}

/// The lock of the process that shows the window; `None` while another one holds it. The system
/// releases it when that process ends, however it ends.
pub fn window_lock(path: &Path) -> Result<Option<File>> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// The text of an entry; `None` when it is too long or not UTF-8.
fn read_entry(path: &Path) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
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
    let path = entry.path();
    let metadata = entry.metadata()?;
    let complete = path.extension() == Some(OsStr::new(ENTRY_EXTENSION));
    let stale = now
        .duration_since(metadata.modified()?)
        .is_ok_and(|age| age > MAX_ENTRY_AGE);
    if !metadata.is_file() || !(complete || stale) {
        return Ok(None);
    }
    let text = if stale { None } else { read_entry(&path)? };
    fs::remove_file(&path)?;
    Ok(text.filter(|text| is_importable(Path::new(text))))
}

#[derive(Default)]
struct Arrivals {
    items: Vec<String>,
    /// The last entry that could not be read or deleted; it is tried again at the next poll.
    problem: Option<io::Error>,
}

fn take_arrivals(spool: &Path, now: SystemTime) -> io::Result<Arrivals> {
    let mut arrivals = Arrivals::default();
    let entries = match fs::read_dir(spool) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(arrivals),
        entries => entries?,
    };
    for entry in entries {
        if arrivals.items.len() == MAX_ITEMS {
            break;
        }
        match entry.and_then(|entry| take_entry(&entry, now)) {
            Ok(item) => arrivals.items.extend(item),
            Err(error) => arrivals.problem = Some(error),
        }
    }
    Ok(arrivals)
}

/// The items of one selection, waiting for the user's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub id: String,
    pub items: Vec<String>,
}

#[derive(Default)]
struct Queue {
    gathering: Vec<String>,
    last_arrival: Option<Instant>,
    batches: VecDeque<Batch>,
}

impl Queue {
    fn add(&mut self, arrived: Vec<String>) {
        let waiting: usize = self.batches.iter().map(|batch| batch.items.len()).sum();
        for item in arrived {
            if self.gathering.contains(&item) {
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
    pub fn gather(&self, arrived: Vec<String>, now: Instant) -> Result<bool> {
        let mut queue = self.queue()?;
        if !arrived.is_empty() {
            queue.last_arrival = Some(now);
            queue.add(arrived);
        }
        let complete = queue
            .last_arrival
            .is_some_and(|last| now.saturating_duration_since(last) >= QUIET);
        if !complete || queue.gathering.is_empty() {
            return Ok(false);
        }
        let id = to_hex(&random_bytes::<16>()?);
        queue.last_arrival = None;
        let items = std::mem::take(&mut queue.gathering);
        queue.batches.push_back(Batch { id, items });
        Ok(true)
    }

    /// The batch to ask about next.
    pub fn next(&self) -> Result<Option<Batch>> {
        Ok(self.queue()?.batches.front().cloned())
    }

    /// Takes the batch off the queue; `None` unless `id` names the one being asked about.
    pub fn take(&self, id: &str) -> Result<Option<Batch>> {
        let mut queue = self.queue()?;
        Ok(queue.batches.pop_front_if(|batch| batch.id == id))
    }

    /// Asks about `batch` next, as after a confirmed import that could not start.
    pub fn put_back(&self, batch: Batch) -> Result<()> {
        self.queue()?.batches.push_front(batch);
        Ok(())
    }
}

/// Watches the spool while it holds the window lock.
pub struct Watcher {
    pub folder: PathBuf,
    pub lock_path: PathBuf,
    /// `None` until this process holds the lock: another window may be open.
    pub lock: Option<File>,
    pub handoffs: Handoffs,
}

impl Watcher {
    /// Runs for the life of the app on its own thread; `notify` is called for each new batch.
    pub fn run(mut self, notify: impl Fn()) {
        let mut reported = String::new();
        loop {
            let (ready, problem) = match self.poll(SystemTime::now(), Instant::now()) {
                Ok(polled) => polled,
                Err(error) => (false, Some(error)),
            };
            if ready {
                notify();
            }
            // The same trouble at every poll is logged once.
            if let Some(message) = problem.map(|error| format!("{error:#}"))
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
        if self.lock.is_none() {
            self.lock = window_lock(&self.lock_path).context("cannot take the window lock")?;
        }
        if self.lock.is_none() {
            return Ok((false, None));
        }
        let arrivals =
            take_arrivals(&self.folder, now).context("cannot read the items sent from Explorer")?;
        let ready = self.handoffs.gather(arrivals.items, at)?;
        let problem = arrivals
            .problem
            .map(|error| anyhow!("cannot take an item sent from Explorer: {error}"));
        Ok((ready, problem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::{ScratchDir, TestResult};

    fn watcher(scratch: &ScratchDir) -> Watcher {
        Watcher {
            folder: scratch.0.join("handoff"),
            lock_path: scratch.0.join("window.lock"),
            lock: None,
            handoffs: Handoffs::default(),
        }
    }

    fn arguments(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn items(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_owned()).collect()
    }

    fn spool_entry(scratch: &ScratchDir, name: &str, content: &[u8]) -> io::Result<PathBuf> {
        let spool = scratch.0.join("handoff");
        fs::create_dir_all(&spool)?;
        let path = spool.join(name);
        fs::write(&path, content)?;
        Ok(path)
    }

    #[test]
    fn added_item_reads_only_the_add_argument() {
        let item = r"C:\My Files\O'Brien & Co (50%).txt";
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
        let accepted = [r"C:\a.txt", r"C:\My Files\b", r"\\server\share\c.txt"];
        let refused = [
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
    fn leave_then_poll_offers_every_item_once_and_empties_the_spool() -> TestResult {
        let scratch = ScratchDir::new()?;
        let mut watcher = watcher(&scratch);
        let sent = ["one.txt", "it's two.txt"].map(|name| scratch.0.join(name));
        for item in &sent {
            leave(&watcher.folder, item)?;
        }
        let start = Instant::now();
        let (early, _) = watcher.poll(SystemTime::now(), start)?;
        let left = fs::read_dir(&watcher.folder)?.count();
        let (ready, _) = watcher.poll(SystemTime::now(), start + QUIET)?;
        let mut offered = watcher.handoffs.next()?.ok_or("no batch")?.items;
        offered.sort();
        let mut expected = sent.map(|path| path.display().to_string());
        expected.sort();
        assert_eq!((early, left, ready), (false, 0, true));
        assert_eq!(offered, expected);
        Ok(())
    }

    #[test]
    fn leave_refuses_a_relative_path_and_writes_nothing() -> TestResult {
        let scratch = ScratchDir::new()?;
        let spool = scratch.0.join("handoff");
        assert!(leave(&spool, Path::new("notes.txt")).is_err());
        assert!(!spool.exists());
        Ok(())
    }

    #[test]
    fn take_arrivals_deletes_unusable_entries_unused() -> TestResult {
        let scratch = ScratchDir::new()?;
        spool_entry(&scratch, "relative.path", b"notes.txt")?;
        spool_entry(&scratch, "binary.path", &[0xFF, 0xFE])?;
        let long = scratch.0.join("a".repeat(MAX_ENTRY_BYTES));
        spool_entry(&scratch, "long.path", long.display().to_string().as_bytes())?;
        let spool = scratch.0.join("handoff");
        let arrivals = take_arrivals(&spool, SystemTime::now())?;
        assert_eq!(arrivals.items, Vec::<String>::new());
        assert_eq!(fs::read_dir(&spool)?.count(), 0);
        Ok(())
    }

    #[test]
    fn take_arrivals_drops_entries_older_than_an_hour_and_keeps_an_unfinished_one() -> TestResult {
        let scratch = ScratchDir::new()?;
        let item = scratch.0.join("a.txt").display().to_string();
        let unfinished = spool_entry(&scratch, "unfinished.tmp", item.as_bytes())?;
        let spool = scratch.0.join("handoff");
        let fresh = take_arrivals(&spool, SystemTime::now())?;
        let kept = unfinished.exists();
        spool_entry(&scratch, "old.path", item.as_bytes())?;
        let later = SystemTime::now() + MAX_ENTRY_AGE + Duration::from_secs(1);
        let stale = take_arrivals(&spool, later)?;
        assert!(kept);
        assert_eq!((fresh.items, stale.items), (Vec::new(), Vec::new()));
        assert_eq!(fs::read_dir(&spool)?.count(), 0);
        Ok(())
    }

    #[test]
    fn window_lock_goes_to_one_holder_until_released() -> TestResult {
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("local").join("window.lock");
        let first = window_lock(&path)?;
        let second = window_lock(&path)?;
        assert!(first.is_some() && second.is_none());
        drop(first);
        assert!(window_lock(&path)?.is_some());
        Ok(())
    }

    #[test]
    fn poll_without_the_window_lock_leaves_the_spool_to_its_holder() -> TestResult {
        let scratch = ScratchDir::new()?;
        let mut watcher = watcher(&scratch);
        let holder = window_lock(&watcher.lock_path)?;
        leave(&watcher.folder, &scratch.0.join("a.txt"))?;
        watcher.poll(SystemTime::now(), Instant::now())?;
        let left_while_held = fs::read_dir(&watcher.folder)?.count();
        drop(holder);
        watcher.poll(SystemTime::now(), Instant::now())?;
        assert_eq!(left_while_held, 1);
        assert_eq!(fs::read_dir(&watcher.folder)?.count(), 0);
        Ok(())
    }

    #[test]
    fn gather_waits_for_a_quiet_second_after_the_last_item() -> TestResult {
        let handoffs = Handoffs::default();
        let start = Instant::now();
        let later = start + QUIET / 2;
        let ready = [
            handoffs.gather(items(&["a", "b"]), start)?,
            handoffs.gather(items(&["b", "c"]), later)?,
            handoffs.gather(Vec::new(), start + QUIET)?,
            handoffs.gather(Vec::new(), later + QUIET)?,
            handoffs.gather(Vec::new(), later + QUIET * 3)?,
        ];
        assert_eq!(ready, [false, false, false, true, false]);
        assert_eq!(
            handoffs.next()?.map(|batch| batch.items),
            Some(items(&["a", "b", "c"]))
        );
        Ok(())
    }

    #[test]
    fn gather_keeps_at_most_the_allowed_number_of_items_over_all_batches() -> TestResult {
        let handoffs = Handoffs::default();
        let start = Instant::now();
        let numbered = |from: usize| (from..=from + MAX_ITEMS).map(|n| n.to_string()).collect();
        handoffs.gather(numbered(0), start)?;
        handoffs.gather(Vec::new(), start + QUIET)?;
        handoffs.gather(numbered(MAX_ITEMS * 2), start + QUIET)?;
        let second = handoffs.gather(Vec::new(), start + QUIET * 2)?;
        assert!(!second);
        assert_eq!(
            handoffs.next()?.map(|batch| batch.items.len()),
            Some(MAX_ITEMS)
        );
        Ok(())
    }

    #[test]
    fn take_gives_the_batch_once_and_put_back_asks_again() -> TestResult {
        let handoffs = Handoffs::default();
        let start = Instant::now();
        handoffs.gather(items(&["a"]), start)?;
        handoffs.gather(Vec::new(), start + QUIET)?;
        let batch = handoffs.next()?.ok_or("no batch")?;
        assert_eq!(handoffs.take("another id")?, None);
        assert_eq!(handoffs.take(&batch.id)?, Some(batch.clone()));
        assert_eq!(handoffs.next()?, None);
        handoffs.put_back(batch.clone())?;
        assert_eq!(handoffs.next()?, Some(batch));
        Ok(())
    }
}
