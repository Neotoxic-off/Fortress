//! The session of a vault of format 2: its index is merged from the log of every device in
//! `log/`, and each change is appended to this device's own log.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::anyhow;
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;

use super::log_rekey::REKEYED_FOLDER;
use super::rollback::{CreatorLog, OlderCopy};
use super::shared::{entry_count, require_allowed};
use super::{Vault, VaultError};
use crate::crypto::MasterKey;
use crate::index::Index;
use crate::journal;
use crate::oplog::{
    Batch, Change, Device, DeviceId, Devices, Entry, Frame, FrameError, Head, Hlc, Log, LogError,
    Op, Origin, Position, Roster, Standing, VaultId, append_frame, create_log_folder, diff,
    empty_log_bytes, log_folder, log_path, merge, open_frame, read_log_file, seal_frame,
};

/// Every frame is sealed under key epoch 0: a re-key starts new logs under a new vault id rather
/// than a new epoch, as no device can sign the logs of the others again.
const EPOCH: u32 = 0;

const LOG_EXTENSION: &str = "log";
/// Most ops in one batch of a log written from an index, so a damaged frame loses only the
/// items after it.
pub(super) const UPGRADE_BATCH_OPS: usize = 256;

type AppendFrame = fn(&Path, u64, &[u8]) -> io::Result<()>;

/// This device's log: where its next frame goes and the clock that stamps its changes.
pub(super) struct LogSession {
    origin: Origin,
    device: Device,
    /// Where this device records its key and head; `None` while an upgrade has not committed,
    /// so an interrupted one leaves no key behind.
    devices: Option<Devices>,
    path: PathBuf,
    /// Where the log's whole frames end; what lies past it is cut by the next append.
    end: u64,
    /// How many entries it holds, for the limit of a shared folder.
    entries: u64,
    /// The latest stamp this device made or saw.
    clock: Hlc,
    /// Who the devices are, once asked for; forgotten when an op may change it.
    roster: Option<Roster>,
    /// Keys of a shared folder another device gave, which no log names yet.
    offered: Vec<MasterKey>,
    /// What this device calls itself when it opens a log.
    name: Option<String>,
    /// Writes a frame to the log; tests make it fail.
    append: AppendFrame,
}

fn internal(error: impl std::error::Error + Send + Sync + 'static) -> VaultError {
    VaultError::Internal(error.into())
}

fn now_millis() -> Result<u64, VaultError> {
    let elapsed: u128 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(internal)?
        .as_millis();
    u64::try_from(elapsed).map_err(internal)
}

/// The device whose log `path` is, `None` for a file named otherwise.
pub(super) fn device_of(path: &Path) -> Option<DeviceId> {
    if path.extension()?.to_str()? != LOG_EXTENSION {
        return None;
    }
    DeviceId::try_from(path.file_stem()?.to_str()?.to_owned()).ok()
}

/// The key the logs are sealed with: during a re-key still the previous one, as the logs change
/// key all at once when it finishes.
pub(super) fn log_key(key: &MasterKey) -> MasterKey {
    key.previous().unwrap_or_else(|| key.clone())
}

/// Every log of `vault` in `root`. A damaged log keeps the frames before the damage, and one
/// that cannot be read at all is left out; both are journaled.
pub(super) fn read_logs(
    root: &Path,
    vault: &VaultId,
    key: &MasterKey,
) -> Result<BTreeMap<DeviceId, Log>, VaultError> {
    let mut logs: BTreeMap<DeviceId, Log> = BTreeMap::new();
    for item in fs::read_dir(log_folder(root))? {
        let path: PathBuf = item?.path();
        let Some(device): Option<DeviceId> = device_of(&path) else {
            journal::error(&format!("{} is no device log: skipped", path.display()));
            continue;
        };
        match read_log_file(vault, &device, key, &path) {
            Ok(log) => {
                if let Some(damage) = log.damaged {
                    journal::error(&format!(
                        "{} is read up to the damage: {damage}",
                        path.display()
                    ));
                }
                logs.insert(device, log);
            }
            Err(error) => journal::error(&format!("{} left out: {error}", path.display())),
        }
    }
    Ok(logs)
}

/// The entries of `device`'s log, numbered from 1.
pub(super) fn entries_of<'a>(
    device: &'a DeviceId,
    log: &'a Log,
) -> impl Iterator<Item = Entry> + 'a {
    log.frames
        .iter()
        .flat_map(|frame| &frame.changes)
        .zip(1_u64..)
        .map(|(change, seq)| Entry {
            device: device.clone(),
            seq,
            hlc: change.hlc,
            op: change.op.clone(),
        })
}

/// The number of the last sound frame of each log but the creator's, which `Found` holds.
fn seqs_of(origin: &Origin, logs: &BTreeMap<DeviceId, Log>) -> BTreeMap<DeviceId, u64> {
    logs.iter()
        .filter(|(device, _)| **device != origin.genesis)
        .map(|(device, log)| (device.clone(), Head::of(log).seq))
        .collect()
}

/// This device in a vault, and where the whole frames of its log end.
struct Tail {
    device: Device,
    end: u64,
}

impl Tail {
    /// A new device, whose log in `root` holds no frame yet.
    fn fresh(root: &Path, vault: &VaultId, key: &MasterKey) -> Result<Self, VaultError> {
        let device: Device = Device::generate()?;
        let path: PathBuf = log_path(root, &device.id());
        let empty: Log = read_log_file(vault, &device.id(), key, &path).map_err(internal)?;
        Ok(Self {
            device,
            end: empty.end,
        })
    }

