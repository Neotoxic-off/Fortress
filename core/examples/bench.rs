//! Times the main vault operations on a scratch vault and prints a table. Run it in release mode:
//!
//! `cargo run --release -p fortress-core --example bench -- [<scratch folder>]`
//!
//! `... --example bench -- memory <MiB> [<scratch folder>]` prints instead the peak memory of the
//! process after importing one file of that size, then after creating and unlocking a vault with
//! the real key derivation, to show that an import streams and that unlock holds one KDF buffer.
//!
//! The scratch folder (the system temp folder by default) is removed at the end.

use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use fortress_core::crypto::{BlobReader, KdfParams};
use fortress_core::exporter::{ExportTarget, Exporter};
use fortress_core::importer::{ImportProgress, Importer};
use fortress_core::index::{Node, NodeId, NodeKind};
use fortress_core::share::{self, Package, SealJob};
use fortress_core::task::Task;
use fortress_core::vault::{BackupTarget, FileInfo, Vault};
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use zeroize::Zeroizing;

type Fallible<T> = Result<T, Box<dyn Error>>;

const SMALL_FILES: usize = 5_000;
const SMALL_BYTES: usize = 4 * 1024;
const LARGE_FILES: usize = 3;
const LARGE_MIB: usize = 500;
const PHOTOS: usize = 20;
const PHOTO_WIDTH: u32 = 4_000;
const PHOTO_HEIGHT: u32 = 3_000;
const PHOTO_QUALITY: u8 = 90;
const RANGE_READS: u64 = 20;
const RANGE_BYTES: u64 = 8 * 1024 * 1024;
const LOG_RENAMES: usize = 1_000;
const MIB: usize = 1024 * 1024;
const POLL: Duration = Duration::from_millis(5);
const PASSWORD: &str = "a long bench password, typed by nobody";
/// Only for the import part of `memory`, so the key derivation does not hide its peak.
const LIGHT_KDF: KdfParams = KdfParams {
    memory_kib: 64,
    iterations: 1,
    parallelism: 1,
};

struct Bench {
    rows: Vec<(String, Duration)>,
}

impl Bench {
    fn time<T>(&mut self, name: &str, work: impl FnOnce() -> Fallible<T>) -> Fallible<T> {
        let start: Instant = Instant::now();
        let result: T = work()?;
        let elapsed: Duration = start.elapsed();
        eprintln!("{name}: {:.1} ms", elapsed.as_secs_f64() * 1_000.0);
        self.rows.push((name.to_owned(), elapsed));
        Ok(result)
    }

    fn print(&self) {
        println!("| Operation | ms |");
        println!("| --- | ---: |");
        for (name, elapsed) in &self.rows {
            println!("| {name} | {:.1} |", elapsed.as_secs_f64() * 1_000.0);
        }
    }
}

/// Deterministic bytes that differ for every `seed`, so no two files share content.
fn fill(buffer: &mut [u8], seed: u64) {
    let mut state: u64 = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for chunk in buffer.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes: [u8; 8] = state.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
}

fn write_file(path: &Path, mib: usize, seed: u64) -> Fallible<()> {
    let mut output: BufWriter<File> = BufWriter::new(File::create(path)?);
    let mut block: Vec<u8> = vec![0_u8; MIB];
    for part in 0..mib {
        fill(&mut block, seed * 1_000_003 + part as u64);
        output.write_all(&block)?;
    }
    output.flush()?;
    Ok(())
}

fn small_files(folder: &Path) -> Fallible<()> {
    fs::create_dir_all(folder)?;
    let mut content: Vec<u8> = vec![0_u8; SMALL_BYTES];
    for number in 0..SMALL_FILES {
        fill(&mut content, number as u64 + 1);
        fs::write(folder.join(format!("note {number:05}.txt")), &content)?;
    }
    Ok(())
}

fn large_files(folder: &Path) -> Fallible<()> {
    fs::create_dir_all(folder)?;
    for number in 0..LARGE_FILES {
        write_file(
            &folder.join(format!("video {number}.bin")),
            LARGE_MIB,
            number as u64 + 7,
        )?;
    }
    Ok(())
}

fn photos(folder: &Path) -> Fallible<()> {
    fs::create_dir_all(folder)?;
    for number in 0..PHOTOS {
        let shade: u8 = u8::try_from(number * 10)?;
        let image: RgbImage = RgbImage::from_fn(PHOTO_WIDTH, PHOTO_HEIGHT, |x, y| {
            Rgb([x.to_le_bytes()[0], y.to_le_bytes()[0], shade])
        });
        let file: BufWriter<File> =
            BufWriter::new(File::create(folder.join(format!("photo {number:02}.jpg")))?);
        JpegEncoder::new_with_quality(file, PHOTO_QUALITY).encode_image(&image)?;
    }
    Ok(())
}

