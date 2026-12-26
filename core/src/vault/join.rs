//! Bringing a vault of format 2 to another device: what the creator gives the device it lets in,
//! and the vault folder that device starts from. The files of the vault follow by sync. The vault
//! key is not given: the user types the password on the new device.

use std::fs;
use std::path::{Path, PathBuf};

use super::exchange::whole_log;
use super::header::log_origin_of;
use super::log_rekey::remove_if_present;
use super::log_session::log_key;
use super::{BLOBS_DIR, HEADER_FILE, THUMBS_DIR, Vault, VaultError, write_atomic};
use crate::journal;
use crate::oplog::{Device, DeviceId, Devices, Origin, VaultId, create_log_folder, log_path};

const NOT_THIS_VAULT: &str = "The other device sent a vault this Fortress cannot open.";
const FOLDER_IN_USE: &str =
    "That folder holds a \u{201c}Fortress Vault\u{201d} folder already. Choose another one.";

/// What a new device starts from.
pub struct JoinFiles {
    /// `vault.json`, which only the password or the recovery key opens.
    pub header: Vec<u8>,
    /// The creator's log, sealed with the vault key.
    pub log: Vec<u8>,
}

/// A vault folder just made by `Vault::write_joined`.
pub struct Joined {
    root: PathBuf,
    vault: VaultId,
    /// The key this device had in another copy of the vault, which the new one replaced.
    previous: Option<DeviceId>,
}

impl Joined {
    /// Takes the folder away again, and gives the other copy its key back. Failures are journaled.
    pub fn undo(self, devices: &Devices) {
        remove_made(&self.root);
        if let Err(error) = restore_key(devices, &self.vault, self.previous.as_ref()) {
            journal::error(&format!("could not put a device key back: {error}"));
        }
    }
}

/// Puts `device` in use in `vault`, and the key of `previous` aside.
fn replace_key(
    devices: &Devices,
    vault: &VaultId,
    device: &Device,
    previous: Option<&DeviceId>,
) -> Result<(), VaultError> {
    if let Some(previous) = previous {
        devices.set_apart(vault, previous)?;
    }
    if let Err(error) = devices.save(vault, device) {
        restore_key(devices, vault, previous)?;
        return Err(error.into());
    }
    Ok(())
}

fn restore_key(
    devices: &Devices,
    vault: &VaultId,
    previous: Option<&DeviceId>,
) -> std::io::Result<()> {
    match previous {
        Some(previous) => devices.bring_back(vault, previous),
        None => remove_if_present(&devices.path(vault)),
    }
}

fn remove_made(root: &Path) {
    if let Err(error) = fs::remove_dir_all(root) {
        journal::error(&format!("could not remove {}: {error}", root.display()));
    }
}

impl Vault {
    /// Approves `guest`, as only the creator can, and returns what it starts from.
    pub fn let_in(&self, guest: &DeviceId) -> Result<JoinFiles, VaultError> {
        self.approve_device(guest)?;
        let header: Vec<u8> = self.header_bytes()?;
        // Refused during a re-key: the header would soon name other logs.
        let log: Vec<u8> = self.while_syncable(|session, key, _| {
            let own: DeviceId = session.device_id();
            Ok(whole_log(session, &log_key(key), &own)?.0)
        })?;
        Ok(JoinFiles { header, log })
    }

    /// Makes at `root`, which must not exist, the vault `files` start, for `device`, whose key goes
    /// into `devices`. Only a vault created by `host` is taken. Nothing is left when it fails.
    pub fn write_joined(
        root: &Path,
        files: &JoinFiles,
        host: &DeviceId,
        device: &Device,
        devices: &Devices,
    ) -> Result<Joined, VaultError> {
        let origin: Origin = log_origin_of(&files.header)?
            .filter(|origin| origin.genesis == *host)
            .ok_or_else(|| VaultError::Rejected(NOT_THIS_VAULT.to_owned()))?;
        place_joined(root, &origin, &files.log, device, devices, || {
            Ok(write_atomic(&root.join(HEADER_FILE), &files.header)?)
        })
    }
}

