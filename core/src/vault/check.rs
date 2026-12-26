//! Check Vault: decrypts every listed file, compares its content with the hash taken at import and
//! the index with the blob folder.
//! It only reads: nothing is repaired or deleted here.

use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;

use anyhow::{Result, bail};

use super::{BLOBS_DIR, NOT_HERE_YET, Vault};
use crate::crypto::{BlobReader, MasterKey, OtherContent};
use crate::index::{Index, Node, NodeId, NodeKind};
use crate::journal;
use crate::parallel;
use crate::task::Task;

const MISSING: &str = "Its encrypted file is missing from the vault folder.";
const DAMAGED: &str = "It is damaged: its encrypted file does not decrypt.";
const OTHER_CONTENT: &str = "Its encrypted file holds the content of another file.";
const UNLISTED: &str = "The vault folder holds this encrypted file, but the vault does not list it. The next unlock puts it in the \u{201c}Recovered\u{201d} folder.";

/// A file the index lists, with the plain size of its blob and the hash of its content, if known.
pub(super) struct ListedFile<'a> {
    pub node: &'a Node,
    pub size: u64,
    pub hash: Option<&'a str>,
}

/// What is wrong with a file's blob.
pub(super) enum BlobProblem {
    Missing,
    Damaged,
    OtherContent,
    /// Reading failed, which tells nothing about the content: a cable, a lock, a bad sector.
    Unreadable(String),
}

impl fmt::Display for BlobProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => formatter.write_str(MISSING),
            Self::Damaged => formatter.write_str(DAMAGED),
            Self::OtherContent => formatter.write_str(OTHER_CONTENT),
            Self::Unreadable(error) => {
                write!(formatter, "Its encrypted file could not be read: {error}")
            }
        }
    }
}

impl From<anyhow::Error> for BlobProblem {
    fn from(error: anyhow::Error) -> Self {
        if error.is::<OtherContent>() {
            return Self::OtherContent;
        }
        match error.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(io::ErrorKind::NotFound) => Self::Missing,
            Some(io::ErrorKind::UnexpectedEof) | None => Self::Damaged,
            Some(_) => Self::Unreadable(format!("{error:#}")),
        }
    }
}

/// What is wrong with the blob of `file` at `path`; `None` when it holds that file's content.
pub(super) fn blob_problem(
    key: &MasterKey,
    path: &Path,
    file: &ListedFile<'_>,
) -> Option<BlobProblem> {
    let verified: Result<()> = File::open(path)
        .map_err(anyhow::Error::from)
        .and_then(|blob| BlobReader::open(blob, key, file.size)?.verify_content(file.hash));
    verified.err().map(|error| {
        let detail: String = format!("blob {} failed its check: {error:#}", file.node.id.as_str());
        let problem: BlobProblem = BlobProblem::from(error);
        if !matches!(problem, BlobProblem::Missing) {
            journal::error(&detail);
        }
        problem
    })
}

/// With the whole folder gone, as when its drive is unplugged, a blob that is not found tells
/// nothing about that file.
pub(super) fn ensure_blobs_present(root: &Path) -> Result<()> {
    if root.join(BLOBS_DIR).is_dir() {
        return Ok(());
    }
    bail!(
        "The folder {} can no longer be found. Check that its drive is connected, then try again.",
        root.display()
    );
}

/// Every file the index lists, trashed ones included.
pub(super) fn file_nodes(index: &Index) -> Vec<ListedFile<'_>> {
    index
        .nodes()
        .filter_map(|node| match &node.kind {
            NodeKind::File { size, hash, .. } => Some(ListedFile {
                node,
                size: *size,
                hash: hash.as_deref(),
            }),
            NodeKind::Folder => None,
        })
        .collect()
}

