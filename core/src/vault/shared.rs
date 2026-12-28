//! A folder shared between people: a vault of format 2 of its own, so its people hold no key of
//! the vault it is listed in. What each may do is in `oplog::Members`. When someone is removed
//! the folder gets a new key, which travels only to those who still take part.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::MutexGuard;

use zeroize::Zeroizing;

use super::devices::Members;
use super::exchange::{ask_roster, parsed, whole_log, whole_logs};
use super::join::{Joined, place_joined};
use super::log_session::{LogSession, roster_of};
use super::{Session, Vault, VaultError};
use crate::crypto::{KdfParams, MasterKey};
use crate::oplog::{
    Device, DeviceId, Devices, Log, Op, Origin, Role, Roster, Standing, VaultId, allows, read_log,
};

/// The secret that opens a shared folder is 32 random bytes, which no guessing finds: a costly
/// derivation would only slow the unlock of a vault with many shared folders.
pub const SHARED_KDF: KdfParams = KdfParams {
    memory_kib: 1024,
    iterations: 1,
    parallelism: 1,
};
/// Most keys a folder may have had: a removal each.
const MOST_KEYS: usize = 1000;

const NOT_SHARED: &str = "That is not a shared folder.";
const ONLY_VIEW: &str = "You can only view this folder.";
const NO_PLACE: &str = "You no longer take part in this folder.";
const ONLY_OWNERS: &str = "Only an owner of the folder can do that.";
const ONLY_FIRST_OWNER: &str = "Only the person who made the folder can change its owners.";
const FIRST_OWNER: &str = "The person who made the folder always owns it.";
const WAS_REMOVED: &str =
    "That person was removed from the folder. Invite them again to let them back in.";
const UNKNOWN: &str = "That person does not take part in the folder.";
const KEY_NOT_HERE: &str =
    "The folder has a new key that has not arrived yet. Try again once it is up to date.";
const TOO_MANY_KEYS: &str =
    "Too many people were removed from this folder. Make a new one and move the files there.";
const BAD_NAME: &str = "Choose another name for the folder.";
const NOT_A_FOLDER: &str = "The other device sent a folder this Fortress cannot open.";
const KEYS_SPENT: &str = "You have removed as many people as one person can. Ask the person who made the folder to remove this one.";
const FULL: &str =
    "You have made as many changes as this folder can hold. Make a new one for what comes next.";
const KEPT_ENTRIES: u64 = 1000;
const KEPT_BYTES: u64 = 8 * 1024 * 1024;
const NOT_ALLOWED: &str = "Your role in this folder does not allow that.";

/// What someone let in starts from. The keys are in the clear: it travels only on a connection
/// whose other end the user confirmed.
pub struct SharedFiles {
    pub vault: VaultId,
    pub genesis: DeviceId,
    /// Every key of the folder (`MasterKey::to_wire`).
    pub keys: Zeroizing<Vec<u8>>,
    /// The log of the device that made the folder.
    pub log: Vec<u8>,
}

/// An open shared folder, as this device sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFolder {
    pub id: VaultId,
    pub name: Option<String>,
    /// What the user may do; `None` once removed.
    pub role: Option<Role>,
}

fn rejected<T>(reason: &str) -> Result<T, VaultError> {
    Err(VaultError::Rejected(reason.to_owned()))
}

/// False when the others would refuse a log with `more` changes. Some room is kept, so that an owner
/// can always remove someone.
fn has_room(session: &LogSession, more: u64) -> bool {
    session.entries().saturating_add(more) <= EDITOR_LIMIT.entries - KEPT_ENTRIES
        && session.own_log().1 <= EDITOR_LIMIT.bytes - KEPT_BYTES
}

/// Refuses `ops` that the others would leave out, before they are written here.
pub(super) fn require_allowed(
    session: &mut LogSession,
    key: &MasterKey,
    ops: &[Op],
) -> Result<(), VaultError> {
    let own: DeviceId = session.device_id();
    let (role, leading): (Option<Role>, Option<MasterKey>) = ask_roster(session, key, |roster| {
        (roster.role(&own), key.led_by(roster.folder_key()))
    })?;
    let Some(role) = role else {
        return rejected(NO_PLACE);
    };
    if role == Role::Viewer {
        return rejected(ONLY_VIEW);
    }
    if !ops.iter().all(Op::is_about_devices) && !has_room(session, ops.len() as u64) {
        return rejected(FULL);
    }
    if !ops.iter().all(|op| allows(role, op)) {
        return rejected(if role == Role::Owner {
            NOT_ALLOWED
        } else {
            ONLY_OWNERS
        });
    }
    if leading.is_some_and(|leading| leading.is_same(key)) {
        Ok(())
    } else {
        rejected(KEY_NOT_HERE)
    }
}

