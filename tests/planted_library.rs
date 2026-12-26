//! A download can leave a library in the folder Fortress runs from, such as Downloads. Windows must
//! take every library Fortress needs, directly or not, from its own folder and never from there.
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};

use fortress_core::testing::{ScratchDir, TestResult};

/// Libraries loaded with the program, by the libraries it needs, or while it runs.
const PLANTED: [&str; 14] = [
    "advapi32.dll",
    "bcrypt.dll",
    "CoreMessaging.dll",
    "CoreUIComponents.dll",
    "cryptbase.dll",
    "dwmapi.dll",
    "iphlpapi.dll",
    "propsys.dll",
    "SspiCli.dll",
    "userenv.dll",
    "uxtheme.dll",
    "version.dll",
    "wer.dll",
    "wtsapi32.dll",
];

/// The code Fortress ends with when it reaches `main` but cannot make its settings folder.
const NO_SETTINGS_FOLDER: i32 = 1;

/// Runs a copy of Fortress from a folder that also holds `planted`. Its settings folder cannot be
/// made, so it ends right after it started and touches nothing.
fn start_beside(planted: &[&str]) -> Result<ExitStatus, Box<dyn std::error::Error>> {
    let scratch: ScratchDir = ScratchDir::new()?;
    let program: PathBuf = scratch.0.join("fortress.exe");
    fs::copy(env!("CARGO_BIN_EXE_fortress"), &program)?;
    for name in planted {
        fs::write(scratch.0.join(name), b"not a library")?;
    }
    let not_a_folder: PathBuf = scratch.0.join("appdata");
    fs::write(&not_a_folder, b"")?;
    Ok(Command::new(&program)
        .env("APPDATA", &not_a_folder)
        .output()?
        .status)
}

#[test]
fn fortress_starts_the_same_with_fake_libraries_beside_it() -> TestResult {
    let alone: ExitStatus = start_beside(&[])?;
    assert_eq!(alone.code(), Some(NO_SETTINGS_FOLDER));
    assert_eq!(start_beside(&PLANTED)?, alone);
    Ok(())
}
