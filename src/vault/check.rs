//! Check Vault: decrypts every listed file and compares the index with the blob folder.
//! It only reads: nothing is repaired or deleted here.

use std::fs::File;
use std::io;

use anyhow::Result;

use super::Vault;
use crate::crypto::{BlobReader, MasterKey};
use crate::index::{Index, Node, NodeId, NodeKind};
use crate::journal;
use crate::task::Task;

const MISSING: &str = "Its encrypted file is missing from the vault folder.";
const DAMAGED: &str = "It is damaged: its encrypted file does not decrypt.";
const UNLISTED: &str = "The vault folder holds this encrypted file, but the vault does not list it. The next unlock puts it in the \u{201c}Recovered\u{201d} folder.";

/// Every file the index lists, trashed ones included, with its plain size.
pub(super) fn file_nodes(index: &Index) -> Vec<(&Node, u64)> {
    index
        .nodes()
        .filter_map(|node| match node.kind {
            NodeKind::File { size, .. } => Some((node, size)),
            NodeKind::Folder => None,
        })
        .collect()
}

/// Sets the totals of a run over `files`.
pub(super) fn announce(task: &Task, files: &[(&Node, u64)]) -> Result<()> {
    task.update(|progress| {
        progress.total_files = files.len() as u64;
        progress.total_bytes = files.iter().map(|(_, size)| size).sum();
    })
}

/// Counts one file of the run as done.
pub(super) fn count_done(task: &Task, size: u64) -> Result<()> {
    task.update(|progress| {
        progress.done_files += 1;
        progress.done_bytes += size;
    })
}

impl Vault {
    /// Lists every damaged, missing or unlisted file as a failure of `task`.
    pub fn check(&self, task: &Task) -> Result<()> {
        let (key, index) = self.snapshot()?;
        let files = file_nodes(&index);
        announce(task, &files)?;
        for (node, size) in files {
            task.update(|progress| progress.current = Some(node.name.clone()))?;
            if let Some(reason) = self.blob_problem(&key, &node.id, size) {
                task.fail(&node.name, &reason)?;
            }
            count_done(task, size)?;
        }
        let unlisted = self.unlisted("", &index)?;
        for id in unlisted.iter().filter(|id| !index.is_purged(id)) {
            task.fail(id.as_str(), UNLISTED)?;
        }
        Ok(())
    }

    /// What is wrong with the blob of `id`; `None` when every chunk decrypts.
    fn blob_problem(&self, key: &MasterKey, id: &NodeId, size: u64) -> Option<String> {
        let file = match File::open(self.blob_path(id)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Some(MISSING.to_owned());
            }
            Err(error) => return Some(format!("Its encrypted file could not be read: {error}")),
        };
        let verified = BlobReader::open(file, key, size).and_then(|mut reader| reader.verify_all());
        verified.err().map(|error| {
            journal::error(&format!("blob {} is damaged: {error:#}", id.as_str()));
            DAMAGED.to_owned()
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::importer::ImportProgress;
    use crate::task::tests::wait;
    use crate::vault::tests::{ScratchDir, TestResult, import, new_vault};

    fn checked(
        vault: &std::sync::Arc<Vault>,
    ) -> Result<ImportProgress, Box<dyn std::error::Error>> {
        let task = Task::new("check");
        let job = std::sync::Arc::clone(vault);
        task.start(move |task| job.check(task))?;
        wait(&task)
    }

    fn reasons(progress: &ImportProgress) -> Vec<(&str, &str)> {
        progress
            .failures
            .iter()
            .map(|failure| (failure.path.as_str(), failure.reason.as_str()))
            .collect()
    }

    #[test]
    fn check_of_a_healthy_vault_finds_nothing_and_counts_every_file() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = std::sync::Arc::new(new_vault(&scratch)?);
        import(&vault, &scratch, "a.txt", b"first")?;
        import(&vault, &scratch, "b.txt", b"second")?;
        let progress = checked(&vault)?;
        assert_eq!(
            (
                progress.done_files,
                progress.done_bytes,
                progress.failures.len()
            ),
            (2, 11, 0)
        );
        Ok(())
    }

    #[test]
    fn check_reports_damaged_and_missing_files_without_deleting_anything() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = std::sync::Arc::new(new_vault(&scratch)?);
        let damaged = import(&vault, &scratch, "damaged.jpg", b"picture bytes")?;
        let missing = import(&vault, &scratch, "missing.txt", b"gone")?;
        let mut bytes = fs::read(vault.blob_path(&damaged.id))?;
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(vault.blob_path(&damaged.id), &bytes)?;
        fs::remove_file(vault.blob_path(&missing.id))?;
        let progress = checked(&vault)?;
        let mut found = reasons(&progress);
        found.sort_unstable();
        assert_eq!(found, [("damaged.jpg", DAMAGED), ("missing.txt", MISSING)]);
        assert_eq!(fs::read(vault.blob_path(&damaged.id))?, bytes);
        assert_eq!(vault.nodes()?.len(), 2);
        Ok(())
    }

    #[test]
    fn check_reports_an_unlisted_blob_and_leaves_it_in_place() -> TestResult {
        let scratch = ScratchDir::new()?;
        let vault = std::sync::Arc::new(new_vault(&scratch)?);
        let stranger = NodeId::generate()?;
        fs::write(vault.blob_path(&stranger), b"unlisted")?;
        let progress = checked(&vault)?;
        assert_eq!(reasons(&progress), [(stranger.as_str(), UNLISTED)]);
        assert!(vault.blob_path(&stranger).exists());
        Ok(())
    }
}
