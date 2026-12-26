//! Records: small documents Fortress keeps for itself in the vault, such as stars and tags. Each
//! is an ordinary encrypted file with a type of its own, so it is backed up, re-keyed, checked and
//! synced like the rest, and it never shows among the user's items.
//!
//! A record is never changed in place: a new one is written, then those it replaces are deleted.
//! Two devices changing the same thing at once leave two records, which the next reader merges.

use std::fs::File;
use std::io::Cursor;
use std::sync::MutexGuard;

use anyhow::anyhow;
use serde::de::DeserializeOwned;
use zeroize::Zeroizing;

use super::{FileInfo, NewFile, StagedFile, Vault, VaultError};
use crate::crypto::BlobReader;
use crate::index::{Index, Node, NodeId, RecordKind};
use crate::journal;
use crate::parallel;

/// The size of a record says nothing about what it holds: it is filled up to this many bytes.
const PADDING_BYTES: usize = 4096;
/// Far above any record Fortress writes; a larger one, from a broken device, is not read.
const MOST_RECORD_BYTES: u64 = 8 * 1024 * 1024;

/// Far above what a person keeps; it bounds the memory records of a broken device can take.
const MOST_BYTES_AT_ONCE: u64 = 256 * 1024 * 1024;
/// How long a new record gets to reach the other devices before it stands alone.
const SETTLING_SECONDS: u64 = 24 * 60 * 60;

const TOO_LARGE: &str = "The vault keeps as much of this as it can.";

/// One document kept in the vault.
pub struct Record {
    pub id: NodeId,
    /// Seconds since the Unix epoch.
    pub written: u64,
    /// JSON, which may end in spaces.
    pub plain: Zeroizing<Vec<u8>>,
}

impl Record {
    /// The document, or `None` when this version cannot read it. The log never quotes it.
    pub(super) fn parse<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_slice(&self.plain)
            .inspect_err(|error| {
                let (id, line, column): (&str, usize, usize) =
                    (self.id.as_str(), error.line(), error.column());
                journal::error(&format!("record {id} was not understood ({line}:{column})"));
            })
            .ok()
    }
}

/// Which of `records` a new one that merges them all may replace, at `now` in milliseconds. One
/// stays: were this device lost before the new one reached the others, they would still have it.
pub(super) fn replaceable(records: &[Record], now: u64) -> Vec<NodeId> {
    let settled: u64 = (now / 1000).saturating_sub(SETTLING_SECONDS);
    let kept: Option<&Record> = records
        .iter()
        .filter(|record| record.written <= settled)
        .max_by_key(|record| (record.written, &record.id))
        .or_else(|| {
            records
                .iter()
                .min_by_key(|record| (record.written, &record.id))
        });
    records
        .iter()
        .filter(|record| kept.is_none_or(|kept| kept.id != record.id))
        .map(|record| record.id.clone())
        .collect()
}

/// `json` with spaces after it, which JSON ignores, up to the next `PADDING_BYTES`.
fn padded(json: &[u8]) -> Zeroizing<Vec<u8>> {
    let length: usize = json.len().next_multiple_of(PADDING_BYTES);
    let mut plain: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(length));
    plain.extend_from_slice(json);
    plain.resize(length, b' ');
    plain
}

/// One that could be written and never read again must not replace those it was made of.
fn too_large(json: &[u8]) -> bool {
    json.len() as u64 > MOST_RECORD_BYTES
}

