//! The devices of a vault of format 2: which ones its creator approved, which ones it or an
//! approved device removed, and what each calls itself. An approval does not decide which logs in the vault folder count, as whoever has
//! the folder and the password can change it anyway: it decides whose changes travel to the
//! other devices.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::anyhow;
use zeroize::Zeroizing;

use super::log_session::{LogSession, log_key, read_logs, roster_of};
use super::rollback::Tracked;
use super::{Session, Vault, VaultError};
use crate::crypto::MasterKey;
use crate::oplog::{DeviceId, Log, Op, Role, Roster, Standing, read_log_file};

const NO_DEVICES: &str = "Upgrade the vault before adding devices to it.";
const NOT_THE_CREATOR: &str = "Only the device that created the vault can approve devices. If that device is lost, run Re-key Vault on this one: it takes over that role.";
const FOR_ONE_PERSON: &str = "The people of a shared folder are managed under People.";
const NOT_ADDED: &str = "This device was not added to the vault, so it cannot change others.";
const NOT_NAMED: &str = "That device is not in the vault, so it cannot be renamed.";
const ITSELF: &str = "A device cannot remove itself. Remove it from another one.";
const NO_DEVICE_ID: &str = "That is not the id of a device.";
const REMOVED: &str = "That device was removed from the vault. It must join again as a new device.";
const IS_THE_CREATOR: &str = "The device that created the vault cannot be removed.";
const LOG_NOT_WHOLE: &str = "The changes of that device cannot all be read now, and removing it would lose them. Try again, or restore its log from a backup. To shut it out at once, run Re-key Vault.";
const UNKNOWN: &str = "The vault does not know that device.";
const BAD_NAME: &str = "Choose a name of 1 to 64 characters on one line.";

/// A device of the vault, as the logs in the vault folder tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownDevice {
    pub id: DeviceId,
    /// What the device is called; `None` before it has a name.
    pub name: Option<String>,
    pub standing: Standing,
    /// What its user may do in a shared folder; `None` in a vault of one person.
    pub role: Option<Role>,
    /// This is the device the vault is open on.
    pub is_this_one: bool,
}

/// The logs of an open vault, and who counts in them.
pub(super) struct Members {
    pub roster: Roster,
    pub logs: BTreeMap<DeviceId, Log>,
}

impl Members {
    pub fn read(log: &LogSession, key: &MasterKey) -> Result<Self, VaultError> {
        let root: &Path = log
            .folder()
            .parent()
            .ok_or_else(|| VaultError::Internal(anyhow!("the log folder is in no folder")))?;
        let logs: BTreeMap<DeviceId, Log> = read_logs(root, &log.origin().vault, &log_key(key))?;
        Ok(Self {
            roster: roster_of(log.origin(), &logs),
            logs,
        })
    }
}

/// How many entries the log of `device` holds, 0 without a log. Refused unless the log is read
/// whole: a removal at a lower number would cut the others for good.
fn last_seq(log: &LogSession, key: &MasterKey, device: &DeviceId) -> Result<u64, VaultError> {
    let path: PathBuf = log.file_of(device);
    match read_log_file(&log.origin().vault, device, &log_key(key), &path) {
        Ok(theirs) if theirs.damaged.is_none() => Ok(theirs
            .frames
            .iter()
            .map(|frame| frame.changes.len() as u64)
            .sum()),
        _ => rejected(LOG_NOT_WHOLE),
    }
}

/// What this device last called itself in the logs of `log`.
pub(super) fn own_name(log: &LogSession, key: &MasterKey) -> Result<Option<String>, VaultError> {
    let members: Members = Members::read(log, key)?;
    Ok(members.roster.name(&log.device_id()).map(str::to_owned))
}

fn rejected<T>(reason: &str) -> Result<T, VaultError> {
    Err(VaultError::Rejected(reason.to_owned()))
}

