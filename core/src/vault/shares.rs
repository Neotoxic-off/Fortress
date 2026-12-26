//! The shared folders of a vault: each is a vault of its own, in a folder inside this one, and
//! the secret that opens it is in a record here. So they open with the vault, and only with it.

use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::records::Record;
use super::{Vault, VaultError};
use crate::config::vault_root;
use crate::crypto::{random_bytes, to_hex};
use crate::index::{NodeId, RecordKind};
use crate::oplog::{DeviceId, VaultId};
use crate::secret::Secret;

const VERSION: u32 = 1;
const SHARED_DIR: &str = "shared";
const SECRET_BYTES: usize = 32;

/// How this vault opens a shared folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Share {
    version: u32,
    pub folder: VaultId,
    /// The device that takes part in it. The user's other PCs, which receive this record too, are
    /// invited each on their own.
    pub device: DeviceId,
    pub secret: Secret,
    /// What it was called when it was added, shown while it does not open.
    pub name: String,
}

impl Share {
    #[must_use]
    pub const fn new(folder: VaultId, device: DeviceId, secret: Secret, name: String) -> Self {
        Self {
            version: VERSION,
            folder,
            device,
            secret,
            name,
        }
    }
}

/// A new secret for one copy of a shared folder.
pub fn new_share_secret() -> anyhow::Result<Secret> {
    let bytes: Zeroizing<[u8; SECRET_BYTES]> = Zeroizing::new(random_bytes()?);
    Ok(Secret::new(to_hex(bytes.as_slice())))
}

impl Vault {
    /// Where the shared folder `id` is: as a vault in a backup, so a backup opens it the same way.
    #[must_use]
    pub fn share_root(&self, id: &VaultId) -> PathBuf {
        vault_root(&share_location(self.root(), id))
    }

    /// Every shared folder of this vault, those of the user's other PCs included.
    pub fn shares(&self) -> Result<Vec<Share>, VaultError> {
        Ok(self
            .kept_shares()?
            .into_iter()
            .map(|(_, share)| share)
            .collect())
    }

    fn kept_shares(&self) -> Result<Vec<(NodeId, Share)>, VaultError> {
        Ok(self
            .records(RecordKind::Share)?
            .iter()
            .filter_map(|record: &Record| Some((record.id.clone(), record.parse::<Share>()?)))
            .filter(|(_, share)| share.version <= VERSION)
            .collect())
    }

    pub fn keep_share(&self, share: &Share) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let json: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(share)?);
        self.write_record(RecordKind::Share, &json, &[]).map(drop)
    }

    /// Forgets the shared folder `folder` as `device`, which leaves those of other PCs.
    pub fn forget_share(&self, folder: &VaultId, device: &DeviceId) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let forgotten: Vec<NodeId> = self
            .kept_shares()?
            .into_iter()
            .filter(|(_, share)| share.folder == *folder && share.device == *device)
            .map(|(id, _)| id)
            .collect();
        self.delete_records(&forgotten)
    }
}

/// The folder in the vault, or the backup, at `root` that holds the shared folder `id`.
#[must_use]
pub fn share_location(root: &Path, id: &VaultId) -> PathBuf {
    root.join(SHARED_DIR).join(String::from(*id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::Device;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, new_vault};

    #[test]
    fn a_shared_folder_is_kept_with_its_secret_until_this_pc_leaves_it() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let folder: VaultId = VaultId::generate()?;
        let share = || -> Result<Share, Box<dyn std::error::Error>> {
            let device: DeviceId = Device::generate()?.id();
            let secret: Secret = new_share_secret()?;
            Ok(Share::new(folder, device, secret, "Trip".to_owned()))
        };
        let (mine, other_pc): (Share, Share) = (share()?, share()?);
        vault.keep_share(&mine)?;
        vault.keep_share(&other_pc)?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!(vault.shares()?.len(), 2);
        assert_eq!(vault.nodes()?, []);
        vault.forget_share(&folder, &mine.device)?;
        assert_eq!(vault.shares()?, [other_pc]);
        assert!(vault.share_root(&folder).starts_with(vault.root()));
        Ok(())
    }
}
