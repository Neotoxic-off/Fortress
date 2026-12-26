//! What two devices of a vault of format 2 give each other, without the network that carries it:
//! where each log ends, the frames that follow, and the encrypted files the logs list. Whatever
//! comes from the other device is checked before the vault uses it.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::anyhow;
use zeroize::Zeroizing;

use super::check::file_nodes;
use super::log_backup::log_files;
use super::log_session::{LogSession, device_of, log_key, merged, read_logs, roster_of};
use super::rollback::Tracked;
use super::shared::{LogLimit, announced, entry_count, log_limit};
use super::{BLOBS_DIR, FileInfo, Session, Vault, VaultError, remove_leftover, write_atomic};
use crate::blob_meta;
use crate::crypto::{BlobReader, ContentCheck, MasterKey, encrypted_size};
use crate::index::{Index, Node, NodeId};
use crate::journal;
use crate::oplog::{
    DeviceId, Frame, Head, Log, LogError, MAX_LOG_BYTES, Roster, Standing, VaultId, append_frame,
    empty_log_bytes, read_log, read_log_bytes,
};
use crate::repair;

/// A file being received. Not `.part`: the unlock repair takes a listed `.part` for a whole file.
const INCOMING_EXTENSION: &str = "incoming";
/// Most bytes of a log given at once, unless one batch alone is longer.
const LOG_PART_BYTES: usize = 8 * 1024 * 1024;

/// Most encrypted bytes of a file given at once.
const BLOB_PART_BYTES: u64 = 8 * 1024 * 1024;

const NO_SYNC: &str = "Upgrade the vault before syncing it.";
const REKEY_UNDER_WAY: &str = "Finish Re-key Vault before syncing.";
const NOT_WHOLE: &str =
    "A log of this vault is damaged or cannot be read now, so it was not synced.";
const NOT_TAKING_PART: &str = "That device does not take part in the vault.";
const FORKED: &str = "The two copies of a device's log do not follow each other.";
const BAD_LOG_PART: &str = "The other device sent changes that do not check out: none was kept.";
const REMOVED_HERE: &str =
    "This device was removed from the vault. It keeps what it holds, and no longer syncs.";
const TOO_LONG: &str = "The log of a device is too long to go on syncing.";
const NOT_EXPECTED: &str = "The other device sent more than the file holds.";
const BAD_BLOB: &str = "The file received does not check out: it will be fetched again.";
const NOT_HERE: &str = "This device does not hold that file yet.";
const STILL_TO_RECEIVE: &str = "Some files have not arrived from your other devices yet, and a re-key would lose them. Sync first, or delete those files for good.";

/// A log with its bytes.
type HeldLog = (Vec<u8>, Log);

/// Where the log of a device ends here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEnd {
    pub device: DeviceId,
    pub head: Head,
}

/// A file the vault lists and does not hold yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingBlob {
    pub id: NodeId,
    /// Encrypted bytes received so far.
    pub received: u64,
    /// Encrypted bytes of the whole file.
    pub total: u64,
}

fn rejected<T>(reason: &str) -> Result<T, VaultError> {
    Err(VaultError::Rejected(reason.to_owned()))
}

/// The log of `device` in `session`, with its bytes; refused when it is damaged or cannot be read.
/// This device's own counts up to its last recorded batch: what a failed append left past it is
/// cut by the next one, so it must not travel.
pub(super) fn whole_log(
    session: &LogSession,
    key: &MasterKey,
    device: &DeviceId,
) -> Result<(Vec<u8>, Log), VaultError> {
    let path: PathBuf = session.file_of(device);
    let read: Result<(Vec<u8>, Log), LogError> = read_log_bytes(&path).and_then(|mut bytes| {
        let (own, end): (&Path, u64) = session.own_log();
        if own == path {
            bytes.truncate(usize::try_from(end).unwrap_or(usize::MAX));
        }
        let log: Log = read_log(&session.origin().vault, device, key, &bytes)?;
        Ok((bytes, log))
    });
    match read {
        // What someone else damaged or forged in a shared folder must not stop the others: the
        // sound start of the log counts, and the rest is fetched again.
        Ok((bytes, log)) if log.damaged.is_none() || session.origin().is_shared => Ok((bytes, log)),
        Ok(_) => rejected(NOT_WHOLE),
        Err(error) => {
            journal::error(&format!("{} stops the sync: {error}", path.display()));
            rejected(NOT_WHOLE)
        }
    }
}

/// Every log of `session`, as `whole_log` gives it: merging without one would hide what it holds.
pub(super) fn whole_logs(
    session: &LogSession,
    key: &MasterKey,
) -> Result<BTreeMap<DeviceId, (Vec<u8>, Log)>, VaultError> {
    log_files(session.folder())?
        .iter()
        .filter_map(|path| device_of(path))
        .map(|device| whole_log(session, key, &device).map(|log| (device, log)))
        .filter(|read| read.is_ok() || !session.origin().is_shared)
        .collect()
}

