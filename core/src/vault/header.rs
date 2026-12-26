//! The vault header: the vault key wrapped by the password and by the recovery key, and the
//! copy of it kept as `vault.json.bak`.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::rollback::Tracked;
use super::{
    FORMAT_VERSION, HEADER_FILE, LOG_FORMAT_VERSION, MIN_PASSWORD_CHARS,
    PREVIEW_LOG_FORMAT_VERSION, SHARED_FORMAT_VERSION, Session, Vault, VaultError,
    acquire_writer_lock, backup_of, remove_leftover, write_atomic,
};
use crate::crypto::{
    KdfParams, MasterKey, WrappedKey, derive_key, from_hex, from_hex_bytes, random_bytes, to_hex,
    unwrap_key, unwrap_key_with, wrap_key, wrap_key_with,
};
use crate::journal;
use crate::oplog::{DeviceId, Origin, VaultId};
use crate::password;
use crate::recovery;

/// Far past any header Fortress writes (a few kilobytes), so a crafted one is never read whole.
const MAX_HEADER_BYTES: u64 = 1024 * 1024;
const KDF_TOO_COSTLY: &str = "vault.json asks for a far costlier key derivation than Fortress ever writes, so it was not run: the file may have been altered.";
const CHANGED_MEANWHILE: &str =
    "The vault was changed by another Fortress window while it was being unlocked. Try again.";
const NO_REKEY_WHEN_SHARED: &str =
    "A shared folder gets a new key by itself when someone is removed from it.";
/// Derives from the vault key the key that seals the header's generation.
const GENERATION_CONTEXT: &str = "fortress header generation v1";
const GENERATION_DOMAIN: &[u8] = b"fortress/header-generation/v1";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    version: u32,
    /// Names the vault in its logs: present in format 2 only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vault_id: Option<VaultId>,
    /// The device that created the vault, whose log alone may open with `Genesis`: present in
    /// format 2 only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    genesis_device: Option<DeviceId>,
    #[serde(flatten)]
    password: KeySlot,
    /// Absent in vaults made before recovery keys existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<KeySlot>,
    /// Present while a re-key is unfinished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rekey: Option<Rekey>,
    /// Set with a recovery key the user has not yet confirmed as saved, so a page that never
    /// showed it (a reload, a crash) still leads them to make one they saw.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    recovery_key_unconfirmed: bool,
    /// Every key of a shared folder, in the order they came, each wrapped by the key the password
    /// slot holds, which is this copy's own (`MasterKey::home`). Present in a shared folder only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_keys: Option<Vec<WrappedKey>>,
    /// Raised by every header write and sealed with the vault key, bound to the rest of the
    /// header, so a copy put back from earlier shows as older. Absent before generations existed,
    /// and dropped when an older Fortress writes the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<SealedGeneration>,
}

/// A header generation and the tag that binds it to the header, both under the vault key.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SealedGeneration {
    value: u64,
    /// 24 random bytes, in hex.
    nonce: String,
    /// The 16-byte tag of an empty message sealed with `generation_aad`, in hex.
    tag: String,
}

/// What unlock learns from the header with the password.
pub(super) struct Unlocking {
    /// The key that opens the vault's files (see `Header::files_key`).
    pub key: MasterKey,
    /// What the header says of the vault's logs, in format 2.
    pub origin: Option<Origin>,
    /// The vault is of format 2 as Fortress 1.0 wrote it.
    pub is_preview: bool,
    /// The header's generation; 0 when it has none sealed with `key`.
    pub generation: u64,
    /// The header as it was read, before the password was checked.
    header: Vec<u8>,
}

/// Everything in the header but its generation, after `value`: what the generation's tag binds.
fn generation_aad(header: &Header, value: u64) -> Result<Vec<u8>, VaultError> {
    let mut fields: serde_json::Value = serde_json::to_value(header)?;
    if let Some(object) = fields.as_object_mut() {
        object.remove("generation");
    }
    Ok([
        GENERATION_DOMAIN,
        &value.to_be_bytes(),
        &serde_json::to_vec(&fields)?,
    ]
    .concat())
}

/// A re-key in progress: the new vault key wrapped by the old one, so every secret that opens
/// the old key reaches it, and the password slot that replaces the current one once every file
/// is re-encrypted. The recovery key for the new key is only made then.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rekey {
    next_key: WrappedKey,
    password: KeySlot,
}

impl Header {
    /// The generation sealed with `key`, the key that opens the vault's files; 0 when there is
    /// none, or one that does not open with it (altered, moved from another header, or sealed
    /// before a re-key changed the key), which then counts as the oldest.
    fn generation(&self, key: &MasterKey) -> Result<u64, VaultError> {
        let Some(sealed): Option<&SealedGeneration> = self.generation.as_ref() else {
            return Ok(0);
        };
        let aad: Vec<u8> = generation_aad(self, sealed.value)?;
        let opened: Option<Zeroizing<Vec<u8>>> = from_hex::<24>(&sealed.nonce)
            .zip(from_hex_bytes(&sealed.tag))
            .and_then(|(nonce, tag)| {
                let sealing: MasterKey = key.home().derive(GENERATION_CONTEXT);
                sealing.open(&nonce, &aad, &tag).ok()
            });
        Ok(opened.map_or(0, |_| sealed.value))
    }

    /// Seals `value` as the generation, bound to every other field as they are now.
    fn seal_generation(&mut self, key: &MasterKey, value: u64) -> Result<(), VaultError> {
        self.generation = None;
        let nonce: [u8; 24] = random_bytes()?;
        let tag: Vec<u8> = key.home().derive(GENERATION_CONTEXT).seal(
            &nonce,
            &generation_aad(self, value)?,
            &[],
        )?;
        self.generation = Some(SealedGeneration {
            value,
            nonce: to_hex(&nonce),
            tag: to_hex(&tag),
        });
        Ok(())
    }

    /// What the header says of the vault's logs; `None` unless it names both the vault and its
    /// creator.
    fn origin(&self) -> Option<Origin> {
        Some(Origin {
            vault: self.vault_id?,
            genesis: self.genesis_device.clone()?,
            is_shared: self.folder_keys.is_some(),
        })
    }

