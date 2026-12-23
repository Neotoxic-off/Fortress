//! Errors no window can show (server, import worker, cleanup) go to a log file:
//! the release build has no console.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 1024 * 1024;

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

/// Why `error` happened, without its words: they may name a file of the vault or where it came
/// from, and this log is not encrypted. An I/O error keeps its kind and system code.
#[must_use]
pub fn reason(error: &anyhow::Error) -> String {
    let io: Option<&io::Error> = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<io::Error>());
    match io {
        Some(io) => match io.raw_os_error() {
            Some(code) => format!("{:?} (os error {code})", io.kind()),
            None => format!("{:?}", io.kind()),
        },
        None => "details left out, as they may name a file".to_owned(),
    }
}

pub fn error(message: &str) {
    if cfg!(debug_assertions) {
        eprintln!("fortress: {message}");
    }
    let Some(path): Option<&PathBuf> = LOG_FILE.get() else {
        return;
    };
    if let Err(error) = append(path, &format!("{} {message}\n", timestamp())) {
        eprintln!("fortress: cannot write the log {}: {error}", path.display());
    }
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    let full: bool = fs::metadata(path).is_ok_and(|metadata| metadata.len() > MAX_LOG_BYTES);
    let rotation: io::Result<()> = if full { rotate(path) } else { Ok(()) };
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())?;
    // A failed rotation must not cost the line: write it first, then report.
    if let Err(error) = rotation {
        eprintln!(
            "fortress: cannot rotate the log {}: {error}",
            path.display()
        );
    }
    Ok(())
}

/// Two threads may rotate together: the second finds the log already moved aside.
fn rotate(path: &Path) -> io::Result<()> {
    match fs::rename(path, rotated(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn rotated(path: &Path) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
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
    use crate::testing::{ScratchDir, TestResult};

    #[test]
    fn reason_keeps_the_io_kind_and_drops_every_name() {
        let named: anyhow::Error = anyhow::Error::from(io::Error::from_raw_os_error(5))
            .context(r"cannot read C:\Users\me\Secret plans.pdf");
        let plain: anyhow::Error = anyhow::anyhow!("Every name from “Secret plans.pdf” is taken.");
        assert_eq!(
            [reason(&named), reason(&plain)],
            [
                "PermissionDenied (os error 5)".to_owned(),
                "details left out, as they may name a file".to_owned()
            ]
        );
    }

    #[test]
    fn append_adds_lines_to_the_end() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("fortress.log");
        append(&path, "first\n")?;
        append(&path, "second\n")?;
        assert_eq!(fs::read_to_string(&path)?, "first\nsecond\n");
        Ok(())
    }

    #[test]
    fn rotate_of_a_log_another_thread_already_moved_succeeds() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        rotate(&scratch.0.join("fortress.log"))?;
        assert!(!scratch.0.join("fortress.log.1").exists());
        Ok(())
    }

    #[test]
    fn append_to_a_log_over_the_limit_moves_it_aside_and_starts_a_fresh_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("fortress.log");
        let old_size: u64 = MAX_LOG_BYTES + 1;
        fs::write(&path, vec![b'x'; usize::try_from(old_size)?])?;
        fs::write(scratch.0.join("fortress.log.1"), b"older")?;
        append(&path, "new\n")?;
        assert_eq!(fs::read_to_string(&path)?, "new\n");
        assert_eq!(
            fs::metadata(scratch.0.join("fortress.log.1"))?.len(),
            old_size
        );
        Ok(())
    }
}
