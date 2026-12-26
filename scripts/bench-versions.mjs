// Measures every released version of the core with core/examples/versions.rs, then draws the
// curves of the README. Close other programs first; a round takes about seven minutes.
//
//   node scripts/bench-versions.mjs measure <work folder> [rounds]
//   node scripts/bench-versions.mjs draw
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const ROOT = path.resolve(import.meta.dirname, "..");
const EXAMPLE = path.join(ROOT, "core/examples/versions.rs");
const RESULTS = path.join(ROOT, "docs/performance.json");
const CURRENT = JSON.parse(fs.readFileSync(path.join(ROOT, "package.json"), "utf8")).version;
/** The calls only versions with format 2 have. */
const FORMAT_2_CALLS = [
  `\n            .with_devices(folder.join("devices"))`,
  "\n    vault.upgrade()?;",
];

/** The vault of the 0.1 versions, a single program then: these files alone make a library. */
const VAULT_MODULES =
  "blob_meta config crypto exif export_list importer index journal password photo_metadata recovery repair task thumbnail vault";
/** What only their window and server needed. */
const APP_DEPENDENCY = /^(?:axum|tao|wry|rfd|futures-util|tokio)\b.*\n/gmu;

const PANELS = [
  { key: "largeSeconds", title: "Import one 512 MB file", unit: "s", scale: 1 },
  { key: "smallSeconds", title: "Import 500 small files", unit: "s", scale: 1 },
  { key: "readSeconds", title: "Read the 512 MB file", unit: "s", scale: 1 },
  { key: "renameSeconds", title: "Rename among 10,000 items", unit: "ms", scale: 1000 },
  { key: "unlockSeconds", title: "Unlock 10,000 items", unit: "s", scale: 1 },
];
const THEMES = {
  light: { ink: "#1f2328", muted: "#59636e", grid: "#d8dee4", line: "#257de0" },
  dark: { ink: "#f0f6fc", muted: "#9198a1", grid: "#30363d", line: "#338ced" },
};

function run(command, args, options = {}) {
  const done = spawnSync(command, args, { encoding: "utf8", ...options });
  if (done.status !== 0) throw new Error(`${command} ${args.join(" ")}: ${done.stderr}`);
  return done.stdout;
}

function releases() {
  return run("git", ["tag", "--list", "v*", "--sort=v:refname"], { cwd: ROOT }).trim().split("\n");
}

/** Copies the sources of a tag into `folder`, without touching the working tree. */
function checkOut(tag, folder) {
  if (fs.existsSync(folder)) return;
  fs.mkdirSync(folder);
  const archive = path.join(folder, "source.tar");
  run("git", ["archive", "--output", archive, tag], { cwd: ROOT });
  run("tar", ["-xf", "source.tar"], { cwd: folder });
}

function edit(file, change) {
  fs.writeFileSync(file, change(fs.readFileSync(file, "utf8").replaceAll("\r\n", "\n")));
}

/** Turns the program of a 0.1 version into the `fortress-core` library the example measures. */
function makeLibrary(folder) {
  const library = path.join(folder, "src/lib.rs");
  if (fs.existsSync(library)) return;
  fs.rmSync(path.join(folder, "src/main.rs"));
  fs.rmSync(path.join(folder, "build.rs"));
  const modules = VAULT_MODULES.split(" ").map((name) => `pub mod ${name};\n`);
  fs.writeFileSync(library, `#![allow(dead_code)]\n${modules.join("")}`);
  const rename = (text) => text.replace(/^name = "fortress"$/mu, 'name = "fortress-core"');
  edit(path.join(folder, "Cargo.lock"), rename);
  edit(
    path.join(folder, "Cargo.toml"),
    (text) =>
      // A workspace of its own: the work folder may be inside this repository.
      `${rename(text.replace(APP_DEPENDENCY, "").replace(/^\[build-dependencies\][\s\S]*/mu, ""))}\n[workspace]\n`,
  );
}

function build(crate, target) {
  run("cargo", ["build", "-q", "--release", "--example", "versions"], {
    cwd: crate,
    env: { ...process.env, CARGO_TARGET_DIR: target },
  });
  return path.join(target, "release/examples/versions.exe");
}

function buildRelease(tag, work) {
  const folder = path.join(work, tag);
  checkOut(tag, folder);
  const inCore = path.join(folder, "core");
  const isProgram = !fs.existsSync(inCore);
  if (isProgram) makeLibrary(folder);
  const crate = isProgram ? folder : inCore;
  let source = fs.readFileSync(EXAMPLE, "utf8").replaceAll("\r\n", "\n");
  const vault = fs.readFileSync(path.join(crate, "src/vault.rs"), "utf8");
  if (!vault.includes("fn with_devices")) {
    for (const call of FORMAT_2_CALLS) {
      if (!source.includes(call)) throw new Error(`versions.rs no longer holds ${call.trim()}`);
      source = source.replace(call, "");
    }
  }
  fs.mkdirSync(path.join(crate, "examples"), { recursive: true });
  fs.writeFileSync(path.join(crate, "examples/versions.rs"), source);
  return build(crate, path.join(work, "target"));
}