/// Asks `question` of the devices of the vault. The logs are read for it only when the answer may
/// have changed, so a stranger that keeps asking costs nothing.
pub(super) fn ask_roster<T>(
    session: &mut LogSession,
    key: &MasterKey,
    question: impl FnOnce(&Roster) -> T,
) -> Result<T, VaultError> {
    if let Some(roster) = session.known_roster() {
        return Ok(question(roster));
    }
    let roster: Roster = roster_of(session.origin(), &parsed(whole_logs(session, key)?));
    Ok(question(session.keep_roster(roster)))
}

/// What `device` is to the vault.
fn standing_in(
    session: &mut LogSession,
    key: &MasterKey,
    device: &DeviceId,
) -> Result<Standing, VaultError> {
    ask_roster(session, key, |roster| roster.standing(device))
}

/// True when a log of `held` bytes stays within `most` with `more` bytes added.
const fn fits_in_a_log(held: usize, more: usize, most: u64) -> bool {
    held.saturating_add(more) as u64 <= most
}

/// The logs alone, for `merged` and `roster_of`.
pub(super) fn parsed(logs: BTreeMap<DeviceId, (Vec<u8>, Log)>) -> BTreeMap<DeviceId, Log> {
    logs.into_iter()
        .map(|(device, (_, log))| (device, log))
        .collect()
}

/// The bytes of `log` that follow `after`: whole batches, at least one when there is any.
fn frames_after<'a>(bytes: &'a [u8], log: &Log, after: &Head) -> Result<&'a [u8], VaultError> {
    let mut start: usize = usize::try_from(log.end).unwrap_or(usize::MAX)
        - log.frames.iter().map(|frame| frame.length).sum::<usize>();
    let known: usize = log
        .frames
        .iter()
        .take_while(|frame| frame.position.seq <= after.seq)
        .count();
    let (before, rest): (&[Frame], &[Frame]) = log.frames.split_at(known);
    if before.last().map_or(Head::EMPTY, Head::at) != *after {
        return rejected(FORKED);
    }
    start += before.iter().map(|frame| frame.length).sum::<usize>();
    let mut length: usize = 0;
    let mut whole: usize = 0;
    for frame in rest {
        length += frame.length;
        if whole > 0 && length > LOG_PART_BYTES {
            break;
        }
        if !frame.continues {
            whole = length;
        }
    }
    bytes
        .get(start..start + whole)
        .map_or_else(|| rejected(NOT_WHOLE), Ok)
}

/// The log of `device`, `held` here so far, once `part` is added to it.
fn grown_log(
    session: &LogSession,
    key: &MasterKey,
    device: &DeviceId,
    held: Option<(Vec<u8>, Log)>,
    part: &[u8],
) -> Result<Log, VaultError> {
    // A longer one would not open at the next unlock.
    let bytes: Vec<u8> = joined_bytes(held, part, MAX_LOG_BYTES)?;
    match read_log(&session.origin().vault, device, key, &bytes) {
        Ok(log) if log.damaged.is_none() && !log.torn => Ok(log),
        _ => rejected(BAD_LOG_PART),
    }
}

/// The bytes of a log `held` here so far, up to its damage if any, then `part`.
fn joined_bytes(
    held: Option<(Vec<u8>, Log)>,
    part: &[u8],
    most: u64,
) -> Result<Vec<u8>, VaultError> {
    let mut bytes: Vec<u8> = match held {
        Some((mut bytes, log)) => {
            bytes.truncate(usize::try_from(log.end).map_err(anyhow::Error::from)?);
            bytes
        }
        None => empty_log_bytes(),
    };
    if !fits_in_a_log(bytes.len(), part.len(), most) {
        return rejected(TOO_LONG);
    }
    bytes.extend_from_slice(part);
    Ok(bytes)
}

impl Vault {
    /// Like `grown_log` for a shared folder: the part of the log that opens. A key that a change in
    /// it names, and that another device offered, is kept in `key` and in the header. `others`
    /// are the logs of the others.
    fn grown_shared_log(
        &self,
        session: &mut LogSession,
        key: &mut MasterKey,
        device: &DeviceId,
        (held, others): (Option<HeldLog>, &mut BTreeMap<DeviceId, Log>),
        part: &[u8],
    ) -> Result<Log, VaultError> {
        let start: u64 = held.as_ref().map_or(0, |(_, log)| log.end);
        let limit: LogLimit =
            ask_roster(session, key, |roster| log_limit(roster.has_edited(device)))?;
        let bytes: Vec<u8> = joined_bytes(held, part, limit.bytes)?;
        loop {
            let Ok(log): Result<Log, LogError> =
                read_log(&session.origin().vault, device, key, &bytes)
            else {
                return rejected(BAD_LOG_PART);
            };
            if !part.is_empty() && (log.frames.is_empty() || log.end <= start) {
                return rejected(BAD_LOG_PART);
            }
            if entry_count(&log) > limit.entries {
                return rejected(TOO_LONG);
            }
            others.insert(device.clone(), log);
            let named: Vec<MasterKey> = announced(key, session.offered(), || {
                roster_of(session.origin(), others)
            });
            let log: Option<Log> = others.remove(device);
            if let Some(log) = log.filter(|_| named.is_empty()) {
                return Ok(log);
            }
            *key = self.keep_keys(key, &named)?;
        }
    }