    /// The key that opens the vault's files, from the old key a slot opened: during a re-key
    /// the new key, which falls back to the old one for files not re-encrypted yet. In a shared
    /// folder the slot holds this copy's own key, and that opens the folder's.
    fn files_key(&self, old: &MasterKey) -> Result<MasterKey, VaultError> {
        if let Some(wrapped) = &self.folder_keys {
            let keys: Vec<MasterKey> = wrapped
                .iter()
                .map(|key| unwrap_key_with(key, old))
                .collect::<anyhow::Result<Vec<MasterKey>>>()?;
            return MasterKey::of_folder(old, &keys)
                .ok_or_else(|| VaultError::Internal(anyhow!("vault.json holds no folder key")));
        }
        match &self.rekey {
            None => Ok(old.clone()),
            Some(rekey) => Ok(unwrap_key_with(&rekey.next_key, old)?.with_previous(old)),
        }
    }

    /// Seals the password for the key the slots open now and, during a re-key, for the next one.
    fn set_password(
        &mut self,
        password: &str,
        key: &MasterKey,
        kdf: KdfParams,
    ) -> Result<(), VaultError> {
        self.password = KeySlot::seal(password, key, kdf)?;
        if let Some(rekey) = &mut self.rekey {
            rekey.password = KeySlot::seal(password, &unwrap_key_with(&rekey.next_key, key)?, kdf)?;
        }
        Ok(())
    }
}

/// The vault key wrapped by a key derived from a secret: the password or the recovery key.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeySlot {
    kdf: KdfParams,
    salt: Vec<u8>,
    wrapped_key: WrappedKey,
}

impl KeySlot {
    /// A new salt each time, so no two slots share a derived key.
    fn seal(secret: &str, key: &MasterKey, kdf: KdfParams) -> Result<Self, VaultError> {
        let salt: [u8; 16] = random_bytes::<16>()?;
        let secret_key: Zeroizing<[u8; 32]> = derive_key(secret, &salt, kdf)?;
        Ok(Self {
            kdf,
            salt: salt.to_vec(),
            wrapped_key: wrap_key(key, &secret_key)?,
        })
    }

    fn open(&self, secret: &str) -> Result<MasterKey, VaultError> {
        if !self.kdf.is_within_limits() {
            return Err(VaultError::Rejected(KDF_TOO_COSTLY.to_owned()));
        }
        let secret_key: Zeroizing<[u8; 32]> = derive_key(secret, &self.salt, self.kdf)?;
        unwrap_key(&self.wrapped_key, &secret_key).map_err(|_| VaultError::WrongPassword)
    }
}

/// Applies to new passwords only: a vault keeps unlocking with the password it has.
pub(super) fn check_strength(password: &str) -> Result<(), VaultError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(VaultError::WeakPassword);
    }
    match password::weakness(password) {
        Some(reason) => Err(VaultError::Rejected(reason.to_owned())),
        None => Ok(()),
    }
}

fn new_recovery_key() -> Result<Zeroizing<String>, VaultError> {
    Ok(recovery::format(&*recovery::generate()?))
}

/// The bytes of the header or its copy at `path`, refused past `MAX_HEADER_BYTES`.
fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    let read: usize = File::open(path)?
        .take(MAX_HEADER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(read)
        .ok()
        .is_none_or(|read| read > MAX_HEADER_BYTES)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is larger than any vault header", path.display()),
        ));
    }
    Ok(bytes)
}

/// True when `copy` is a file that does not hold `bytes`, or that cannot be read to tell.
fn is_stale_copy(copy: &Path, bytes: &[u8]) -> bool {
    copy.is_file() && !read_limited(copy).is_ok_and(|held| held == bytes)
}

/// Replaces the header copy with `bytes`, or removes it when that fails: a stale copy would
/// keep the previous secrets working.
fn update_header_copy(copy: &Path, bytes: &[u8]) {
    if let Err(error) = write_atomic(copy, bytes) {
        journal::error(&format!("could not update {}: {error}", copy.display()));
        remove_leftover(copy);
    }
}

fn wrap_folder_keys(key: &MasterKey) -> Result<Vec<WrappedKey>, VaultError> {
    let home: MasterKey = key.home();
    Ok(key
        .folder_keys()
        .iter()
        .map(|key| wrap_key_with(key, &home))
        .collect::<anyhow::Result<Vec<WrappedKey>>>()?)
}

/// The header `bytes` hold, refused unless it is whole and of a format this build reads.
fn parse_header(bytes: &[u8]) -> Result<Header, VaultError> {
    let header: Header = serde_json::from_slice(bytes)?;
    if header.version > SHARED_FORMAT_VERSION {
        return Err(VaultError::NewerFormat);
    }
    if header.folder_keys.is_some() != (header.version == SHARED_FORMAT_VERSION) {
        return Err(VaultError::Internal(anyhow!(
            "vault.json is of version {} with the wrong keys",
            header.version
        )));
    }
    let origin: Option<Origin> = header.origin();
    let any_log_field: bool = header.vault_id.is_some() || header.genesis_device.is_some();
    match (header.version, origin.is_some(), any_log_field) {
        (FORMAT_VERSION, _, false)
        | (PREVIEW_LOG_FORMAT_VERSION | LOG_FORMAT_VERSION | SHARED_FORMAT_VERSION, true, _) => {
            Ok(header)
        }
        (
            version @ (PREVIEW_LOG_FORMAT_VERSION | LOG_FORMAT_VERSION | SHARED_FORMAT_VERSION),
            ..,
        ) => Err(VaultError::Internal(anyhow!(
            "vault.json is of version {version} but lacks vaultId or genesisDevice"
        ))),
        (FORMAT_VERSION, ..) => Err(VaultError::Internal(anyhow!(
            "vault.json is of format {FORMAT_VERSION} but has vaultId or genesisDevice"
        ))),
        (version, ..) => Err(VaultError::Internal(anyhow!(
            "vault format {version} is not supported"
        ))),
    }
}