    fn has_written(&self) -> bool {
        self.device.head != Head::EMPTY
    }

    /// `loaded` when `logs` holds its log sound and as it left it, or when it wrote none yet, as
    /// a device that just joined; `None` when that log is
    /// damaged, or is a copy or was put back from a backup: this device then starts a new log.
    fn kept(loaded: Option<Device>, logs: &BTreeMap<DeviceId, Log>) -> Option<Self> {
        let device: Device = loaded?;
        let Some(log): Option<&Log> = logs.get(&device.id()) else {
            let end: u64 = empty_log_bytes().len() as u64;
            return (device.head == Head::EMPTY).then_some(Self { device, end });
        };
        (log.damaged.is_none() && device.wrote(log)).then(|| Self {
            device: Device {
                head: Head::of(log),
                ..device
            },
            end: log.end,
        })
    }
}

/// This device in the copy of `vault` that holds `logs`: `loaded`, the key in use, or else the one
/// set apart for this copy, which is then in use again. `None` when a new one must be made; the key
/// in use is then set apart, for the copy it belongs to. Only a device that `counts` is taken.
fn own_tail(
    devices: &Devices,
    vault: &VaultId,
    loaded: Option<Device>,
    logs: &BTreeMap<DeviceId, Log>,
    counts: impl Fn(&Device) -> bool,
) -> io::Result<Option<Tail>> {
    let in_use: Option<DeviceId> = loaded.as_ref().map(Device::id);
    let kept: Option<Tail> = Tail::kept(loaded.filter(&counts), logs);
    if kept.as_ref().is_some_and(Tail::has_written) {
        return Ok(kept);
    }
    let mut others: Vec<Tail> = devices
        .apart(vault)?
        .into_iter()
        .filter(&counts)
        .filter_map(|device| Tail::kept(Some(device), logs))
        .collect();
    // One that wrote here is surely of this copy; one that joined and wrote nothing may be.
    others.sort_by_key(|tail| !tail.has_written());
    let other: Option<Tail> = others
        .into_iter()
        .next()
        .filter(|tail| kept.is_none() || tail.has_written());
    if other.is_none() && kept.is_some() {
        return Ok(kept);
    }
    if let Some(device) = &in_use {
        devices.set_apart(vault, device)?;
    }
    if let Some(tail) = &other {
        devices.bring_back(vault, &tail.device.id())?;
    }
    Ok(other)
}

/// The index `logs` give on a device whose wall clock reads `now`.
fn merged_at(origin: &Origin, logs: &BTreeMap<DeviceId, Log>, now: u64) -> Index {
    let entries: Vec<Entry> = logs
        .iter()
        .flat_map(|(device, log)| entries_of(device, log))
        .collect();
    merge(origin, &entries, now)
}

/// Who the devices of the vault `origin` describes are, from its `logs`.
pub(super) fn roster_of(origin: &Origin, logs: &BTreeMap<DeviceId, Log>) -> Roster {
    let entries: Vec<Entry> = logs
        .iter()
        .flat_map(|(device, log)| entries_of(device, log))
        .collect();
    Roster::of(origin, &entries, creator_log_whole(origin, logs))
}

fn creator_log_whole(origin: &Origin, logs: &BTreeMap<DeviceId, Log>) -> bool {
    logs.get(&origin.genesis)
        .is_some_and(|log| log.damaged.is_none())
}

/// Fails when the creator's log is in `root` but left out of `logs` for a reason that may pass:
/// without it the vault looks empty, and nothing tells whether this device was removed.
fn require_creator_log(
    root: &Path,
    origin: &Origin,
    key: &MasterKey,
    logs: &BTreeMap<DeviceId, Log>,
) -> Result<(), VaultError> {
    if logs.contains_key(&origin.genesis) {
        return Ok(());
    }
    let path: PathBuf = log_path(root, &origin.genesis);
    match read_log_file(&origin.vault, &origin.genesis, key, &path) {
        Err(LogError::Newer { .. }) => Err(VaultError::NewerFormat),
        Err(error @ (LogError::Unreadable(_) | LogError::TooLarge)) => Err(internal(error)),
        Ok(_) | Err(LogError::NotALog) => Ok(()),
    }
}

/// The index `logs` give now.
pub(super) fn merged(origin: &Origin, logs: &BTreeMap<DeviceId, Log>) -> Result<Index, VaultError> {
    Ok(merged_at(origin, logs, now_millis()?))
}

/// The latest stamp in `logs` this device stamps after at wall time `now`. A stamp further
/// ahead than `MAX_DRIFT_MILLIS` moves no clock, so a bad or hostile one cannot pin or exhaust
/// it; the merge still applies its change, but ranks it first so it loses every conflict.
/// Each log holding one is journaled once.
fn clock_after(logs: &BTreeMap<DeviceId, Log>, now: u64) -> Hlc {
    let mut clock: Hlc = Hlc::default();
    for (device, log) in logs {
        let mut ahead: bool = false;
        for change in log.frames.iter().flat_map(|frame| &frame.changes) {
            match clock.observe(change.hlc, now) {
                Ok(seen) => clock = seen,
                Err(_) => ahead = true,
            }
        }
        if ahead {
            journal::error(&format!(
                "the log of device {} holds changes dated too far ahead: they do not move this device's clock",
                device.as_str()
            ));
        }
    }
    clock
}