/// `offered` keys that an owner named, as `roster` tells, and `key` does not hold yet. No other is
/// ever used, so what another person sends cannot fill the folder with keys.
pub(super) fn announced(
    key: &MasterKey,
    offered: &[MasterKey],
    roster: impl FnOnce() -> Roster,
) -> Vec<MasterKey> {
    let held: Vec<MasterKey> = key.folder_keys();
    let mut new: Vec<MasterKey> = offered
        .iter()
        .filter(|offer| !held.iter().any(|key| key.is_same(offer)))
        .cloned()
        .collect();
    if !new.is_empty() {
        let roster: Roster = roster();
        new.retain(|offer| roster.names_key(&offer.folder_key_name()));
    }
    new
}

/// Most that the log of one person may hold. Its people do not all trust each other, and
/// every log is read into memory: a longer one could make Fortress run out of it.
#[derive(Clone, Copy)]
pub(super) struct LogLimit {
    pub bytes: u64,
    pub entries: u64,
}

/// Above a hundred thousand files, their changes included.
pub(super) const EDITOR_LIMIT: LogLimit = LogLimit {
    bytes: 64 * 1024 * 1024,
    entries: 200_000,
};
/// Someone who never could change anything only ever says their name.
const VIEWER_LIMIT: LogLimit = LogLimit {
    bytes: 1024 * 1024,
    entries: 1000,
};

pub(super) const fn log_limit(has_edited: bool) -> LogLimit {
    if has_edited {
        EDITOR_LIMIT
    } else {
        VIEWER_LIMIT
    }
}

pub(super) fn entry_count(log: &Log) -> u64 {
    log.frames
        .iter()
        .map(|frame| frame.changes.len() as u64)
        .sum()
}

/// Refuses a change of `device` that this one, of role `own`, has no right to make.
fn require_over(members: &Members, log: &LogSession, device: &DeviceId) -> Result<(), VaultError> {
    let own: DeviceId = log.device_id();
    if members.roster.role(&own) != Some(Role::Owner) {
        return rejected(ONLY_OWNERS);
    }
    if *device == log.origin().genesis {
        return rejected(FIRST_OWNER);
    }
    if members.roster.role(device) == Some(Role::Owner) && own != log.origin().genesis {
        return rejected(ONLY_FIRST_OWNER);
    }
    Ok(())
}

/// How many entries of the log of `device` are here: what a new role or a removal leaves as it is.
fn entries_here(members: &Members, device: &DeviceId) -> u64 {
    members.logs.get(device).map_or(0, entry_count)
}

impl Vault {
    /// Makes `id`, an empty shared folder named `name`, which `secret` opens, and leaves it locked.
    /// This device is its first owner.
    pub fn create_shared(&self, id: VaultId, secret: &str, name: &str) -> Result<(), VaultError> {
        let naming: Op = Op::FolderName {
            name: name.to_owned(),
        };
        if !naming.is_valid() {
            return rejected(BAD_NAME);
        }
        let key: MasterKey = new_ring(&[MasterKey::generate()?])?;
        self.start_log_vault(id, &key, vec![naming], |origin| {
            self.write_folder_header(secret, &key, origin)
        })
    }

    /// Runs `action` on the open shared folder with who takes part in it. The header stays locked
    /// meanwhile, as the folder's keys are in it.
    fn with_folder<T>(
        &self,
        action: impl FnOnce(&mut LogSession, &mut MasterKey, &Members) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        self.while_syncable(|log, key, _| {
            if !log.origin().is_shared {
                return rejected(NOT_SHARED);
            }
            let members: Members = Members::read(log, key)?;
            action(log, key, &members)
        })
    }