fn failures_of(progress: &ImportProgress) -> Fallible<()> {
    match progress.failures.first() {
        None => Ok(()),
        Some(failure) => Err(format!("{}: {}", failure.path, failure.reason).into()),
    }
}

fn wait_until(running: impl Fn() -> anyhow::Result<bool>) -> Fallible<()> {
    while running()? {
        thread::sleep(POLL);
    }
    Ok(())
}

fn import(importer: &Importer, vault: &Arc<Vault>, source: PathBuf) -> Fallible<()> {
    importer.enqueue(vault, None, vec![source])?;
    wait_until(|| importer.is_running())?;
    failures_of(&importer.progress()?)
}

fn run_task(
    task: &Task,
    work: impl FnOnce(&Task) -> anyhow::Result<()> + Send + 'static,
) -> Fallible<()> {
    task.start(work)?;
    wait_until(|| task.is_running())?;
    failures_of(&task.progress()?)
}

fn folder_named(vault: &Vault, name: &str) -> Fallible<NodeId> {
    vault
        .nodes()?
        .into_iter()
        .find(|node| node.parent.is_none() && node.name == name)
        .map(|node| node.id)
        .ok_or_else(|| format!("no folder {name}").into())
}

fn children(vault: &Vault, parent: &NodeId) -> Fallible<Vec<Node>> {
    Ok(vault
        .nodes()?
        .into_iter()
        .filter(|node| node.parent.as_ref() == Some(parent))
        .collect())
}

/// What `/api/nodes` sends, then the children of one folder as the page picks them.
fn list(vault: &Vault, parent: &NodeId) -> Fallible<usize> {
    let body: Vec<u8> = serde_json::to_vec(&vault.nodes()?)?;
    let listed: usize = children(vault, parent)?.len();
    Ok(body.len() + listed)
}

/// Streams a file chunk by chunk, as a full preview does, then reads ranges as a seek does.
fn preview(vault: &Vault, id: &NodeId) -> Fallible<()> {
    let (mut reader, info): (BlobReader<File>, FileInfo) = vault.open_file(id)?;
    for index in 0..reader.chunk_count() {
        drop(Zeroizing::new(reader.read_chunk(index)?));
    }
    let (mut reader, _): (BlobReader<File>, FileInfo) = vault.open_file(id)?;
    let step: u64 = info.size / RANGE_READS;
    for number in 0..RANGE_READS {
        let start: u64 = number * step;
        drop(Zeroizing::new(
            reader.read_range(start, start + RANGE_BYTES - 1)?,
        ));
    }
    Ok(())
}

fn thumbnails(vault: &Vault, ids: &[NodeId], cached: bool) -> Fallible<()> {
    for id in ids {
        let made: Option<Vec<u8>> = if cached {
            vault.cached_thumbnail(id)?
        } else {
            vault.thumbnail(id)?
        };
        made.ok_or("no thumbnail")?;
    }
    Ok(())
}

fn ids_of(nodes: &[Node]) -> Vec<NodeId> {
    nodes.iter().map(|node| node.id.clone()).collect()
}

fn first_file(nodes: &[Node]) -> Fallible<NodeId> {
    nodes
        .iter()
        .find(|node| matches!(node.kind, NodeKind::File { .. }))
        .map(|node| node.id.clone())
        .ok_or_else(|| "no file".into())
}

/// The vault under test, the folder around it and the timings so far.
struct Scene {
    scratch: PathBuf,
    vault: Arc<Vault>,
    bench: Bench,
}

impl Scene {
    fn path(&self, name: &str) -> PathBuf {
        self.scratch.join(name)
    }

    fn folder(&self, name: &str) -> Fallible<NodeId> {
        folder_named(&self.vault, name)
    }

    fn time<T>(
        &mut self,
        name: &str,
        work: impl FnOnce(&Arc<Vault>) -> Fallible<T>,
    ) -> Fallible<T> {
        let vault: Arc<Vault> = Arc::clone(&self.vault);
        self.bench.time(name, || work(&vault))
    }