/// Makes at `root`, which must not exist, a folder of the vault `origin` that holds the creator's
/// `log` and the header `write_header` writes, and puts `device` in use there.
pub(super) fn place_joined(
    root: &Path,
    origin: &Origin,
    log: &[u8],
    device: &Device,
    devices: &Devices,
    write_header: impl FnOnce() -> Result<(), VaultError>,
) -> Result<Joined, VaultError> {
    if root.try_exists()? {
        return Err(VaultError::Rejected(FOLDER_IN_USE.to_owned()));
    }
    let previous: Option<DeviceId> = devices.load(&origin.vault)?.map(|known| known.id());
    fs::create_dir(root)?;
    let written: Result<(), VaultError> = write_folder(root, log, origin, write_header)
        .and_then(|()| replace_key(devices, &origin.vault, device, previous.as_ref()));
    if written.is_err() {
        remove_made(root);
    }
    written.map(|()| Joined {
        root: root.to_path_buf(),
        vault: origin.vault,
        previous,
    })
}

/// The header goes last in the folder, which is no vault without it.
fn write_folder(
    root: &Path,
    creator_log: &[u8],
    origin: &Origin,
    write_header: impl FnOnce() -> Result<(), VaultError>,
) -> Result<(), VaultError> {
    for folder in [BLOBS_DIR, THUMBS_DIR] {
        fs::create_dir(root.join(folder))?;
    }
    create_log_folder(root)?;
    let log: PathBuf = log_path(root, &origin.genesis);
    write_atomic(&log, creator_log)?;
    write_header()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Node;
    use crate::task::Task;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::NOT_HERE_YET;
    use crate::vault::tests::names;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn host(scratch: &ScratchDir) -> Fallible<Vault> {
        let vault: Vault = Vault::new(scratch.0.join("host"), FAST_KDF)
            .with_devices(scratch.0.join("host-devices"));
        vault.create(PASSWORD)?;
        vault.create_folder(None, "Photos")?;
        vault.upgrade()?;
        Ok(vault)
    }

    #[test]
    fn a_device_let_in_opens_the_vault_under_the_key_that_was_approved() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let device: Device = Device::generate()?;
        let files: JoinFiles = host.let_in(&device.id())?;
        let (root, keys): (PathBuf, PathBuf) = (scratch.0.join("new"), scratch.0.join("keys"));
        let devices: Devices = Devices::new(keys.clone());
        Vault::write_joined(&root, &files, &host.device_id()?, &device, &devices)?;
        let joined: Vault = Vault::new(root, FAST_KDF).with_devices(keys);
        // Before it wrote anything, a second unlock keeps the key too.
        for _ in 0..2 {
            joined.unlock(PASSWORD)?;
            assert_eq!(joined.device_id()?, device.id());
            joined.lock()?;
        }
        joined.unlock(PASSWORD)?;
        joined.create_folder(None, "Mine")?;
        assert_eq!(joined.device_id()?, device.id());
        assert!(joined.may_sync_with(&host.device_id()?)?);
        assert_eq!(names(&joined)?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_file_that_has_not_arrived_is_told_apart_from_a_damaged_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let node: Node = import(&host, &scratch, "notes.txt", b"notes")?;
        let device: Device = Device::generate()?;
        let files: JoinFiles = host.let_in(&device.id())?;
        let (root, keys): (PathBuf, PathBuf) = (scratch.0.join("new"), scratch.0.join("keys"));
        let devices: Devices = Devices::new(keys.clone());
        Vault::write_joined(&root, &files, &host.device_id()?, &device, &devices)?;
        let joined: Vault = Vault::new(root, FAST_KDF).with_devices(keys);
        joined.unlock(PASSWORD)?;
        let opened: Result<(), VaultError> = joined.open_blob(&node.id).map(drop);
        let checking: Task = Task::new("check");
        joined.check(&checking)?;
        let drive: PathBuf = scratch.0.join("drive");
        fs::create_dir(&drive)?;
        let backing_up: Task = Task::new("backup");
        let backed_up: anyhow::Result<()> =
            joined.back_up(&joined.backup_target(&drive)?, &backing_up);
        assert!(matches!(opened, Err(VaultError::Rejected(reason)) if reason == NOT_HERE_YET));
        assert_eq!(checking.progress()?.failures[0].reason, NOT_HERE_YET);
        assert!(backed_up.is_err());
        assert_eq!(backing_up.progress()?.failures[0].reason, NOT_HERE_YET);
        Ok(())
    }

    #[test]
    fn a_file_missing_from_a_vault_without_another_device_is_not_said_to_arrive() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let node: Node = import(&host, &scratch, "notes.txt", b"notes")?;
        import(&host, &scratch, "other.txt", b"other")?;
        fs::remove_file(host.blob_path(&node.id))?;
        let checking: Task = Task::new("check");
        host.check(&checking)?;
        let failures = checking.progress()?.failures;
        assert_eq!(failures.len(), 1);
        assert_ne!(failures[0].reason, NOT_HERE_YET);
        Ok(())
    }

    #[test]
    fn a_vault_of_another_creator_or_a_folder_in_use_is_refused_and_nothing_is_left() -> TestResult
    {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let device: Device = Device::generate()?;
        let files: JoinFiles = host.let_in(&device.id())?;
        let devices: Devices = Devices::new(scratch.0.join("keys"));
        let root: PathBuf = scratch.0.join("new");
        let other: Result<(), VaultError> =
            Vault::write_joined(&root, &files, &device.id(), &device, &devices).map(drop);
        let left: bool = root.exists();
        fs::create_dir(&root)?;
        fs::write(root.join("mine.txt"), b"mine")?;
        let in_use: Result<(), VaultError> =
            Vault::write_joined(&root, &files, &host.device_id()?, &device, &devices).map(drop);
        assert!(matches!(other, Err(VaultError::Rejected(reason)) if reason == NOT_THIS_VAULT));
        assert!(!left);
        assert!(matches!(in_use, Err(VaultError::Rejected(reason)) if reason == FOLDER_IN_USE));
        assert!(root.join("mine.txt").exists());
        Ok(())
    }

    #[test]
    fn a_join_undone_leaves_no_folder_and_gives_the_other_copy_its_key_back() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let devices: Devices = Devices::new(scratch.0.join("keys"));
        let (first, second): (Device, Device) = (Device::generate()?, Device::generate()?);
        let files: JoinFiles = host.let_in(&first.id())?;
        let creator: DeviceId = host.device_id()?;
        let kept: Joined =
            Vault::write_joined(&scratch.0.join("kept"), &files, &creator, &first, &devices)?;
        let root: PathBuf = scratch.0.join("new");
        Vault::write_joined(&root, &files, &creator, &second, &devices)?.undo(&devices);
        let saved: Option<DeviceId> = devices.load(&kept.vault)?.map(|device| device.id());
        assert!(!root.exists());
        assert_eq!(saved, Some(first.id()));
        Ok(())
    }

    #[test]
    fn a_failure_halfway_leaves_no_folder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let host: Vault = host(&scratch)?;
        let device: Device = Device::generate()?;
        let files: JoinFiles = host.let_in(&device.id())?;
        // The folder of the keys is a file, so the key cannot be saved.
        fs::write(scratch.0.join("keys"), b"")?;
        let devices: Devices = Devices::new(scratch.0.join("keys"));
        let root: PathBuf = scratch.0.join("new");
        let failed: Result<(), VaultError> =
            Vault::write_joined(&root, &files, &host.device_id()?, &device, &devices).map(drop);
        assert!(failed.is_err());
        assert!(!root.exists());
        Ok(())
    }
}
