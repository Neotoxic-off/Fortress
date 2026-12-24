//! Telling when a vault file was put back to an older copy: the index, the settings and the
//! header each carry a generation, raised by every write and authenticated with the vault key,
//! the log of the vault's creator only grows, so that one put back could hide the removal of a
//! device, and this machine records the latest it saw of each, outside the vault folder.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Vault, VaultError, write_atomic};
use crate::crypto::{MasterKey, random_bytes};
use crate::index::Index;
use crate::journal;
use crate::oplog::SecretProtector;

/// Names the record of a vault, so the file name says nothing that opens it.
const RECORD_NAME_CONTEXT: &str = "fortress rollback record name v1";
/// Seals the record, so only the vault key makes or reads one.
const RECORD_KEY_CONTEXT: &str = "fortress rollback record v1";
const RECORD_EXTENSION: &str = "bin";
const NONCE_SIZE: usize = 24;

/// A vault file that carries a generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tracked {
    Index,
    Settings,
    Header,
    /// The creator's log of a vault of format 2, by the number of its last frame.
    CreatorLog,
}

impl Tracked {
    fn file_name(self) -> &'static str {
        match self {
            Self::Index => super::INDEX_FILE,
            Self::Settings => super::settings::SETTINGS_FILE,
            Self::Header => super::HEADER_FILE,
            Self::CreatorLog => "the log of the PC that created the vault",
        }
    }
}

const TRACKED: [Tracked; 4] = [
    Tracked::Index,
    Tracked::Settings,
    Tracked::Header,
    Tracked::CreatorLog,
];

/// The generation of each tracked file; 0 for one never written with a generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Generations {
    index: u64,
    settings: u64,
    header: u64,
    /// Left out while 0, so Fortress 1.0 still reads the record of a vault of format 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    creator_log: Option<u64>,
}

impl Generations {
    fn of(self, file: Tracked) -> u64 {
        match file {
            Tracked::Index => self.index,
            Tracked::Settings => self.settings,
            Tracked::Header => self.header,
            Tracked::CreatorLog => self.creator_log.unwrap_or(0),
        }
    }

    fn set(&mut self, file: Tracked, generation: u64) {
        match file {
            Tracked::Index => self.index = generation,
            Tracked::Settings => self.settings = generation,
            Tracked::Header => self.header = generation,
            Tracked::CreatorLog => {
                self.creator_log = (generation > 0).then_some(generation);
            }
        }
    }

    /// These generations, with those `found` gives in place of their own.
    fn following(self, found: &Found) -> Self {
        TRACKED.into_iter().fold(self, |mut next, file| {
            if let Some(value) = found.of(file) {
                next.set(file, value);
            }
            next
        })
    }

    /// The highest of these generations and `other`, file by file.
    fn highest(self, other: Self) -> Self {
        TRACKED.into_iter().fold(self, |mut next, file| {
            next.set(file, self.of(file).max(other.of(file)));
            next
        })
    }
}

/// What this machine records of a vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Record {
    /// What the vault held when last opened or written here: unlock compares with it.
    seen: Generations,
    /// The highest generation ever seen here, never lowered: each write here goes past it, so
    /// no copy taken earlier can pass for newer, even after an older copy was opened knowingly.
    floor: Generations,
}

impl Record {
    /// The record once the vault holds `seen`.
    fn after(self, seen: Generations) -> Self {
        Self {
            seen,
            floor: self.floor.highest(seen),
        }
    }
}

/// What unlock found in the vault folder; `None` for a file that carries no generation to
/// compare: the index of a vault of format 2, kept in logs, settings that are missing or do not
/// open, which give the defaults, or a creator's log that is damaged, which lets no device sync.
pub(super) struct Found {
    pub index: Option<u64>,
    /// The index came from `index.bin.bak` or an unfinished save, `index.bin` being damaged.
    pub index_from_backup: bool,
    pub settings: Option<u64>,
    pub header: u64,
    pub creator_log: Option<u64>,
}

impl Found {
    fn of(&self, file: Tracked) -> Option<u64> {
        match file {
            Tracked::Index => self.index,
            Tracked::Settings => self.settings,
            Tracked::Header => Some(self.header),
            Tracked::CreatorLog => self.creator_log,
        }
    }
}

