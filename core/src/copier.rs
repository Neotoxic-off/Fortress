//! Copying items from one open vault into another, such as into a shared folder: each file is
//! decrypted and encrypted again in memory, and nothing readable is written to disk.

use std::fs::File;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::Result;

use crate::crypto::BlobReader;
use crate::index::{ExportItem, IndexError, Node, NodeId, NodeKind};
use crate::share::{Plain, counter};
use crate::task::Task;
use crate::vault::{FileInfo, NewFile, StagedFile, Vault, VaultError};
use crate::zone::Zone;

/// Files listed with one write.
const BATCH: usize = 100;

pub struct CopyJob {
    pub from: Arc<Vault>,
    /// From `Vault::export_plan` of `from`.
    pub items: Vec<ExportItem>,
    pub to: Arc<Vault>,
    /// The folder of `to` they go into; `None` is its top.
    pub parent: Option<NodeId>,
}

type Parents = Vec<Result<Option<NodeId>, IndexError>>;

impl CopyJob {
    /// Copies every item. One that fails is listed in `task`, and the others go on.
    pub fn run(&self, task: &Task) -> Result<()> {
        let sizes: Vec<u64> = self
            .items
            .iter()
            .filter(|item| item.node.kind != NodeKind::Folder)
            .map(|item| item.node.size())
            .collect();
        task.update(|progress| {
            progress.total_files = sizes.len() as u64;
            progress.total_bytes = sizes.iter().sum();
        })?;
        let parents: Parents = self
            .to
            .ensure_folder_paths(self.parent.as_ref(), &self.folder_paths())?;
        let files: Vec<(&ExportItem, Result<Option<NodeId>, IndexError>)> = self
            .items
            .iter()
            .zip(parents)
            .filter(|(item, _)| item.node.kind != NodeKind::Folder)
            .collect();
        for batch in files.chunks(BATCH) {
            self.copy_batch(batch, task)?;
        }
        Ok(())
    }

    /// The folder each item goes into, below `parent`; a folder is its own.
    fn folder_paths(&self) -> Vec<Vec<String>> {
        let mut paths: Vec<Vec<String>> = Vec::with_capacity(self.items.len());
        for item in &self.items {
            let mut path: Vec<String> = item
                .parent
                .and_then(|position| paths.get(position).cloned())
                .unwrap_or_default();
            if item.node.kind == NodeKind::Folder {
                path.push(item.node.name.clone());
            }
            paths.push(path);
        }
        paths
    }

    fn copy_batch(
        &self,
        batch: &[(&ExportItem, Result<Option<NodeId>, IndexError>)],
        task: &Task,
    ) -> Result<()> {
        let mut staged: Vec<(&ExportItem, NewFile)> = Vec::with_capacity(batch.len());
        for (item, parent) in batch {
            let copied: Result<NewFile, VaultError> = match parent {
                Ok(parent) => self.stage(&item.node, parent.clone(), task),
                Err(error) => Err(VaultError::Rejected(error.to_string())),
            };
            match copied {
                Ok(file) => staged.push((item, file)),
                Err(error) => task.fail(&item.path, &error.to_string())?,
            }
            task.update(|progress| progress.done_files += 1)?;
        }
        let (items, files): (Vec<&ExportItem>, Vec<NewFile>) = staged.into_iter().unzip();
        for (item, added) in items.iter().zip(self.to.commit_files(files)?) {
            if let Err(error) = added {
                task.fail(&item.path, &error.to_string())?;
            }
        }
        Ok(())
    }

    fn stage(
        &self,
        node: &Node,
        parent: Option<NodeId>,
        task: &Task,
    ) -> Result<NewFile, VaultError> {
        task.update(|progress| progress.current = Some(node.name.clone()))?;
        let (reader, _): (BlobReader<File>, FileInfo) = self.from.open_file(&node.id)?;
        let staged: StagedFile = self
            .to
            .stage_stream(&mut Plain::new(reader), &mut counter(task))?
            .with_zone(self.zone_of(node)?);
        Ok(NewFile {
            replaces: None,
            parent,
            name: node.name.clone(),
            staged,
            modified: UNIX_EPOCH.checked_add(Duration::from_secs(node.modified)),
        })
    }

