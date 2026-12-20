//! Checks that the compiled UI is current, then embeds the app icon in the Windows executable.

use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

const ICON: &str = "assets/fortress.ico";
const UI_SOURCES: &str = "web/src";
const UI_OUTPUT: &str = "web/dist";

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={UI_SOURCES}");
    println!("cargo:rerun-if-changed={UI_OUTPUT}");
    check_ui_build()?;
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    winresource::WindowsResource::new().set_icon(ICON).compile()
}

/// The binary embeds web/dist, so a missing or stale build would ship an old UI.
fn check_ui_build() -> io::Result<()> {
    for entry in fs::read_dir(UI_SOURCES)? {
        let source = entry?.path();
        let Some(stem) = module_stem(&source) else {
            continue;
        };
        let output = Path::new(UI_OUTPUT).join(format!("{stem}.js"));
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
    let stem = path.file_stem()?.to_str()?;
    let is_test = Path::new(stem)
        .extension()
        .is_some_and(|inner| inner == "test");
    (!is_test).then_some(stem)
}

fn modified(path: &Path) -> io::Result<SystemTime> {
    fs::metadata(path)?.modified()
}