impl LogSession {
    fn new(root: &Path, origin: Origin, devices: Option<Devices>, tail: Tail) -> Self {
        Self {
            origin,
            path: log_path(root, &tail.device.id()),
            device: tail.device,
            devices,
            end: tail.end,
            entries: 0,
            clock: Hlc::default(),
            roster: None,
            offered: Vec::new(),
            name: None,
            append: append_frame,
        }
    }

    /// Appends the ops that take `old` to `new` to this device's log; a log not yet begun
    /// opens with `DeviceJoin`. `key` is the key of the session (see `log_key`).
    pub(super) fn record(
        &mut self,
        key: &MasterKey,
        old: &Index,
        new: &Index,
    ) -> Result<(), VaultError> {
        let ops: Vec<Op> = diff(old, new).map_err(internal)?;
        if ops.is_empty() {
            return Ok(());
        }
        if self.origin.is_shared {
            require_allowed(self, key, &ops)?;
        }
        self.append_after_opening(&log_key(key), ops)
    }

    /// `key` as the shared folder now writes with it: the key its owners chose last, when it is
    /// here.
    pub(super) fn leading(&self, key: &MasterKey) -> MasterKey {
        self.roster
            .as_ref()
            .filter(|_| self.origin.is_shared)
            .and_then(|roster| key.led_by(roster.folder_key()))
            .unwrap_or_else(|| key.clone())
    }

    pub(super) fn offer(&mut self, keys: Vec<MasterKey>) {
        self.offered = keys;
    }

    pub(super) fn offered(&self) -> &[MasterKey] {
        &self.offered
    }

    /// Appends `ops`, opening a log not yet begun with `DeviceJoin` and this device's name.
    pub(super) fn append_after_opening(
        &mut self,
        key: &MasterKey,
        ops: Vec<Op>,
    ) -> Result<(), VaultError> {
        if self.device.head != Head::EMPTY {
            return self.append(key, ops);
        }
        let mut opened: Vec<Op> = vec![Op::DeviceJoin];
        opened.extend(self.naming());
        opened.extend(ops);
        self.append(key, opened)
    }

    /// The op that names this device, `None` when it has no name a log may hold.
    fn naming(&self) -> Option<Op> {
        let name: String = self.name.clone()?;
        Some(Op::DeviceName { name }).filter(Op::is_valid)
    }

    pub(super) fn device_id(&self) -> DeviceId {
        self.device.id()
    }

    /// The number of the last frame of this device's log.
    pub(super) const fn entries(&self) -> u64 {
        self.entries
    }

    pub(super) const fn head_seq(&self) -> u64 {
        self.device.head.seq
    }

    pub(super) fn secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.device.key.to_bytes())
    }

    /// Appends `ops` as one batch; `key` is the key of the logs (see `log_key`).
    pub(super) fn append(&mut self, key: &MasterKey, ops: Vec<Op>) -> Result<(), VaultError> {
        if ops.iter().any(Op::is_about_devices) {
            self.roster = None;
        }
        let now: u64 = now_millis()?;
        let mut changes: Vec<Change> = Vec::with_capacity(ops.len());
        for op in ops {
            self.clock = self.clock.tick(now).map_err(internal)?;
            changes.push(Change {
                hlc: self.clock,
                op,
            });
        }
        self.append_changes(key, &changes)
    }

    /// Seals `changes` as one batch, then appends its frames.
    fn append_changes(&mut self, key: &MasterKey, changes: &[Change]) -> Result<(), VaultError> {
        let mut sealer: BatchSealer<'_> = BatchSealer {
            vault: &self.origin.vault,
            key,
            signer: &self.device.key,
            head: self.device.head,
            frames: Vec::new(),
        };
        sealer.seal(changes, false)?;
        let (frames, head): (Vec<Vec<u8>>, Head) = (sealer.frames, sealer.head);
        self.write_batch(&frames, head)?;
        self.entries += changes.len() as u64;
        Ok(())
    }

    /// Appends every frame of a batch, then records `head`, where the batch ends. When an append
    /// fails, the frames already written stay past `end`, unfinished: no reader counts them and
    /// the next append cuts them. A head left unrecorded is one batch behind, which
    /// `Device::wrote` accepts, so that failure is only journaled.
    fn write_batch(&mut self, frames: &[Vec<u8>], head: Head) -> Result<(), VaultError> {
        let mut end: u64 = self.end;
        for bytes in frames {
            (self.append)(&self.path, end, bytes)?;
            end += bytes.len() as u64;
        }
        self.end = end;
        self.device.head = head;
        self.record_head();
        Ok(())
    }

    fn record_head(&self) {
        let Some(devices): Option<&Devices> = self.devices.as_ref() else {
            return;
        };
        if let Err(error) = devices.save(&self.origin.vault, &self.device) {
            journal::error(&format!("could not record this device's log head: {error}"));
        }
    }

    /// Moves the clock past what `logs`, received from another device, hold.
    pub(super) fn observe(&mut self, logs: &BTreeMap<DeviceId, Log>) -> Result<(), VaultError> {
        self.clock = self.clock.max(clock_after(logs, now_millis()?));
        Ok(())
    }

    pub(super) const fn origin(&self) -> &Origin {
        &self.origin
    }

    /// The folder that holds the logs, this device's and the others'.
    pub(super) fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    /// The file that holds the log of `device`.
    pub(super) fn file_of(&self, device: &DeviceId) -> PathBuf {
        self.folder()
            .join(format!("{}.{LOG_EXTENSION}", device.as_str()))
    }

    #[cfg(test)]
    pub(super) fn append_with(&mut self, append: AppendFrame) {
        self.append = append;
    }

    pub(super) const fn known_roster(&self) -> Option<&Roster> {
        self.roster.as_ref()
    }

    pub(super) fn keep_roster(&mut self, roster: Roster) -> &Roster {
        self.roster.insert(roster)
    }

    /// This device's log file, and where its whole frames end.
    pub(super) fn own_log(&self) -> (&Path, u64) {
        (&self.path, self.end)
    }

    /// The logs were moved, with their folder, to the vault folder `root`.
    pub(super) fn moved_to(&mut self, root: &Path) {
        self.path = log_path(root, &self.device.id());
    }

    /// Records this device's key and head in `devices` from now on. Must succeed before a header
    /// names this device: a creator whose key was lost could add or remove no device.
    pub(super) fn save_device(&mut self, devices: Devices) -> io::Result<()> {
        devices.save(&self.origin.vault, &self.device)?;
        self.devices = Some(devices);
        Ok(())
    }

    /// Removes the key `save_device` saved, for a vault that will not exist.
    pub(super) fn forget_device(&mut self) {
        if let Some(devices) = self.devices.take() {
            super::remove_leftover(&devices.path(&self.origin.vault));
        }
    }
}

