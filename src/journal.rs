//! Errors no window can show (server, import worker, cleanup) go to a log file:
//! the release build has no console.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

// shortcut: the log only grows, add rotation if it ever matters.
static LOG_FILE: OnceLock<PathBuf> = OnceLock::new();

/// Sends later errors to `path`; its folder is created when missing.
pub fn init(path: PathBuf) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    LOG_FILE
        .set(path)
        .map_err(|_| io::Error::other("the log file is already set"))
}

pub fn error(message: &str) {
    if cfg!(debug_assertions) {
        eprintln!("fortress: {message}");
    }
    let Some(path) = LOG_FILE.get() else {
        return;
    };
    if let Err(error) = append(path, &format!("{} {message}\n", timestamp())) {
        eprintln!("fortress: cannot write the log {}: {error}", path.display());
    }
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

fn timestamp() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => format!("[{}]", elapsed.as_secs()),
        Err(_) => "[clock before 1970]".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::{ScratchDir, TestResult};

    #[test]
    fn append_adds_lines_to_the_end() -> TestResult {
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("fortress.log");
        append(&path, "first\n")?;
        append(&path, "second\n")?;
        assert_eq!(fs::read_to_string(&path)?, "first\nsecond\n");
        Ok(())
    }
}