    /// Runs `action` on the open vault, unless a re-key is under way: its files then change key.
    pub(super) fn while_syncable<T>(
        &self,
        action: impl FnOnce(&mut LogSession, &mut MasterKey, &mut Index) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        if session.key.previous().is_some() {
            return rejected(REKEY_UNDER_WAY);
        }
        match session.log.as_mut() {
            Some(log) => action(log, &mut session.key, &mut session.index),
            None => rejected(NO_SYNC),
        }
    }

    /// The id the logs of the open vault carry; `None` for a vault of format 1, which has no log.
    pub fn vault_id(&self) -> Result<Option<VaultId>, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session.log.as_ref().map(|log| log.origin().vault))
    }

    /// True when `device` may exchange changes with this one: another device that created the
    /// vault or that its creator approved.
    pub fn may_sync_with(&self, device: &DeviceId) -> Result<bool, VaultError> {
        self.while_syncable(|log, key, _| {
            let standing: Standing = standing_in(log, &log_key(key), device)?;
            Ok(*device != log.device_id()
                && matches!(standing, Standing::Creator | Standing::Approved))
        })
    }

    /// The other devices this one syncs with: the creator, and those it approved.
    pub fn sync_peers(&self) -> Result<Vec<DeviceId>, VaultError> {
        self.while_syncable(|log, key, _| {
            let own: DeviceId = log.device_id();
            ask_roster(log, &log_key(key), |roster| {
                roster
                    .devices()
                    .filter(|device| **device != own)
                    .filter(|device| {
                        matches!(
                            roster.standing(device),
                            Standing::Creator | Standing::Approved
                        )
                    })
                    .cloned()
                    .collect()
            })
        })
    }

    /// Where each log that travels ends, the creator's first, as it tells which others do. A
    /// removed device's log travels too: what it wrote before its removal still counts.
    pub fn log_ends(&self) -> Result<Vec<LogEnd>, VaultError> {
        self.while_syncable(|log, key, _| {
            let logs: BTreeMap<DeviceId, Log> = parsed(whole_logs(log, &log_key(key))?);
            let roster: Roster = roster_of(log.origin(), &logs);
            let mut ends: Vec<LogEnd> = logs
                .iter()
                .filter(|(device, _)| roster.standing(device) != Standing::Waiting)
                .map(|(device, log)| LogEnd {
                    device: device.clone(),
                    head: Head::of(log),
                })
                .collect();
            ends.sort_by_key(|end| end.device != log.origin().genesis);
            Ok(ends)
        })
    }

    /// The frames of the log of `after.device` that follow `after.head`: whole batches, about
    /// `LOG_PART_BYTES` at most, empty when there is none. Refused when this copy of the log does
    /// not hold that head.
    pub fn log_part(&self, after: &LogEnd) -> Result<Vec<u8>, VaultError> {
        self.while_syncable(|session, key, _| {
            let key: MasterKey = log_key(key);
            if standing_in(session, &key, &after.device)? == Standing::Waiting {
                return rejected(NOT_TAKING_PART);
            }
            let (bytes, log): (Vec<u8>, Log) = whole_log(session, &key, &after.device)?;
            frames_after(&bytes, &log, &after.head).map(<[u8]>::to_vec)
        })
    }

    /// Adds `part`, as `log_part` gave it on another device, to the log of `device` here, and
    /// returns where that log now ends. Every frame must be signed by that device and follow the
    /// ones here; otherwise nothing is written, but in a shared folder the sound start of `part`,
    /// as the key of the rest may still have to come. This device alone writes its own log.
    pub fn receive_log_part(&self, device: &DeviceId, part: &[u8]) -> Result<LogEnd, VaultError> {
        // The keys of a shared folder, which `part` may name, go in the header.
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let (end, purged): (LogEnd, Vec<NodeId>) =
            self.while_syncable(|session, held_key, index| {
                let is_shared: bool = session.origin().is_shared;
                let key: MasterKey = log_key(held_key);
                if *device == session.device_id()
                    || standing_in(session, &key, device)? == Standing::Waiting
                {
                    return rejected(NOT_TAKING_PART);
                }
                let mut logs: BTreeMap<DeviceId, (Vec<u8>, Log)> = whole_logs(session, &key)?;
                let path: PathBuf = session.file_of(device);
                let held: Option<(Vec<u8>, Log)> = logs.remove(device);
                let end_here: u64 = held.as_ref().map_or(0, |(_, log)| log.end);
                let start: u64 = held
                    .as_ref()
                    .map_or(empty_log_bytes().len() as u64, |(_, log)| log.end);
                let mut after: BTreeMap<DeviceId, Log> = parsed(logs);
                let grown: Log = if is_shared {
                    self.grown_shared_log(session, held_key, device, (held, &mut after), part)?
                } else {
                    grown_log(session, &key, device, held, part)?
                };
                let taken: usize =
                    usize::try_from(grown.end - start).map_err(anyhow::Error::from)?;
                let end: LogEnd = LogEnd {
                    device: device.clone(),
                    head: Head::of(&grown),
                };
                if part.is_empty() {
                    return Ok((end, Vec::new()));
                }
                after.insert(device.clone(), grown);
                let roster: Roster = roster_of(session.origin(), &after);
                if !is_shared && roster.standing(&session.device_id()) == Standing::Removed {
                    return rejected(REMOVED_HERE);
                }
                let next: Index = merged(session.origin(), &after)?;
                session.observe(&after)?;
                append_frame(&path, end_here, &part[..taken])?;
                if *device == session.origin().genesis {
                    self.record_generation(&key, Tracked::CreatorLog, end.head.seq);
                } else {
                    self.record_log(&key, device, end.head.seq);
                }
                session.keep_roster(roster);
                *held_key = session.leading(held_key);
                let purged: Vec<NodeId> = file_nodes(index)
                    .into_iter()
                    .map(|file| file.node.id.clone())
                    .filter(|id| next.is_purged(id))
                    .collect();
                *index = next;
                Ok((end, purged))
            })?;
        for id in &purged {
            self.wipe_item_files(id);
        }
        Ok(end)
    }

    pub(super) fn incoming_path(&self, id: &NodeId) -> PathBuf {
        self.blob_path(id).with_extension(INCOMING_EXTENSION)
    }

    /// Every file the vault lists whose encrypted bytes are not here, trashed ones included.
    /// What was received of a file no longer listed is removed.
    pub fn missing_blobs(&self) -> Result<Vec<MissingBlob>, VaultError> {
        let index: Index = self.while_syncable(|_, _, index| Ok(index.clone()))?;
        for id in repair::ids_named(&self.root.join(BLOBS_DIR), INCOMING_EXTENSION)? {
            if index.get(&id).is_err() {
                remove_leftover(&self.incoming_path(&id));
            }
        }
        self.missing_from(&index)
    }

    fn missing_from(&self, index: &Index) -> Result<Vec<MissingBlob>, VaultError> {
        let mut missing: Vec<MissingBlob> = Vec::new();
        for file in file_nodes(index) {
            let id: &NodeId = &file.node.id;
            if self.blob_path(id).try_exists()? || self.staging_path(id).try_exists()? {
                continue;
            }
            let total: u64 = encrypted_size(file.size);
            let received: u64 = length_of(&self.incoming_path(id))?;
            missing.push(MissingBlob {
                id: id.clone(),
                // Longer than the file, it is of no use: `receive_blob_part` starts it again.
                received: if received > total { 0 } else { received },
                total,
            });
        }
        Ok(missing)
    }

    /// Up to `most` encrypted bytes of the listed file `id` from `offset` on, and no more
    /// than `BLOB_PART_BYTES`; empty at its end.
    pub fn blob_part(&self, id: &NodeId, offset: u64, most: u64) -> Result<Vec<u8>, VaultError> {
        self.while_syncable(|_, _, index| Ok(index.get(id).map(drop)?))?;
        let mut blob: File = match File::open(self.blob_path(id)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return rejected(NOT_HERE),
            other => other?,
        };
        blob.seek(SeekFrom::Start(offset))?;
        let mut part: Vec<u8> = Vec::new();
        blob.take(most.min(BLOB_PART_BYTES))
            .read_to_end(&mut part)?;
        Ok(part)
    }

    /// Adds `part` to what was received of the file `id`, `offset` being where it goes. True once
    /// the file is whole: it then decrypts, holds the content the vault lists, and is in place.
    /// One that does not check out is dropped, to be fetched again from its start.
    pub fn receive_blob_part(
        &self,
        id: &NodeId,
        offset: u64,
        part: &[u8],
    ) -> Result<bool, VaultError> {
        let _receiving: MutexGuard<'_, ()> = self
            .receiving
            .lock()
            .map_err(|_| VaultError::Internal(anyhow!("receiving lock poisoned")))?;
        self.while_syncable(|_, _, _| Ok(()))?;
        let (key, info): (MasterKey, FileInfo) = self.key_and_file(id)?;
        let incoming: PathBuf = self.incoming_path(id);
        if self.blob_path(id).try_exists()? {
            remove_leftover(&incoming);
            return Ok(true);
        }
        let total: u64 = encrypted_size(info.size);
        if length_of(&incoming)? > total {
            fs::remove_file(&incoming)?;
        }
        let received: u64 = offset.saturating_add(part.len() as u64);
        if length_of(&incoming)? != offset || received > total {
            return rejected(NOT_EXPECTED);
        }
        let mut file: File = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&incoming)?;
        file.write_all(part)?;
        if received < total {
            return Ok(false);
        }
        file.sync_all()?;
        drop(file);
        let checked: anyhow::Result<()> = self.check_received(&incoming, &key, &info);
        if !self.is_unlocked()? {
            // It stays, whole, to be checked after the next unlock.
            return Err(VaultError::Locked);
        }
        if let Err(error) = checked {
            journal::error(&format!("blob {} was refused: {error:#}", id.as_str()));
            remove_leftover(&incoming);
            return rejected(BAD_BLOB);
        }
        self.place_received(id, &incoming).map(|()| true)
    }

    /// Reads the file received at `incoming` whole, as `BlobReader::verify_content` does, and stops
    /// when the vault locks: the key must not stay in use for the rest of a large file.
    fn check_received(
        &self,
        incoming: &Path,
        key: &MasterKey,
        info: &FileInfo,
    ) -> anyhow::Result<()> {
        let mut reader: BlobReader<File> = BlobReader::open(File::open(incoming)?, key, info.size)?;
        let mut check: ContentCheck = ContentCheck::new(info.hash.as_deref());
        for index in 0..reader.chunk_count() {
            self.require_unlocked()?;
            check.update(&Zeroizing::new(reader.read_chunk(index)?));
        }
        check.finish()
    }

    /// Gives a checked file its name, with its sidecar, unless it was deleted for good or a
    /// re-key began meanwhile: the vault would never read it again.
    fn place_received(&self, id: &NodeId, incoming: &Path) -> Result<(), VaultError> {
        self.while_syncable(|_, key, index| {
            let node: &Node = index.get(id)?;
            let sidecar: Vec<u8> = blob_meta::encode(key, &super::rekey::meta_of(node)?)?;
            write_atomic(&self.meta_path(id), &sidecar)?;
            Ok(fs::rename(incoming, self.blob_path(id))?)
        })
    }

    /// Refuses a re-key while files are still to come from another device: the vault goes on
    /// under a new key, with which no other device could give them.
    pub(super) fn require_all_received(&self, session: &Session) -> Result<(), VaultError> {
        let Some(log): Option<&LogSession> = session.log.as_ref() else {
            return Ok(());
        };
        if self.missing_from(&session.index)?.is_empty() {
            return Ok(());
        }
        // Read as the unlock does: a damaged log must not stop a re-key.
        let logs: BTreeMap<DeviceId, Log> =
            read_logs(&self.root, &log.origin().vault, &log_key(&session.key))?;
        let roster: Roster = roster_of(log.origin(), &logs);
        let own: DeviceId = log.device_id();
        if roster
            .devices()
            .any(|device| *device != own && roster.standing(device) != Standing::Waiting)
        {
            return rejected(STILL_TO_RECEIVE);
        }
        Ok(())
    }
}