/// Seals one batch of changes into frames that follow `head`, splitting it where it does not
/// fit in one frame; every frame but the last says the batch goes on.
struct BatchSealer<'a> {
    vault: &'a VaultId,
    key: &'a MasterKey,
    signer: &'a SigningKey,
    head: Head,
    frames: Vec<Vec<u8>>,
}

impl BatchSealer<'_> {
    fn seal(&mut self, changes: &[Change], continues: bool) -> Result<(), VaultError> {
        let position: Position = Position {
            epoch: EPOCH,
            seq: self.head.seq + 1,
            prev: self.head.hash,
        };
        let batch: Batch<'_> = Batch { changes, continues };
        match seal_frame(self.vault, self.key, self.signer, &position, &batch) {
            Err(FrameError::TooLarge) if changes.len() > 1 => {
                let (first, rest): (&[Change], &[Change]) = changes.split_at(changes.len() / 2);
                self.seal(first, true)?;
                self.seal(rest, continues)
            }
            sealed => {
                let bytes: Vec<u8> = sealed.map_err(internal)?;
                let device: DeviceId = DeviceId::of(&self.signer.verifying_key());
                let frame: Frame =
                    open_frame(self.vault, &device, self.key, &bytes).map_err(internal)?;
                self.head = Head::at(&frame);
                self.frames.push(bytes);
                Ok(())
            }
        }
    }
}

/// Writes into `root` the first log of a new vault id, this device its creator, that recreates
/// `index`: `Genesis` in a batch of its own, then the `name` of this device, then the ops in
/// batches of at most `UPGRADE_BATCH_OPS`. The log is read back as an unlock would, and refused
/// unless it gives `index`. The device's key is not recorded yet (`LogSession::save_device`).
pub(super) fn write_genesis_log(
    root: &Path,
    key: &MasterKey,
    index: &Index,
    name: Option<String>,
) -> Result<LogSession, VaultError> {
    create_log_folder(root)?;
    let vault: VaultId = VaultId::generate()?;
    let tail: Tail = Tail::fresh(root, &vault, key)?;
    let origin: Origin = Origin {
        vault,
        genesis: tail.device.id(),
        is_shared: false,
    };
    let mut session: LogSession = LogSession::new(root, origin, None, tail);
    session.name = name;
    session.append(key, vec![Op::Genesis { vault }])?;
    if let Some(naming) = session.naming() {
        session.append(key, vec![naming])?;
    }
    let ops: Vec<Op> = diff(&Index::default(), index).map_err(internal)?;
    for batch in ops.chunks(UPGRADE_BATCH_OPS) {
        session.append(key, batch.to_vec())?;
    }
    if merged(&session.origin, &read_logs(root, &vault, key)?)? != *index {
        return Err(VaultError::Internal(anyhow!(
            "the new log does not give back the vault index, so it was not used"
        )));
    }
    Ok(session)
}

impl Vault {
    pub(super) fn devices(&self) -> Result<Devices, VaultError> {
        let folder: &PathBuf = self.devices_folder.as_ref().ok_or_else(|| {
            VaultError::Internal(anyhow!(
                "no folder for this device's keys was given, so a vault of format 2 cannot open"
            ))
        })?;
        let devices: Devices = Devices::new(folder.clone());
        Ok(match &self.device_protector {
            Some(protector) => devices.with_protector(Arc::clone(protector)),
            None => devices,
        })
    }