/// Refused unless this device may remove and rename others.
fn require_added(log: &LogSession, members: &Members) -> Result<(), VaultError> {
    if log.origin().is_shared {
        return rejected(FOR_ONE_PERSON);
    }
    match members.roster.standing(&log.device_id()) {
        Standing::Creator | Standing::Approved => Ok(()),
        Standing::Waiting | Standing::Removed => rejected(NOT_ADDED),
    }
}

impl Vault {
    /// Runs `action` with this device's log, the vault key and the devices of the open vault.
    fn with_members<T>(
        &self,
        action: impl FnOnce(&mut LogSession, &MasterKey, &Members) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        let Some(log): Option<&mut LogSession> = session.log.as_mut() else {
            return rejected(NO_DEVICES);
        };
        let members: Members = Members::read(log, &session.key)?;
        action(log, &session.key, &members)
    }

    /// The id of this device in the open vault.
    pub fn device_id(&self) -> Result<DeviceId, VaultError> {
        self.with_log(|log| Ok(log.device_id()))
    }

    /// True on the device that created the vault, which alone approves and removes others.
    pub fn is_creator(&self) -> Result<bool, VaultError> {
        self.with_log(|log| Ok(log.device_id() == log.origin().genesis))
    }

    /// The secret key of this device, which proves to the others who it is on the network. A
    /// device that never wrote to the vault, and did not join it (`write_joined`), gets another
    /// one at its next unlock.
    pub fn device_secret(&self) -> Result<Zeroizing<[u8; 32]>, VaultError> {
        self.with_log(|log| Ok(log.secret()))
    }

    fn with_log<T>(
        &self,
        action: impl FnOnce(&LogSession) -> Result<T, VaultError>,
    ) -> Result<T, VaultError> {
        let guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &Session = guard.as_ref().ok_or(VaultError::Locked)?;
        session
            .log
            .as_ref()
            .map_or_else(|| rejected(NO_DEVICES), action)
    }

    /// Every device that wrote to the vault, or that was approved or removed, and this one, in
    /// the order of their ids.
    pub fn known_devices(&self) -> Result<Vec<KnownDevice>, VaultError> {
        self.with_members(|log, _, members| {
            let own: DeviceId = log.device_id();
            let mut ids: Vec<DeviceId> = members.roster.devices().cloned().collect();
            ids.extend(members.logs.keys().cloned());
            ids.push(own.clone());
            ids.sort();
            ids.dedup();
            Ok(ids
                .into_iter()
                .map(|id| KnownDevice {
                    name: if log.origin().is_shared && id != own {
                        members.roster.told_name(&id)
                    } else {
                        members.roster.name(&id).map(str::to_owned)
                    },
                    standing: members.roster.standing(&id),
                    role: members.roster.role(&id),
                    is_this_one: id == own,
                    id,
                })
                .collect())
        })
    }

    /// Lets the changes of `device` reach the other devices. It may be one that wrote nothing yet.
    /// Approving it again changes nothing.
    pub fn approve_device(&self, device: &DeviceId) -> Result<(), VaultError> {
        self.with_members(|log, key, members| {
            if log.device_id() != log.origin().genesis || log.origin().is_shared {
                return rejected(NOT_THE_CREATOR);
            }
            if device.verifying_key().is_none() {
                return rejected(NO_DEVICE_ID);
            }
            match members.roster.standing(device) {
                Standing::Creator | Standing::Approved => Ok(()),
                Standing::Removed => rejected(REMOVED),
                Standing::Waiting => {
                    let device: DeviceId = device.clone();
                    log.append(&log_key(key), vec![Op::DeviceAdd { device, name: None }])
                }
            }
        })
    }

