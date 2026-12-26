//! Unlock-time repair: unfinished writes are removed, committed staged blobs get their final
//! name, and blobs the index does not list are wiped or listed under "Recovered".

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{
    BLOBS_DIR, META_EXTENSION, STAGING_EXTENSION, THUMBS_DIR, Vault, VaultError, file_kind, now,
    wipe_leftover,
};
use crate::blob_meta::{self, BlobMeta};
use crate::crypto::{BlobReader, MasterKey};
use crate::index::{Index, NodeId, NodeKind};
use crate::journal;
use crate::repair;

const RECOVERED_FOLDER: &str = "Recovered";

/// A blob the index does not list that opens with the vault key.
struct UnlistedBlob {
    id: NodeId,
    /// Plain bytes it holds.
    size: u64,
}

/// Plain size of a blob that opens and authenticates with this key.
fn readable_size(key: &MasterKey, path: &Path) -> Option<u64> {
    let opened: anyhow::Result<u64> =
        File::open(path)
            .map_err(anyhow::Error::from)
            .and_then(|file| {
                let size: u64 =
                    repair::plain_size(file.metadata()?.len()).context("blob is too short")?;
                BlobReader::open(file, key, size)?.read_chunk(0)?;
                Ok(size)
            });
    match opened {
        Ok(size) => Some(size),
        Err(error) => {
            journal::error(&format!("{} stays unlisted: {error:#}", path.display()));
            None
        }
    }
}

impl Vault {
    /// Unlock-time repair, before anyone can change the index; a failure never blocks unlocking.
    /// The index may be older than the blobs (a vault folder restored from a backup), so an
    /// unlisted blob is wiped only when the index says it was deleted for good.
    pub(super) fn repair(&self, key: &MasterKey, index: Index) -> Index {
        self.repair_files(&index);
        let mut repaired: Index = index.clone();
        if let Err(error) = self.settle_unlisted_blobs(key, &mut repaired) {
            journal::error(&format!("could not settle unlisted blobs: {error}"));
        }
        self.wipe_orphan_sidecars(&repaired);
        repaired.forget_purged(|id| self.blob_path(id).exists() || self.meta_path(id).exists());
        if repaired == index {
            return index;
        }
        match self.write_index(key, &mut repaired) {
            Ok(()) => repaired,
            Err(error) => {
                journal::error(&format!("could not save the repaired index: {error}"));
                index
            }
        }
    }

    /// The part of the repair that changes no index: committed blobs get their final name and
    /// unfinished writes go.
    // shortcut: a vault of format 2 gets only this part and `wipe_purged`: listing unlisted blobs
    // under Recovered waits until a lost blob can be told from one whose log did not arrive.
    pub(super) fn repair_files(&self, index: &Index) {
        self.promote_listed_staging(index);
        self.restore_thumbs_folder();
        self.remove_interrupted_writes(index);
    }

    /// Wipes what a stop between a deletion for good and its wipe left of the files.
    pub(super) fn wipe_purged(&self, index: &Index) {
        for extension in ["", META_EXTENSION] {
            match self.unlisted(extension, index) {
                Ok(ids) => ids
                    .iter()
                    .filter(|id| index.is_purged(id))
                    .for_each(|id| self.wipe_item_files(id)),
                Err(error) => journal::error(&format!("could not look for deleted files: {error}")),
            }
        }
    }

    /// A staged blob the index lists was committed, but its rename after the save never ran.
    fn promote_listed_staging(&self, index: &Index) {
        match repair::ids_named(&self.root.join(BLOBS_DIR), STAGING_EXTENSION) {
            Ok(staged) => {
                for id in staged.iter().filter(|id| index.get(id).is_ok()) {
                    if let Err(error) = self.promote(id) {
                        journal::error(&format!(
                            "blob {} stays staged until the next unlock: {error}",
                            id.as_str()
                        ));
                    }
                }
            }
            Err(error) => journal::error(&format!("could not look for staged blobs: {error}")),
        }
    }