/// Adds `files` to what the run handles: a backup covers the shared folders too.
pub(super) fn announce(task: &Task, files: &[ListedFile<'_>]) -> Result<()> {
    task.update(|progress| {
        progress.total_files += files.len() as u64;
        progress.total_bytes += files.iter().map(|file| file.size).sum::<u64>();
    })
}

/// Counts one file of the run as done.
fn count_done(task: &Task, size: u64) -> Result<()> {
    task.update(|progress| {
        progress.done_files += 1;
        progress.done_bytes += size;
    })
}

/// Runs `work` on each file, several at once, each shown then counted in the progress; returns
/// what it gave for each file, in the order of `files`.
pub(super) fn for_each_file<R: Send>(
    task: &Task,
    files: &[ListedFile<'_>],
    work: impl Fn(&ListedFile<'_>) -> R + Sync,
) -> Result<Vec<R>> {
    parallel::map(files, |file| {
        task.update(|progress| progress.current = Some(file.node.name.clone()))?;
        let result: R = work(file);
        count_done(task, file.size)?;
        Ok(result)
    })
    .into_iter()
    .collect()
}

impl Vault {
    /// Lists every damaged, missing or unlisted file as a failure of `task`.
    pub fn check(&self, task: &Task) -> Result<()> {
        let (key, index): (MasterKey, Index) = self.snapshot()?;
        let files: Vec<ListedFile<'_>> = file_nodes(&index);
        announce(task, &files)?;
        let problems: Vec<Option<BlobProblem>> = for_each_file(task, &files, |file| {
            blob_problem(&key, &self.blob_path(&file.node.id), file)
        })?;
        for (file, problem) in files.iter().zip(problems) {
            if let Some(problem) = problem {
                ensure_blobs_present(&self.root)?;
                let reason: String = if self.awaits(&file.node.id)? {
                    NOT_HERE_YET.to_owned()
                } else {
                    problem.to_string()
                };
                task.fail(&file.node.name, &reason)?;
            }
        }
        // Imports and deletions made during the check changed the blob folder: compare it with
        // the index as it is now.
        let (_, current): (MasterKey, Index) = self.snapshot()?;
        let unlisted: Vec<NodeId> = self.unlisted("", &current)?;
        for id in unlisted.iter().filter(|id| !current.is_purged(id)) {
            task.fail(id.as_str(), UNLISTED)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::importer::ImportProgress;
    use crate::index::NodeId;
    use crate::task::tests::wait;
    use crate::testing::{ScratchDir, TestResult, import, new_vault};

    fn checked(
        vault: &std::sync::Arc<Vault>,
    ) -> Result<ImportProgress, Box<dyn std::error::Error>> {
        let task: Task = Task::new("check");
        let job: Arc<Vault> = std::sync::Arc::clone(vault);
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = std::sync::Arc::new(new_vault(&scratch)?);
        import(&vault, &scratch, "a.txt", b"first")?;
        import(&vault, &scratch, "b.txt", b"second")?;
        let progress: ImportProgress = checked(&vault)?;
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = std::sync::Arc::new(new_vault(&scratch)?);
        let damaged: Node = import(&vault, &scratch, "damaged.jpg", b"picture bytes")?;
        let missing: Node = import(&vault, &scratch, "missing.txt", b"gone")?;
        let mut bytes: Vec<u8> = fs::read(vault.blob_path(&damaged.id))?;
        let last: usize = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(vault.blob_path(&damaged.id), &bytes)?;
        fs::remove_file(vault.blob_path(&missing.id))?;
        let progress: ImportProgress = checked(&vault)?;
        let mut found: Vec<(&str, &str)> = reasons(&progress);
        found.sort_unstable();
        assert_eq!(found, [("damaged.jpg", DAMAGED), ("missing.txt", MISSING)]);
        assert_eq!(fs::read(vault.blob_path(&damaged.id))?, bytes);
        assert_eq!(vault.nodes()?.len(), 2);
        Ok(())
    }

    #[test]
    fn check_reports_two_blobs_of_one_size_swapped_on_disk() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = std::sync::Arc::new(new_vault(&scratch)?);
        let first: Node = import(&vault, &scratch, "a.txt", b"first")?;
        let second: Node = import(&vault, &scratch, "b.txt", b"other")?;
        let (one, two): (PathBuf, PathBuf) =
            (vault.blob_path(&first.id), vault.blob_path(&second.id));
        let (first_blob, second_blob): (Vec<u8>, Vec<u8>) = (fs::read(&one)?, fs::read(&two)?);
        fs::write(&one, second_blob)?;
        fs::write(&two, first_blob)?;
        let progress: ImportProgress = checked(&vault)?;
        let mut found: Vec<(&str, &str)> = reasons(&progress);
        found.sort_unstable();
        assert_eq!(found, [("a.txt", OTHER_CONTENT), ("b.txt", OTHER_CONTENT)]);
        Ok(())
    }

    #[test]
    fn check_of_many_files_lists_the_missing_ones_in_index_order_and_counts_all() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = std::sync::Arc::new(new_vault(&scratch)?);
        let nodes: Vec<Node> = (0..30)
            .map(|number| import(&vault, &scratch, &format!("{number}.txt"), b"some bytes"))
            .collect::<Result<Vec<Node>, Box<dyn std::error::Error>>>()?;
        nodes
            .iter()
            .step_by(7)
            .try_for_each(|node| fs::remove_file(vault.blob_path(&node.id)))?;
        let gone: Vec<String> = vault
            .nodes()?
            .into_iter()
            .filter(|node| !vault.blob_path(&node.id).exists())
            .map(|node| node.name)
            .collect();
        let progress: ImportProgress = checked(&vault)?;
        let found: Vec<(&str, &str)> = reasons(&progress);
        let expected: Vec<(&str, &str)> =
            gone.iter().map(|name| (name.as_str(), MISSING)).collect();
        assert_eq!(found, expected);
        assert_eq!((progress.done_files, progress.done_bytes), (30, 300));
        Ok(())
    }

    #[test]
    fn blob_that_cannot_be_read_is_not_called_damaged() {
        let refused: io::Error = io::Error::from(io::ErrorKind::PermissionDenied);
        let problem: BlobProblem = BlobProblem::from(anyhow::Error::from(refused));
        assert!(matches!(problem, BlobProblem::Unreadable(_)));
    }

    #[test]
    fn check_reports_an_unlisted_blob_and_leaves_it_in_place() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Arc<Vault> = std::sync::Arc::new(new_vault(&scratch)?);
        let stranger: NodeId = NodeId::generate()?;
        fs::write(vault.blob_path(&stranger), b"unlisted")?;
        let progress: ImportProgress = checked(&vault)?;
        assert_eq!(reasons(&progress), [(stranger.as_str(), UNLISTED)]);
        assert!(vault.blob_path(&stranger).exists());
        Ok(())
    }
}
