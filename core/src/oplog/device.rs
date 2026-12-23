//! This device's identity in a format 2 vault: an Ed25519 key, kept outside the vault folder in
//! `devices/<vault id>.json` with where its log ended. A vault folder copied to another machine,
//! or put back from a backup, holds a log that no longer ends there, so the device then takes a
//! new key rather than write a second history under the same id.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::{DeviceId, Frame, Log, VaultId};
use crate::crypto::{from_hex, from_hex_bytes, random_bytes, to_hex};
use crate::journal;
use crate::vault::write_atomic;

/// Where this device's log ended when it last wrote to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    /// Number of the last frame; 0 before the first.
    pub seq: u64,
    /// Hash of the last frame; zeros before the first.
    pub hash: [u8; 32],
}

impl Head {
    pub const EMPTY: Self = Self {
        seq: 0,
        hash: [0; 32],
    };

    /// Where `log` ends.
    #[must_use]
    pub fn of(log: &Log) -> Self {
        log.frames.last().map_or(Self::EMPTY, Self::at)
    }

    /// Where a log ending with `frame` ends.
    #[must_use]
    pub const fn at(frame: &Frame) -> Self {
        Self {
            seq: frame.position.seq,
            hash: frame.hash,
        }
    }
}

pub struct Device {
    pub key: SigningKey,
    pub head: Head,
}

impl Device {
    pub fn generate() -> anyhow::Result<Self> {
        Ok(Self {
            key: SigningKey::from_bytes(&Zeroizing::new(random_bytes()?)),
            head: Head::EMPTY,
        })
    }

    #[must_use]
    pub fn id(&self) -> DeviceId {
        DeviceId::of(&self.key.verifying_key())
    }

    /// True when `log`, this device's log as the vault folder holds it, is the one this device
    /// wrote: it ends at the recorded head, or one batch past it when Fortress stopped between
    /// writing a batch and recording it. Any other log, shorter or forked, belongs to a copy.
    #[must_use]
    pub fn wrote(&self, log: &Log) -> bool {
        if Head::of(log) == self.head {
            return true;
        }
        let Some((_, before)): Option<(&Frame, &[Frame])> = log.frames.split_last() else {
            return false;
        };
        let previous: Head = before
            .iter()
            .rev()
            .find(|frame| !frame.continues)
            .map_or(Head::EMPTY, Head::at);
        previous == self.head
    }
}

/// Seals this device's secret key at rest, so a copy of its file alone gives nothing away. The
/// app passes the protection of its OS (DPAPI on Windows): this crate makes no OS call.
pub trait SecretProtector: Send + Sync {
    fn protect(&self, secret: &[u8]) -> io::Result<Vec<u8>>;
    /// Fails on anything `protect` did not return for this OS account.
    fn unprotect(&self, sealed: &[u8]) -> io::Result<Zeroizing<Vec<u8>>>;
}

/// Exactly one of `secret` and `sealed_secret` is set.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    /// The secret key in hex: written without a protector, or before Fortress had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    /// The secret key as the protector sealed it, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed_secret: Option<String>,
    head_seq: u64,
    head_hash: String,
}

impl Drop for Stored {
    fn drop(&mut self) {
        if let Some(secret) = self.secret.as_mut() {
            secret.zeroize();
        }
    }
}

/// The device keys of every vault this OS account opened, one file per vault.
pub struct Devices {
    folder: PathBuf,
    protector: Option<Arc<dyn SecretProtector>>,
}