    fn time_task(
        &mut self,
        name: &'static str,
        work: impl FnOnce(&Vault, &Task) -> anyhow::Result<()> + Send + 'static,
    ) -> Fallible<()> {
        self.time(name, |vault| {
            let job: Arc<Vault> = Arc::clone(vault);
            run_task(&Task::new(name), move |task| work(&job, task))
        })
    }

    fn create_and_import(&mut self) -> Fallible<()> {
        self.time("create vault (2 x Argon2id 256 MiB)", |vault| {
            Ok(vault.create(PASSWORD)?)
        })?;
        self.vault.lock()?;
        self.time("unlock, empty vault", |vault| Ok(vault.unlock(PASSWORD)?))?;
        small_files(&self.path("Notes"))?;
        large_files(&self.path("Videos"))?;
        photos(&self.path("Photos"))?;
        let importer: Importer = Importer::default();
        for (name, folder) in [
            (format!("import {SMALL_FILES} x {SMALL_BYTES} B"), "Notes"),
            (format!("import {LARGE_FILES} x {LARGE_MIB} MiB"), "Videos"),
            (
                format!("import {PHOTOS} JPEG {PHOTO_WIDTH}x{PHOTO_HEIGHT}"),
                "Photos",
            ),
        ] {
            let source: PathBuf = self.path(folder);
            self.time(&name, |vault| import(&importer, vault, source))?;
        }
        Ok(())
    }

    fn browse(&mut self) -> Fallible<()> {
        self.vault.lock()?;
        self.time("unlock, full vault", |vault| Ok(vault.unlock(PASSWORD)?))?;
        let notes: NodeId = self.folder("Notes")?;
        self.time(&format!("list nodes + folder of {SMALL_FILES}"), |vault| {
            list(vault, &notes)
        })?;
        let photo_ids: Vec<NodeId> = ids_of(&children(&self.vault, &self.folder("Photos")?)?);
        self.time(&format!("thumbnails, {PHOTOS} made"), |vault| {
            thumbnails(vault, &photo_ids, false)
        })?;
        self.time(&format!("thumbnails, {PHOTOS} cached"), |vault| {
            thumbnails(vault, &photo_ids, true)
        })?;
        let video: NodeId = first_file(&children(&self.vault, &self.folder("Videos")?)?)?;
        self.time(
            &format!("preview {LARGE_MIB} MiB + {RANGE_READS} ranges"),
            |vault| preview(vault, &video),
        )
    }

    fn export(&mut self) -> Fallible<()> {
        let exports: PathBuf = self.path("Exports");
        fs::create_dir_all(&exports)?;
        let exporter: Exporter = Exporter::default();
        let tops: Vec<Node> = self
            .vault
            .nodes()?
            .into_iter()
            .filter(|node| node.parent.is_none())
            .collect();
        self.time("export everything", |vault| {
            let target: ExportTarget = ExportTarget {
                folder: exports,
                clean_photos: false,
            };
            exporter.enqueue(vault, &ids_of(&tops), target)?;
            wait_until(|| exporter.is_running())?;
            failures_of(&exporter.progress()?)
        })
    }

    fn share(&mut self) -> Fallible<()> {
        let shares: PathBuf = self.path("Shares");
        fs::create_dir_all(&shares)?;
        let passphrase: Zeroizing<String> = share::new_passphrase()?;
        let job: SealJob = SealJob {
            vault: Arc::clone(&self.vault),
            items: self.vault.export_plan(&[self.folder("Notes")?])?,
            kdf: KdfParams::RECOMMENDED,
            folder: shares.clone(),
            passphrase: passphrase.clone(),
        };
        self.time(&format!("share seal {SMALL_FILES} files"), |_| {
            Ok(job.run(&Task::new("share"))?)
        })?;
        let package_path: PathBuf = fs::read_dir(&shares)?.next().ok_or("no package")??.path();
        let package: Package = self.time("share open", |_| {
            Ok(share::open(&package_path, &passphrase)?)
        })?;
        self.time(&format!("share add {SMALL_FILES} files"), |vault| {
            Ok(package.add_to(vault, "Shared", &Task::new("share"))?)
        })
    }

    fn care(&mut self) -> Fallible<()> {
        self.time_task("check", Vault::check)?;
        let backup_folder: PathBuf = self.path("Backup");
        fs::create_dir_all(&backup_folder)?;
        let target: BackupTarget = self.vault.backup_target(&backup_folder)?;
        self.time_task("backup", move |vault, task| vault.back_up(&target, task))?;
        let source: BackupTarget = self.vault.repair_source(&backup_folder)?;
        self.time_task("repair", move |vault, task| {
            vault.repair_from(&source, task)
        })?;
        let shared: Vec<NodeId> = vec![self.folder("Shared")?];
        self.time(&format!("trash folder of {SMALL_FILES}"), |vault| {
            Ok(vault.trash(&shared)?)
        })?;
        self.time(&format!("purge folder of {SMALL_FILES}"), |vault| {
            Ok(vault.purge(&shared)?)
        })
    }