/// What the header `bytes` say of the logs of a vault; `None` for a vault of format 1.
pub(super) fn log_origin_of(bytes: &[u8]) -> Result<Option<Origin>, VaultError> {
    if bytes.len() as u64 > MAX_HEADER_BYTES {
        return Ok(None);
    }
    Ok(parse_header(bytes)?.origin())
}

/// The header's bytes; `None` when it is missing, or unreadable, which is logged.
fn read_header_bytes(path: &Path) -> Option<Vec<u8>> {
    match read_limited(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            journal::error(&format!("could not read {}: {error}", path.display()));
            None
        }
    }
}

impl Vault {
    /// Writes the header, one generation on and sealed with `key`, the key that opens the vault's
    /// files once it is written, and a copy of it as `vault.json.bak`. Returns the copy's path
    /// when it could be neither updated nor removed: it then still opens with the previous
    /// secrets.
    fn write_header(
        &self,
        header: &mut Header,
        key: &MasterKey,
    ) -> Result<Option<PathBuf>, VaultError> {
        let generation: u64 = self.next_generation(key, Tracked::Header, header.generation(key)?);
        if header.version == PREVIEW_LOG_FORMAT_VERSION {
            header.version = LOG_FORMAT_VERSION;
        }
        header.seal_generation(key, generation)?;
        let bytes: Vec<u8> = serde_json::to_vec_pretty(header)?;
        let path: PathBuf = self.root.join(HEADER_FILE);
        self.heal_header_copy();
        write_atomic(&path, &bytes)?;
        // The change is saved by now; a stale copy must not keep the previous secrets working.
        let copy: PathBuf = backup_of(&path);
        update_header_copy(&copy, &bytes);
        self.record_generation(key, Tracked::Header, generation);
        Ok(is_stale_copy(&copy, &bytes).then_some(copy))
    }

    /// Self-heal of a header copy that an earlier write could not update: it gets the header's
    /// bytes, or is removed. `vault.json` itself is never written here. Callers hold the header
    /// lock and the writer lock, so no other window writes the header meanwhile.
    // shortcut: unlock opens only the password slot, so a recovery slot damaged on disk in
    // vault.json is copied over a good .bak; check both slots if such damage is ever reported.
    pub(super) fn heal_header_copy(&self) {
        let path: PathBuf = self.root.join(HEADER_FILE);
        let copy: PathBuf = backup_of(&path);
        let Some(bytes): Option<Vec<u8>> = read_header_bytes(&path) else {
            return;
        };
        if !is_stale_copy(&copy, &bytes) {
            return;
        }
        // Read again right before replacing the copy: it must get the header as it is now.
        let Some(current): Option<Vec<u8>> = read_header_bytes(&path) else {
            return;
        };
        if current == bytes && is_stale_copy(&copy, &current) {
            update_header_copy(&copy, &current);
        }
    }