/// Bytes of the file at `path`, 0 without one.
fn length_of(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        other => Ok(other?.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::log_path;
    use crate::task::Task;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::KnownDevice;
    use crate::vault::tests::{names, read_back};

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// The vault of the PC `name`: its own folder and its own device keys.
    fn on_pc(scratch: &ScratchDir, name: &str) -> Vault {
        Vault::new(scratch.0.join(name).join("vault"), FAST_KDF)
            .with_devices(scratch.0.join(name).join("devices"))
            .with_device_name(name.to_owned())
    }

    fn own_id(vault: &Vault) -> Fallible<DeviceId> {
        let own: Option<KnownDevice> = vault
            .known_devices()?
            .into_iter()
            .find(|device| device.is_this_one);
        Ok(own.ok_or("this device is not listed")?.id)
    }

    /// PC "a", which created the vault and holds `notes.txt`, and PC "b", which got the header
    /// and a's log only. Both are unlocked, and a approved b.
    fn paired(scratch: &ScratchDir) -> Fallible<(Vault, Vault, Node)> {
        let a: Vault = on_pc(scratch, "a");
        a.create(PASSWORD)?;
        let notes: Node = import(&a, scratch, "notes.txt", b"some notes")?;
        a.upgrade()?;
        let b: Vault = on_pc(scratch, "b");
        for folder in ["blobs", "thumbs", "log"] {
            fs::create_dir_all(b.root().join(folder))?;
        }
        fs::copy(a.root().join("vault.json"), b.root().join("vault.json"))?;
        let creator: DeviceId = own_id(&a)?;
        fs::copy(log_path(a.root(), &creator), log_path(b.root(), &creator))?;
        b.unlock(PASSWORD)?;
        b.rename_this_device("b")?;
        a.approve_device(&own_id(&b)?)?;
        Ok((a, b, notes))
    }

    /// Everything `from` has and `to` lacks, logs then files.
    fn pull(from: &Vault, to: &Vault) -> TestResult {
        let own: DeviceId = own_id(to)?;
        for theirs in from.log_ends()? {
            if theirs.device == own {
                continue;
            }
            let ours: Option<LogEnd> = to
                .log_ends()?
                .into_iter()
                .find(|end| end.device == theirs.device);
            let mut at: LogEnd = ours.unwrap_or(LogEnd {
                device: theirs.device.clone(),
                head: Head::EMPTY,
            });
            while at.head.seq < theirs.head.seq {
                at = to.receive_log_part(&at.device, &from.log_part(&at)?)?;
            }
        }
        for blob in to.missing_blobs()? {
            let part: Vec<u8> = from.blob_part(&blob.id, blob.received, blob.total)?;
            to.receive_blob_part(&blob.id, blob.received, &part)?;
        }
        Ok(())
    }

    fn reason<T: std::fmt::Debug>(result: Result<T, VaultError>) -> String {
        match result {
            Err(VaultError::Rejected(reason)) => reason,
            other => format!("{other:?}"),
        }
    }

    fn sorted_names(vault: &Vault) -> Fallible<Vec<String>> {
        let mut listed: Vec<String> = names(vault)?;
        listed.sort();
        Ok(listed)
    }

    #[test]
    fn two_devices_end_with_the_same_items_and_files() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        let photo: Node = import(&b, &scratch, "photo.txt", b"from b")?;
        a.create_folder(None, "Made on a")?;
        pull(&a, &b)?;
        pull(&b, &a)?;
        assert_eq!(sorted_names(&a)?, ["Made on a", "notes.txt", "photo.txt"]);
        assert_eq!(a.nodes()?, b.nodes()?);
        assert_eq!(read_back(&b, &notes)?, b"some notes");
        assert_eq!(read_back(&a, &photo)?, b"from b");
        for vault in [&a, &b] {
            let task: Task = Task::new("check");
            vault.check(&task)?;
            assert_eq!(task.progress()?.failures.len(), 0);
            vault.lock()?;
            vault.unlock(PASSWORD)?;
        }
        assert_eq!(a.nodes()?, b.nodes()?);
        assert_eq!(a.nodes()?.len(), 3);
        Ok(())
    }

    #[test]
    fn a_file_deleted_for_good_on_one_device_leaves_the_other() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        pull(&a, &b)?;
        let held: bool = b.blob_path(&notes.id).exists();
        a.trash(std::slice::from_ref(&notes.id))?;
        a.purge(std::slice::from_ref(&notes.id))?;
        pull(&a, &b)?;
        assert!(held);
        assert_eq!(names(&b)?, Vec::<String>::new());
        assert!(!b.blob_path(&notes.id).exists());
        assert!(!b.meta_path(&notes.id).exists());
        Ok(())
    }

    #[test]
    fn a_device_not_approved_or_removed_may_not_sync() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        let (a_id, b_id): (DeviceId, DeviceId) = (own_id(&a)?, own_id(&b)?);
        let stranger: DeviceId = crate::oplog::Device::generate()?.id();
        let before: [bool; 4] = [
            a.may_sync_with(&b_id)?,
            b.may_sync_with(&a_id)?,
            a.may_sync_with(&stranger)?,
            a.may_sync_with(&a_id)?,
        ];
        pull(&a, &b)?;
        pull(&b, &a)?;
        a.remove_device(&b_id)?;
        assert_eq!(before, [true, true, false, false]);
        assert!(!a.may_sync_with(&b_id)?);
        // What it wrote before its removal still travels.
        assert!(a.log_ends()?.iter().any(|end| end.device == b_id));
        Ok(())
    }

    #[test]
    fn a_device_that_learns_of_its_removal_keeps_its_changes() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        pull(&a, &b)?;
        pull(&b, &a)?;
        b.create_folder(None, "Not sent yet")?;
        a.remove_device(&own_id(&b)?)?;
        let held: LogEnd = b.log_ends()?.into_iter().next().ok_or("no log")?;
        let refused: String = reason(b.receive_log_part(&held.device, &a.log_part(&held)?));
        b.lock()?;
        b.unlock(PASSWORD)?;
        assert_eq!(refused, REMOVED_HERE);
        assert_eq!(sorted_names(&b)?, ["Not sent yet", "notes.txt"]);
        Ok(())
    }

    #[test]
    fn the_log_of_a_device_that_waits_is_neither_given_nor_taken() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        let b_id: DeviceId = own_id(&b)?;
        // b did not receive its approval yet, so it gives a's log only.
        let given: Vec<DeviceId> = b.log_ends()?.into_iter().map(|end| end.device).collect();
        let start: LogEnd = LogEnd {
            device: b_id.clone(),
            head: Head::EMPTY,
        };
        let asked: String = reason(b.log_part(&start));
        let own: String = reason(b.receive_log_part(&b_id, &[]));
        let stranger: DeviceId = crate::oplog::Device::generate()?.id();
        let taken: String = reason(a.receive_log_part(&stranger, &[]));
        assert_eq!(given, [own_id(&a)?]);
        assert_eq!([asked, own, taken], [NOT_TAKING_PART; 3]);
        Ok(())
    }

    #[test]
    fn a_log_part_that_is_altered_cut_or_out_of_place_changes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        a.create_folder(None, "One")?;
        let creator: DeviceId = own_id(&a)?;
        let ends: Vec<LogEnd> = b.log_ends()?;
        let held: LogEnd = ends.into_iter().next().ok_or("no log")?;
        let part: Vec<u8> = a.log_part(&held)?;
        let mut altered: Vec<u8> = part.clone();
        *altered.last_mut().ok_or("empty part")? ^= 1;
        let whole_log: Vec<u8> = a.log_part(&LogEnd {
            device: creator.clone(),
            head: Head::EMPTY,
        })?;
        let log: PathBuf = log_path(b.root(), &creator);
        let before: Vec<u8> = fs::read(&log)?;
        for bad in [&altered[..], &part[..part.len() - 1], &whole_log] {
            assert_eq!(reason(b.receive_log_part(&creator, bad)), BAD_LOG_PART);
        }
        assert_eq!(fs::read(&log)?, before);
        assert_eq!(names(&b)?, ["notes.txt"]);
        b.receive_log_part(&creator, &part)?;
        assert_eq!(sorted_names(&b)?, ["One", "notes.txt"]);
        Ok(())
    }

    #[test]
    fn a_log_that_does_not_hold_the_head_asked_for_is_a_fork() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, _, _): (Vault, Vault, Node) = paired(&scratch)?;
        let creator: DeviceId = own_id(&a)?;
        let end: LogEnd = a.log_ends()?.into_iter().next().ok_or("no log")?;
        let heads: [Head; 2] = [
            Head {
                hash: [7; 32],
                ..end.head
            },
            Head {
                seq: end.head.seq + 1,
                ..end.head
            },
        ];
        for head in heads {
            let asked: LogEnd = LogEnd {
                device: creator.clone(),
                head,
            };
            assert_eq!(reason(a.log_part(&asked)), FORKED);
        }
        assert_eq!(a.log_part(&end)?, Vec::<u8>::new());
        Ok(())
    }

    #[test]
    fn a_file_goes_on_where_it_stopped_after_a_relock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        let first: Vec<u8> = a.blob_part(&notes.id, 0, 10)?;
        let whole: bool = b.receive_blob_part(&notes.id, 0, &first)?;
        b.lock()?;
        b.unlock(PASSWORD)?;
        let left: MissingBlob = b.missing_blobs()?.pop().ok_or("nothing missing")?;
        let rest: Vec<u8> = a.blob_part(&notes.id, left.received, left.total)?;
        let done: bool = b.receive_blob_part(&notes.id, left.received, &rest)?;
        assert_eq!((whole, left.received, done), (false, 10, true));
        assert_eq!(read_back(&b, &notes)?, b"some notes");
        assert_eq!(b.missing_blobs()?, []);
        Ok(())
    }

    #[test]
    fn a_file_that_does_not_check_out_is_dropped_and_fetched_again() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        let good: Vec<u8> = a.blob_part(&notes.id, 0, u64::MAX)?;
        let mut altered: Vec<u8> = good.clone();
        *altered.last_mut().ok_or("empty blob")? ^= 1;
        let refused: String = reason(b.receive_blob_part(&notes.id, 0, &altered));
        let received: u64 = b.missing_blobs()?.pop().ok_or("nothing missing")?.received;
        let too_long: String =
            reason(b.receive_blob_part(&notes.id, 0, &[&good[..], &[0]].concat()));
        let out_of_place: String = reason(b.receive_blob_part(&notes.id, 5, &good[5..]));
        assert_eq!((refused.as_str(), received), (BAD_BLOB, 0));
        assert_eq!([too_long, out_of_place], [NOT_EXPECTED; 2]);
        assert!(b.receive_blob_part(&notes.id, 0, &good)?);
        Ok(())
    }

    #[test]
    fn what_was_received_of_a_file_no_longer_listed_is_removed() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        let stray: PathBuf = b.incoming_path(&NodeId::generate()?);
        fs::write(&stray, b"left over")?;
        b.missing_blobs()?;
        assert!(!stray.exists());
        Ok(())
    }

    #[test]
    fn a_rekey_waits_until_every_file_arrived_and_stops_the_exchange() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        let refused: String = reason(b.begin_rekey(PASSWORD));
        pull(&a, &b)?;
        b.begin_rekey(PASSWORD)?;
        assert_eq!(refused, STILL_TO_RECEIVE);
        assert_eq!(reason(b.log_ends()), REKEY_UNDER_WAY);
        assert_eq!(reason(b.missing_blobs()), REKEY_UNDER_WAY);
        Ok(())
    }

    #[test]
    fn a_damaged_log_stops_the_exchange() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, _, _): (Vault, Vault, Node) = paired(&scratch)?;
        let log: PathBuf = log_path(a.root(), &own_id(&a)?);
        let mut bytes: Vec<u8> = fs::read(&log)?;
        *bytes.last_mut().ok_or("empty log")? ^= 1;
        fs::write(&log, bytes)?;
        assert_eq!(reason(a.log_ends()), NOT_WHOLE);
        Ok(())
    }

    #[test]
    fn a_change_whose_save_failed_does_not_travel() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        let append_with = |append: fn(&Path, u64, &[u8]) -> io::Result<()>| -> TestResult {
            let mut guard = a.session()?;
            let session: &mut Session = guard.as_mut().ok_or("locked")?;
            session.log.as_mut().ok_or("no log")?.append_with(append);
            Ok(())
        };
        append_with(|path, end, bytes| {
            append_frame(path, end, bytes)?;
            Err(io::Error::other("the disk is full"))
        })?;
        let failed: bool = a.create_folder(None, "Failed").is_err();
        append_with(append_frame)?;
        pull(&a, &b)?;
        a.create_folder(None, "Saved")?;
        pull(&a, &b)?;
        assert!(failed);
        assert_eq!(sorted_names(&b)?, ["Saved", "notes.txt"]);
        Ok(())
    }

    #[test]
    fn two_calls_with_the_same_part_of_a_file_write_it_once() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        let first: Vec<u8> = a.blob_part(&notes.id, 0, 10)?;
        let taken: Vec<bool> = std::thread::scope(|scope| {
            let calls: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| b.receive_blob_part(&notes.id, 0, &first).is_ok()))
                .collect();
            calls
                .into_iter()
                .map(|call| call.join().unwrap_or(false))
                .collect()
        });
        assert_eq!(taken.iter().filter(|ok| **ok).count(), 1);
        assert_eq!(b.missing_blobs()?[0].received, 10);
        Ok(())
    }

    #[test]
    fn a_partial_file_longer_than_the_whole_is_started_again() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, notes): (Vault, Vault, Node) = paired(&scratch)?;
        fs::write(b.incoming_path(&notes.id), [0; 500])?;
        let received: u64 = b.missing_blobs()?[0].received;
        pull(&a, &b)?;
        assert_eq!(received, 0);
        assert_eq!(read_back(&b, &notes)?, b"some notes");
        Ok(())
    }

    #[test]
    fn an_empty_log_file_left_by_a_crash_stops_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b, _): (Vault, Vault, Node) = paired(&scratch)?;
        import(&b, &scratch, "photo.txt", b"from b")?;
        fs::write(log_path(a.root(), &own_id(&b)?), b"FT")?;
        a.lock()?;
        a.unlock(PASSWORD)?;
        pull(&a, &b)?;
        pull(&b, &a)?;
        assert_eq!(sorted_names(&a)?, ["notes.txt", "photo.txt"]);
        Ok(())
    }

    #[test]
    fn a_file_whose_wipe_was_interrupted_goes_at_the_next_unlock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, _, notes): (Vault, Vault, Node) = paired(&scratch)?;
        a.trash(std::slice::from_ref(&notes.id))?;
        fs::write(a.incoming_path(&notes.id), b"partial")?;
        a.purge(std::slice::from_ref(&notes.id))?;
        let partial_left: bool = a.incoming_path(&notes.id).exists();
        fs::write(a.blob_path(&notes.id), b"left over")?;
        let unknown: NodeId = NodeId::generate()?;
        fs::write(a.blob_path(&unknown), b"not deleted by anyone")?;
        a.lock()?;
        a.unlock(PASSWORD)?;
        assert!(!partial_left);
        assert!(!a.blob_path(&notes.id).exists());
        assert!(a.blob_path(&unknown).exists());
        Ok(())
    }

    #[test]
    fn a_log_never_grows_past_what_an_unlock_reads() -> TestResult {
        let most: usize = usize::try_from(MAX_LOG_BYTES)?;
        assert!(fits_in_a_log(most - 10, 10, MAX_LOG_BYTES));
        assert!(!fits_in_a_log(most - 10, 11, MAX_LOG_BYTES));
        assert!(!fits_in_a_log(most, usize::MAX, MAX_LOG_BYTES));
        Ok(())
    }

    #[test]
    fn a_vault_of_format_1_does_not_sync() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = on_pc(&scratch, "a");
        vault.create(PASSWORD)?;
        assert_eq!(reason(vault.log_ends()), NO_SYNC);
        Ok(())
    }
}