impl Devices {
    #[must_use]
    pub const fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            protector: None,
        }
    }

    /// Seals each key it saves with `protector`, which also opens the keys it loads.
    #[must_use]
    pub fn with_protector(self, protector: Arc<dyn SecretProtector>) -> Self {
        Self {
            protector: Some(protector),
            ..self
        }
    }

    fn path(&self, vault: &VaultId) -> PathBuf {
        self.folder.join(format!("{}.json", String::from(*vault)))
    }

    /// This device in `vault`, `None` when it never wrote to that vault, or its file is damaged
    /// or sealed for another account. A key found in plain hex is sealed now, when it can be.
    pub fn load(&self, vault: &VaultId) -> io::Result<Option<Device>> {
        let bytes: Zeroizing<Vec<u8>> = match fs::read(self.path(vault)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => Zeroizing::new(other?),
        };
        let Ok(stored) = serde_json::from_slice::<Stored>(&bytes) else {
            return Ok(None);
        };
        let Some(device) = self.parse(&stored) else {
            return Ok(None);
        };
        if stored.secret.is_some() && self.protector.is_some() {
            // The plain key still works, so a failure to seal it must not keep the vault shut.
            if let Err(error) = self.save(vault, &device) {
                journal::error(&format!("could not seal this device's key: {error}"));
            }
        }
        Ok(Some(device))
    }

    /// Records this device's key and head for `vault`, replacing what was there.
    pub fn save(&self, vault: &VaultId, device: &Device) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let secret: &[u8] = device.key.as_bytes();
        let (plain, sealed): (Option<String>, Option<String>) = match &self.protector {
            Some(protector) => (None, Some(to_hex(&protector.protect(secret)?))),
            None => (Some(to_hex(secret)), None),
        };
        let stored: Stored = Stored {
            secret: plain,
            sealed_secret: sealed,
            head_seq: device.head.seq,
            head_hash: to_hex(&device.head.hash),
        };
        let json: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(&stored)?);
        write_atomic(&self.path(vault), &json)
    }

    fn parse(&self, stored: &Stored) -> Option<Device> {
        let secret: Zeroizing<[u8; 32]> = self.secret(stored)?;
        Some(Device {
            key: SigningKey::from_bytes(&secret),
            head: Head {
                seq: stored.head_seq,
                hash: from_hex(&stored.head_hash)?,
            },
        })
    }

    fn secret(&self, stored: &Stored) -> Option<Zeroizing<[u8; 32]>> {
        match (&stored.secret, &stored.sealed_secret) {
            (Some(plain), None) => from_hex::<32>(plain).map(Zeroizing::new),
            (None, Some(sealed)) => {
                let protector: &Arc<dyn SecretProtector> = self.protector.as_ref()?;
                let opened: Zeroizing<Vec<u8>> =
                    protector.unprotect(&from_hex_bytes(sealed)?).ok()?;
                <[u8; 32]>::try_from(opened.as_slice())
                    .ok()
                    .map(Zeroizing::new)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::MasterKey;
    use crate::oplog::{Batch, Change, Hlc, Op, Position, open_frame, seal_frame};
    use crate::testing::ScratchDir;
    use crate::testing::{FlipProtector, TestResult};

    /// The log of `count` frames `device` writes in `vault`.
    fn log_of(
        device: &Device,
        vault: &VaultId,
        count: u64,
    ) -> Result<Log, Box<dyn std::error::Error>> {
        let key: MasterKey = MasterKey::generate()?;
        let mut log: Log = Log {
            frames: Vec::new(),
            end: 4,
            torn: false,
            damaged: None,
        };
        for _ in 0..count {
            let position: Position = log.next(0);
            let change: Change = Change {
                hlc: Hlc::default(),
                op: Op::Purge { ids: Vec::new() },
            };
            let batch: Batch<'_> = Batch {
                changes: &[change],
                continues: false,
            };
            let bytes: Vec<u8> = seal_frame(vault, &key, &device.key, &position, &batch)?;
            let frame: Frame = open_frame(vault, &device.id(), &key, &bytes)?;
            log.frames.push(frame);
        }
        Ok(log)
    }

    #[test]
    fn devices_save_then_load_gives_back_the_key_and_head() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let devices: Devices = Devices::new(scratch.0.join("devices"));
        let vault: VaultId = VaultId::generate()?;
        let mut device: Device = Device::generate()?;
        device.head = Head {
            seq: 3,
            hash: [5; 32],
        };
        devices.save(&vault, &device)?;
        let loaded: Device = devices.load(&vault)?.ok_or("no device")?;
        assert_eq!((loaded.id(), loaded.head), (device.id(), device.head));
        assert!(devices.load(&VaultId::generate()?)?.is_none());
        Ok(())
    }

    #[test]
    fn devices_load_of_a_damaged_file_is_none() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let devices: Devices = Devices::new(scratch.0.clone());
        let vault: VaultId = VaultId::generate()?;
        fs::write(devices.path(&vault), b"{\"secret\":\"zz\"}")?;
        assert!(devices.load(&vault)?.is_none());
        Ok(())
    }

    #[test]
    fn device_wrote_its_log_when_it_ends_at_the_head_or_one_frame_past() -> TestResult {
        let vault: VaultId = VaultId::generate()?;
        let mut device: Device = Device::generate()?;
        let log: Log = log_of(&device, &vault, 3)?;
        let (empty, one): (Log, Log) = (log_of(&device, &vault, 0)?, log_of(&device, &vault, 1)?);
        assert!(device.wrote(&empty));
        assert!(device.wrote(&one));
        device.head = Head::of(&log);
        assert!(device.wrote(&log));
        let mut longer: Log = log_of(&device, &vault, 0)?;
        longer.frames = log.frames[..2].to_vec();
        device.head = Head::of(&longer);
        assert!(device.wrote(&log));
        Ok(())
    }

    #[test]
    fn device_wrote_its_log_when_it_ends_one_batch_of_several_frames_past_the_head() -> TestResult {
        let vault: VaultId = VaultId::generate()?;
        let mut device: Device = Device::generate()?;
        let mut log: Log = log_of(&device, &vault, 3)?;
        log.frames[1].continues = true;
        device.head = Head::at(&log.frames[0]);
        let past_one_batch: bool = device.wrote(&log);
        log.frames[0].continues = true;
        let still_past_one: bool = device.wrote(&log);
        device.head = Head::EMPTY;
        assert_eq!(
            (past_one_batch, still_past_one, device.wrote(&log)),
            (true, false, true)
        );
        Ok(())
    }

    #[test]
    fn device_did_not_write_a_shorter_a_much_longer_or_a_forked_log() -> TestResult {
        let vault: VaultId = VaultId::generate()?;
        let mut device: Device = Device::generate()?;
        let log: Log = log_of(&device, &vault, 3)?;
        device.head = Head::of(&log);
        let shorter: Log = log_of(&device, &vault, 2)?;
        assert!(!device.wrote(&shorter));
        let mut cut: Log = log_of(&device, &vault, 0)?;
        cut.frames = log.frames[..1].to_vec();
        device.head = Head::of(&cut);
        assert!(!device.wrote(&log));
        device.head = Head {
            seq: 3,
            hash: [1; 32],
        };
        assert!(!device.wrote(&log));
        Ok(())
    }

    /// A protector whose OS service fails.
    struct BrokenProtector;

    impl SecretProtector for BrokenProtector {
        fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
            Err(io::Error::other("protection unavailable"))
        }

        fn unprotect(&self, _: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
            Err(io::Error::other("protection unavailable"))
        }
    }

    fn sealing(folder: PathBuf) -> Devices {
        Devices::new(folder).with_protector(Arc::new(FlipProtector))
    }

    fn stored(
        devices: &Devices,
        vault: &VaultId,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&fs::read(devices.path(vault))?)?)
    }

    #[test]
    fn devices_with_a_protector_store_only_the_sealed_key_and_load_it_back() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let devices: Devices = sealing(scratch.0.clone());
        let (vault, device): (VaultId, Device) = (VaultId::generate()?, Device::generate()?);
        devices.save(&vault, &device)?;
        let json: serde_json::Value = stored(&devices, &vault)?;
        let sealed: String = to_hex(&FlipProtector.protect(device.key.as_bytes())?);
        assert_eq!(
            (json.get("secret"), json["sealedSecret"].as_str()),
            (None, Some(sealed.as_str()))
        );
        assert_eq!(devices.load(&vault)?.ok_or("no device")?.id(), device.id());
        Ok(())
    }

    #[test]
    fn devices_with_a_protector_seal_a_key_found_in_plain_hex() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (vault, device): (VaultId, Device) = (VaultId::generate()?, Device::generate()?);
        Devices::new(scratch.0.clone()).save(&vault, &device)?;
        let devices: Devices = sealing(scratch.0.clone());
        let loaded: Device = devices.load(&vault)?.ok_or("no device")?;
        let json: serde_json::Value = stored(&devices, &vault)?;
        assert_eq!(loaded.id(), device.id());
        assert_eq!(
            (json.get("secret"), json["sealedSecret"].is_string()),
            (None, true)
        );
        Ok(())
    }

    #[test]
    fn devices_load_of_a_sealed_key_without_its_protector_is_none() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: VaultId = VaultId::generate()?;
        sealing(scratch.0.clone()).save(&vault, &Device::generate()?)?;
        let broken: Devices =
            Devices::new(scratch.0.clone()).with_protector(Arc::new(BrokenProtector));
        assert!(Devices::new(scratch.0.clone()).load(&vault)?.is_none());
        assert!(broken.load(&vault)?.is_none());
        Ok(())
    }

    #[test]
    fn devices_save_fails_when_the_protector_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let devices: Devices =
            Devices::new(scratch.0.clone()).with_protector(Arc::new(BrokenProtector));
        let vault: VaultId = VaultId::generate()?;
        assert!(devices.save(&vault, &Device::generate()?).is_err());
        assert!(!devices.path(&vault).exists());
        Ok(())
    }
}