    /// The creator's log, up to its damage if any: what is missing from there counts as put back
    /// to an earlier copy, or damaging the frame that removes a device would hide it. `None` when
    /// it cannot be read, which `require_creator_log` tells, or during a re-key: the next logs
    /// start again under the same key.
    pub(super) fn creator_log(&self, key: &MasterKey, origin: &Origin) -> Option<CreatorLog> {
        if key.previous().is_some() {
            return None;
        }
        let in_place: PathBuf = log_path(&self.root, &origin.genesis);
        // The last re-key may not have moved its log in place yet.
        let path: PathBuf = if in_place.exists() {
            in_place
        } else {
            log_path(&self.root.join(REKEYED_FOLDER), &origin.genesis)
        };
        match read_log_file(&origin.vault, &origin.genesis, key, &path) {
            Ok(log) => Some(CreatorLog {
                frames: Head::of(&log).seq,
                is_damaged: log.damaged.is_some(),
            }),
            Err(LogError::NotALog) => Some(CreatorLog {
                frames: 0,
                is_damaged: true,
            }),
            Err(LogError::TooLarge | LogError::Newer { .. } | LogError::Unreadable(_)) => None,
        }
    }

    /// The index merged from every log of the vault `origin` describes, and this device's
    /// session in its own log.
    pub(super) fn open_logs(
        &self,
        key: &MasterKey,
        origin: &Origin,
        older: OlderCopy,
    ) -> Result<(Index, LogSession), VaultError> {
        let devices: Devices = self.devices()?;
        self.settle_rekeyed_logs(origin)?;
        create_log_folder(&self.root)?;
        let is_rekeying: bool = key.previous().is_some();
        let key: &MasterKey = &log_key(key);
        let vault: VaultId = origin.vault;
        let loaded: Option<Device> = devices.load(&vault)?;
        let own: Option<DeviceId> = loaded.as_ref().map(Device::id);
        let logs: BTreeMap<DeviceId, Log> = read_logs(&self.root, &vault, key)?;
        require_creator_log(&self.root, origin, key, &logs)?;
        if !is_rekeying {
            self.check_logs(key, &seqs_of(origin, &logs), older)?;
        }
        let roster: Roster = roster_of(origin, &logs);
        let name: Option<String> = own
            .as_ref()
            .and_then(|id| roster.name(id).map(str::to_owned))
            .or_else(|| self.device_name.clone());
        // What a removed device adds to its log never counts, so its edits here would vanish. When
        // the creator's log cannot tell, this device may have been removed.
        let counts = |device: &Device| {
            // In a shared folder it stays who it is, able to read: a new one would be a stranger.
            origin.is_shared
                || (creator_log_whole(origin, &logs)
                    && roster.standing(&device.id()) != Standing::Removed)
        };
        let kept: Option<Tail> = own_tail(&devices, &vault, loaded, &logs, counts)?;
        if kept.is_none() && own.is_some() {
            journal::error(
                "this device's log or the creator's is damaged, this log is a copy or was put back, or this device was removed: it starts a new log",
            );
        }
        let tail: Tail = kept.map_or_else(|| Tail::fresh(&self.root, &vault, key), Ok)?;
        let now: u64 = now_millis()?;
        // Its own stamps must keep rising even when the wall clock went back further than the
        // drift limit: the log is damaged from a change stamped no later than the one before.
        let own_latest: Hlc = logs
            .get(&tail.device.id())
            .and_then(|log| log.frames.last()?.changes.last())
            .map_or_else(Hlc::default, |change| change.hlc);
        let mut session: LogSession =
            LogSession::new(&self.root, origin.clone(), Some(devices), tail);
        session.entries = logs.get(&session.device_id()).map_or(0, entry_count);
        session.clock = clock_after(&logs, now).max(own_latest);
        session.name = name;
        session.roster = origin.is_shared.then_some(roster);
        Ok((merged_at(origin, &logs, now), session))
    }

    /// Starts `vault`, an empty vault of format 2, left locked: this device's log opened with `Genesis`,
    /// its name and `ops`, then the header `write_header` writes, without which there is no vault.
    pub(super) fn start_log_vault<T>(
        &self,
        vault: VaultId,
        key: &MasterKey,
        ops: Vec<Op>,
        write_header: impl FnOnce(&Origin) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        if self.is_unlocked()? {
            return Err(VaultError::AlreadyInitialized);
        }
        fs::create_dir_all(self.root.join(super::BLOBS_DIR))?;
        fs::create_dir_all(self.root.join(super::THUMBS_DIR))?;
        let _writer_lock: fs::File = super::acquire_writer_lock(&self.root)?;
        if self.is_initialized() {
            return Err(VaultError::AlreadyInitialized);
        }
        create_log_folder(&self.root)?;
        let tail: Tail = Tail::fresh(&self.root, &vault, key)?;
        let origin: Origin = Origin {
            vault,
            genesis: tail.device.id(),
            is_shared: !key.folder_keys().is_empty(),
        };
        let mut session: LogSession =
            LogSession::new(&self.root, origin.clone(), Some(self.devices()?), tail);
        session.name.clone_from(&self.device_name);
        session.append(key, vec![Op::Genesis { vault }])?;
        let named: Vec<Op> = session.naming().into_iter().chain(ops).collect();
        if !named.is_empty() {
            session.append(key, named)?;
        }
        write_header(&origin)
    }

