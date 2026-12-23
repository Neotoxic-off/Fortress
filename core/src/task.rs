//! One background job at a time with a progress the page polls, for Check Vault and Back Up
//! Vault. The progress has the shape of an import's, so the page shows every job the same way.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use anyhow::{Result, anyhow};

use crate::importer::{ImportFailure, ImportProgress};
use crate::journal;
use crate::vault::VaultError;

/// Runs `work`, turning a panic into an error: a job that panics must still end, since the vault
/// cannot lock while a job seems to run.
pub fn unless_panics(work: impl FnOnce() -> Result<()>) -> Result<()> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(anyhow!("It stopped unexpectedly.")))
}

#[derive(Clone)]
pub struct Task {
    /// What the job is called in messages, such as "check".
    name: &'static str,
    progress: Arc<Mutex<ImportProgress>>,
}

impl Task {
    #[must_use]
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            progress: Arc::default(),
        }
    }

    fn state(&self) -> Result<MutexGuard<'_, ImportProgress>> {
        self.progress
            .lock()
            .map_err(|_| anyhow!("{} progress lock poisoned", self.name))
    }

    pub fn progress(&self) -> Result<ImportProgress> {
        Ok(self.state()?.clone())
    }

    pub fn is_running(&self) -> Result<bool> {
        Ok(self.state()?.running)
    }

    /// Holds the task busy, as a long job would, without a worker.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mark_running(&self) -> Result<()> {
        self.state()?.running = true;
        Ok(())
    }

    /// Runs `work` on its own thread with a fresh progress; refused while a run is going on.
    pub fn start(
        &self,
        work: impl FnOnce(&Self) -> Result<()> + Send + 'static,
    ) -> Result<(), VaultError> {
        self.reserve()?;
        self.spawn(work);
        Ok(())
    }

    /// Marks a run as going on, with a fresh progress but no worker yet; refused while one is.
    pub fn reserve(&self) -> Result<(), VaultError> {
        let mut state: MutexGuard<'_, ImportProgress> = self.state()?;
        if state.running {
            return Err(VaultError::Rejected(format!(
                "Wait for the {} to finish first.",
                self.name
            )));
        }
        *state = ImportProgress {
            running: true,
            ..ImportProgress::default()
        };
        Ok(())
    }

    /// Ends a reserved run that will not start, without listing a failure.
    pub fn release(&self) -> Result<()> {
        self.update(|progress| progress.running = false)
    }

    /// Runs `work` on its own thread for the run `reserve` began.
    pub fn spawn(&self, work: impl FnOnce(&Self) -> Result<()> + Send + 'static) {
        let task: Task = self.clone();
        let spawned: Result<thread::JoinHandle<()>, std::io::Error> = thread::Builder::new()
            .name(format!("fortress-{}", self.name))
            .spawn(move || {
                let outcome: Result<()> = unless_panics(|| work(&task));
                task.progress.clear_poison();
                task.finish(outcome.err());
            });
        if let Err(error) = spawned {
            self.finish(Some(error.into()));
        }
    }

    pub fn update(&self, change: impl FnOnce(&mut ImportProgress)) -> Result<()> {
        change(&mut *self.state()?);
        Ok(())
    }

    /// Lists one item the job could not handle; the job goes on.
    pub fn fail(&self, path: &str, reason: &str) -> Result<()> {
        let failure: ImportFailure = ImportFailure {
            path: path.to_owned(),
            reason: reason.to_owned(),
        };
        self.update(|progress| progress.failures.push(failure))
    }

    /// Ends the run; an error that stopped it is listed last.
    fn finish(&self, error: Option<anyhow::Error>) {
        let name: &str = self.name;
        let ended: Result<()> = self.update(|progress| {
            if let Some(error) = &error {
                progress.failures.push(ImportFailure {
                    path: format!("Vault {name}"),
                    reason: format!("{error:#}"),
                });
            }
            progress.running = false;
            progress.current = None;
        });
        if let Some(error) = error {
            journal::error(&format!("{name} stopped: {}", journal::reason(&error)));
        }
        if let Err(lock_error) = ended {
            journal::error(&format!("{name} state lost: {lock_error:#}"));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::TestResult;
    use std::time::Duration;

    const POLL: Duration = Duration::from_millis(10);
    const MAX_POLLS: u32 = 500;

    /// Waits for the run to end and returns its last progress.
    pub fn wait(task: &Task) -> Result<ImportProgress, Box<dyn std::error::Error>> {
        for _ in 0..MAX_POLLS {
            let progress: ImportProgress = task.progress()?;
            if !progress.running {
                return Ok(progress);
            }
            thread::sleep(POLL);
        }
        Err("the task did not finish".into())
    }

    #[test]
    fn start_runs_the_work_and_ends_with_its_failures() -> TestResult {
        let task: Task = Task::new("check");
        task.start(|task| task.fail("a.jpg", "It is damaged."))?;
        let progress: ImportProgress = wait(&task)?;
        assert_eq!(progress.failures.len(), 1);
        assert!(!progress.running);
        Ok(())
    }

    #[test]
    fn start_of_work_that_panics_ends_the_run_with_a_failure() -> TestResult {
        let task: Task = Task::new("share package");
        task.start(|_| panic!("a date out of range"))?;
        let progress: ImportProgress = wait(&task)?;
        let reasons: Vec<&str> = progress
            .failures
            .iter()
            .map(|failure| failure.reason.as_str())
            .collect();
        assert_eq!(reasons, ["It stopped unexpectedly."]);
        Ok(())
    }

    #[test]
    fn unless_panics_turns_a_panic_into_an_error() {
        let outcome: Result<()> = unless_panics(|| panic!("an index out of range"));
        assert_eq!(
            outcome.err().map(|error| error.to_string()),
            Some("It stopped unexpectedly.".to_owned())
        );
    }

    #[test]
    fn reserve_refuses_a_start_until_released() -> TestResult {
        let task: Task = Task::new("re-key");
        task.reserve()?;
        let refused: bool = task.start(|_| Ok(())).is_err();
        task.release()?;
        task.start(|_| Ok(()))?;
        wait(&task)?;
        assert!(refused);
        Ok(())
    }

    #[test]
    fn start_of_work_that_stops_lists_the_reason_last() -> TestResult {
        let task: Task = Task::new("backup");
        task.start(|_| Err(anyhow!("the drive went away")))?;
        let reasons: Vec<String> = wait(&task)?
            .failures
            .into_iter()
            .map(|failure| failure.reason)
            .collect();
        assert_eq!(reasons, ["the drive went away"]);
        Ok(())
    }

    #[test]
    fn start_while_running_is_refused() -> TestResult {
        let task: Task = Task::new("backup");
        task.mark_running()?;
        assert!(matches!(
            task.start(|_| Ok(())),
            Err(VaultError::Rejected(ref reason)) if reason == "Wait for the backup to finish first."
        ));
        Ok(())
    }
}