    /// An unlisted blob deleted for good is wiped; any other is listed under "Recovered".
    fn settle_unlisted_blobs(&self, key: &MasterKey, index: &mut Index) -> Result<(), VaultError> {
        let (purged, lost): (Vec<NodeId>, Vec<NodeId>) = self
            .unlisted("", index)?
            .into_iter()
            .partition(|id| index.is_purged(id));
        for id in &purged {
            self.wipe_item_files(id);
        }
        if !purged.is_empty() {
            journal::error(&format!(
                "wiped {} blobs of files deleted for good",
                purged.len()
            ));
        }
        let recovered: usize = self.recover_unlisted_blobs(key, index, lost)?;
        if recovered > 0 {
            journal::error(&format!(
                "listed {recovered} unlisted files under \u{201c}{RECOVERED_FOLDER}\u{201d}"
            ));
        }
        Ok(())
    }

    /// An unlisted sidecar without its blob belongs to an import that never committed.
    fn wipe_orphan_sidecars(&self, index: &Index) {
        match self.unlisted(META_EXTENSION, index) {
            Ok(orphans) => {
                for id in orphans.iter().filter(|id| !self.blob_path(id).exists()) {
                    wipe_leftover(&self.meta_path(id));
                }
            }
            Err(error) => journal::error(&format!("could not look for sidecars: {error}")),
        }
    }

    /// Copying a vault through a ZIP or a cloud can lose this folder while it is empty.
    fn restore_thumbs_folder(&self) {
        if let Err(error) = fs::create_dir_all(self.root.join(THUMBS_DIR)) {
            journal::error(&format!("could not make the thumbnails folder: {error}"));
        }
    }

    /// Removes unfinished writes, except a staged blob the index lists: it is a committed file.
    /// Fortress makes `blobs` and `thumbs` as plain folders: one that is a link or a junction came
    /// with a crafted vault folder, and whatever it points to is left alone.
    fn remove_interrupted_writes(&self, index: &Index) {
        let listed_staging = |path: &Path| {
            path.extension() == Some(OsStr::new(STAGING_EXTENSION))
                && path
                    .file_stem()
                    .and_then(OsStr::to_str)
                    .and_then(|stem| NodeId::try_from(stem.to_owned()).ok())
                    .is_some_and(|id| index.get(&id).is_ok())
        };
        let directories: Vec<PathBuf> = [self.root.join(BLOBS_DIR), self.root.join(THUMBS_DIR)]
            .into_iter()
            .filter(|folder| fs::symlink_metadata(folder).is_ok_and(|found| !found.is_symlink()))
            .chain([self.root.clone()])
            .collect();
        for directory in directories {
            if let Err(error) = repair::remove_temp_files(&directory, listed_staging) {
                journal::error(&format!("could not clean {}: {error}", directory.display()));
            }
        }
    }

    /// Lists blobs the index lost under "Recovered"; a blob is never deleted here.
    fn recover_unlisted_blobs(
        &self,
        key: &MasterKey,
        index: &mut Index,
        unlisted: Vec<NodeId>,
    ) -> Result<usize, VaultError> {
        let readable: Vec<UnlistedBlob> = unlisted
            .into_iter()
            .filter_map(|id| {
                readable_size(key, &self.blob_path(&id)).map(|size| UnlistedBlob { id, size })
            })
            .collect();
        if readable.is_empty() {
            return Ok(0);
        }
        let time: u64 = now()?;
        let folder_path: [String; 1] = [RECOVERED_FOLDER.to_owned()];
        let folder: Option<NodeId> =
            index.ensure_folder_path(None, &folder_path, vec![NodeId::generate()?], time)?;
        for blob in &readable {
            let (name, kind, modified): (String, NodeKind, u64) =
                self.recovered_entry(key, blob, time);
            let id: NodeId = blob.id.clone();
            let parent: Option<&NodeId> = folder.as_ref().filter(|_| !kind.is_record());
            index
                .add_file(id.clone(), parent, &name, kind.clone(), modified)
                .or_else(|_| index.add_file(id.clone(), parent, id.as_str(), kind, time))?;
        }
        Ok(readable.len())
    }