    /// Creates an empty vault of format 2, left locked. Returns the recovery key.
    #[cfg(test)]
    pub(super) fn create_log_vault(&self, password: &str) -> Result<Zeroizing<String>, VaultError> {
        super::check_strength(password)?;
        let key: MasterKey = MasterKey::generate()?;
        self.start_log_vault(VaultId::generate()?, &key, Vec::new(), |origin| {
            self.write_new_header(password, &key, Some(origin))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;

    use super::*;
    use crate::index::{IndexError, Node, NodeId};
    use crate::task::Task;
    use crate::testing::{FAST_KDF, FlipProtector, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::Session;
    use crate::vault::tests::{names, relock};

    /// The vault in `scratch` as the device whose keys are in `devices` sees it.
    fn as_device(scratch: &ScratchDir, devices: &str) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF).with_devices(scratch.0.join(devices))
    }

    /// A new vault of format 2, unlocked by device "first".
    fn new_log_vault(scratch: &ScratchDir) -> Result<Vault, Box<dyn std::error::Error>> {
        let vault: Vault = as_device(scratch, "first");
        vault.create_log_vault(PASSWORD)?;
        vault.unlock(PASSWORD)?;
        Ok(vault)
    }

    #[test]
    fn a_device_protector_seals_the_key_of_the_device() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault =
            as_device(&scratch, "first").with_device_protector(Arc::new(FlipProtector));
        vault.create_log_vault(PASSWORD)?;
        vault.unlock(PASSWORD)?;
        let files: Vec<PathBuf> = fs::read_dir(scratch.0.join("first"))?
            .map(|item| item.map(|entry| entry.path()))
            .collect::<Result<_, _>>()?;
        let [file]: [PathBuf; 1] = files.try_into().map_err(|_| "not one device file")?;
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
        assert_eq!(
            (stored.get("secret"), stored["sealedSecret"].is_string()),
            (None, true)
        );
        Ok(())
    }

    fn logs(scratch: &ScratchDir) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
        let mut paths: Vec<PathBuf> = fs::read_dir(log_folder(&scratch.0.join("vault")))?
            .map(|item| item.map(|entry| entry.path()))
            .collect::<Result<_, _>>()?;
        paths.sort();
        Ok(paths)
    }

