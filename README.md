<p align="center">
  <img src="assets/logo.svg" width="128" height="128" alt="Fortress logo" />
</p>

<h1 align="center">Fortress</h1>

<p align="center">
  A private file vault for Windows and Android. Files you import are encrypted on your
  device, verified, then removed from their original place. You browse them, with thumbnails
  and previews, only inside Fortress, behind one master password.
</p>

<p align="center">
  <a href="https://github.com/Neotoxic-off/Fortress/releases/latest"><img alt="Release v1.5.0" src="https://img.shields.io/badge/release-v1.5.0-2EA043" /></a>
  <img alt="Rust 1.99+" src="https://img.shields.io/badge/Rust-1.99%2B-B7410E?logo=rust&logoColor=white" />
  <img alt="TypeScript strict" src="https://img.shields.io/badge/TypeScript-strict-3178C6?logo=typescript&logoColor=white" />
  <img alt="Platform: Windows, Android" src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011%20%7C%20Android%2011%2B-0078D4" />
  <img alt="Encryption: XChaCha20-Poly1305" src="https://img.shields.io/badge/encryption-XChaCha20--Poly1305-F4A6C6" />
  <img alt="Key derivation: Argon2id" src="https://img.shields.io/badge/KDF-Argon2id-B8577F" />
  <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-2E1623" />
</p>

<p align="center">
  <img src="docs/screenshots/library.png" alt="Fortress browsing an Iceland photo folder" width="900" />
</p>

## Download

### Windows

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

### Android

Open the [latest release](https://github.com/Neotoxic-off/Fortress/releases/latest) on the phone,
download `fortress.apk` and open it. Android asks once whether your browser may install apps. It needs a
64-bit phone with Android 11 or later. The app is signed with this certificate (SHA-256), which
`apksigner verify --print-certs fortress.apk` prints without the colons:

```text
47:68:88:DA:85:C4:64:10:A8:42:D6:B1:E7:2E:F3:79:6B:FF:3A:F5:E0:4C:BC:D3:19:90:2A:27:F4:C1:8D:6C
```

[What differs on a phone](docs/GUIDE.md#on-an-android-phone), and how to put the vault of your PC on it.

<details>
<summary><b>Screenshots</b></summary>

|                                                                            |                                                                |
| -------------------------------------------------------------------------- | -------------------------------------------------------------- |
| ![Lock screen](docs/screenshots/lock.png)                                  | ![List view](docs/screenshots/list.png)                        |
| **Locked.** One master password opens everything.                          | **List view.** Kind, size and date, next to the grid view.     |
| ![Photos by month](docs/screenshots/photos.png)                            | ![Photo preview](docs/screenshots/viewer.png)                  |
| **Photos.** Every photo and video of the vault, by the month it was taken. | **Preview.** A photo fills the window, with a filmstrip below. |
| ![Passwords](docs/screenshots/passwords.png)                               | ![Context menu](docs/screenshots/context-menu.png)             |
| **Passwords**, with one-time codes and a list of the weak and reused ones. | **Organize.** Star, tag, move, export, send a copy, trash.     |
| ![A shared folder](docs/screenshots/shared.png)                            | ![People of a shared folder](docs/screenshots/people.png)      |
| **Shared folders** stay in sync with the people you choose.                | **People.** Each can view, edit or own the folder.             |
| ![Typing the code of a new person](docs/screenshots/invite-code.png)       | ![Activity of a shared folder](docs/screenshots/activity.png)  |
| **Invite.** Nobody comes in before you type the 6 digits they read to you. | **Activity.** Who added, renamed or removed what.              |
| ![Themes in Settings](docs/screenshots/settings.png)                       | ![The Paper theme](docs/screenshots/paper.png)                 |
| **Settings.** 22 themes, privacy, passwords and vault care.                | **Paper**, one of the light themes.                            |

<sub>The screenshots show the real UI with demo content. `node scripts/screenshots.mjs docs/screenshots`
makes them again.</sub>

</details>

## Features

- **One master password**, plus a recovery key shown once at setup.
- **Import moves, not copies:** each file is encrypted, verified, then its original is wiped.
- **Previews** of photos, videos, audio, PDF, Office documents, e-mails, tables, ZIP lists, text and
  Markdown; a **Photos** timeline by date.
- **Passwords**, with a generator, one-time codes and imports from browsers and other managers.
- **Stars, tags, folder colors** and a search that filters by type, tag or date.
- **22 themes**, animated backgrounds, and colors, shapes and icons to mix as you like.
- **Export** unencrypted copies, photos without location and camera details.
- **Shared folders** for several people, with roles, encrypted from one PC to the other. They never see
  the rest of your vault.
- **Send a Copy:** one encrypted file opened with a passphrase.
- **Trash**, then delete for good: the only way to destroy an item.
- **Back Up, Check and Repair** the vault; **Re-key** so old passwords and copies stop working.
- **Automatic sync between your PCs and phones**, encrypted and with no account: pick your other device
  in a list, type the 6 digits it shows, and it is added. It runs while the vault is unlocked on both.
- **A phone app** with the same vault: tabs under the thumb, swipes, pinch to zoom.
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

## Performance

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/performance-dark.svg" />
  <img src="docs/performance-light.svg" alt="Time taken by each version for five tasks: importing a 512 MB file, importing 500 small files, reading the large file, renaming among 10,000 items and unlocking" width="860" />
</picture>

Median of 5 runs of the vault engine of each version on the same Windows 11 PC, in turn. Unlocking and
reading got slower on purpose in 1.0.0: the password costs four times more memory to guess, and a
file is checked whole before it is handed back. The numbers are in
[docs/performance.json](docs/performance.json); [scripts/bench-versions.mjs](scripts/bench-versions.mjs)
measures them again.

## Build

Requirements: Rust 1.99+, Node.js 22+, and the WebView2 runtime (Windows 11 has it).

```sh
npm ci
npm run build        # compiles web/src to web/dist, which the binary embeds
cargo run --release
```

The Android app is built on Linux, with the Android SDK and the Rust target `aarch64-linux-android`:
`android/build.sh` leaves an unsigned package in `target/android`. CI builds one on every push, signed with
a key of that run and named apart, to try on a phone: the artifact `fortress-trial-apk`.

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

The same job signs `fortress.apk`, with the secrets `ANDROID_KEYSTORE` (the PKCS #12 file, in Base64) and
`ANDROID_KEYSTORE_PASSWORD`. Android installs an update only with the key of the installed app, so a lost
key means every phone must uninstall Fortress, vault included.

## Icons

`assets/logo.svg` is the source. `python scripts/make_icons.py` renders `assets/fortress.ico` and
`assets/icon-256.png` with headless Edge.

## License

[MIT](LICENSE)
