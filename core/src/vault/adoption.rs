//! Vaults written before the files Fortress trusts carried a proof (`crate::trusted_file`): this
//! machine gives them one once, and from then on takes a file without it for a planted one.

use std::fs;
use std::io;
use std::path::PathBuf;

use anyhow::Result;

use super::pending_exports::EXPORTS_FILE;
use super::settings::SETTINGS_FILE;
use super::{INDEX_FILE, Vault, decode_index, write_atomic};
use crate::crypto::MasterKey;
use crate::journal;
use crate::trusted_file::TrustedFile;

impl Vault {
    /// Runs before the files are read. Without a record of this vault here, nothing tells who
    /// wrote them: the index is still taken, as an older one would be, but settings that could
    /// weaken the protection and a list of files to wipe are not.
    pub(super) fn adopt_files(&self, key: &MasterKey) {
        let known: bool = match self.proves_files(key) {
            Some(true) => return,
            Some(false) => true,
            None => false,
        };
        let adopted: Result<()> = self.adopt(key, TrustedFile::Index).and_then(|()| {
            if known {
                self.adopt_the_rest(key)
            } else {
                Ok(())
            }
        });
        match adopted {
            Ok(()) if known => self.record_proofs(key),
            Ok(()) => {}
            Err(error) => journal::error(&format!(
                "the files of an older Fortress could not be sealed: {error:#}"
            )),
        }
    }

    fn adopt_the_rest(&self, key: &MasterKey) -> Result<()> {
        self.adopt(key, TrustedFile::Settings)?;
        self.adopt(key, TrustedFile::ExportList)
    }

    /// Leaves alone a file that does not open, or an index of a newer Fortress: the unlock tells.
    fn adopt(&self, key: &MasterKey, file: TrustedFile) -> Result<()> {
        let path: PathBuf = self.root.join(match file {
            TrustedFile::Index => INDEX_FILE,
            TrustedFile::Settings => SETTINGS_FILE,
            TrustedFile::ExportList => EXPORTS_FILE,
        });
        let bytes: Vec<u8> = match fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        if file == TrustedFile::Index && !matches!(decode_index(key, &bytes), Ok(Ok(_))) {
            return Ok(());
        }
        match file.adopted(key, &bytes) {
            Ok(Some(sealed)) => Ok(write_atomic(&path, &sealed)?),
            Ok(None) | Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::rollback::RollbackRecords;
    use super::*;
    use crate::config::{AutoLockMinutes, Protection};
    use crate::crypto::{decrypt_bytes, encrypt_bytes};
    use crate::index::Node;
    use crate::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
    use crate::vault::VaultError;
    use crate::vault::tests::relock;

    fn recorded(scratch: &ScratchDir) -> Vault {
        Vault::new(scratch.0.join("vault"), FAST_KDF)
            .with_rollback_records(RollbackRecords::new(scratch.0.join("records")))
    }

    /// Takes the proof out of the file at `path`, as an older Fortress wrote it.
    fn without_proof(key: &MasterKey, path: &Path) -> TestResult {
        let plain: Vec<u8> = decrypt_bytes(key, &fs::read(path)?)?;
        let mut json: serde_json::Value = serde_json::from_slice(&plain)?;
        json.as_object_mut().ok_or("not an object")?.remove("proof");
        fs::write(path, encrypt_bytes(key, &serde_json::to_vec(&json)?)?)?;
        Ok(())
    }

    /// An open vault with weak protection, its files as Fortress 1.1 left them.
    fn older_vault(scratch: &ScratchDir) -> Result<Vault, Box<dyn std::error::Error>> {
        let vault: Vault = recorded(scratch);
        vault.create(PASSWORD)?;
        vault.save_protection(weak()?)?;
        for file in [INDEX_FILE, SETTINGS_FILE] {
            without_proof(&vault.key()?, &vault.root.join(file))?;
        }
        Ok(vault)
    }

    fn weak() -> Result<Protection, String> {
        Ok(Protection {
            content_protection: false,
            auto_lock_minutes: AutoLockMinutes::try_from(30)?,
            check_updates: false,
        })
    }

    #[test]
    fn files_of_an_older_fortress_are_taken_once_where_the_vault_is_known() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = older_vault(&scratch)?;
        vault.forget_proofs(&vault.key()?)?;
        relock(&vault)?;
        assert_eq!(vault.protection()?, Some(weak()?));
        without_proof(&vault.key()?, &vault.root.join(SETTINGS_FILE))?;
        assert_eq!(vault.protection()?, None);
        Ok(())
    }

    #[test]
    fn a_vault_unknown_here_opens_without_the_protection_no_one_vouches_for() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = older_vault(&scratch)?;
        fs::remove_dir_all(scratch.0.join("records"))?;
        relock(&vault)?;
        relock(&vault)?;
        assert_eq!(vault.protection()?, None);
        Ok(())
    }

    #[test]
    fn an_imported_document_copied_over_the_index_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = recorded(&scratch);
        vault.create(PASSWORD)?;
        let planted: &[u8] = br#"{"version":2,"nodes":[],"purged":[],"generation":999}"#;
        let node: Node = import(&vault, &scratch, "list.json", planted)?;
        vault.lock()?;
        let blob: PathBuf = vault.root.join("blobs").join(node.id.as_str());
        fs::copy(blob, vault.root.join(INDEX_FILE))?;
        assert!(matches!(
            vault.unlock(PASSWORD),
            Err(VaultError::OlderCopy(_))
        ));
        Ok(())
    }
}