    /// The only log of the vault in `scratch`.
    fn only_log(scratch: &ScratchDir) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut paths: Vec<PathBuf> = logs(scratch)?;
        assert_eq!(paths.len(), 1);
        Ok(paths.pop().ok_or("no log")?)
    }

    fn sorted_names(vault: &Vault) -> Result<Vec<String>, VaultError> {
        let mut listed: Vec<String> = names(vault)?;
        listed.sort();
        Ok(listed)
    }

    #[test]
    fn edits_read_back_the_same_after_a_relock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let folder: Node = vault.create_folder(None, "Photos")?;
        let file: Node = import(&vault, &scratch, "notes.txt", b"notes")?;
        vault.move_nodes(std::slice::from_ref(&file.id), Some(&folder.id))?;
        vault.rename(&folder.id, "Pictures")?;
        let trashed: Node = vault.create_folder(None, "Old")?;
        vault.trash(std::slice::from_ref(&trashed.id))?;
        let before: Vec<Node> = vault.nodes()?;
        vault.lock()?;
        let reopened: Vault = as_device(&scratch, "first");
        reopened.unlock(PASSWORD)?;
        assert_eq!(reopened.nodes()?, before);
        assert_eq!(logs(&scratch)?.len(), 1);
        Ok(())
    }

    #[test]
    fn a_second_device_sees_the_changes_of_the_first_and_its_own() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let first: Vault = new_log_vault(&scratch)?;
        let shared: Node = first.create_folder(None, "Shared")?;
        first.lock()?;
        let second: Vault = as_device(&scratch, "second");
        second.unlock(PASSWORD)?;
        let seen: Vec<String> = sorted_names(&second)?;
        second.create_folder(None, "Mine")?;
        second.rename(&shared.id, "Renamed")?;
        second.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(seen, ["Shared"]);
        assert_eq!(sorted_names(&first)?, ["Mine", "Renamed"]);
        assert_eq!(logs(&scratch)?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_log_put_back_from_an_older_copy_makes_this_device_start_a_new_log() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        vault.create_folder(None, "Kept")?;
        let log: PathBuf = only_log(&scratch)?;
        let older: Vec<u8> = fs::read(&log)?;
        vault.create_folder(None, "Lost with the copy")?;
        vault.lock()?;
        fs::write(&log, &older)?;
        vault.unlock(PASSWORD)?;
        vault.create_folder(None, "After")?;
        relock(&vault)?;
        let paths: Vec<PathBuf> = logs(&scratch)?;
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&log));
        assert_eq!(sorted_names(&vault)?, ["After", "Kept"]);
        Ok(())
    }

    /// Flips a byte inside the first frame of `log`.
    fn damage(log: &Path) -> TestResult {
        let mut bytes: Vec<u8> = fs::read(log)?;
        bytes[40] ^= 1;
        fs::write(log, bytes)?;
        Ok(())
    }

    #[test]
    fn a_damaged_log_of_another_device_is_left_out_and_the_vault_opens() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let first: Vault = new_log_vault(&scratch)?;
        first.create_folder(None, "Mine")?;
        let own: PathBuf = only_log(&scratch)?;
        first.lock()?;
        let second: Vault = as_device(&scratch, "second");
        second.unlock(PASSWORD)?;
        second.create_folder(None, "Theirs")?;
        second.lock()?;
        let other: PathBuf = logs(&scratch)?
            .into_iter()
            .find(|path| *path != own)
            .ok_or("no second log")?;
        damage(&other)?;
        first.unlock(PASSWORD)?;
        assert_eq!(names(&first)?, ["Mine"]);
        Ok(())
    }

    #[test]
    fn a_device_that_changed_an_older_copy_is_itself_again_in_the_vault() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let copy: Vault =
            Vault::new(scratch.0.join("copy"), FAST_KDF).with_devices(scratch.0.join("first"));
        for folder in ["blobs", "thumbs", "log"] {
            fs::create_dir_all(copy.root().join(folder))?;
        }
        let log: PathBuf = only_log(&scratch)?;
        let log_name: &std::ffi::OsStr = log.file_name().ok_or("no name")?;
        fs::copy(&log, copy.root().join("log").join(log_name))?;
        fs::copy(
            vault.root().join("vault.json"),
            copy.root().join("vault.json"),
        )?;
        vault.create_folder(None, "Later")?;
        vault.lock()?;
        for round in 0..2 {
            copy.unlock(PASSWORD)?;
            let in_copy: bool = copy.is_creator()?;
            copy.create_folder(None, &format!("In the copy {round}"))?;
            let logs_of_copy: usize = fs::read_dir(copy.root().join("log"))?.count();
            copy.lock()?;
            vault.unlock(PASSWORD)?;
            let in_vault: bool = vault.is_creator()?;
            vault.create_folder(None, &format!("In the vault {round}"))?;
            vault.lock()?;
            assert_eq!((in_copy, in_vault), (false, true));
            // The copy finds its own key again too.
            assert_eq!(logs_of_copy, 2);
        }
        Ok(())
    }

    #[test]
    fn a_damaged_own_log_keeps_its_sound_part_and_this_device_starts_a_new_log() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        vault.create_folder(None, "Kept")?;
        vault.create_folder(None, "Lost")?;
        vault.lock()?;
        let log: PathBuf = only_log(&scratch)?;
        let mut bytes: Vec<u8> = fs::read(&log)?;
        let last: usize = bytes.len() - 10;
        bytes[last] ^= 1;
        fs::write(&log, bytes)?;
        vault.unlock(PASSWORD)?;
        vault.create_folder(None, "After")?;
        relock(&vault)?;
        assert_eq!(sorted_names(&vault)?, ["After", "Kept"]);
        assert_eq!(logs(&scratch)?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_frame_cut_short_at_the_end_of_the_own_log_is_replaced_by_the_next_edit() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        vault.create_folder(None, "Before")?;
        vault.lock()?;
        let log: PathBuf = only_log(&scratch)?;
        let start_of_a_frame: Vec<u8> = fs::read(&log)?[4..20].to_vec();
        OpenOptions::new()
            .append(true)
            .open(&log)?
            .write_all(&start_of_a_frame)?;
        vault.unlock(PASSWORD)?;
        vault.create_folder(None, "After")?;
        relock(&vault)?;
        assert_eq!(sorted_names(&vault)?, ["After", "Before"]);
        assert_eq!(logs(&scratch)?, [log]);
        Ok(())
    }

    #[test]
    fn a_file_in_the_log_folder_named_after_no_device_is_skipped() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        vault.create_folder(None, "Mine")?;
        vault.lock()?;
        fs::write(log_folder(vault.root()).join("notes.txt"), b"not a log")?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["Mine"]);
        Ok(())
    }

    /// Folder paths whose creation does not fit in one frame.
    fn too_many_for_one_frame() -> Vec<Vec<String>> {
        (0..5_000)
            .map(|number| vec![format!("{number:0>200}")])
            .collect()
    }

    /// Fails every append past the first frames of the log, as a full disk would.
    fn append_until_large(path: &Path, end: u64, bytes: &[u8]) -> io::Result<()> {
        if end > 100_000 {
            return Err(io::Error::other("the disk is full"));
        }
        append_frame(path, end, bytes)
    }

    #[test]
    fn a_batch_whose_append_fails_halfway_is_never_seen_and_the_next_edit_cuts_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let mut guard: std::sync::MutexGuard<'_, Option<Session>> = vault.session()?;
        guard
            .as_mut()
            .and_then(|session| session.log.as_mut())
            .ok_or("no log")?
            .append = append_until_large;
        drop(guard);
        let failed: Result<Vec<Result<Option<NodeId>, IndexError>>, VaultError> =
            vault.ensure_folder_paths(None, &too_many_for_one_frame());
        let listed: Vec<String> = names(&vault)?;
        let written: u64 = fs::metadata(only_log(&scratch)?)?.len();
        relock(&vault)?;
        let after_unlock: Vec<String> = names(&vault)?;
        vault.create_folder(None, "After")?;
        relock(&vault)?;
        assert!(matches!(failed, Err(VaultError::Internal(_))));
        assert_eq!((listed, after_unlock), (Vec::new(), Vec::new()));
        assert!(written > 100_000);
        assert!(fs::metadata(only_log(&scratch)?)?.len() < 100_000);
        assert_eq!(names(&vault)?, ["After"]);
        Ok(())
    }
    #[test]
    fn changes_too_large_for_one_frame_are_split_over_several() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let paths: Vec<Vec<String>> = too_many_for_one_frame();
        vault.ensure_folder_paths(None, &paths)?;
        relock(&vault)?;
        let log: Log = read_log_file(
            &read_vault_id(&vault)?,
            &device_of(&only_log(&scratch)?).ok_or("no device")?,
            &vault.key()?,
            &only_log(&scratch)?,
        )?;
        assert_eq!(names(&vault)?.len(), 5_000);
        assert!(log.frames.len() > 2);
        Ok(())
    }

    fn read_vault_id(vault: &Vault) -> Result<VaultId, Box<dyn std::error::Error>> {
        let guard: std::sync::MutexGuard<'_, Option<Session>> = vault.session()?;
        let session: &Session = guard.as_ref().ok_or("locked")?;
        Ok(session.log.as_ref().ok_or("no log")?.origin.vault)
    }

    const FAR_AHEAD: Hlc = Hlc {
        millis: u64::MAX,
        counter: u32::MAX,
    };

    /// A log of one frame holding a `DeviceJoin` stamped with each of `stamps`.
    fn log_stamped(stamps: &[Hlc]) -> Log {
        let changes: Vec<Change> = stamps
            .iter()
            .map(|hlc| Change {
                hlc: *hlc,
                op: Op::DeviceJoin,
            })
            .collect();
        Log {
            frames: vec![Frame {
                position: Position {
                    epoch: EPOCH,
                    seq: 1,
                    prev: [0; 32],
                },
                changes,
                continues: false,
                hash: [0; 32],
                length: 0,
            }],
            end: 0,
            torn: false,
            damaged: None,
        }
    }

    #[test]
    fn clock_after_follows_stamps_up_to_the_drift_limit_and_ignores_later_ones() -> TestResult {
        let now: u64 = 1_000;
        let limit: Hlc = Hlc {
            millis: now + crate::oplog::MAX_DRIFT_MILLIS,
            counter: 2,
        };
        let logs: BTreeMap<DeviceId, Log> = BTreeMap::from([
            (
                DeviceId::try_from("a".repeat(64))?,
                log_stamped(&[FAR_AHEAD, Hlc::default()]),
            ),
            (DeviceId::try_from("b".repeat(64))?, log_stamped(&[limit])),
        ]);
        assert_eq!(clock_after(&logs, now), limit);
        Ok(())
    }

    #[test]
    fn edits_go_on_after_another_device_logged_a_change_dated_at_the_end_of_time() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let (vault_id, key): (VaultId, MasterKey) = (read_vault_id(&vault)?, vault.key()?);
        let other: Device = Device::generate()?;
        let change: Change = Change {
            hlc: FAR_AHEAD,
            op: Op::DeviceJoin,
        };
        let batch: Batch<'_> = Batch {
            changes: &[change],
            continues: false,
        };
        let first: Position = Position {
            epoch: EPOCH,
            seq: 1,
            prev: [0; 32],
        };
        let bytes: Vec<u8> = seal_frame(&vault_id, &key, &other.key, &first, &batch)?;
        append_frame(&log_path(vault.root(), &other.id()), 0, &bytes)?;
        relock(&vault)?;
        vault.create_folder(None, "First")?;
        vault.create_folder(None, "Second")?;
        relock(&vault)?;
        assert_eq!(sorted_names(&vault)?, ["First", "Second"]);
        Ok(())
    }

    #[test]
    fn a_change_to_what_is_fixed_at_creation_is_an_internal_error() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let id: NodeId = NodeId::generate()?;
        let mut old: Index = Index::default();
        old.create_folder(id.clone(), None, "A", 1)?;
        let mut new: Index = Index::default();
        new.create_folder(id, None, "A", 2)?;
        let mut guard: std::sync::MutexGuard<'_, Option<Session>> = vault.session()?;
        let session: &mut Session = guard.as_mut().ok_or("locked")?;
        let key: MasterKey = session.key.clone();
        let log: &mut LogSession = session.log.as_mut().ok_or("no log")?;
        assert!(matches!(
            log.record(&key, &old, &new),
            Err(VaultError::Internal(_))
        ));
        Ok(())
    }

    #[test]
    fn unlock_of_a_vault_of_format_2_without_a_devices_folder_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_log_vault(&scratch)?.lock()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::Internal(_))
        ));
        assert!(matches!(vault.nodes(), Err(VaultError::Locked)));
        Ok(())
    }

    #[test]
    fn header_changes_and_the_check_work_in_format_2() -> TestResult {
        const NEW_PASSWORD: &str = "another long passphrase for the logs";
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = as_device(&scratch, "first");
        let recovery_key: zeroize::Zeroizing<String> = vault.create_log_vault(PASSWORD)?;
        vault.unlock(PASSWORD)?;
        vault.create_folder(None, "Kept")?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        let task: Task = Task::new("check");
        vault.check(&task)?;
        vault.lock()?;
        vault.recover_password(&recovery_key, PASSWORD)?;
        vault.unlock(PASSWORD)?;
        assert_eq!(names(&vault)?, ["Kept"]);
        assert_eq!(task.progress()?.failures.len(), 0);
        Ok(())
    }

    #[test]
    fn an_edit_that_changes_nothing_writes_no_frame() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_log_vault(&scratch)?;
        let before: Vec<u8> = fs::read(only_log(&scratch)?)?;
        let refused: Result<Node, VaultError> = vault.rename(&NodeId::generate()?, "x");
        assert!(matches!(
            refused,
            Err(VaultError::Index(IndexError::NotFound))
        ));
        assert_eq!(fs::read(only_log(&scratch)?)?, before);
        Ok(())
    }
}