    /// Removes `device` for good: what it changed so far stays, nothing it changes later counts.
    /// It keeps the files and the vault key it has: only a re-key makes that key useless. The
    /// creator and the devices it approved may do so, but never to the creator.
    pub fn remove_device(&self, device: &DeviceId) -> Result<(), VaultError> {
        self.with_members(|log, key, members| {
            require_added(log, members)?;
            let own: DeviceId = log.device_id();
            match members.roster.standing(device) {
                Standing::Creator => rejected(IS_THE_CREATOR),
                _ if *device == own => rejected(ITSELF),
                Standing::Removed => Ok(()),
                Standing::Waiting if !members.logs.contains_key(device) => rejected(UNKNOWN),
                Standing::Waiting | Standing::Approved => {
                    let remove: Op = Op::DeviceRemove {
                        device: device.clone(),
                        last_seq: last_seq(log, key, device)?,
                    };
                    log.append_after_opening(&log_key(key), vec![remove])?;
                    if key.previous().is_none() {
                        // From here, a copy of this log without the removal is told as older.
                        if own == log.origin().genesis {
                            self.record_generation(key, Tracked::CreatorLog, log.head_seq());
                        } else {
                            self.record_log(key, &own, log.head_seq());
                        }
                    }
                    Ok(())
                }
            }
        })
    }

    /// Changes what this device calls itself.
    pub fn rename_this_device(&self, name: &str) -> Result<(), VaultError> {
        let op: Op = Op::DeviceName {
            name: name.trim().to_owned(),
        };
        if !op.is_valid() {
            return rejected(BAD_NAME);
        }
        self.with_members(|log, key, _| log.append_after_opening(&log_key(key), vec![op]))
    }

    /// Changes what `device`, which takes part in the vault, is called on every device.
    pub fn rename_device(&self, device: &DeviceId, name: &str) -> Result<(), VaultError> {
        if self.device_id()? == *device {
            return self.rename_this_device(name);
        }
        let op: Op = Op::DeviceAdd {
            device: device.clone(),
            name: Some(name.trim().to_owned()),
        };
        if !op.is_valid() {
            return rejected(BAD_NAME);
        }
        self.with_members(|log, key, members| {
            require_added(log, members)?;
            match members.roster.standing(device) {
                Standing::Creator | Standing::Approved => {
                    log.append_after_opening(&log_key(key), vec![op])
                }
                // The creator would let it in by naming it.
                Standing::Waiting | Standing::Removed => rejected(NOT_NAMED),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::Device;
    use crate::task::Task;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult};
    use crate::vault::tests::names;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    /// The vault in `scratch` as the device named `name` sees it.
    fn as_device(scratch: &ScratchDir, name: &str) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF)
            .with_devices(scratch.0.join(name))
            .with_device_name(name.to_owned())
    }

    /// A vault upgraded by device "first", with a folder made there by device "second". Both
    /// are locked.
    fn shared(scratch: &ScratchDir) -> Fallible<(Vault, Vault, DeviceId)> {
        let first: Vault = as_device(scratch, "first");
        first.create(PASSWORD)?;
        first.upgrade()?;
        first.lock()?;
        let second: Vault = as_device(scratch, "second");
        second.unlock(PASSWORD)?;
        second.create_folder(None, "By the second")?;
        let id: DeviceId = this_one(&second)?.id;
        second.lock()?;
        Ok((first, second, id))
    }

    fn this_one(vault: &Vault) -> Fallible<KnownDevice> {
        Ok(vault
            .known_devices()?
            .into_iter()
            .find(|device| device.is_this_one)
            .ok_or("this device is not listed")?)
    }

    /// Name and standing of each device, sorted by name.
    fn listed(vault: &Vault) -> Fallible<Vec<(String, Standing)>> {
        let mut devices: Vec<(String, Standing)> = vault
            .known_devices()?
            .into_iter()
            .map(|device| (device.name.unwrap_or_default(), device.standing))
            .collect();
        devices.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(devices)
    }

    fn reason(result: Result<(), VaultError>) -> String {
        match result {
            Err(VaultError::Rejected(reason)) => reason,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_second_device_waits_until_the_creator_approves_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let before: Vec<(String, Standing)> = listed(&first)?;
        first.approve_device(&second_id)?;
        let log_size = |vault: &Vault| -> Fallible<u64> {
            let own: DeviceId = this_one(vault)?.id;
            Ok(std::fs::metadata(crate::oplog::log_path(vault.root(), &own))?.len())
        };
        let once: u64 = log_size(&first)?;
        first.approve_device(&second_id)?;
        let twice: u64 = log_size(&first)?;
        first.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(
            before,
            [
                ("first".to_owned(), Standing::Creator),
                ("second".to_owned(), Standing::Waiting)
            ]
        );
        assert_eq!(once, twice);
        assert_eq!(listed(&first)?[1].1, Standing::Approved);
        // Waiting or not, what it did in this folder shows.
        assert_eq!(names(&first)?, ["By the second"]);
        Ok(())
    }

    #[test]
    fn a_device_that_wrote_nothing_yet_can_be_approved() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, _): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let coming: DeviceId = Device::generate()?.id();
        let unknown: String = reason(first.remove_device(&coming));
        first.approve_device(&coming)?;
        let approved: Option<Standing> = first
            .known_devices()?
            .into_iter()
            .find(|device| device.id == coming)
            .map(|device| device.standing);
        assert_eq!(unknown, UNKNOWN);
        assert_eq!(approved, Some(Standing::Approved));
        Ok(())
    }

