<p align="center">
  <img src="assets/logo.svg" width="128" height="128" alt="Fortress logo" />
</p>

<h1 align="center">Fortress</h1>

<p align="center">
  A private file vault for the desktop. Files and folders you import are encrypted on your
  computer, verified, then removed from their original place. You browse them, with thumbnails
  and previews, only inside Fortress, behind one master password.
</p>

<p align="center">
  <a href="https://github.com/Neotoxic-off/Fortress/releases/latest"><img alt="Release v1.2.0" src="https://img.shields.io/badge/release-v1.2.0-2EA043" /></a>
  <img alt="Rust 1.99+" src="https://img.shields.io/badge/Rust-1.99%2B-B7410E?logo=rust&logoColor=white" />
  <img alt="TypeScript strict" src="https://img.shields.io/badge/TypeScript-strict-3178C6?logo=typescript&logoColor=white" />
  <img alt="Platform: Windows" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?logo=windows&logoColor=white" />
  <img alt="Encryption: XChaCha20-Poly1305" src="https://img.shields.io/badge/encryption-XChaCha20--Poly1305-F4A6C6" />
  <img alt="Key derivation: Argon2id" src="https://img.shields.io/badge/KDF-Argon2id-B8577F" />
  <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-2E1623" />
</p>

<p align="center">
  <img src="docs/screenshots/library.png" alt="Fortress browsing an Iceland photo folder" width="900" />
</p>

## Download