    /// Name, kind and date of a recovered blob: from its sidecar, else its id and `time`.
    fn recovered_entry(
        &self,
        key: &MasterKey,
        blob: &UnlistedBlob,
        time: u64,
    ) -> (String, NodeKind, u64) {
        match self.read_meta(key, &blob.id) {
            Some(meta) => (
                meta.name,
                NodeKind::File {
                    size: blob.size,
                    mime: meta.mime,
                    taken: None,
                    hash: None,
                    zone: None,
                },
                meta.modified,
            ),
            None => (
                blob.id.as_str().to_owned(),
                file_kind(blob.id.as_str(), blob.size),
                time,
            ),
        }
    }

    /// The sidecar of `id`; `None` when it is missing, or unreadable, which is logged.
    fn read_meta(&self, key: &MasterKey, id: &NodeId) -> Option<BlobMeta> {
        let path: PathBuf = self.meta_path(id);
        let bytes: Vec<u8> = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                journal::error(&format!("could not read {}: {error}", path.display()));
                return None;
            }
        };
        blob_meta::decode(key, &bytes)
            .inspect_err(|error| {
                journal::error(&format!("{} is damaged: {error:#}", path.display()));
            })
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Node;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, import, new_vault};
    use crate::vault::tests::{names, read_back, relock};
    use crate::vault::{INDEX_FILE, backup_of};

    /// Saves once more, then damages the newest index so unlock falls back to the backup.
    fn lose_newest_index(vault: &Vault) -> TestResult {
        vault.create_folder(None, "Newest")?;
        vault.lock()?;
        fs::write(vault.root().join(INDEX_FILE), b"damaged")?;
        Ok(())
    }

    /// The node of `id` and the name of its parent folder.
    fn listed_with_folder(
        vault: &Vault,
        id: &NodeId,
    ) -> Result<(Node, String), Box<dyn std::error::Error>> {
        let nodes: Vec<Node> = vault.nodes()?;
        let node: &Node = nodes
            .iter()
            .find(|node| node.id == *id)
            .ok_or("not listed")?;
        let folder: &Node = nodes
            .iter()
            .find(|folder| Some(&folder.id) == node.parent.as_ref())
            .ok_or("not in a folder")?;
        Ok((node.clone(), folder.name.clone()))
    }

    /// A crafted vault folder whose `folder` is a junction to the user's documents: unlocking it
    /// must not clean "interrupted writes" there. The documents' contents after the unlock.
    #[cfg(windows)]
    fn documents_after_unlock_through_a_junctioned(
        folder: &str,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.lock()?;
        let documents: PathBuf = scratch.0.join("Documents");
        fs::create_dir(&documents)?;
        fs::write(documents.join("draft.tmp"), b"unsaved work")?;
        let link: PathBuf = vault.root().join(folder);
        fs::remove_dir_all(&link)?;
        crate::testing::junction(&link, &documents)?;
        vault.unlock(PASSWORD)?;
        Ok(fs::read(documents.join("draft.tmp"))?)
    }

    #[cfg(windows)]
    #[test]
    fn unlock_keeps_the_files_behind_a_junction_in_place_of_thumbs() -> TestResult {
        assert_eq!(
            documents_after_unlock_through_a_junctioned(THUMBS_DIR)?,
            b"unsaved work"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn unlock_keeps_the_files_behind_a_junction_in_place_of_blobs() -> TestResult {
        assert_eq!(
            documents_after_unlock_through_a_junctioned(BLOBS_DIR)?,
            b"unsaved work"
        );
        Ok(())
    }

    #[test]
    fn unlock_from_an_older_index_keeps_later_imports_under_recovered_with_their_names()
    -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        import(&vault, &scratch, "before.txt", b"in the backup")?;
        let index: PathBuf = vault.root().join(INDEX_FILE);
        let older: Vec<u8> = fs::read(&index)?;
        let later: Node = import(&vault, &scratch, "after.txt", b"imported after the backup")?;
        vault.lock()?;
        fs::write(&index, &older)?;
        fs::write(backup_of(&index), &older)?;
        vault.unlock(PASSWORD)?;
        let (node, folder): (Node, String) = listed_with_folder(&vault, &later.id)?;
        assert_eq!(
            (node.name.as_str(), folder.as_str(), node.modified),
            ("after.txt", RECOVERED_FOLDER, later.modified)
        );
        assert_eq!(read_back(&vault, &node)?, b"imported after the backup");
        Ok(())
    }

    #[test]
    fn unlock_names_a_recovered_blob_without_a_sidecar_after_its_id() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let source: PathBuf = scratch.0.join("lost.txt");
        fs::write(&source, b"lost bytes")?;
        let id: NodeId = vault.stage_file(&source, &mut |_| Ok(()))?.id;
        fs::rename(vault.staging_path(&id), vault.blob_path(&id))?;
        relock(&vault)?;
        let (node, folder): (Node, String) = listed_with_folder(&vault, &id)?;
        assert_eq!(
            (node.name.as_str(), folder.as_str()),
            (id.as_str(), RECOVERED_FOLDER)
        );
        assert_eq!(read_back(&vault, &node)?, b"lost bytes");
        Ok(())
    }

    #[test]
    fn unlock_from_the_backup_keeps_an_unreadable_unlisted_blob_unlisted() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let stranger: PathBuf = vault.blob_path(&NodeId::generate()?);
        fs::write(&stranger, b"not a blob of this vault")?;
        lose_newest_index(&vault)?;
        vault.unlock(PASSWORD)?;
        assert!(stranger.exists());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn unlock_wipes_a_staged_blob_that_was_never_committed_and_its_sidecar() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let source: PathBuf = scratch.0.join("pending.txt");
        fs::write(&source, b"original still on disk")?;
        let id: NodeId = vault.stage_file(&source, &mut |_| Ok(()))?.id;
        fs::write(vault.meta_path(&id), b"sidecar")?;
        relock(&vault)?;
        assert_eq!(
            (
                vault.staging_path(&id).exists(),
                vault.blob_path(&id).exists(),
                vault.meta_path(&id).exists()
            ),
            (false, false, false)
        );
        assert_eq!(names(&vault)?, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn unlock_finishes_a_commit_whose_blob_kept_its_staging_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"committed")?;
        fs::rename(vault.blob_path(&node.id), vault.staging_path(&node.id))?;
        relock(&vault)?;
        assert_eq!(read_back(&vault, &node)?, b"committed");
        Ok(())
    }

    #[test]
    fn unlock_keeps_a_listed_staged_blob_it_cannot_rename_and_finishes_it_later() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "notes.txt", b"committed")?;
        fs::rename(vault.blob_path(&node.id), vault.staging_path(&node.id))?;
        fs::create_dir(vault.blob_path(&node.id))?;
        relock(&vault)?;
        let survived: bool = vault.staging_path(&node.id).exists();
        fs::remove_dir(vault.blob_path(&node.id))?;
        relock(&vault)?;
        assert!(survived);
        assert_eq!(read_back(&vault, &node)?, b"committed");
        Ok(())
    }

    #[test]
    fn unlock_wipes_a_blob_left_by_a_purge_and_then_forgets_its_tombstone() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let node: Node = import(&vault, &scratch, "deleted.txt", b"must not come back")?;
        let blob: Vec<u8> = fs::read(vault.blob_path(&node.id))?;
        vault.trash(std::slice::from_ref(&node.id))?;
        vault.purge(std::slice::from_ref(&node.id))?;
        fs::write(vault.blob_path(&node.id), blob)?;
        relock(&vault)?;
        let (_, index): (MasterKey, Index) = vault.snapshot()?;
        assert!(!vault.blob_path(&node.id).exists());
        assert_eq!(names(&vault)?, Vec::<String>::new());
        assert!(!index.is_purged(&node.id));
        Ok(())
    }

    #[test]
    fn unlock_removes_interrupted_writes() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = NodeId::generate()?;
        let staging: PathBuf = vault.blob_path(&id).with_extension("part");
        let thumbnail: PathBuf = vault.thumbnail_path(&id).with_extension("tmp");
        fs::write(&staging, b"half a blob")?;
        fs::write(&thumbnail, b"half a thumbnail")?;
        vault.lock()?;
        vault.unlock(PASSWORD)?;
        assert_eq!((staging.exists(), thumbnail.exists()), (false, false));
        Ok(())
    }
}