    #[test]
    fn a_removed_device_keeps_its_changes_and_comes_back_only_as_a_new_one_that_waits() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        first.approve_device(&second_id)?;
        first.remove_device(&second_id)?;
        let again: String = reason(first.approve_device(&second_id));
        first.lock()?;
        second.unlock(PASSWORD)?;
        second.create_folder(None, "After the removal")?;
        let back: KnownDevice = this_one(&second)?;
        second.lock()?;
        first.unlock(PASSWORD)?;
        let mut seen: Vec<String> = names(&first)?;
        seen.sort();
        assert_eq!(again, REMOVED);
        assert_ne!(back.id, second_id);
        assert_eq!(back.standing, Standing::Waiting);
        // Edits made in this folder are never dropped silently.
        assert_eq!(seen, ["After the removal", "By the second"]);
        Ok(())
    }

    #[test]
    fn an_approved_device_removes_another_but_neither_the_creator_nor_itself() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        let third: Vault = as_device(&scratch, "third");
        third.unlock(PASSWORD)?;
        third.rename_this_device("third")?;
        let third_id: DeviceId = this_one(&third)?.id;
        third.lock()?;
        first.unlock(PASSWORD)?;
        let first_id: DeviceId = this_one(&first)?.id;
        first.approve_device(&second_id)?;
        first.approve_device(&third_id)?;
        first.lock()?;
        third.unlock(PASSWORD)?;
        let refused: [String; 2] = [&first_id, &third_id].map(|id| reason(third.remove_device(id)));
        third.remove_device(&second_id)?;
        third.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(refused, [IS_THE_CREATOR, ITSELF]);
        assert_eq!(
            listed(&first)?,
            [
                ("first".to_owned(), Standing::Creator),
                ("second".to_owned(), Standing::Removed),
                ("third".to_owned(), Standing::Approved)
            ]
        );
        // What it did before stays.
        assert_eq!(names(&first)?, ["By the second"]);
        Ok(())
    }

    #[test]
    fn a_waiting_device_approves_and_removes_none_and_the_creator_cannot_be_removed() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let first_id: DeviceId = this_one(&first)?.id;
        let itself: String = reason(first.remove_device(&first_id));
        first.lock()?;
        second.unlock(PASSWORD)?;
        let refusals: [String; 2] = [
            reason(second.approve_device(&second_id)),
            reason(second.remove_device(&first_id)),
        ];
        assert_eq!(itself, IS_THE_CREATOR);
        assert_eq!(refusals, [NOT_THE_CREATOR, NOT_ADDED]);
        Ok(())
    }

    #[test]
    fn a_rekey_on_another_device_makes_it_the_creator_and_forgets_the_others() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, second, _): (Vault, Vault, DeviceId) = shared(&scratch)?;
        second.unlock(PASSWORD)?;
        second.begin_rekey(PASSWORD)?;
        second.rekey(&Task::new("rekey"))?;
        let coming: DeviceId = Device::generate()?.id();
        assert_eq!(listed(&second)?, [("second".to_owned(), Standing::Creator)]);
        second.approve_device(&coming)?;
        assert_eq!(second.known_devices()?.len(), 2);
        Ok(())
    }

    fn log_of(vault: &Vault, device: &DeviceId) -> PathBuf {
        crate::oplog::log_path(vault.root(), device)
    }

    /// Flips a bit near the end of `path`, in its last frame; returns the bytes it had.
    fn damage(path: &Path) -> Fallible<Vec<u8>> {
        let whole: Vec<u8> = std::fs::read(path)?;
        let mut bytes: Vec<u8> = whole.clone();
        *bytes.last_mut().ok_or("empty log")? ^= 1;
        std::fs::write(path, bytes)?;
        Ok(whole)
    }

    #[test]
    fn a_device_whose_log_is_damaged_is_not_removed_and_loses_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        first.approve_device(&second_id)?;
        let log: PathBuf = log_of(&first, &second_id);
        let whole: Vec<u8> = damage(&log)?;
        let refused: String = reason(first.remove_device(&second_id));
        std::fs::write(&log, whole)?;
        first.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(refused, LOG_NOT_WHOLE);
        assert_eq!(names(&first)?, ["By the second"]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_device_whose_log_another_program_holds_is_not_removed() -> TestResult {
        use crate::testing::{SHARE_NOTHING, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        first.approve_device(&second_id)?;
        let held: std::fs::File = hold_open(&log_of(&first, &second_id), SHARE_NOTHING)?;
        let refused: String = reason(first.remove_device(&second_id));
        drop(held);
        first.remove_device(&second_id)?;
        first.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(refused, LOG_NOT_WHOLE);
        assert_eq!(names(&first)?, ["By the second"]);
        Ok(())
    }

    #[test]
    fn damage_to_the_removal_does_not_approve_the_device_again_nor_lose_its_edits() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let first_id: DeviceId = this_one(&first)?.id;
        first.approve_device(&second_id)?;
        first.remove_device(&second_id)?;
        first.lock()?;
        let creator_log: PathBuf = log_of(&first, &first_id);
        let whole: Vec<u8> = damage(&creator_log)?;
        second.unlock(PASSWORD)?;
        let standings: Vec<Standing> = second
            .known_devices()?
            .into_iter()
            .filter(|device| device.id != first_id)
            .map(|device| device.standing)
            .collect();
        second.create_folder(None, "After")?;
        second.lock()?;
        std::fs::write(&creator_log, whole)?;
        second.unlock(PASSWORD)?;
        let mut seen: Vec<String> = names(&second)?;
        seen.sort();
        assert_eq!(standings, [Standing::Waiting, Standing::Waiting]);
        assert_eq!(seen, ["After", "By the second"]);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_fails_while_the_log_of_the_creator_cannot_be_read() -> TestResult {
        use crate::testing::{SHARE_NOTHING, hold_open};
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let first_id: DeviceId = this_one(&first)?.id;
        first.lock()?;
        let held: std::fs::File = hold_open(&log_of(&first, &first_id), SHARE_NOTHING)?;
        let refused: bool = second.unlock(PASSWORD).is_err() && first.unlock(PASSWORD).is_err();
        drop(held);
        second.unlock(PASSWORD)?;
        assert!(refused);
        assert_eq!(this_one(&second)?.id, second_id);
        second.lock()?;
        first.unlock(PASSWORD)?;
        assert_eq!(this_one(&first)?.standing, Standing::Creator);
        Ok(())
    }

    #[test]
    fn devices_approved_and_removed_during_a_rekey_are_so_at_the_next_unlock() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        let coming: DeviceId = Device::generate()?.id();
        first.unlock(PASSWORD)?;
        first.begin_rekey(PASSWORD)?;
        first.approve_device(&coming)?;
        first.remove_device(&second_id)?;
        first.lock()?;
        first.unlock(PASSWORD)?;
        let standing = |id: &DeviceId| -> Fallible<Option<Standing>> {
            let found = first.known_devices()?.into_iter().find(|one| one.id == *id);
            Ok(found.map(|device| device.standing))
        };
        assert_eq!(standing(&coming)?, Some(Standing::Approved));
        assert_eq!(standing(&second_id)?, Some(Standing::Removed));
        assert_eq!(names(&first)?, ["By the second"]);
        Ok(())
    }

    #[test]
    fn a_chosen_name_stays_through_a_rekey_and_a_new_log() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        second.unlock(PASSWORD)?;
        second.rename_this_device("Laptop")?;
        second.lock()?;
        first.unlock(PASSWORD)?;
        first.remove_device(&second_id)?;
        first.lock()?;
        second.unlock(PASSWORD)?;
        second.create_folder(None, "New log")?;
        let after_new_log: Option<String> = this_one(&second)?.name;
        second.begin_rekey(PASSWORD)?;
        second.rekey(&Task::new("rekey"))?;
        assert_eq!(after_new_log.as_deref(), Some("Laptop"));
        assert_eq!(this_one(&second)?.name.as_deref(), Some("Laptop"));
        Ok(())
    }

    #[test]
    fn a_name_a_log_may_not_hold_is_left_out() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = as_device(&scratch, "first").with_device_name("two\nlines".to_owned());
        vault.create(PASSWORD)?;
        vault.create_folder(None, "Kept")?;
        vault.upgrade()?;
        assert_eq!(this_one(&vault)?.name, None);
        assert_eq!(names(&vault)?, ["Kept"]);
        Ok(())
    }

    #[test]
    fn a_device_changes_its_name_even_before_it_changed_anything() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, _, _): (Vault, Vault, DeviceId) = shared(&scratch)?;
        let third: Vault = as_device(&scratch, "third");
        third.unlock(PASSWORD)?;
        let nameless: Option<String> = this_one(&third)?.name;
        third.rename_this_device("  Desk device ")?;
        let refused: [String; 3] =
            ["", "two\nlines", &"x".repeat(65)].map(|name| reason(third.rename_this_device(name)));
        third.lock()?;
        first.unlock(PASSWORD)?;
        let seen: Vec<String> = listed(&first)?.into_iter().map(|(name, _)| name).collect();
        assert_eq!(nameless, None);
        assert_eq!(refused, [BAD_NAME, BAD_NAME, BAD_NAME]);
        assert_eq!(seen, ["Desk device", "first", "second"]);
        Ok(())
    }

    #[test]
    fn devices_of_the_vault_rename_each_other_but_not_one_that_waits() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (first, second, second_id): (Vault, Vault, DeviceId) = shared(&scratch)?;
        first.unlock(PASSWORD)?;
        let first_id: DeviceId = this_one(&first)?.id;
        let waiting: String = reason(first.rename_device(&second_id, "Laptop"));
        let still_waits: Standing = listed(&first)?[1].1;
        first.approve_device(&second_id)?;
        first.rename_device(&second_id, " Laptop ")?;
        let bad: String = reason(first.rename_device(&second_id, ""));
        first.lock()?;
        second.unlock(PASSWORD)?;
        let told: Option<String> = this_one(&second)?.name;
        second.rename_device(&first_id, "Tower")?;
        second.rename_device(&second_id, "Zen")?;
        let seen: Vec<String> = listed(&second)?.into_iter().map(|(name, _)| name).collect();
        assert_eq!((waiting.as_str(), bad.as_str()), (NOT_NAMED, BAD_NAME));
        assert_eq!(still_waits, Standing::Waiting);
        assert_eq!(told.as_deref(), Some("Laptop"));
        assert_eq!(seen, ["Tower", "Zen"]);
        Ok(())
    }

    #[test]
    fn a_vault_of_format_1_or_locked_has_no_devices() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = as_device(&scratch, "first");
        vault.create(PASSWORD)?;
        let format_1: Result<Vec<KnownDevice>, VaultError> = vault.known_devices();
        vault.lock()?;
        assert!(matches!(format_1, Err(VaultError::Rejected(reason)) if reason == NO_DEVICES));
        assert!(matches!(vault.known_devices(), Err(VaultError::Locked)));
        Ok(())
    }
}
