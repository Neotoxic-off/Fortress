//! The encrypted list of exports in progress, kept in the vault folder so the plaintext a crash
//! leaves outside the vault is found and wiped at the next unlock. Every entry read back is
//! checked: a list that is not one, or an entry naming files Fortress never writes, is refused.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto::MasterKey;
use crate::index::NodeId;
use crate::journal;
use crate::trusted_file::TrustedFile;

const KIND: &str = "fortress-exports";
const VERSION: u32 = 1;
const PART_SUFFIX: &str = ".part";

/// Files an export is writing outside the vault: the partial plaintext copy and the empty file
/// that reserves its final name, both in the same folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingExport {
    pub part: PathBuf,
    pub placeholder: PathBuf,
}

impl PendingExport {
    /// A new entry for `name` in `directory`, with a random partial-copy name.
    pub fn start(directory: &Path, name: &str) -> Result<Self> {
        let token: NodeId = NodeId::generate()?;
        Ok(Self {
            part: directory.join(format!(".{}{PART_SUFFIX}", token.as_str())),
            placeholder: directory.join(name),
        })
    }

    /// The folder and the name of the placeholder.
    pub fn placeholder_parts(&self) -> Option<(&Path, &str)> {
        let name: &str = self.placeholder.file_name().and_then(OsStr::to_str)?;
        Some((self.placeholder.parent()?, name))
    }

    /// True for an entry `start` could have made: a ".<32 hex>.part" copy next to its placeholder.
    fn is_valid(&self) -> bool {
        let named: bool = self
            .part
            .file_name()
            .and_then(OsStr::to_str)
            .and_then(|name| name.strip_prefix('.')?.strip_suffix(PART_SUFFIX))
            .is_some_and(|token| NodeId::try_from(token.to_owned()).is_ok());
        named
            && self.placeholder_parts().is_some()
            && self.part.parent() == self.placeholder.parent()
    }
}

#[derive(Serialize, Deserialize)]
struct ExportList {
    kind: String,
    version: u32,
    entries: Vec<PendingExport>,
}

pub fn encode(key: &MasterKey, entries: &[PendingExport]) -> Result<Vec<u8>> {
    let list: ExportList = ExportList {
        kind: KIND.to_owned(),
        version: VERSION,
        entries: entries.to_vec(),
    };
    let plain: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(&list)?);
    TrustedFile::ExportList.seal(key, &plain)
}

/// The valid entries of a saved list; fails when the bytes are not an export list.
pub fn decode(key: &MasterKey, bytes: &[u8]) -> Result<Vec<PendingExport>> {
    let plain: Zeroizing<Vec<u8>> = TrustedFile::ExportList.open(key, bytes)?;
    let list: ExportList = serde_json::from_slice(&plain)?;
    if list.kind != KIND || list.version != VERSION {
        bail!("not a Fortress export list");
    }
    let count: usize = list.entries.len();
    let valid: Vec<PendingExport> = list
        .entries
        .into_iter()
        .filter(PendingExport::is_valid)
        .collect();
    if valid.len() < count {
        journal::error(&format!(
            "ignored {} export list entries Fortress never writes",
            count - valid.len()
        ));
    }
    Ok(valid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestResult;

    fn entry(part: &str, placeholder: &str) -> PendingExport {
        PendingExport {
            part: PathBuf::from(part),
            placeholder: PathBuf::from(placeholder),
        }
    }

    #[test]
    fn decode_returns_what_encode_saved() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let saved: PendingExport = PendingExport::start(Path::new("C:/Out"), "notes.txt")?;
        let bytes: Vec<u8> = encode(&key, std::slice::from_ref(&saved))?;
        assert_eq!(decode(&key, &bytes)?, [saved]);
        Ok(())
    }

    #[test]
    fn decode_of_bytes_with_another_tag_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let plain: &[u8; 41] = br#"{"kind":"photo","version":1,"entries":[]}"#;
        assert!(decode(&key, &TrustedFile::ExportList.seal(&key, plain)?).is_err());
        Ok(())
    }

    #[test]
    fn decode_of_an_untagged_list_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let plain: &[u8; 52] = br#"[{"part":"C:/Out/.a.part","placeholder":"C:/Out/a"}]"#;
        assert!(decode(&key, &TrustedFile::ExportList.seal(&key, plain)?).is_err());
        Ok(())
    }

    #[test]
    fn decode_ignores_entries_fortress_never_writes() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let token: &str = "0123456789abcdef0123456789abcdef";
        let good: PendingExport = entry(&format!("C:/Out/.{token}.part"), "C:/Out/notes.txt");
        let entries: [PendingExport; 4] = [
            entry(
                "C:/Users/me/Documents/thesis.docx",
                "C:/Users/me/Documents/x",
            ),
            entry(&format!("C:/Elsewhere/.{token}.part"), "C:/Out/notes.txt"),
            entry(&format!("C:/Out/.{token}.txt"), "C:/Out/notes.txt"),
            good.clone(),
        ];
        assert_eq!(decode(&key, &encode(&key, &entries)?)?, [good]);
        Ok(())
    }
}
