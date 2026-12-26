//! Measures the speed of a vault: `versions <empty folder>` prints one line of JSON.
//! scripts/bench-versions.mjs compiles this same file against every released version, so it only
//! uses what all of them have. `bench.rs` measures more, on this version alone.

use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use fortress_core::crypto::KdfParams;
use fortress_core::importer::Importer;
use fortress_core::index::{Node, NodeKind};
use fortress_core::vault::Vault;

const PASSWORD: &str = "a long benchmark password 42";
const LARGE_BYTES: u64 = 512 * 1024 * 1024;
const SMALL_BYTES: usize = 20 * 1024;
const SMALL_FILES: u64 = 500;
/// Items in the vault while it is unlocked and changed: what a full vault holds.
const ITEMS: usize = 10_000;
const PART: u64 = 1024 * 1024;
const RENAMES: usize = 21;
const UNLOCKS: usize = 5;
const POLL: Duration = Duration::from_millis(1);

type Outcome<T> = Result<T, Box<dyn Error>>;

/// Bytes that do not compress and never repeat, the same at every run.
struct Noise(u64);

impl Noise {
    fn fill(&mut self, buffer: &mut [u8]) {
        for chunk in buffer.chunks_mut(8) {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            chunk.copy_from_slice(&self.0.to_le_bytes()[..chunk.len()]);
        }
    }
}

fn write_large(path: &Path, noise: &mut Noise) -> Outcome<()> {
    let mut part: Vec<u8> = vec![0; usize::try_from(PART)?];
    let mut file: File = File::create(path)?;
    for _ in 0..LARGE_BYTES / PART {
        noise.fill(&mut part);
        file.write_all(&part)?;
    }
    Ok(file.sync_all()?)
}

fn write_small(folder: &Path, noise: &mut Noise) -> Outcome<()> {
    fs::create_dir(folder)?;
    let mut content: Vec<u8> = vec![0; SMALL_BYTES];
    for number in 0..SMALL_FILES {
        noise.fill(&mut content);
        fs::write(folder.join(format!("note {number}.txt")), &content)?;
    }
    Ok(())
}

/// Seconds to import `source` as the app does: encrypt, check, list, then wipe the original.
fn import(vault: &Arc<Vault>, source: PathBuf) -> Outcome<f64> {
    let importer: Importer = Importer::default();
    let start: Instant = Instant::now();
    importer.enqueue(vault, None, vec![source])?;
    while importer.is_running()? {
        thread::sleep(POLL);
    }
    let seconds: f64 = start.elapsed().as_secs_f64();
    let failures: usize = importer.progress()?.failures.len();
    if failures > 0 {
        return Err(format!("{failures} files were not imported").into());
    }
    Ok(seconds)
}

fn median(mut times: Vec<f64>) -> f64 {
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn add_items(vault: &Vault) -> Outcome<()> {
    let paths: Vec<Vec<String>> = (0..ITEMS)
        .map(|number| vec![format!("Album {number}")])
        .collect();
    for created in vault.ensure_folder_paths(None, &paths)? {
        created.map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn read_all(vault: &Vault, file: &Node) -> Outcome<f64> {
    let start: Instant = Instant::now();
    let (mut reader, _) = vault.open_file(&file.id)?;
    let mut read: u64 = 0;
    while read < LARGE_BYTES {
        read += reader.read_range(read, read + PART - 1)?.len() as u64;
    }
    Ok(start.elapsed().as_secs_f64())
}

fn time_unlocks(vault: &Vault) -> Outcome<f64> {
    let mut times: Vec<f64> = Vec::new();
    for _ in 0..UNLOCKS {
        vault.lock()?;
        let start: Instant = Instant::now();
        vault.unlock(PASSWORD)?;
        times.push(start.elapsed().as_secs_f64());
    }
    Ok(median(times))
}

fn time_renames(vault: &Vault, file: &Node) -> Outcome<f64> {
    let mut times: Vec<f64> = Vec::new();
    for number in 0..RENAMES {
        let start: Instant = Instant::now();
        vault.rename(&file.id, &format!("renamed {number}.bin"))?;
        times.push(start.elapsed().as_secs_f64());
    }
    Ok(median(times))
}

fn is_large(node: &Node) -> bool {
    matches!(&node.kind, NodeKind::File { size, .. } if *size == LARGE_BYTES)
}

fn main() -> Outcome<()> {
    let folder: PathBuf = std::env::args_os()
        .nth(1)
        .ok_or("give an empty folder")?
        .into();
    let mut noise: Noise = Noise(0x9e37_79b9_7f4a_7c15);
    write_large(&folder.join("large.bin"), &mut noise)?;
    write_small(&folder.join("small"), &mut noise)?;
    let vault: Arc<Vault> = Arc::new(
        Vault::new(folder.join("vault"), KdfParams::RECOMMENDED)
            .with_devices(folder.join("devices")),
    );
    vault.create(PASSWORD)?;
    vault.upgrade()?;

    let large: f64 = import(&vault, folder.join("large.bin"))?;
    let small: f64 = import(&vault, folder.join("small"))?;
    let nodes: Vec<Node> = vault.nodes()?;
    let file: &Node = nodes
        .iter()
        .find(|node| is_large(node))
        .ok_or("the large file is missing")?;
    let read: f64 = read_all(&vault, file)?;
    add_items(&vault)?;
    let rename: f64 = time_renames(&vault, file)?;
    let unlock: f64 = time_unlocks(&vault)?;
    println!(
        "{{\"largeSeconds\":{large},\"smallSeconds\":{small},\"readSeconds\":{read},\"renameSeconds\":{rename},\"unlockSeconds\":{unlock}}}"
    );
    Ok(())
}
