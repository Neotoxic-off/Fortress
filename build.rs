//! Checks that the compiled UI is current, records the git commit for the version shown in the
//! app, then embeds the app icon in the Windows executable.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const ICON: &str = "assets/fortress.ico";
const UI_SOURCES: &str = "web/src";
const UI_OUTPUT: &str = "web/dist";
/// Shown instead of a commit when git is not available (a source archive, for example).
const NO_COMMIT: &str = "no commit";

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={UI_SOURCES}");
    println!("cargo:rerun-if-changed={UI_OUTPUT}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");
    check_ui_build()?;
    println!("cargo:rustc-env=FORTRESS_COMMIT={}", commit());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    winresource::WindowsResource::new().set_icon(ICON).compile()
}

/// The binary embeds web/dist, so a missing or stale build would ship an old UI.
fn check_ui_build() -> io::Result<()> {
    for entry in fs::read_dir(UI_SOURCES)? {
        let source: PathBuf = entry?.path();
        let Some(stem) = module_stem(&source) else {
            continue;
        };
        let output: PathBuf = Path::new(UI_OUTPUT).join(format!("{stem}.js"));
        if !output.is_file() || modified(&output)? < modified(&source)? {
            return Err(io::Error::other(format!(
                "{} is missing or older than {}: run `npm run build` first",
                output.display(),
                source.display()
            )));
        }
    }
    Ok(())
}

/// The module name of a TypeScript source, tests excluded.
fn module_stem(path: &Path) -> Option<&str> {
    if path.extension()? != "ts" {
        return None;
    }
    let stem: &str = path.file_stem()?.to_str()?;
    let is_test: bool = Path::new(stem)
        .extension()
        .is_some_and(|inner| inner == "test");
    (!is_test).then_some(stem)
}

/// The short hash of the checked-out commit.
fn commit() -> String {
    match Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
    {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        }
        _ => NO_COMMIT.to_owned(),
    }
}

fn modified(path: &Path) -> io::Result<SystemTime> {
    fs::metadata(path)?.modified()
}