/// Whether unlock opens a vault older than this machine last saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderCopy {
    /// Refuses it with `VaultError::OlderCopy`, so the user can choose.
    Refuse,
    /// Opens it: the user knows, say because they put back a backup. The record follows it.
    Open,
}

/// Where this machine records, for each vault it opened, the generations it last saw. The
/// record is sealed with the vault key, so it cannot be forged without it, and then with the
/// OS account's protection (DPAPI on Windows), so it cannot be copied from another account or
/// machine. Deleting it only makes the next unlock start a new one.
pub struct RollbackRecords {
    folder: PathBuf,
    protector: Option<Arc<dyn SecretProtector>>,
}

impl RollbackRecords {
    #[must_use]
    pub const fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            protector: None,
        }
    }

    /// Seals each record it saves with `protector`, which also opens the records it loads.
    #[must_use]
    pub fn with_protector(self, protector: Arc<dyn SecretProtector>) -> Self {
        Self {
            protector: Some(protector),
            ..self
        }
    }

    fn path(&self, key: &MasterKey) -> PathBuf {
        self.folder.join(format!(
            "{}.{RECORD_EXTENSION}",
            key.public_name(RECORD_NAME_CONTEXT)
        ))
    }

    /// The record of the vault of `key`; `None` when there is none, or one that does not open
    /// (altered, or sealed for another account), which is journaled and then replaced by the
    /// next save.
    fn load(&self, key: &MasterKey) -> io::Result<Option<Record>> {
        let path: PathBuf = self.path(key);
        let stored: Vec<u8> = match fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        match self.open(key, &stored) {
            Ok(record) => Ok(Some(record)),
            Err(error) => {
                journal::error(&format!(
                    "the record of this vault's generations does not open ({error:#}); a new one is made"
                ));
                Ok(None)
            }
        }
    }

    /// The record is bound to its vault by its name, so one moved to another vault's name does
    /// not open.
    fn open(&self, key: &MasterKey, stored: &[u8]) -> anyhow::Result<Record> {
        let sealed: Zeroizing<Vec<u8>> = match &self.protector {
            Some(protector) => protector.unprotect(stored)?,
            None => Zeroizing::new(stored.to_vec()),
        };
        let (nonce, body): (&[u8], &[u8]) = sealed
            .split_at_checked(NONCE_SIZE)
            .ok_or_else(|| anyhow!("too short"))?;
        let nonce: [u8; NONCE_SIZE] = nonce.try_into()?;
        let plain: Zeroizing<Vec<u8>> = key.derive(RECORD_KEY_CONTEXT).open(
            &nonce,
            key.public_name(RECORD_NAME_CONTEXT).as_bytes(),
            body,
        )?;
        Ok(serde_json::from_slice(&plain)?)
    }

    /// Seals `record` as the record of the vault of `key`.
    fn save(&self, key: &MasterKey, record: Record) -> anyhow::Result<()> {
        let nonce: [u8; NONCE_SIZE] = random_bytes()?;
        let body: Vec<u8> = key.derive(RECORD_KEY_CONTEXT).seal(
            &nonce,
            key.public_name(RECORD_NAME_CONTEXT).as_bytes(),
            &serde_json::to_vec(&record)?,
        )?;
        let sealed: Vec<u8> = [&nonce[..], &body].concat();
        let stored: Vec<u8> = match &self.protector {
            Some(protector) => protector.protect(&sealed)?,
            None => sealed,
        };
        fs::create_dir_all(&self.folder)?;
        Ok(write_atomic(&self.path(key), &stored)?)
    }
}

const INDEX_DAMAGED: &str = "The vault's list of files (index.bin) was damaged, and its previous copy was used: the latest changes may be missing.";

/// The message of `VaultError::OlderCopy` for the `stale` files. An index that is older because
/// `index.bin` was damaged and its previous copy was read is said plainly, as no one undid it.
fn older_copy_message(stale: &[Tracked], index_from_backup: bool) -> String {
    let (damaged, older): (Vec<Tracked>, Vec<Tracked>) = stale
        .iter()
        .partition(|file| index_from_backup && **file == Tracked::Index);
    let names: Vec<&str> = older.iter().map(|file| file.file_name()).collect();
    let undone: Option<String> = (!names.is_empty()).then(|| format!(
        "This vault is older than the one this PC last opened: {} {} an earlier copy. That happens when a backup was put back, or when someone replaced files in the vault folder to undo your changes. Open it only if you know why.",
        names.join(", "),
        if names.len() == 1 { "is" } else { "are" },
    ));
    let messages: [Option<String>; 2] = [
        (!damaged.is_empty()).then(|| INDEX_DAMAGED.to_owned()),
        undone,
    ];
    messages
        .into_iter()
        .flatten()
        .collect::<Vec<String>>()
        .join(" ")
}

