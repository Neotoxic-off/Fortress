//! Telling when a vault file was put back to an older copy: the index, the settings and the
//! header each carry a generation, raised by every write and authenticated with the vault key,
//! and this machine records the latest it saw of each, outside the vault folder.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Vault, VaultError, write_atomic};
use crate::crypto::{MasterKey, random_bytes};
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
}

impl Tracked {
    fn file_name(self) -> &'static str {
        match self {
            Self::Index => super::INDEX_FILE,
            Self::Settings => super::settings::SETTINGS_FILE,
            Self::Header => super::HEADER_FILE,
        }
    }
}

const TRACKED: [Tracked; 3] = [Tracked::Index, Tracked::Settings, Tracked::Header];

/// The generation of each tracked file; 0 for one never written with a generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Generations {
    index: u64,
    settings: u64,
    header: u64,
}

impl Generations {
    fn of(self, file: Tracked) -> u64 {
        match file {
            Tracked::Index => self.index,
            Tracked::Settings => self.settings,
            Tracked::Header => self.header,
        }
    }

    fn set(&mut self, file: Tracked, generation: u64) {
        match file {
            Tracked::Index => self.index = generation,
            Tracked::Settings => self.settings = generation,
            Tracked::Header => self.header = generation,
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
}

/// What unlock found in the vault folder; `None` for a file that carries no generation to
/// compare: the index of a vault of format 2, kept in logs, or settings that are missing or do
/// not open, which give the defaults.
pub(super) struct Found {
    pub index: Option<u64>,
    pub settings: Option<u64>,
    pub header: u64,
}

impl Found {
    fn of(&self, file: Tracked) -> Option<u64> {
        match file {
            Tracked::Index => self.index,
            Tracked::Settings => self.settings,
            Tracked::Header => Some(self.header),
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

    /// The generations recorded for the vault of `key`; `None` when there is no record, or one
    /// that does not open (altered, or sealed for another account), which is journaled and then
    /// replaced by the next save.
    fn load(&self, key: &MasterKey) -> io::Result<Option<Generations>> {
        let path: PathBuf = self.path(key);
        let stored: Vec<u8> = match fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        match self.open(key, &stored) {
            Ok(generations) => Ok(Some(generations)),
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
    fn open(&self, key: &MasterKey, stored: &[u8]) -> anyhow::Result<Generations> {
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

    /// Seals `generations` as the record of the vault of `key`.
    fn save(&self, key: &MasterKey, generations: Generations) -> anyhow::Result<()> {
        let nonce: [u8; NONCE_SIZE] = random_bytes()?;
        let body: Vec<u8> = key.derive(RECORD_KEY_CONTEXT).seal(
            &nonce,
            key.public_name(RECORD_NAME_CONTEXT).as_bytes(),
            &serde_json::to_vec(&generations)?,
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

/// The message of `VaultError::OlderCopy` for these files.
fn older_copy_message(files: &[Tracked]) -> String {
    let names: Vec<&str> = files.iter().map(|file| file.file_name()).collect();
    format!(
        "This vault is older than the one this PC last opened: {} {} an earlier copy. That happens when a backup was put back, or when someone replaced files in the vault folder to undo your changes. Open it only if you know why.",
        names.join(", "),
        if names.len() == 1 { "is" } else { "are" },
    )
}

impl Vault {
    /// The generation the next write of `file` carries: past the one the vault holds,
    /// `current`, and past the one this machine recorded.
    pub(super) fn next_generation(&self, key: &MasterKey, file: Tracked, current: u64) -> u64 {
        let recorded: u64 = self
            .recorded(key)
            .map_or(0, |generations| generations.of(file));
        current.max(recorded) + 1
    }

    /// The generations recorded for this vault; `None` without a record. A record that cannot be
    /// read is journaled and counts as none: it never stops a write.
    fn recorded(&self, key: &MasterKey) -> Option<Generations> {
        let records: &RollbackRecords = self.rollback_records.as_ref()?;
        records.load(key).unwrap_or_else(|error| {
            journal::error(&format!("could not read this vault's generations: {error}"));
            None
        })
    }

    /// Records that `file` was written with `generation`. A failure is journaled: the write it
    /// follows is done, and a record left behind only lets an older copy go unnoticed.
    pub(super) fn record_generation(&self, key: &MasterKey, file: Tracked, generation: u64) {
        let Some(records): Option<&RollbackRecords> = self.rollback_records.as_ref() else {
            return;
        };
        let mut generations: Generations = self.recorded(key).unwrap_or_default();
        generations.set(file, generation);
        if let Err(error) = records.save(key, generations) {
            journal::error(&format!(
                "could not record this vault's generations: {error:#}"
            ));
        }
    }

    /// Compares what unlock `found` with what this machine recorded. A file older than recorded
    /// refuses the unlock unless `older` opens it; otherwise the record follows the vault. No
    /// record (a new machine, a first unlock), or one that cannot be read, is no alarm.
    pub(super) fn check_generations(
        &self,
        key: &MasterKey,
        found: &Found,
        older: OlderCopy,
    ) -> Result<(), VaultError> {
        let Some(records): Option<&RollbackRecords> = self.rollback_records.as_ref() else {
            return Ok(());
        };
        let recorded: Option<Generations> = self.recorded(key);
        let base: Generations = recorded.unwrap_or_default();
        let stale: Vec<Tracked> = TRACKED
            .into_iter()
            .filter(|file| found.of(*file).is_some_and(|value| value < base.of(*file)))
            .collect();
        if !stale.is_empty() && older == OlderCopy::Refuse {
            return Err(VaultError::OlderCopy(older_copy_message(&stale)));
        }
        let next: Generations = base.following(found);
        if recorded != Some(next)
            && let Err(error) = records.save(key, next)
        {
            journal::error(&format!(
                "could not record this vault's generations: {error:#}"
            ));
        }
        Ok(())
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

    const SEEN: Generations = Generations {
        index: 4,
        settings: 2,
        header: 3,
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
        let moved: Option<Generations> = records.load(&key)?;
        records.save(&key, SEEN)?;
        let mut altered: Vec<u8> = fs::read(records.path(&key))?;
        let last: usize = altered.len() - 1;
        altered[last] ^= 1;
        fs::write(records.path(&key), &altered)?;
        let changed: Option<Generations> = records.load(&key)?;
        RollbackRecords::new(records.folder.clone()).save(&key, SEEN)?;
        let unsealed: Option<Generations> = records.load(&key)?;
        assert_eq!((moved, changed, unsealed), (None, None, None));
        Ok(())
    }

    #[test]
    fn older_copy_message_names_each_older_file() {
        assert!(older_copy_message(&[Tracked::Index]).contains("index.bin is an earlier copy"));
        assert!(
            older_copy_message(&[Tracked::Settings, Tracked::Header])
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
}