function buildAll(work) {
  const programs = path.join(work, "programs");
  fs.mkdirSync(programs, { recursive: true });
  const built = releases().filter((tag) => tag !== `v${CURRENT}`);
  for (const tag of built) {
    fs.copyFileSync(buildRelease(tag, work), path.join(programs, `${tag}.exe`));
  }
  const current = build(path.join(ROOT, "core"), path.join(work, "target"));
  fs.copyFileSync(current, path.join(programs, `v${CURRENT}.exe`));
  return [...built, `v${CURRENT}`].map((version) => ({
    version,
    program: path.join(programs, `${version}.exe`),
  }));
}

function median(values) {
  return values.toSorted((left, right) => left - right)[Math.floor(values.length / 2)];
}

/** Every other round runs backwards, so a drive that slows down favors no version. */
function measure(work, rounds) {
  fs.mkdirSync(work, { recursive: true });
  const versions = buildAll(work);
  const runs = new Map(versions.map(({ version }) => [version, []]));
  for (let round = 0; round < rounds; round += 1) {
    for (const { version, program } of round % 2 === 0 ? versions : versions.toReversed()) {
      const folder = fs.mkdtempSync(path.join(work, "run-"));
      runs.get(version).push(JSON.parse(run(program, [folder])));
      fs.rmSync(folder, { recursive: true });
    }
  }
  const results = versions.map(({ version }) => ({
    version,
    ...Object.fromEntries(
      PANELS.map(({ key }) => [
        key,
        Number(median(runs.get(version).map((one) => one[key])).toFixed(4)),
      ]),
    ),
  }));
  fs.writeFileSync(RESULTS, `${JSON.stringify({ rounds, results }, null, 2)}\n`);
}

const WIDTH = 860;
const PANEL = { width: 270, height: 170, gap: 25 };
const PLOT = { left: 4, right: 52, top: 44, bottom: 24 };

/** The smallest round number at or above `value`, for the top of an axis. */
function roundUp(value) {
  const step = 10 ** Math.floor(Math.log10(value));
  return [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10]
    .map((factor) => factor * step)
    .find((top) => top >= value);
}

function shown(value, unit) {
  return `${value >= 10 ? value.toFixed(0) : value.toFixed(value < 1 ? 2 : 1)} ${unit}`;
}

function drawPanel({ key, title, unit, scale }, results, colors, index) {
  const x = (index % 3) * (PANEL.width + PANEL.gap);
  const y = Math.floor(index / 3) * (PANEL.height + PANEL.gap);
  const values = results.map((result) => result[key] * scale);
  const top = roundUp(Math.max(...values));
  const bottom = PANEL.height - PLOT.bottom;
  const across = (at) =>
    PLOT.left + (at / (values.length - 1)) * (PANEL.width - PLOT.left - PLOT.right);
  const up = (value) => bottom - (value / top) * (bottom - PLOT.top);
  const points = values.map((value, at) => `${across(at).toFixed(1)},${up(value).toFixed(1)}`);
  const last = values.length - 1;
  return `<g transform="translate(${x} ${y})">
<text x="0" y="14" class="title">${title}</text>
<text x="0" y="36" class="note">${top} ${unit}</text>
<path d="M0 ${PLOT.top} H${PANEL.width - PLOT.right} M0 ${bottom} H${PANEL.width - PLOT.right}" stroke="${colors.grid}"/>
<polyline points="${points.join(" ")}" fill="none" stroke="${colors.line}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>
<circle cx="${across(last)}" cy="${up(values[last])}" r="4" fill="${colors.line}"/>
<text x="${across(last) + 10}" y="${up(values[last]) + 4}" class="value">${shown(values[last], unit)}</text>
<text x="0" y="${PANEL.height - 6}" class="note">${results[0].version}</text>
<text x="${PANEL.width - PLOT.right}" y="${PANEL.height - 6}" text-anchor="end" class="note">${results[last].version}</text>
</g>`;
}

function draw() {
  const { results } = JSON.parse(fs.readFileSync(RESULTS, "utf8"));
  const height = PANEL.height * 2 + PANEL.gap;
  const noteX = 2 * (PANEL.width + PANEL.gap);
  const noteY = PANEL.height + PANEL.gap;
  for (const [name, colors] of Object.entries(THEMES)) {
    const notes = ["Time taken by each version:", "lower is faster.", "Every axis starts at zero."];
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${WIDTH} ${height}" role="img" aria-label="Time taken by each version of Fortress, for five tasks">
<style>text{font-family:"Segoe UI",system-ui,sans-serif;font-size:12px;fill:${colors.muted}}.title,.value{font-weight:600;fill:${colors.ink}}.title{font-size:13px}</style>
${PANELS.map((panel, index) => drawPanel(panel, results, colors, index)).join("\n")}
${notes.map((note, line) => `<text x="${noteX}" y="${noteY + 60 + line * 18}">${note}</text>`).join("\n")}
</svg>
`;
    fs.writeFileSync(path.join(ROOT, `docs/performance-${name}.svg`), svg);
  }
}

const [action, work, rounds = "3"] = process.argv.slice(2);
if (action === "measure" && work !== undefined) {
  measure(path.resolve(work), Number(rounds));
  draw();
} else if (action === "draw") {
  draw();
} else {
  console.error("usage: bench-versions.mjs measure <work folder> [rounds] | draw");
  process.exitCode = 1;
}