impl Vault {
    /// The generation the next write of `file` carries: past the one the vault holds,
    /// `current`, and past every one this machine saw, so no copy taken earlier passes for newer.
    pub(super) fn next_generation(&self, key: &MasterKey, file: Tracked, current: u64) -> u64 {
        let floor: u64 = self.recorded(key).map_or(0, |record| record.floor.of(file));
        current.max(floor) + 1
    }

    /// The record of this vault; `None` without one. A record that cannot be read is journaled
    /// and counts as none: it never stops a write or an unlock.
    fn recorded(&self, key: &MasterKey) -> Option<Record> {
        let records: &RollbackRecords = self.rollback_records.as_ref()?;
        records.load(key).unwrap_or_else(|error| {
            journal::error(&format!("could not read this vault's generations: {error}"));
            None
        })
    }

    /// Saves `record`, unless it is `before`. A failure is journaled: the write it follows is
    /// done, and a record left behind only lets an older copy go unnoticed.
    fn keep_record(&self, key: &MasterKey, before: Option<Record>, record: Record) {
        let Some(records): Option<&RollbackRecords> = self.rollback_records.as_ref() else {
            return;
        };
        if before == Some(record) {
            return;
        }
        if let Err(error) = records.save(key, record) {
            journal::error(&format!(
                "could not record this vault's generations: {error:#}"
            ));
        }
    }

    /// Records that `file` was written with `generation`.
    pub(super) fn record_generation(&self, key: &MasterKey, file: Tracked, generation: u64) {
        let before: Option<Record> = self.recorded(key);
        let record: Record = before.unwrap_or_default();
        let mut seen: Generations = record.seen;
        seen.set(file, generation);
        self.keep_record(key, before, record.after(seen));
    }

    /// Compares what unlock `found` with what this machine saw last, and returns the files found
    /// older. They refuse the unlock unless `older` opens them; otherwise the record follows the
    /// vault, its floor kept. No record (a new machine, a first unlock), or one that cannot be
    /// read, is no alarm.
    pub(super) fn check_generations(
        &self,
        key: &MasterKey,
        found: &Found,
        older: OlderCopy,
    ) -> Result<Vec<Tracked>, VaultError> {
        let before: Option<Record> = self.recorded(key);
        let record: Record = before.unwrap_or_default();
        let stale: Vec<Tracked> = TRACKED
            .into_iter()
            .filter(|file| {
                found
                    .of(*file)
                    .is_some_and(|value| value < record.seen.of(*file))
            })
            .collect();
        if !stale.is_empty() && older == OlderCopy::Refuse {
            let message: String = older_copy_message(&stale, found.index_from_backup);
            return Err(VaultError::OlderCopy(message));
        }
        self.keep_record(key, before, record.after(record.seen.following(found)));
        Ok(stale)
    }

    /// Writes again each of the `stale` files the user opened knowingly, so that it counts past
    /// every generation seen here and no copy taken before it passes for newer. The index is
    /// written by `raise_index` once repaired. A failure is journaled: the vault still opens.
    pub(super) fn raise_stale(&self, key: &MasterKey, stale: &[Tracked]) {
        for file in stale {
            let raised: Result<(), VaultError> = match file {
                // The devices that hold the rest of the log give it back.
                Tracked::Index | Tracked::CreatorLog => Ok(()),
                Tracked::Settings => self.raise_settings(key),
                Tracked::Header => self.raise_header(key),
            };
            if let Err(error) = raised {
                journal::error(&format!(
                    "could not write {} again: {error}",
                    file.file_name()
                ));
            }
        }
    }

