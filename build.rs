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
const ARTWORK: &str = "web/art";
/// The picture formats of the artwork, with the type each is served as.
const PICTURES: [(&str, &str); 3] = [
    ("svg", "image/svg+xml"),
    ("webp", "image/webp"),
    ("png", "image/png"),
];
/// Shown instead of a commit when git is not available (a source archive, for example).
const NO_COMMIT: &str = "no commit";
/// The `LoadLibraryEx` flag that searches System32 only.
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
/// Imported libraries that themselves need others: Windows would look for those beside the program,
/// so they are loaded at their first use, once `main` has restricted the search.
const LOADED_WHEN_USED: [&str; 3] = ["advapi32.dll", "wer.dll", "wtsapi32.dll"];

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed={UI_SOURCES}");
    println!("cargo:rerun-if-changed={UI_OUTPUT}");
    println!("cargo:rerun-if-changed={ARTWORK}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");
    check_ui_build()?;
    embed_artwork()?;
    println!("cargo:rustc-env=FORTRESS_COMMIT={}", commit());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Windows takes the libraries the executable imports from System32 only, never from the
        // folder it runs from, where a download may have dropped a fake one (DLL planting).
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:{LOAD_LIBRARY_SEARCH_SYSTEM32:#x}");
        for library in LOADED_WHEN_USED {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    winresource::WindowsResource::new().set_icon(ICON).compile()
}

/// Lists every picture of web/art, embedded, as (name without extension, type, bytes).
fn embed_artwork() -> io::Result<()> {
    let folder: PathBuf = fs::canonicalize(ARTWORK)?;
    let mut pictures: Vec<PathBuf> = fs::read_dir(&folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<PathBuf>>>()?;
    pictures.sort();
    let entries: Vec<String> = pictures
        .iter()
        .filter_map(|path| {
            let extension: &str = path.extension()?.to_str()?;
            let (_, mime): &(&str, &str) =
                PICTURES.iter().find(|(known, _)| *known == extension)?;
            let name: &str = path.file_stem()?.to_str()?;
            Some(format!(
                "({name:?}, {mime:?}, include_bytes!({:?}).as_slice()),\n",
                path.display().to_string()
            ))
        })
        .collect();
    let output: PathBuf = PathBuf::from(
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("cargo gives no OUT_DIR"))?,
    );
    fs::write(
        output.join("artwork.rs"),
        format!("&[{}]", entries.concat()),
    )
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