    /// Where a file was downloaded from is nothing the people of a shared folder need to know.
    fn zone_of(&self, node: &Node) -> Result<Option<Zone>, VaultError> {
        let NodeKind::File { zone, .. } = &node.kind else {
            return Ok(None);
        };
        Ok(if self.to.is_shared()? {
            zone.clone().map(Zone::without_addresses)
        } else {
            zone.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::VaultId;
    use crate::testing::{ScratchDir, TestResult, import, new_vault};
    use crate::vault::SHARED_KDF;
    use crate::vault::tests::read_back;

    const SECRET: &str = "4b0c1f8e6a2d49f7";

    fn shared(scratch: &ScratchDir) -> Result<Arc<Vault>, VaultError> {
        let folder: Vault =
            Vault::new(scratch.0.join("trip"), SHARED_KDF).with_devices(scratch.0.join("devices"));
        folder.create_shared(VaultId::generate()?, SECRET, "Trip")?;
        folder.unlock(SECRET)?;
        Ok(Arc::new(folder))
    }

    fn copy(from: &Arc<Vault>, ids: &[NodeId], to: &Arc<Vault>) -> Result<Task> {
        let task: Task = Task::new("copy");
        CopyJob {
            from: Arc::clone(from),
            items: from.export_plan(ids)?,
            to: Arc::clone(to),
            parent: None,
        }
        .run(&task)?;
        Ok(task)
    }

    #[test]
    fn a_folder_is_copied_whole_and_the_original_stays() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let plan: Node = import(&vault, &scratch, "plan.txt", b"the plan")?;
        let folder: Node = vault.create_folder(None, "Italy")?;
        vault.move_nodes(std::slice::from_ref(&plan.id), Some(&folder.id))?;
        let trip: Arc<Vault> = shared(&scratch)?;
        let task: Task = copy(&vault, std::slice::from_ref(&folder.id), &trip)?;
        let copied: Vec<Node> = trip.nodes()?;
        let file: &Node = copied
            .iter()
            .find(|node| node.name == "plan.txt")
            .ok_or("no file")?;
        let top: &Node = copied
            .iter()
            .find(|node| node.name == "Italy")
            .ok_or("no folder")?;
        assert_eq!(task.progress()?.failures.len(), 0);
        assert_eq!(file.parent.as_ref(), Some(&top.id));
        assert_eq!(file.modified, plan.modified);
        assert_eq!(read_back(&trip, file)?, b"the plan");
        assert_eq!(read_back(&vault, &plan)?, b"the plan");
        Ok(())
    }

    #[test]
    fn a_file_that_does_not_open_is_listed_and_the_others_are_copied() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let broken: Node = import(&vault, &scratch, "broken.txt", b"broken")?;
        let good: Node = import(&vault, &scratch, "good.txt", b"good")?;
        std::fs::write(
            vault.root().join("blobs").join(broken.id.as_str()),
            b"nothing",
        )?;
        let trip: Arc<Vault> = shared(&scratch)?;
        let task: Task = copy(&vault, &[broken.id, good.id], &trip)?;
        let names: Vec<String> = trip.nodes()?.into_iter().map(|node| node.name).collect();
        assert_eq!(task.progress()?.failures.len(), 1);
        assert_eq!(names, ["good.txt"]);
        Ok(())
    }

    #[test]
    fn a_locked_folder_takes_no_copy() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = Arc::new(new_vault(&scratch)?);
        let node: Node = import(&vault, &scratch, "a.txt", b"a")?;
        let trip: Arc<Vault> = shared(&scratch)?;
        trip.lock()?;
        assert!(copy(&vault, std::slice::from_ref(&node.id), &trip).is_err());
        Ok(())
    }
}