    /// Saves `index` again, past every generation seen here; see `raise_stale`.
    pub(super) fn raise_index(&self, key: &MasterKey, index: &mut Index) {
        if let Err(error) = self.write_index(key, index) {
            journal::error(&format!("could not write the index again: {error}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::testing::{FAST_KDF, FlipProtector, PASSWORD, ScratchDir, TestResult};

    fn records(scratch: &ScratchDir) -> RollbackRecords {
        RollbackRecords::new(scratch.0.join("generations")).with_protector(Arc::new(FlipProtector))
    }

    const SEEN: Record = Record {
        seen: Generations {
            index: 4,
            settings: 2,
            header: 3,
            creator_log: None,
        },
        floor: Generations {
            index: 6,
            settings: 2,
            header: 3,
            creator_log: None,
        },
    };

    #[test]
    fn save_then_load_gives_the_generations_back_and_nothing_for_another_vault() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let records: RollbackRecords = records(&scratch);
        let key: MasterKey = MasterKey::generate()?;
        records.save(&key, SEEN)?;
        assert_eq!(records.load(&key)?, Some(SEEN));
        assert_eq!(records.load(&MasterKey::generate()?)?, None);
        Ok(())
    }

    #[test]
    fn load_of_a_record_moved_from_another_vault_or_altered_or_sealed_elsewhere_is_none()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let records: RollbackRecords = records(&scratch);
        let (key, other): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        records.save(&other, SEEN)?;
        fs::rename(records.path(&other), records.path(&key))?;
        let moved: Option<Record> = records.load(&key)?;
        records.save(&key, SEEN)?;
        let mut altered: Vec<u8> = fs::read(records.path(&key))?;
        let last: usize = altered.len() - 1;
        altered[last] ^= 1;
        fs::write(records.path(&key), &altered)?;
        let changed: Option<Record> = records.load(&key)?;
        RollbackRecords::new(records.folder.clone()).save(&key, SEEN)?;
        let unsealed: Option<Record> = records.load(&key)?;
        assert_eq!((moved, changed, unsealed), (None, None, None));
        Ok(())
    }

    #[test]
    fn older_copy_message_names_each_older_file() {
        assert!(
            older_copy_message(&[Tracked::Index], false).contains("index.bin is an earlier copy")
        );
        assert!(
            older_copy_message(&[Tracked::Settings, Tracked::Header], true)
                .contains("settings.bin, vault.json are an earlier copy")
        );
    }

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
    type Change = fn(&Vault) -> Fallible<()>;

    const INDEX_FILES: &[&str] = &[super::super::INDEX_FILE];
    const SETTINGS_FILES: &[&str] = &[super::super::settings::SETTINGS_FILE];
    const HEADER_FILES: &[&str] = &["vault.json", "vault.json.bak"];

    fn tracked(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF).with_rollback_records(records(scratch))
    }

    fn add_folder(vault: &Vault) -> Fallible<()> {
        vault.create_folder(None, &format!("Folder {}", vault.nodes()?.len()))?;
        Ok(())
    }

    fn save_settings(vault: &Vault) -> Fallible<()> {
        vault.save_protection(crate::config::Protection {
            content_protection: false,
            auto_lock_minutes: crate::config::AutoLockMinutes::try_from(30)?,
            check_updates: false,
        })?;
        Ok(())
    }

    fn new_recovery_key(vault: &Vault) -> Fallible<()> {
        vault.replace_recovery_key(PASSWORD)?;
        Ok(())
    }

    fn copy_all(from: &Path, to: &Path, files: &[&str]) -> Fallible<()> {
        fs::create_dir_all(to)?;
        files
            .iter()
            .try_for_each(|file| fs::copy(from.join(file), to.join(file)).map(|_| ()))?;
        Ok(())
    }

    /// A tracked vault whose `files` were saved after `change` ran once, then put back after it
    /// ran again: the result of the next unlock, and the vault.
    fn rolled_back(
        scratch: &ScratchDir,
        files: &[&str],
        change: Change,
    ) -> Fallible<(Result<(), VaultError>, Vault)> {
        let vault: Vault = tracked(scratch);
        vault.create(PASSWORD)?;
        change(&vault)?;
        let saved: PathBuf = scratch.0.join("saved");
        copy_all(vault.root(), &saved, files)?;
        change(&vault)?;
        vault.lock()?;
        copy_all(&saved, vault.root(), files)?;
        let reopened: Vault = tracked(scratch);
        Ok((reopened.unlock(PASSWORD), reopened))
    }

    fn older_copy_of(result: &Result<(), VaultError>, file: &str) -> bool {
        matches!(result, Err(VaultError::OlderCopy(message)) if message.contains(file))
    }

    #[test]
    fn unlock_after_writes_of_every_tracked_file_opens() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        add_folder(&vault)?;
        save_settings(&vault)?;
        new_recovery_key(&vault)?;
        vault.lock()?;
        tracked(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    /// Adds a folder on the creator, whose log then grows, and removes a device that was approved.
    fn remove_a_device(vault: &Vault) -> Fallible<()> {
        let device: crate::oplog::DeviceId = crate::oplog::Device::generate()?.id();
        vault.approve_device(&device)?;
        vault.remove_device(&device)?;
        Ok(())
    }

    #[test]
    fn unlock_with_an_older_creator_log_that_hides_a_removal_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let on_this_pc = || tracked(&scratch).with_devices(scratch.0.join("devices"));
        let vault: Vault = on_this_pc();
        vault.create(PASSWORD)?;
        add_folder(&vault)?;
        vault.upgrade()?;
        let log: PathBuf = crate::oplog::log_path(vault.root(), &vault.device_id()?);
        let before: Vec<u8> = fs::read(&log)?;
        remove_a_device(&vault)?;
        let after: Vec<u8> = fs::read(&log)?;
        vault.lock()?;
        fs::write(&log, before)?;
        let older: Result<(), VaultError> = on_this_pc().unlock(PASSWORD);
        fs::write(&log, after)?;
        let whole: Result<(), VaultError> = on_this_pc().unlock(PASSWORD);
        assert!(older_copy_of(&older, "the log of the PC that created"));
        assert!(whole.is_ok());
        Ok(())
    }

    #[test]
    fn unlock_after_an_upgrade_undone_and_done_again_raises_no_alarm() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch).with_devices(scratch.0.join("devices"));
        vault.create(PASSWORD)?;
        let saved: PathBuf = scratch.0.join("saved");
        let files: [&str; 3] = ["vault.json", "vault.json.bak", super::super::INDEX_FILE];
        copy_all(vault.root(), &saved, &files)?;
        vault.upgrade()?;
        for _ in 0..4 {
            remove_a_device(&vault)?;
        }
        vault.lock()?;
        copy_all(&saved, vault.root(), &files)?;
        vault.unlock_with(PASSWORD, OlderCopy::Open)?;
        vault.upgrade()?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn unlock_after_a_rekey_does_not_take_the_new_shorter_log_for_an_older_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch).with_devices(scratch.0.join("devices"));
        vault.create(PASSWORD)?;
        vault.upgrade()?;
        for _ in 0..4 {
            remove_a_device(&vault)?;
        }
        vault.begin_rekey(PASSWORD)?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        vault.rekey(&crate::task::Task::new("re-key"))?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn unlock_of_an_older_index_is_refused_as_an_older_copy() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (result, _): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, INDEX_FILES, add_folder)?;
        assert!(older_copy_of(&result, "index.bin"));
        Ok(())
    }

    #[test]
    fn unlock_of_older_settings_is_refused_as_an_older_copy() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (result, _): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, SETTINGS_FILES, save_settings)?;
        assert!(older_copy_of(&result, "settings.bin"));
        Ok(())
    }

    #[test]
    fn unlock_without_settings_once_saved_is_refused_as_an_older_copy() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        save_settings(&vault)?;
        vault.lock()?;
        fs::remove_file(vault.root().join(SETTINGS_FILES[0]))?;
        assert!(older_copy_of(
            &tracked(&scratch).unlock(PASSWORD),
            "settings.bin"
        ));
        Ok(())
    }

    #[test]
    fn unlock_of_an_older_header_is_refused_as_an_older_copy() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (result, _): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, HEADER_FILES, new_recovery_key)?;
        assert!(older_copy_of(&result, "vault.json"));
        Ok(())
    }

    #[test]
    fn unlock_of_a_header_whose_generation_was_raised_by_hand_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        vault.lock()?;
        let path: PathBuf = vault.root().join(HEADER_FILES[0]);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header["generation"]["value"] = serde_json::json!(1000);
        fs::write(&path, serde_json::to_vec(&header)?)?;
        assert!(older_copy_of(
            &tracked(&scratch).unlock(PASSWORD),
            "vault.json"
        ));
        Ok(())
    }

    #[test]
    fn unlock_with_an_older_copy_opened_knowingly_resets_the_record() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, vault): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, INDEX_FILES, add_folder)?;
        vault.unlock_with(PASSWORD, OlderCopy::Open)?;
        add_folder(&vault)?;
        vault.lock()?;
        tracked(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn unlock_without_a_record_opens_any_copy_and_starts_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, vault): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, INDEX_FILES, add_folder)?;
        fs::remove_dir_all(scratch.0.join("generations"))?;
        vault.unlock(PASSWORD)?;
        assert!(records(&scratch).load(&vault.key()?)?.is_some());
        Ok(())
    }

    #[test]
    fn unlock_with_a_record_altered_opens_and_replaces_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, vault): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, INDEX_FILES, add_folder)?;
        let folder: PathBuf = scratch.0.join("generations");
        let record: PathBuf = fs::read_dir(&folder)?.next().ok_or("no record")??.path();
        fs::write(&record, b"altered")?;
        vault.unlock(PASSWORD)?;
        assert!(records(&scratch).load(&vault.key()?)?.is_some());
        Ok(())
    }

    #[test]
    fn unlock_of_an_older_copy_of_an_untracked_vault_opens() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (_, tracked_vault): (Result<(), VaultError>, Vault) =
            rolled_back(&scratch, INDEX_FILES, add_folder)?;
        Vault::new(tracked_vault.root().to_path_buf(), FAST_KDF).unlock(PASSWORD)?;
        Ok(())
    }

    const SAVED_FILES: &[&str] = &[INDEX_FILES[0], SETTINGS_FILES[0]];

    #[test]
    fn unlock_of_a_copy_taken_before_an_older_fortress_wrote_and_the_vault_was_opened_knowingly_is_refused()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        save_settings(&vault)?;
        add_folder(&vault)?;
        let saved: PathBuf = scratch.0.join("saved");
        copy_all(vault.root(), &saved, SAVED_FILES)?;
        add_folder(&vault)?;
        save_settings(&vault)?;
        let (key, mut index): (MasterKey, Index) = vault.snapshot()?;
        vault.lock()?;
        // What an older Fortress saves: the same index, without its generation.
        index.set_generation(0);
        super::super::save_index(vault.root(), &key, &index)?;
        tracked(&scratch).unlock_with(PASSWORD, OlderCopy::Open)?;
        copy_all(&saved, vault.root(), SAVED_FILES)?;
        let result: Result<(), VaultError> = tracked(&scratch).unlock(PASSWORD);
        assert!(older_copy_of(&result, "index.bin, settings.bin are"));
        Ok(())
    }

    #[test]
    fn unlock_of_a_copy_from_before_a_restored_backup_and_a_write_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        add_folder(&vault)?;
        let (backup, before): (PathBuf, PathBuf) =
            (scratch.0.join("backup"), scratch.0.join("before"));
        copy_all(vault.root(), &backup, INDEX_FILES)?;
        add_folder(&vault)?;
        copy_all(vault.root(), &before, INDEX_FILES)?;
        add_folder(&vault)?;
        vault.lock()?;
        copy_all(&backup, vault.root(), INDEX_FILES)?;
        let restored: Vault = tracked(&scratch);
        let refused: Result<(), VaultError> = restored.unlock(PASSWORD);
        restored.unlock_with(PASSWORD, OlderCopy::Open)?;
        add_folder(&restored)?;
        restored.lock()?;
        copy_all(&before, vault.root(), INDEX_FILES)?;
        let result: Result<(), VaultError> = tracked(&scratch).unlock(PASSWORD);
        assert!(older_copy_of(&refused, "index.bin") && older_copy_of(&result, "index.bin"));
        Ok(())
    }

    #[test]
    fn unlock_of_a_damaged_index_read_from_its_backup_says_so_plainly() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = tracked(&scratch);
        vault.create(PASSWORD)?;
        add_folder(&vault)?;
        add_folder(&vault)?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILES[0]), b"damaged")?;
        let refused: Result<(), VaultError> = tracked(&scratch).unlock(PASSWORD);
        let again: Result<(), VaultError> = tracked(&scratch).unlock(PASSWORD);
        let reason: String = match (refused, again) {
            (Err(VaultError::OlderCopy(first)), Err(VaultError::OlderCopy(second))) => {
                first + "|" + &second
            }
            _ => String::new(),
        };
        assert_eq!(reason, format!("{INDEX_DAMAGED}|{INDEX_DAMAGED}"));
        Ok(())
    }
}