impl Vault {
    /// Held while records are read, changed and written back, so no change is lost.
    pub(super) fn record_change(&self) -> Result<MutexGuard<'_, ()>, VaultError> {
        self.record_change
            .lock()
            .map_err(|_| VaultError::Internal(anyhow!("record lock poisoned")))
    }

    /// The records of one kind that can be read. One whose content did not arrive yet from
    /// another device, or is damaged, is left out and stays in the vault.
    pub fn records(&self, kind: RecordKind) -> Result<Vec<Record>, VaultError> {
        let index: Index = self.snapshot()?.1;
        let mut left: u64 = MOST_BYTES_AT_ONCE;
        let nodes: Vec<&Node> = index
            .nodes()
            .filter(|node| node.record_kind() == Some(kind))
            .take_while(|node| {
                left = left.saturating_sub(node.size());
                left > 0
            })
            .collect();
        if left == 0 {
            journal::error("the vault holds more records than Fortress reads");
        }
        let read: Vec<Option<Record>> =
            parallel::map(nodes, |node| match self.read_record(&node.id) {
                Ok(plain) => Some(Record {
                    id: node.id.clone(),
                    written: node.modified,
                    plain,
                }),
                Err(error) => {
                    journal::error(&format!(
                        "record {} was not read: {error}",
                        node.id.as_str()
                    ));
                    None
                }
            });
        Ok(read.into_iter().flatten().collect())
    }

    fn read_record(&self, id: &NodeId) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        let (mut reader, info): (BlobReader<File>, FileInfo) = self.open_blob(id)?;
        if info.size > MOST_RECORD_BYTES {
            return Err(anyhow!("a record of {} bytes", info.size).into());
        }
        if let Some(hash) = info.hash.as_deref() {
            self.check_once(id, &mut reader, hash)?;
        }
        let last: u64 = info
            .size
            .checked_sub(1)
            .ok_or_else(|| anyhow!("an empty record"))?;
        Ok(Zeroizing::new(reader.read_range(0, last)?))
    }

    /// Writes a record, then deletes for good those it replaces.
    pub fn write_record(
        &self,
        kind: RecordKind,
        json: &[u8],
        replaced: &[NodeId],
    ) -> Result<NodeId, VaultError> {
        let written: Option<NodeId> = self.write_records(kind, &[json])?.pop();
        self.delete_records(replaced)?;
        Ok(written.ok_or_else(|| anyhow!("the record was not listed"))?)
    }

    /// Writes several new records with one save of the index.
    pub(super) fn write_records(
        &self,
        kind: RecordKind,
        documents: &[impl AsRef<[u8]> + Sync],
    ) -> Result<Vec<NodeId>, VaultError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        if documents.iter().any(|json| too_large(json.as_ref())) {
            return Err(VaultError::Rejected(TOO_LARGE.to_owned()));
        }
        let staged: Vec<Result<StagedFile, VaultError>> = parallel::map(documents, |json| {
            let plain: Zeroizing<Vec<u8>> = padded(json.as_ref());
            self.stage_stream(&mut Cursor::new(plain.as_slice()), &mut |_| Ok(()))
        });
        let files: Vec<NewFile> = staged
            .into_iter()
            .map(|staged| {
                staged.map(|staged| NewFile {
                    replaces: None,
                    parent: None,
                    name: staged.id.as_str().to_owned(),
                    staged,
                    modified: None,
                })
            })
            .collect::<Result<Vec<NewFile>, VaultError>>()?;
        self.commit_as(files, Some(kind))?
            .into_iter()
            .map(|written| written.map(|node| node.id))
            .collect()
    }

    /// Deletes records for good; those another device deleted first are gone already.
    pub fn delete_records(&self, ids: &[NodeId]) -> Result<(), VaultError> {
        let purged: Vec<NodeId> = self.mutate(|index| {
            let present: Vec<NodeId> = ids
                .iter()
                .filter(|id| index.get(id).is_ok_and(Node::is_record))
                .cloned()
                .collect();
            index.purge_records(&present)
        })?;
        parallel::map(&purged, |id| self.wipe_item_files(id));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, import, new_vault};

    fn plain_records(vault: &Vault) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        vault
            .records(RecordKind::Marks)?
            .iter()
            .map(|record| {
                Ok(String::from_utf8(record.plain.to_vec())?
                    .trim_end()
                    .to_owned())
            })
            .collect()
    }

    #[test]
    fn a_record_is_kept_after_a_lock_and_replaces_the_one_before() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let first: NodeId = vault.write_record(RecordKind::Marks, b"{\"a\":1}", &[])?;
        vault.write_record(
            RecordKind::Marks,
            b"{\"a\":2}",
            std::slice::from_ref(&first),
        )?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!(plain_records(&vault)?, ["{\"a\":2}"]);
        assert!(!vault.blob_path(&first).exists());
        Ok(())
    }

    #[test]
    fn a_record_never_shows_and_cannot_be_reached_as_an_item() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = vault.write_record(RecordKind::Marks, b"{}", &[])?;
        let ids: [NodeId; 1] = [id.clone()];
        let refused: [bool; 8] = [
            vault.open_file(&id).is_err(),
            vault.thumbnail(&id).is_err(),
            vault.cached_thumbnail(&id).is_err(),
            vault.export_plan(&ids).is_err(),
            vault.rename(&id, "x").is_err(),
            vault.move_nodes(&ids, None).is_err(),
            vault.trash(&ids).is_err(),
            vault.purge(&ids).is_err(),
        ];
        assert_eq!(refused, [true; 8]);
        assert_eq!(vault.nodes()?, []);
        assert_eq!(vault.content_hashes()?.len(), 0);
        assert_eq!(plain_records(&vault)?, ["{}"]);
        Ok(())
    }

    #[test]
    fn a_file_named_like_a_record_stays_a_file() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "vnd.fortress.marks", b"{}")?;
        assert_eq!(vault.nodes()?.len(), 1);
        assert_eq!(plain_records(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_damaged_record_is_left_out_and_kept() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = vault.write_record(RecordKind::Marks, b"{}", &[])?;
        vault.write_record(RecordKind::Marks, b"{\"b\":1}", &[])?;
        std::fs::write(vault.blob_path(&id), b"damaged")?;
        assert_eq!(plain_records(&vault)?, ["{\"b\":1}"]);
        assert!(vault.blob_path(&id).exists());
        Ok(())
    }

    #[test]
    fn the_size_of_a_record_says_nothing_of_its_content() {
        assert_eq!(padded(b"{}").len(), PADDING_BYTES);
        assert_eq!(padded(&[b' '; PADDING_BYTES]).len(), PADDING_BYTES);
        assert_eq!(padded(&[b' '; PADDING_BYTES + 1]).len(), 2 * PADDING_BYTES);
    }

    fn written(at: u64) -> Result<Record, VaultError> {
        Ok(Record {
            id: NodeId::generate()?,
            written: at,
            plain: Zeroizing::default(),
        })
    }

    #[test]
    fn a_new_record_leaves_the_newest_settled_one() -> TestResult {
        let now: u64 = 10 * SETTLING_SECONDS;
        let records: [Record; 3] = [written(1)?, written(now - SETTLING_SECONDS)?, written(now)?];
        let replaced: Vec<NodeId> = replaceable(&records, now * 1000);
        assert_eq!(replaced, [records[0].id.clone(), records[2].id.clone()]);
        Ok(())
    }

    #[test]
    fn a_new_record_leaves_the_oldest_when_none_is_settled() -> TestResult {
        let now: u64 = 10 * SETTLING_SECONDS;
        let records: [Record; 2] = [written(now)?, written(now - 1)?];
        assert_eq!(replaceable(&records, now * 1000), [records[0].id.clone()]);
        assert_eq!(replaceable(&[], now * 1000), []);
        Ok(())
    }

    #[test]
    fn a_record_too_large_to_read_again_is_refused_and_replaces_nothing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let first: NodeId = vault.write_record(RecordKind::Marks, b"{}", &[])?;
        let large: Vec<u8> = vec![b' '; usize::try_from(MOST_RECORD_BYTES)? + 1];
        let refused: Result<NodeId, VaultError> =
            vault.write_record(RecordKind::Marks, &large, &[first]);
        assert!(matches!(refused, Err(VaultError::Rejected(_))));
        assert_eq!(plain_records(&vault)?, ["{}"]);
        Ok(())
    }
}