    /// `vault.json.bak` while it differs from `vault.json`: it still opens with the secrets it
    /// was written with.
    pub fn stale_header_copy(&self) -> Result<Option<PathBuf>, VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let path: PathBuf = self.root.join(HEADER_FILE);
        let copy: PathBuf = backup_of(&path);
        Ok(is_stale_copy(&copy, &read_limited(&path)?).then_some(copy))
    }

    /// The writer lock for a header change made while locked; an unlocked vault already holds it.
    fn writer_lock_while_locked(&self) -> Result<Option<File>, VaultError> {
        if self.is_unlocked()? {
            return Ok(None);
        }
        acquire_writer_lock(&self.root).map(Some)
    }

    fn read_header_file(&self) -> Result<Vec<u8>, VaultError> {
        match read_limited(&self.root.join(HEADER_FILE)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(VaultError::NotInitialized)
            }
            other => Ok(other?),
        }
    }

    fn read_header(&self) -> Result<Header, VaultError> {
        parse_header(&self.read_header_file()?)
    }

    /// The key that opens the vault's files, from the password, with what the header says of
    /// the vault's logs when its index is kept in them (format 2); see `Header::files_key`.
    pub(super) fn open_with_password(
        &self,
        password: &str,
    ) -> Result<(MasterKey, Option<Origin>), VaultError> {
        let header: Header = self.read_header()?;
        let key: MasterKey = header.files_key(&header.password.open(password)?)?;
        Ok((key, header.origin()))
    }

    /// What unlock needs from the header: the key that opens the vault's files, what the header
    /// says of its logs, and its generation.
    pub(super) fn open_for_unlock(&self, password: &str) -> Result<Unlocking, VaultError> {
        let bytes: Vec<u8> = self.read_header_file()?;
        let header: Header = parse_header(&bytes)?;
        let key: MasterKey = header.files_key(&header.password.open(password)?)?;
        Ok(Unlocking {
            generation: header.generation(&key)?,
            origin: header.origin(),
            is_preview: header.version == PREVIEW_LOG_FORMAT_VERSION,
            key,
            header: bytes,
        })
    }

    /// Refuses once locked when another window wrote the header while `opened` was made from it:
    /// after a re-key there, its key and logs are no longer the vault's.
    pub(super) fn require_same_header(&self, opened: &Unlocking) -> Result<(), VaultError> {
        if self.read_header_file()? == opened.header {
            Ok(())
        } else {
            Err(VaultError::Rejected(CHANGED_MEANWHILE.to_owned()))
        }
    }

    /// Wraps a new master key with the password and a new recovery key, and writes the header:
    /// of format 2 when `origin` describes the vault's logs, else of format 1.
    pub(super) fn write_new_header(
        &self,
        password: &str,
        key: &MasterKey,
        origin: Option<&Origin>,
    ) -> Result<Zeroizing<String>, VaultError> {
        let (recovery, recovery_key): (KeySlot, Zeroizing<String>) = self.new_recovery_slot(key)?;
        // A stale copy left in the folder is reported by the status once unlocked.
        self.write_header(
            &mut Header {
                version: origin.map_or(FORMAT_VERSION, |_| LOG_FORMAT_VERSION),
                vault_id: origin.map(|origin| origin.vault),
                genesis_device: origin.map(|origin| origin.genesis.clone()),
                password: KeySlot::seal(password, key, self.kdf)?,
                recovery: Some(recovery),
                rekey: None,
                recovery_key_unconfirmed: false,
                folder_keys: None,
                generation: None,
            },
            key,
        )?;
        Ok(recovery_key)
    }

    /// Writes the header of a new shared folder of keys `key`, which `secret` opens. It has no
    /// recovery key: the vault that lists the folder holds the secret.
    pub(super) fn write_folder_header(
        &self,
        secret: &str,
        key: &MasterKey,
        origin: &Origin,
    ) -> Result<(), VaultError> {
        let mut header: Header = Header {
            version: SHARED_FORMAT_VERSION,
            vault_id: Some(origin.vault),
            genesis_device: Some(origin.genesis.clone()),
            password: KeySlot::seal(secret, &key.home(), self.kdf)?,
            recovery: None,
            rekey: None,
            recovery_key_unconfirmed: false,
            folder_keys: Some(wrap_folder_keys(key)?),
            generation: None,
        };
        self.write_header(&mut header, key).map(drop)
    }

    /// Puts the keys `key` holds in the header of a shared folder. The caller holds the header lock.
    pub(super) fn write_folder_keys(&self, key: &MasterKey) -> Result<(), VaultError> {
        let mut header: Header = self.read_header()?;
        header.folder_keys = Some(wrap_folder_keys(key)?);
        self.write_header(&mut header, key).map(drop)
    }

    /// Writes the header again as it is, so that it counts as newer than any copy seen before.
    pub(super) fn raise_header(&self, key: &MasterKey) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut header: Header = self.read_header()?;
        // A stale copy left in the folder is reported by the status.
        self.write_header(&mut header, key)?;
        Ok(())
    }

    /// True when `vault.json`, read from disk now, is of format 1.
    pub(super) fn header_is_format_1(&self) -> Result<bool, VaultError> {
        Ok(self.read_header()?.version == FORMAT_VERSION)
    }

    /// Turns the header of format 1 into one of format 2 naming `origin`, keeping the key slots,
    /// the recovery slot and the flags. The caller holds the header lock.
    pub(super) fn write_upgraded_header(
        &self,
        origin: &Origin,
        key: &MasterKey,
    ) -> Result<(), VaultError> {
        let mut header: Header = self.read_header()?;
        header.version = LOG_FORMAT_VERSION;
        header.vault_id = Some(origin.vault);
        header.genesis_device = Some(origin.genesis.clone());
        // A stale copy left in the folder is reported by the status.
        self.write_header(&mut header, key)?;
        Ok(())
    }

    fn new_recovery_slot(
        &self,
        key: &MasterKey,
    ) -> Result<(KeySlot, Zeroizing<String>), VaultError> {
        let recovery_key: Zeroizing<String> = new_recovery_key()?;
        Ok((KeySlot::seal(&recovery_key, key, self.kdf)?, recovery_key))
    }

    /// Wraps the same vault key with the new password, so no file is encrypted again.
    /// Returns the header copy that still opens with the previous password, if any.
    pub fn change_password(
        &self,
        current: &str,
        password: &str,
    ) -> Result<Option<PathBuf>, VaultError> {
        self.require_unlocked()?;
        check_strength(password)?;
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut header: Header = self.read_header()?;
        let key: MasterKey = header.password.open(current)?;
        header.set_password(password, &key, self.kdf)?;
        let files_key: MasterKey = header.files_key(&key)?;
        self.write_header(&mut header, &files_key)
    }

    /// Returns a new recovery key; the previous one stops working, except in the header copy
    /// returned with it, which could be neither updated nor removed. It counts as unconfirmed
    /// until `confirm_recovery_key`. During a re-key it works until the re-key finishes.
    pub fn replace_recovery_key(
        &self,
        password: &str,
    ) -> Result<(Zeroizing<String>, Option<PathBuf>), VaultError> {
        self.require_unlocked()?;
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut header: Header = self.read_header()?;
        let key: MasterKey = header.password.open(password)?;
        let recovery_key: Zeroizing<String> = new_recovery_key()?;
        header.recovery = Some(KeySlot::seal(&recovery_key, &key, self.kdf)?);
        header.recovery_key_unconfirmed = true;
        let files_key: MasterKey = header.files_key(&key)?;
        let stale_copy: Option<PathBuf> = self.write_header(&mut header, &files_key)?;
        Ok((recovery_key, stale_copy))
    }

    /// Sets a new password with the recovery key. A wrong key fails like a wrong password; a vault
    /// open in another window is refused.
    pub fn recover_password(&self, recovery_key: &str, password: &str) -> Result<(), VaultError> {
        check_strength(password)?;
        let canonical: Zeroizing<String> = recovery::format(&*recovery::parse(recovery_key)?);
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        // Another window must not unlock, and heal the copy, while the header changes.
        let _writer_lock: Option<File> = self.writer_lock_while_locked()?;
        let mut header: Header = self.read_header()?;
        let key: MasterKey = header
            .recovery
            .as_ref()
            .ok_or(VaultError::WrongPassword)?
            .open(&canonical)?;
        header.set_password(password, &key, self.kdf)?;
        let files_key: MasterKey = header.files_key(&key)?;
        // The unlock that follows heals a stale copy or reports it in the status.
        self.write_header(&mut header, &files_key)?;
        Ok(())
    }

    /// Fails like a wrong password unless `password` opens the files of this unlocked vault. It
    /// changes nothing: the app asks for the password again before letting files out.
    pub fn verify_password(&self, password: &str) -> Result<(), VaultError> {
        let current: MasterKey = self.key()?;
        let (key, _): (MasterKey, Option<Origin>) = self.open_with_password(password)?;
        if key.is_same(&current) {
            Ok(())
        } else {
            Err(VaultError::WrongPassword)
        }
    }

    /// Fails like a wrong password unless `recovery_key` opens the files of this vault. It changes
    /// nothing, so a written key can be tried before the day it is needed.
    pub fn test_recovery_key(&self, recovery_key: &str) -> Result<(), VaultError> {
        let current: MasterKey = self.key()?;
        let canonical: Zeroizing<String> = recovery::format(&*recovery::parse(recovery_key)?);
        let header: Header = self.read_header()?;
        let slot: &KeySlot = header.recovery.as_ref().ok_or(VaultError::WrongPassword)?;
        if header.files_key(&slot.open(&canonical)?)?.is_same(&current) {
            Ok(())
        } else {
            Err(VaultError::WrongPassword)
        }
    }

    pub fn has_recovery_key(&self) -> Result<bool, VaultError> {
        Ok(self.read_header()?.recovery.is_some())
    }

    /// True from a new recovery key until the user confirms they saved it.
    pub fn recovery_key_unconfirmed(&self) -> Result<bool, VaultError> {
        Ok(self.read_header()?.recovery_key_unconfirmed)
    }

    /// The user saved the recovery key they were shown.
    pub fn confirm_recovery_key(&self) -> Result<(), VaultError> {
        self.require_unlocked()?;
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut header: Header = self.read_header()?;
        if header.recovery_key_unconfirmed {
            header.recovery_key_unconfirmed = false;
            self.write_header(&mut header, &self.key()?)?;
        }
        Ok(())
    }

    /// True while a re-key started and has not finished.
    pub fn rekey_pending(&self) -> Result<bool, VaultError> {
        Ok(self.read_header()?.rekey.is_some())
    }

    /// Starts a re-key, or restarts an unfinished one with its new key: the header gets the new
    /// key and the password slot that will open it, and the session the key that opens the vault's
    /// files from now on. The current recovery key keeps working until the re-key finishes. The
    /// session stays locked from the check of what is still to arrive to the new key, so nothing
    /// arrives in between; deriving the keys, which is slow, comes before.
    pub(super) fn start_rekey_header(&self, password: &str) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.header_change()?;
        let mut header: Header = self.read_header()?;
        if header.folder_keys.is_some() {
            return Err(VaultError::Rejected(NO_REKEY_WHEN_SHARED.to_owned()));
        }
        let old: MasterKey = header.password.open(password)?;
        let starting: bool = header.rekey.is_none();
        let next: MasterKey = match &header.rekey {
            Some(rekey) => unwrap_key_with(&rekey.next_key, &old)?,
            None => MasterKey::generate()?,
        };
        header.rekey = Some(Rekey {
            next_key: wrap_key_with(&next, &old)?,
            password: KeySlot::seal(password, &next, self.kdf)?,
        });
        let files_key: MasterKey = next.with_previous(&old);
        let mut guard: MutexGuard<'_, Option<Session>> = self.session()?;
        let session: &mut Session = guard.as_mut().ok_or(VaultError::Locked)?;
        if starting {
            self.require_all_received(session)?;
        }
        // A stale copy left in the folder is reported by the status.
        self.write_header(&mut header, &files_key)?;
        session.key = files_key;
        Ok(())
    }

    /// Ends a re-key: the new password slot and a new recovery key for `next` replace the old
    /// slots in one header write, so the old key is no longer in the header. In format 2 the same
    /// write names `origin`, the new logs. Only once every file opens with `next`. Returns the new
    /// recovery key, unconfirmed until the user saves it. The caller holds the header lock.
    pub(super) fn finish_rekey_header(
        &self,
        next: &MasterKey,
        origin: Option<&Origin>,
    ) -> Result<Zeroizing<String>, VaultError> {
        let mut header: Header = self.read_header()?;
        let rekey: Rekey = header
            .rekey
            .take()
            .ok_or_else(|| VaultError::Rejected("No re-key is under way.".to_owned()))?;
        let recovery_key: Zeroizing<String> = new_recovery_key()?;
        if let Some(origin) = origin {
            header.vault_id = Some(origin.vault);
            header.genesis_device = Some(origin.genesis.clone());
        }
        header.password = rekey.password;
        header.recovery = Some(KeySlot::seal(&recovery_key, &next.current(), self.kdf)?);
        header.recovery_key_unconfirmed = true;
        self.write_header(&mut header, next)?;
        Ok(recovery_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Node;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import, new_vault};
    #[cfg(windows)]
    use crate::testing::{SHARE_NOTHING, SHARE_READ, hold_open};
    use crate::vault::INDEX_FILE;
    use crate::vault::OPEN_ELSEWHERE;
    use crate::vault::tests::{read_back, reopened};
    use std::fs;

    fn set_header_version(vault: &Vault, version: u32) -> TestResult {
        let path: PathBuf = vault.root().join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header["version"] = version.into();
        fs::write(&path, serde_json::to_vec(&header)?)?;
        Ok(())
    }

    /// A crafted vault.json of gigabytes would be read whole at every status request and fill the
    /// memory: one past the limit is refused, also when the rest is only spaces JSON allows.
    #[test]
    fn unlock_of_a_header_past_its_size_limit_is_refused() -> TestResult {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        vault.lock()?;
        let path: PathBuf = vault.root().join(HEADER_FILE);
        let mut padded: Vec<u8> = fs::read(&path)?;
        padded.resize(usize::try_from(MAX_HEADER_BYTES)? + 1, b' ');
        fs::write(&path, &padded)?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::Internal(_))
        ));
        Ok(())
    }

    #[test]
    fn header_written_by_another_window_while_unlocking_is_refused() -> TestResult {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        let same: Unlocking = vault.open_for_unlock(PASSWORD)?;
        let unchanged: bool = vault.require_same_header(&same).is_ok();
        vault.begin_rekey(PASSWORD)?;
        assert!(unchanged);
        assert!(matches!(
            vault.require_same_header(&same),
            Err(VaultError::Rejected(reason)) if reason == CHANGED_MEANWHILE
        ));
        Ok(())
    }

    #[test]
    fn unlock_of_a_header_asking_more_than_the_kdf_cap_is_refused_before_argon2() -> TestResult {
        let most: KdfParams = KdfParams::MOST;
        let cases: [(&str, u32); 3] = [
            ("memoryKib", most.memory_kib + 1),
            ("iterations", most.iterations + 1),
            ("parallelism", most.parallelism + 1),
        ];
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        vault.lock()?;
        let path: PathBuf = vault.root().join(HEADER_FILE);
        let original: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let refusals: Vec<String> = cases
            .iter()
            .map(
                |(field, value)| -> Result<String, Box<dyn std::error::Error>> {
                    let mut header: serde_json::Value = original.clone();
                    header["kdf"][field] = (*value).into();
                    fs::write(&path, serde_json::to_vec(&header)?)?;
                    Ok(match vault.unlock(PASSWORD) {
                        Err(VaultError::Rejected(reason)) => reason,
                        other => format!("{:?}", other.err()),
                    })
                },
            )
            .collect::<Result<Vec<String>, _>>()?;
        assert_eq!(refusals, vec![KDF_TOO_COSTLY.to_owned(); 3]);
        Ok(())
    }

    #[test]
    fn unlock_of_a_vault_from_a_newer_fortress_asks_for_an_update_and_changes_nothing() -> TestResult
    {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        vault.lock()?;
        set_header_version(&vault, SHARED_FORMAT_VERSION + 1)?;
        let before: Vec<u8> = fs::read(vault.root().join(INDEX_FILE))?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::NewerFormat)
        ));
        assert_eq!(fs::read(vault.root().join(INDEX_FILE))?, before);
        assert!(!vault.is_unlocked()?);
        Ok(())
    }

    fn set_header_field(vault: &Vault, field: &str, value: serde_json::Value) -> TestResult {
        let path: PathBuf = vault.root().join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header[field] = value;
        fs::write(&path, serde_json::to_vec(&header)?)?;
        Ok(())
    }

    fn origin_fields() -> Result<[(&'static str, serde_json::Value); 2], Box<dyn std::error::Error>>
    {
        Ok([
            ("vaultId", serde_json::to_value(VaultId::generate()?)?),
            ("genesisDevice", serde_json::to_value("c".repeat(64))?),
        ])
    }

    /// The error reading the header gives once `version` and `fields` are set on it.
    fn header_error(
        version: u32,
        fields: &[(&str, serde_json::Value)],
    ) -> Result<String, Box<dyn std::error::Error>> {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        set_header_version(&vault, version)?;
        for (field, value) in fields {
            set_header_field(&vault, field, value.clone())?;
        }
        Ok(vault
            .read_header()
            .err()
            .map_or_else(String::new, |error| error.to_string()))
    }

    #[test]
    fn read_header_of_format_2_gives_the_vault_id_and_its_creator() -> TestResult {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        let origin: Origin = Origin {
            vault: VaultId::generate()?,
            genesis: DeviceId::try_from("c".repeat(64))?,
            is_shared: false,
        };
        set_header_version(&vault, LOG_FORMAT_VERSION)?;
        set_header_field(&vault, "vaultId", serde_json::to_value(origin.vault)?)?;
        set_header_field(
            &vault,
            "genesisDevice",
            serde_json::to_value(&origin.genesis)?,
        )?;
        assert_eq!(vault.read_header()?.origin(), Some(origin));
        Ok(())
    }

    #[test]
    fn read_header_of_format_2_without_its_vault_id_or_creator_is_refused() -> TestResult {
        let [vault_id, genesis]: [(&str, serde_json::Value); 2] = origin_fields()?;
        let errors: Vec<String> = [vec![], vec![vault_id], vec![genesis]]
            .iter()
            .map(|fields| header_error(LOG_FORMAT_VERSION, fields))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            errors,
            ["vault.json is of version 3 but lacks vaultId or genesisDevice"; 3]
        );
        Ok(())
    }

    #[test]
    fn unlock_raises_the_header_of_a_vault_upgraded_by_fortress_1_0() -> TestResult {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?.with_devices(dir.0.join("devices"));
        vault.create_folder(None, "Photos")?;
        vault.upgrade()?;
        vault.lock()?;
        set_header_version(&vault, PREVIEW_LOG_FORMAT_VERSION)?;
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.read_header()?.version, LOG_FORMAT_VERSION);
        assert_eq!(vault.nodes()?.len(), 1);
        Ok(())
    }

    #[test]
    fn read_header_of_format_1_with_a_vault_id_or_creator_is_refused() -> TestResult {
        let [vault_id, genesis]: [(&str, serde_json::Value); 2] = origin_fields()?;
        let errors: Vec<String> = [vec![vault_id], vec![genesis]]
            .iter()
            .map(|fields| header_error(FORMAT_VERSION, fields))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            errors,
            ["vault.json is of format 1 but has vaultId or genesisDevice"; 2]
        );
        Ok(())
    }

    #[test]
    fn unlock_of_a_vault_with_format_0_is_an_internal_error() -> TestResult {
        let dir: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&dir)?;
        vault.lock()?;
        set_header_version(&vault, 0)?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::Internal(_))
        ));
        Ok(())
    }

    #[test]
    fn create_with_a_short_password_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        assert!(matches!(
            vault.create("too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    fn is_rejected_as(result: &Result<impl Sized, VaultError>, reason: &str) -> bool {
        matches!(result, Err(VaultError::Rejected(message)) if message == reason)
    }

    #[test]
    fn create_with_one_repeated_character_is_rejected() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let result: Result<Zeroizing<String>, VaultError> = vault.create("zzzzzzzzzzzzzzzz");
        assert!(is_rejected_as(&result, password::PATTERN));
        assert!(!vault.is_initialized());
        Ok(())
    }

    #[test]
    fn change_password_to_a_falling_run_is_rejected() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let result: Result<Option<PathBuf>, VaultError> =
            vault.change_password(PASSWORD, "zyxwvutsrqponmlk");
        assert!(is_rejected_as(&result, password::PATTERN));
        Ok(())
    }

    #[test]
    fn recover_password_to_a_straight_run_is_rejected() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.lock()?;
        let result: Result<(), VaultError> =
            vault.recover_password(&recovery_key, "abcdefghijklmnopq");
        assert!(is_rejected_as(&result, password::PATTERN));
        Ok(())
    }

    /// The rules only apply to new passwords: a vault made before them keeps opening.
    #[test]
    fn unlock_with_a_password_the_rules_now_refuse_still_works() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let weak: &str = "aaaaaaaaaaaaaaaa";
        let mut header: Header = vault.read_header()?;
        let key: MasterKey = header.password.open(PASSWORD)?;
        header.password = KeySlot::seal(weak, &key, FAST_KDF)?;
        vault.write_header(&mut header, &key)?;
        vault.lock()?;
        let reopened: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
        reopened.unlock(weak)?;
        assert!(reopened.is_unlocked()?);
        Ok(())
    }

    #[test]
    fn create_keeps_a_copy_of_the_header() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let header: PathBuf = vault.root().join(HEADER_FILE);
        assert_eq!(fs::read(backup_of(&header))?, fs::read(header)?);
        Ok(())
    }

    const NEW_PASSWORD: &str = "a brand new and longer passphrase";

    #[test]
    fn change_password_opens_the_same_files_with_the_new_password_only() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"kept as is")?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        let reopened: Vault = reopened(&scratch);
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        assert_eq!(read_back(&reopened, &node)?, b"kept as is");
        Ok(())
    }

    #[test]
    fn change_password_rewrites_the_header_backup_too() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert_eq!(vault.change_password(PASSWORD, NEW_PASSWORD)?, None);
        vault.lock()?;
        restore_header_from_copy(&scratch)?;
        let reopened: Vault = reopened(&scratch);
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        Ok(())
    }

    /// Puts `vault.json.bak` in place of `vault.json`, as a manual repair would.
    fn restore_header_from_copy(scratch: &ScratchDir) -> TestResult {
        let header: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        fs::copy(backup_of(&header), &header)?;
        Ok(())
    }

    #[test]
    fn replace_recovery_key_rewrites_the_header_backup_too() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let first: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.replace_recovery_key(PASSWORD)?;
        vault.lock()?;
        restore_header_from_copy(&scratch)?;
        assert!(matches!(
            reopened(&scratch).recover_password(&first, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn recover_password_rewrites_the_header_backup_too() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.lock()?;
        vault.recover_password(&recovery_key, NEW_PASSWORD)?;
        restore_header_from_copy(&scratch)?;
        let restored: Vault = reopened(&scratch);
        assert!(matches!(
            restored.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        restored.unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_with_a_wrong_current_password_fails_and_keeps_the_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.change_password("not the right password at all", NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        vault.lock()?;
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_to_a_short_password_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.change_password(PASSWORD, "too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    #[test]
    fn change_password_while_locked_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(
            vault.change_password(PASSWORD, NEW_PASSWORD),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn recover_with_the_key_from_create_sets_a_new_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"still here")?;
        assert!(vault.has_recovery_key()?);
        vault.lock()?;
        let reopened: Vault = reopened(&scratch);
        reopened.recover_password(&recovery_key.to_lowercase(), NEW_PASSWORD)?;
        assert!(matches!(
            reopened.unlock(PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.unlock(NEW_PASSWORD)?;
        assert_eq!(read_back(&reopened, &node)?, b"still here");
        Ok(())
    }

    #[test]
    fn recovery_key_test_accepts_the_current_key_only_and_changes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let first: Zeroizing<String> = vault.create(PASSWORD)?;
        let first_opens: bool = vault.test_recovery_key(&first.to_lowercase()).is_ok();
        let (second, _): (Zeroizing<String>, Option<PathBuf>) =
            vault.replace_recovery_key(PASSWORD)?;
        let header: Vec<u8> = fs::read(vault.root().join(HEADER_FILE))?;
        assert!(first_opens);
        vault.test_recovery_key(&second)?;
        assert!(matches!(
            vault.test_recovery_key(&first),
            Err(VaultError::WrongPassword)
        ));
        assert_eq!(fs::read(vault.root().join(HEADER_FILE))?, header);
        Ok(())
    }

    #[test]
    fn recovery_key_test_during_an_unfinished_rekey_accepts_the_current_key() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.begin_rekey(PASSWORD)?;
        vault.test_recovery_key(&recovery_key)?;
        Ok(())
    }

    #[test]
    fn recovery_key_test_while_locked_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.lock()?;
        assert!(matches!(
            vault.test_recovery_key(&recovery_key),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn verify_password_accepts_only_the_password_and_changes_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let header: Vec<u8> = fs::read(vault.root().join(HEADER_FILE))?;
        vault.verify_password(PASSWORD)?;
        assert!(matches!(
            vault.verify_password(NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        assert_eq!(fs::read(vault.root().join(HEADER_FILE))?, header);
        Ok(())
    }

    #[test]
    fn verify_password_during_an_unfinished_rekey_accepts_the_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.begin_rekey(PASSWORD)?;
        vault.verify_password(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn verify_password_while_locked_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        assert!(matches!(
            vault.verify_password(PASSWORD),
            Err(VaultError::Locked)
        ));
        Ok(())
    }

    #[test]
    fn recover_with_another_key_fails_as_a_wrong_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let other_key: Zeroizing<String> = recovery::format(&*recovery::generate()?);
        assert!(matches!(
            reopened(&scratch).recover_password(&other_key, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn recover_with_a_garbled_key_is_rejected() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        assert!(matches!(
            reopened(&scratch).recover_password("not-a-key", NEW_PASSWORD),
            Err(VaultError::Rejected(_))
        ));
        Ok(())
    }

    #[test]
    fn replace_recovery_key_makes_the_previous_key_fail() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let first: Zeroizing<String> = vault.create(PASSWORD)?;
        let (second, stale_copy): (Zeroizing<String>, Option<PathBuf>) =
            vault.replace_recovery_key(PASSWORD)?;
        assert_eq!(stale_copy, None);
        vault.lock()?;
        let reopened: Vault = reopened(&scratch);
        assert!(matches!(
            reopened.recover_password(&first, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        reopened.recover_password(&second, NEW_PASSWORD)?;
        reopened.unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn replace_recovery_key_with_a_wrong_password_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        assert!(matches!(
            vault.replace_recovery_key("not the right password at all"),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn unlock_of_a_header_without_a_recovery_key_works() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let path: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header
            .as_object_mut()
            .ok_or("the header is not an object")?
            .remove("recovery")
            .ok_or("the header has no recovery slot")?;
        fs::write(&path, serde_json::to_vec(&header)?)?;
        let vault: Vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert!(!vault.has_recovery_key()?);
        Ok(())
    }

    #[test]
    fn recover_password_without_a_recovery_slot_fails_as_a_wrong_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let path: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        let mut header: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        header
            .as_object_mut()
            .ok_or("the header is not an object")?
            .remove("recovery");
        fs::write(&path, serde_json::to_vec(&header)?)?;
        let any_key: String = ["0000"; 13].join("-");
        assert!(matches!(
            reopened(&scratch).recover_password(&any_key, NEW_PASSWORD),
            Err(VaultError::WrongPassword)
        ));
        Ok(())
    }

    #[test]
    fn recover_password_with_a_short_password_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.lock()?;
        assert!(matches!(
            reopened(&scratch).recover_password(&recovery_key, "too short"),
            Err(VaultError::WeakPassword)
        ));
        Ok(())
    }

    #[test]
    fn change_password_when_the_header_copy_cannot_be_written_succeeds_and_removes_the_copy()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let header: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        // The copy's own temp file is a folder, so writing the copy fails.
        fs::create_dir(backup_of(&header).with_extension("tmp"))?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        assert!(!backup_of(&header).exists());
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }

    #[test]
    fn change_password_when_the_stale_header_copy_cannot_be_removed_still_succeeds() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let header: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        fs::remove_file(backup_of(&header))?;
        // A folder in the copy's place can be neither replaced nor removed as a file.
        fs::create_dir(backup_of(&header))?;
        vault.change_password(PASSWORD, NEW_PASSWORD)?;
        vault.lock()?;
        assert!(backup_of(&header).is_dir());
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }

    /// A locked vault whose header copy differs from the header, as a failed update leaves it.
    fn vault_with_a_stale_header_copy(
        scratch: &ScratchDir,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        new_vault(scratch)?.lock()?;
        let copy: PathBuf = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        fs::write(&copy, b"{\"stale\": true}")?;
        Ok(copy)
    }

    #[test]
    fn unlock_rewrites_a_header_copy_that_differs_from_the_header() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let copy: PathBuf = vault_with_a_stale_header_copy(&scratch)?;
        let vault: Vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        let header: Vec<u8> = fs::read(scratch.0.join("vault").join(HEADER_FILE))?;
        assert_eq!(fs::read(&copy)?, header);
        assert_eq!(vault.stale_header_copy()?, None);
        Ok(())
    }

    #[test]
    fn unlock_leaves_a_header_copy_identical_to_the_header() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let copy: PathBuf = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        // A rewrite would fail on this folder and then remove the copy.
        fs::create_dir(copy.with_extension("tmp"))?;
        reopened(&scratch).unlock(PASSWORD)?;
        assert!(copy.is_file());
        Ok(())
    }

    #[test]
    fn unlock_removes_a_differing_header_copy_it_cannot_rewrite() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let copy: PathBuf = vault_with_a_stale_header_copy(&scratch)?;
        fs::create_dir(copy.with_extension("tmp"))?;
        let vault: Vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert!(!copy.exists());
        assert_eq!(vault.stale_header_copy()?, None);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_reports_a_differing_header_copy_it_can_neither_rewrite_nor_remove() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let copy: PathBuf = vault_with_a_stale_header_copy(&scratch)?;
        let _other_program: File = hold_open(&copy, SHARE_READ)?;
        let vault: Vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert_eq!(fs::read(&copy)?, b"{\"stale\": true}");
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn change_password_reports_a_header_copy_it_can_neither_update_nor_remove() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let copy: PathBuf = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program: File = hold_open(&copy, SHARE_READ)?;
        assert_eq!(vault.change_password(PASSWORD, NEW_PASSWORD)?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_reports_a_header_copy_it_cannot_read() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        new_vault(&scratch)?.lock()?;
        let copy: PathBuf = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program: File = hold_open(&copy, SHARE_NOTHING)?;
        let vault: Vault = reopened(&scratch);
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn stale_header_copy_counts_a_copy_it_cannot_read_as_stale() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let copy: PathBuf = backup_of(&scratch.0.join("vault").join(HEADER_FILE));
        let _other_program: File = hold_open(&copy, SHARE_NOTHING)?;
        assert_eq!(vault.stale_header_copy()?, Some(copy));
        Ok(())
    }

    #[test]
    fn change_password_heals_a_differing_header_copy_before_writing_the_header() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let header: PathBuf = scratch.0.join("vault").join(HEADER_FILE);
        fs::write(backup_of(&header), b"{\"stale\": true}")?;
        // The header's own temp file is a folder, so writing the header fails after the heal.
        fs::create_dir(header.with_extension("tmp"))?;
        assert!(vault.change_password(PASSWORD, NEW_PASSWORD).is_err());
        assert_eq!(fs::read(backup_of(&header))?, fs::read(&header)?);
        Ok(())
    }

    #[test]
    fn recover_while_another_window_has_the_vault_open_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let first: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = first.create(PASSWORD)?;
        let refused: Result<(), VaultError> =
            reopened(&scratch).recover_password(&recovery_key, NEW_PASSWORD);
        assert!(
            matches!(refused, Err(VaultError::Rejected(ref reason)) if reason == OPEN_ELSEWHERE)
        );
        first.lock()?;
        reopened(&scratch).unlock(PASSWORD)?;
        Ok(())
    }

    #[test]
    fn recover_while_this_window_has_the_vault_open_sets_the_new_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = reopened(&scratch);
        let recovery_key: Zeroizing<String> = vault.create(PASSWORD)?;
        vault.recover_password(&recovery_key, NEW_PASSWORD)?;
        vault.lock()?;
        reopened(&scratch).unlock(NEW_PASSWORD)?;
        Ok(())
    }
}