    fn rekey_and_upgrade(&mut self) -> Fallible<()> {
        self.time("begin re-key (Argon2id)", |vault| {
            Ok(vault.begin_rekey(PASSWORD)?)
        })?;
        self.time_task("re-key", |vault, task| vault.rekey(task).map(drop))?;
        self.time("upgrade to format 2", |vault| Ok(vault.upgrade()?))?;
        let renamed: Vec<NodeId> = ids_of(&children(&self.vault, &self.folder("Notes")?)?);
        self.time(&format!("format 2: {LOG_RENAMES} renames"), |vault| {
            for (number, id) in renamed.iter().take(LOG_RENAMES).enumerate() {
                vault.rename(id, &format!("renamed {number:05}.txt"))?;
            }
            Ok(())
        })?;
        self.vault.lock()?;
        self.time("format 2: unlock (log replay)", |vault| {
            Ok(vault.unlock(PASSWORD)?)
        })?;
        self.vault.lock()?;
        Ok(())
    }
}

fn run_all(scratch: &Path) -> Fallible<Bench> {
    let vault: Vault = Vault::new(scratch.join("vault"), KdfParams::RECOMMENDED)
        .with_devices(scratch.join("devices"));
    let mut scene: Scene = Scene {
        scratch: scratch.to_path_buf(),
        vault: Arc::new(vault),
        bench: Bench { rows: Vec::new() },
    };
    scene.create_and_import()?;
    scene.browse()?;
    scene.export()?;
    scene.share()?;
    scene.care()?;
    scene.rekey_and_upgrade()?;
    Ok(scene.bench)
}

/// The most memory this process has held so far, in MiB.
fn peak_mib() -> Fallible<u64> {
    let query: String = format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id());
    let output: Output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()?;
    let bytes: u64 = String::from_utf8(output.stdout)?.trim().parse()?;
    Ok(bytes / MIB as u64)
}

fn run_memory(scratch: &Path, mib: usize) -> Fallible<()> {
    let light: Arc<Vault> = Arc::new(Vault::new(scratch.join("light"), LIGHT_KDF));
    light.create(PASSWORD)?;
    let source: PathBuf = scratch.join("Big");
    fs::create_dir_all(&source)?;
    write_file(&source.join("big.bin"), mib, 1)?;
    println!("peak before import: {} MiB", peak_mib()?);
    import(&Importer::default(), &light, source)?;
    println!("peak after importing {mib} MiB: {} MiB", peak_mib()?);
    light.lock()?;
    let real: Vault = Vault::new(scratch.join("real"), KdfParams::RECOMMENDED);
    real.create(PASSWORD)?;
    real.lock()?;
    real.unlock(PASSWORD)?;
    real.lock()?;
    println!(
        "peak after create + unlock (Argon2id 256 MiB): {} MiB",
        peak_mib()?
    );
    Ok(())
}

/// A new folder for this run, removed at the end: one already there is never used, as removing
/// it would delete files the bench did not make.
fn scratch_in(parent: Option<&String>) -> Fallible<PathBuf> {
    let base: PathBuf = parent.map_or_else(env::temp_dir, PathBuf::from);
    let scratch: PathBuf = base.join(format!("fortress-bench-{}", std::process::id()));
    fs::create_dir_all(&base)?;
    match fs::create_dir(&scratch) {
        Ok(()) => Ok(scratch),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(format!(
            "{} already exists: remove it or pick another folder",
            scratch.display()
        )
        .into()),
        Err(error) => Err(error.into()),
    }
}

fn main() -> Fallible<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("memory") {
        let mib: usize = args.get(1).ok_or("memory needs a size in MiB")?.parse()?;
        let scratch: PathBuf = scratch_in(args.get(2))?;
        let outcome: Fallible<()> = run_memory(&scratch, mib);
        fs::remove_dir_all(&scratch)?;
        return outcome;
    }
    let scratch: PathBuf = scratch_in(args.first())?;
    let outcome: Fallible<Bench> = run_all(&scratch);
    fs::remove_dir_all(&scratch)?;
    outcome?.print();
    Ok(())
}