Get `fortress.exe` from the [latest release](https://github.com/Neotoxic-off/Fortress/releases/latest).
It is one file with nothing to install: put it where you want to keep it and start it. It needs
64-bit Windows with the WebView2 runtime, which Windows 11 has.

**Windows warns the first time.** The executable is not signed, so SmartScreen says "Windows
protected your PC": choose **More info**, then **Run anyway**. Before that, check that your copy is
the published one. In PowerShell, this must print the hash in `fortress.exe.sha256`, next to the
download:

```powershell
(Get-FileHash fortress.exe).Hash.ToLower()
```

GitHub builds each release from the tagged commit, with
[this workflow](.github/workflows/release.yml). To build it yourself, see [Build](#build). From
v0.1.3, GitHub also signs a statement that this workflow built the file; with the
[GitHub CLI](https://cli.github.com), this checks it:

```powershell
gh attestation verify fortress.exe -R Neotoxic-off/Fortress
```

Updates install from inside the app, only when their Ed25519-signed manifest matches the download.
See the [user guide](docs/GUIDE.md#updates).

<details>
<summary><b>Screenshots</b></summary>

|                                                                                                    |                                                                                           |
| -------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| ![Setup wizard](docs/screenshots/welcome.png)                                                      | ![Lock screen](docs/screenshots/lock.png)                                                 |
| **Setup.** Choose where the encrypted vault lives.                                                 | **Locked.** One master password opens everything.                                         |
| ![List view](docs/screenshots/list.png)                                                            | ![Context menu](docs/screenshots/context-menu.png)                                        |
| **List view.** Kind, size and date, next to the grid view.                                         | **Organize.** Select, open, move, export, trash.                                          |
| ![Photo preview](docs/screenshots/viewer.png)                                                      | ![Video playback](docs/screenshots/video.png)                                             |
| **Preview.** A photo fills the window, with a filmstrip below.                                     | **Videos and audio** play inside the vault.                                               |
| ![Markdown preview](docs/screenshots/markdown.png)                                                 | ![PDF preview](docs/screenshots/pdf.png)                                                  |
| **Text and Markdown** render in the vault, never as live HTML.                                     | **PDFs** open in the built-in viewer.                                                     |
| ![Export](docs/screenshots/export.png)                                                             | ![Trash](docs/screenshots/trash.png)                                                      |
| **Export** unencrypted copies, photos without location and camera details.                         | **Trash.** Put Back, or delete for good.                                                  |
| ![Recovery key](docs/screenshots/recovery-key.png)                                                 | ![Reset password](docs/screenshots/forgot.png)                                            |
| **Recovery key.** Shown once at setup, to write down (a demo value here).                          | **Forgot your password?** The recovery key sets a new one.                                |
| ![Photo zoom](docs/screenshots/zoom.png)                                                           | ![Sort menu](docs/screenshots/sort-menu.png)                                              |
| **Zoom.** Double-click or scroll to zoom into a photo.                                             | **Sort** by name, kind, date or size; the choice is kept.                                 |
| ![Import in progress](docs/screenshots/import.png)                                                 | ![Check Vault](docs/screenshots/check.png)                                                |
| **Import.** Cancel stops at once; originals not yet in the vault stay where they are.              | **Check Vault** decrypts every file to find damage.                                       |
| ![Back Up Vault](docs/screenshots/backup.png)                                                      | ![OneDrive warning](docs/screenshots/onedrive.png)                                        |
| **Back Up Vault** keeps a verified encrypted mirror in a folder you pick.                          | **OneDrive.** A warning when the vault sits in a synced folder.                           |
| ![Photos by month](docs/screenshots/photos.png)                                                    | ![Photos by year](docs/screenshots/photos-years.png)                                      |
| **Photos.** Every photo and video of the vault, by the month it was taken.                         | **Years.** The same timeline by year, or as one long grid.                                |
| ![Command palette](docs/screenshots/palette.png)                                                   | ![Duplicates question](docs/screenshots/duplicates.png)                                   |
| **Ctrl+Space** finds actions, folders and files.                                                   | **Duplicates.** Fortress asks before importing files it already holds.                    |
| ![Share passphrase](docs/screenshots/share.png)                                                    | ![Re-key Vault](docs/screenshots/rekey.png)                                               |
| **Share as Package.** One encrypted file, opened with a passphrase shown once (a demo value here). | **Re-key Vault** encrypts every file again, so old passwords and old copies stop working. |
| ![Items sent from Explorer](docs/screenshots/explorer.png)                                         | ![Settings](docs/screenshots/settings.png)                                                |
| **Add to Fortress** in the Explorer menu sends files to Unsorted, after a question.                | **Settings.** Themes, privacy, Explorer menu, password, recovery key and vault care.      |

<sub>The screenshots show the real UI with demo content: rendered landscapes, generated audio and
video.</sub>

</details>

## Features

- **One master password**, plus a recovery key shown once at setup.
- **Import moves, not copies:** each file is encrypted, verified, then its original is wiped.
- **Previews** of photos, videos, audio, PDF, text and Markdown; a **Photos** timeline by date.
- **Export** unencrypted copies, photos without location and camera details.
- **Share as Package:** one encrypted file opened with a passphrase.
- **Trash**, then delete for good: the only way to destroy an item.
- **Back Up, Check and Repair** the vault; **Re-key** so old passwords and copies stop working.
- **Sync between your PCs**, encrypted and with no account: pick your other PC in a
  list, type the 6 digits it shows, and it is added.
- **Auto-lock**, also when Windows locks or sleeps, hidden from screen capture, and **Show Only
  These** to hand the PC to someone.
- **Confirm it's you** (Windows Hello or password) before files leave the vault or protection drops.
- **Add to Fortress** in the Explorer menu (off by default).

Every detail is in the **[user guide](docs/GUIDE.md)**. What changed in each version is in the **[changelog](CHANGELOG.md)**.

## How it works

### Keys

```mermaid
flowchart LR
  P["Password"] -->|Argon2id| PS["Password slot"]
  R["Recovery key"] -->|Argon2id| RS["Recovery slot"]
  PS -->|unwraps| K[("Vault key<br/>256 bits, random")]
  RS -->|unwraps| K
  K -->|"XChaCha20-Poly1305<br/>1 MiB chunks"| B["File contents<br/>blobs/"]
  K --> I["Names and folders<br/>log/"]
  K --> T["Thumbnails<br/>thumbs/"]
```

Neither the password nor the recovery key is stored: `vault.json` holds only the vault key
sealed by each. Every chunk is authenticated with its position and the end of the file. The
format is published in [docs/FORMAT.md](docs/FORMAT.md), precise enough to write an independent
decryptor.

### Import

```mermaid
flowchart LR
  O["Original file"] --> E["Encrypt"] --> V["Read back<br/>and verify"] --> S["Save the index"] --> W["Overwrite the original<br/>with zeros, delete it"]
  V -.->|"fails or file changed"| K["Original kept"]
```

### App

```mermaid
flowchart LR
  subgraph exe["fortress.exe"]
    UI["WebView2 window<br/>TypeScript UI, InPrivate"] <-->|"HTTP on 127.0.0.1<br/>session cookie"| S["Rust server"]
    S --> C["fortress-core<br/>crypto, index, vault"]
  end
  C <--> D[("Vault folder")]
  S -.->|"update check"| G["GitHub releases<br/>signed manifest"]
  S <-.->|"sync, encrypted,<br/>direct or by a relay"| P["Your other PCs"]
```

Only paths you drop, pick in a native dialog or confirm from Explorer can be imported. Exports go
only to a folder picked in a native dialog.

> [!WARNING]
> Wiping originals is best effort on SSDs, and Windows may keep thumbnails, search entries,
> recent-file lists and shadow copies of them. Turn on **BitLocker** for the system drive and the
> vault's drive. Do not keep the vault in a OneDrive folder. Details:
> [traces Windows may keep](docs/GUIDE.md#how-it-works).

What Fortress protects against, and what it does not, is in [SECURITY.md](SECURITY.md), with how
to report a vulnerability privately. When something goes wrong (a forgotten password, a dead PC,
a damaged vault), see [If something goes wrong](docs/GUIDE.md#if-something-goes-wrong).

## Build

Requirements: Rust 1.99+, Node.js 22+, and the WebView2 runtime (Windows 11 has it).

```sh
npm ci
npm run build        # compiles web/src to web/dist, which the binary embeds
cargo run --release
```

## Checks

```sh
npm run check          # Prettier, tsc --strict, ESLint (typed, strict), Vitest
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace  # unit tests, plus HTTP tests against the real server
```

CI also runs `cargo deny check` ([deny.toml](deny.toml): advisories, yanked crates, licenses, sources) and `npm audit --omit=dev --audit-level=high`; Dependabot proposes updates weekly.

## Release

Versions are `Major.Minor.Build`; Build goes back to 0 when Minor goes up. For each version, set it
in `Cargo.toml` and `package.json`, add its section to [CHANGELOG.md](CHANGELOG.md) and update the
release badge and anything changed in this README; a test fails until all of them agree. Commit, then
push the tag `v<version>`. The workflow runs every check in one job, then builds the executable in
another that runs no test or lint, and leaves a draft release, whose notes are that changelog
section, to publish by hand.

Its `sign` job signs `fortress.manifest.json` (version, size, SHA-256) with Ed25519. It runs in the
`release-signing` environment, which only `v*` tags may use and which alone holds the
`UPDATE_SIGNING_KEY` secret. The app trusts that key and an offline backup key (`SIGNING_KEYS` in
`src/update.rs`); a fork that publishes releases puts its own keys there.

## Icons

`assets/logo.svg` is the source. `python scripts/make_icons.py` renders `assets/fortress.ico` and
`assets/icon-256.png` with headless Edge.

## License

[MIT](LICENSE)