    /// True when the open vault is a shared folder.
    pub fn is_shared(&self) -> Result<bool, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        Ok(session
            .log
            .as_ref()
            .is_some_and(|log| log.origin().is_shared))
    }

    pub fn shared_folder(&self) -> Result<SharedFolder, VaultError> {
        self.while_syncable(|log, key, _| {
            let (id, own): (VaultId, DeviceId) = (log.origin().vault, log.device_id());
            if !log.origin().is_shared {
                return rejected(NOT_SHARED);
            }
            ask_roster(log, key, |roster| SharedFolder {
                id,
                name: roster.folder_name().map(str::to_owned),
                role: roster.role(&own),
            })
        })
    }

    pub fn rename_shared_folder(&self, name: &str) -> Result<(), VaultError> {
        let op: Op = Op::FolderName {
            name: name.to_owned(),
        };
        if !op.is_valid() {
            return rejected(BAD_NAME);
        }
        self.with_folder(|log, key, _| {
            require_allowed(log, key, std::slice::from_ref(&op))?;
            log.append_after_opening(key, vec![op])
        })
    }

    /// Gives `device` a role from now on, letting it in when it has none: what it did so far
    /// stays. A device that was removed joins again as another one.
    pub fn grant(&self, device: &DeviceId, role: Role) -> Result<(), VaultError> {
        self.with_folder(|log, key, members| {
            require_over(members, log, device)?;
            if role == Role::Owner && log.device_id() != log.origin().genesis {
                return rejected(ONLY_FIRST_OWNER);
            }
            if members.roster.standing(device) == Standing::Removed {
                return rejected(WAS_REMOVED);
            }
            if device.verifying_key().is_none() {
                return rejected(UNKNOWN);
            }
            if members.roster.role(device) == Some(role) {
                return Ok(());
            }
            let grant: Op = Op::Grant {
                device: device.clone(),
                role,
                after_seq: entries_here(members, device),
                turn: members.roster.next_turn(),
            };
            log.append_after_opening(key, vec![grant])
        })
    }

    /// Removes `device` for good and gives the folder a new key, which it never gets. It keeps
    /// what it received until then.
    pub fn remove_member(&self, device: &DeviceId) -> Result<(), VaultError> {
        self.with_folder(|log, key, members| {
            require_over(members, log, device)?;
            match members.roster.standing(device) {
                Standing::Removed => return Ok(()),
                Standing::Creator | Standing::Waiting => return rejected(UNKNOWN),
                Standing::Approved => {}
            }
            if members.roster.has_spent_its_keys(&log.device_id()) {
                return rejected(KEYS_SPENT);
            }
            let removal: Op = Op::DeviceRemove {
                device: device.clone(),
                last_seq: entries_here(members, device),
            };
            self.change_key(log, key, &members.roster, Some((device, removal)))
        })
    }

    /// Gives the folder a new key when someone removed may hold the one in use; true when it did.
    /// Only an owner can: on another device this does nothing.
    pub fn renew_folder_key(&self) -> Result<bool, VaultError> {
        self.with_folder(|log, key, members| {
            let own: DeviceId = log.device_id();
            let may_change: bool = members.roster.role(&own) == Some(Role::Owner)
                && !members.roster.has_spent_its_keys(&own);
            if !may_change || !members.roster.needs_new_key() {
                return Ok(false);
            }
            self.change_key(log, key, &members.roster, None)?;
            Ok(true)
        })
    }

    /// Writes `removal` and the new key's name in one batch, still sealed with the former key. The
    /// new key is in the header first: a stop in between leaves one key too many, never a folder
    /// written with a lost one.
    fn change_key(
        &self,
        log: &mut LogSession,
        key: &mut MasterKey,
        roster: &Roster,
        removal: Option<(&DeviceId, Op)>,
    ) -> Result<(), VaultError> {
        let next: MasterKey = MasterKey::generate()?;
        let ring: MasterKey = self.keep_keys(key, std::slice::from_ref(&next))?;
        let mut without: BTreeSet<DeviceId> = roster.removed().keys().cloned().collect();
        let mut ops: Vec<Op> = Vec::new();
        if let Some((device, removal)) = removal {
            without.insert(device.clone());
            ops.push(removal);
        }
        let name: String = next.folder_key_name();
        ops.push(Op::KeyChange {
            name: name.clone(),
            turn: roster.next_turn(),
            without,
        });
        log.append_after_opening(key, ops)?;
        *key = ring.led_by(Some(&name)).unwrap_or(ring);
        Ok(())
    }

    /// `key` able to read with `more` too, once the header holds them. The caller holds the
    /// header lock.
    pub(super) fn keep_keys(
        &self,
        key: &MasterKey,
        more: &[MasterKey],
    ) -> Result<MasterKey, VaultError> {
        let ring: MasterKey = more
            .iter()
            .fold(key.clone(), |ring, key| ring.joined_by(key));
        if ring.folder_keys().len() > MOST_KEYS {
            return rejected(TOO_MANY_KEYS);
        }
        self.write_folder_keys(&ring)?;
        Ok(ring)
    }

    /// Every key of the folder, for a device that takes part in it.
    pub fn folder_keys(&self) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        self.while_syncable(|_, key, _| Ok(MasterKey::to_wire(&key.folder_keys())))
    }

    /// Takes keys another device gave (`folder_keys`). Each waits until the log of someone who
    /// takes part names it.
    pub fn offer_folder_keys(&self, wire: &[u8]) -> Result<(), VaultError> {
        let Some(keys): Option<Vec<MasterKey>> =
            MasterKey::from_wire(wire).filter(|keys| keys.len() <= MOST_KEYS)
        else {
            return rejected(NOT_A_FOLDER);
        };
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        self.while_syncable(|log, key, _| {
            let held: Vec<MasterKey> = key.folder_keys();
            if keys
                .iter()
                .all(|new| held.iter().any(|key| key.is_same(new)))
            {
                return Ok(());
            }
            let logs: BTreeMap<DeviceId, Log> = parsed(whole_logs(log, key)?);
            let named: Vec<MasterKey> = announced(key, &keys, || roster_of(log.origin(), &logs));
            if !named.is_empty() {
                *key = self.keep_keys(key, &named)?;
                *key = log.leading(key);
            }
            log.offer(keys);
            Ok(())
        })
    }

    /// Lets `guest` in with `role`, and returns what it starts from.
    pub fn let_into_folder(&self, guest: &DeviceId, role: Role) -> Result<SharedFiles, VaultError> {
        self.grant(guest, role)?;
        self.while_syncable(|log, key, _| {
            let origin: Origin = log.origin().clone();
            let (mut bytes, first): (Vec<u8>, Log) = whole_log(log, key, &origin.genesis)?;
            bytes.truncate(usize::try_from(first.end).map_err(anyhow::Error::from)?);
            Ok(SharedFiles {
                vault: origin.vault,
                genesis: origin.genesis,
                keys: MasterKey::to_wire(&key.folder_keys()),
                log: bytes,
            })
        })
    }

    /// Makes at `root`, which must not exist, the shared folder `files` start, which `secret`
    /// opens, for `device`, whose key goes into `devices`. Refused unless `host`, which gave them,
    /// owns the folder. Nothing is left when it fails.
    pub fn write_shared(
        root: &Path,
        files: &SharedFiles,
        host: &DeviceId,
        device: &Device,
        devices: &Devices,
        secret: &str,
    ) -> Result<Joined, VaultError> {
        let origin: Origin = Origin {
            vault: files.vault,
            genesis: files.genesis.clone(),
            is_shared: true,
        };
        let keys: Vec<MasterKey> = MasterKey::from_wire(&files.keys)
            .filter(|keys| !keys.is_empty() && keys.len() <= MOST_KEYS)
            .ok_or_else(|| VaultError::Rejected(NOT_A_FOLDER.to_owned()))?;
        let ring: MasterKey = new_ring(&keys)?;
        require_owner(&origin, &ring, &files.log, host)?;
        let made: Self = Self::new(root.to_path_buf(), SHARED_KDF);
        place_joined(root, &origin, &files.log, device, devices, || {
            made.write_folder_header(secret, &ring, &origin)
        })
    }
}

fn new_ring(keys: &[MasterKey]) -> Result<MasterKey, VaultError> {
    MasterKey::of_folder(&MasterKey::generate()?, keys)
        .ok_or_else(|| VaultError::Rejected(NOT_A_FOLDER.to_owned()))
}

fn require_owner(
    origin: &Origin,
    key: &MasterKey,
    log: &[u8],
    host: &DeviceId,
) -> Result<(), VaultError> {
    if log.len() as u64 > EDITOR_LIMIT.bytes {
        return rejected(NOT_A_FOLDER);
    }
    let read: Option<Log> = read_log(&origin.vault, &origin.genesis, key, log)
        .ok()
        .filter(|log| log.damaged.is_none() && !log.torn);
    let Some(first): Option<Log> = read else {
        return rejected(NOT_A_FOLDER);
    };
    let logs: BTreeMap<DeviceId, Log> = BTreeMap::from([(origin.genesis.clone(), first)]);
    if roster_of(origin, &logs).role(host) == Some(Role::Owner) {
        Ok(())
    } else {
        rejected(NOT_A_FOLDER)
    }
}

/// Removes a shared folder from this device, whose vault must be locked: the others keep theirs.
pub fn forget_shared(root: &Path, devices: &Devices, id: &VaultId) -> Result<(), VaultError> {
    devices.forget(id)?;
    Ok(fs::remove_dir_all(root)?)
}

#[cfg(test)]
mod tests;
