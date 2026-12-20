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

## Screenshots

|                                                                |                                                    |
| -------------------------------------------------------------- | -------------------------------------------------- |
| ![Setup wizard](docs/screenshots/welcome.png)                  | ![Lock screen](docs/screenshots/lock.png)          |
| **Setup.** Choose where the encrypted vault lives.             | **Locked.** One master password opens everything.  |
| ![List view](docs/screenshots/list.png)                        | ![Context menu](docs/screenshots/context-menu.png) |
| **List view.** Kind, size and date, next to the grid view.     | **Organize.** Select, open, move, rename, delete.  |
| ![Photo preview](docs/screenshots/viewer.png)                  | ![Video playback](docs/screenshots/video.png)      |
| **Photos.** Full-window preview with a filmstrip.              | **Videos and audio** play inside the vault.        |
| ![Markdown preview](docs/screenshots/markdown.png)             | ![PDF preview](docs/screenshots/pdf.png)           |
| **Text and Markdown** render in the vault, never as live HTML. | **PDFs** open in the built-in viewer.              |

<sub>The screenshots show the real UI with demo content: rendered landscapes, generated audio and
video.</sub>

## Features

- **One master password** unlocks the vault; nothing is readable without it.
- **Auto-lock** after 5 minutes without activity. Playing media and a running import count as
  activity; waking the computer after the limit locks at once.
- **Import files and folders at once**, by drag and drop or the import button. The folder
  structure is kept.
- **Moved in, not copied:** each file is encrypted, read back and checked, then its original is
  overwritten with zeros and deleted. A file that fails, or changes during the import, keeps its
  original.
- **Previews** for photos, videos, audio, PDF, plain text and Markdown. Thumbnails are generated
  and stored encrypted. Other files download on demand.
- **Grid and list views**, multi-select, context menu, rename, move, delete, new folders, search
  by name.
- **Setup wizard** to pick where the vault is saved, or open an existing one.

## How it works

- **Key:** your password goes through Argon2id (64 MiB, 3 passes) and the result unwraps a
  random 256-bit vault key (XChaCha20-Poly1305).
- **Files:** each file is sealed in 1 MiB chunks with XChaCha20-Poly1305. Every chunk is
  authenticated, and so are its position and the end of the file. The folder tree and the file
  names are stored in an encrypted index.
- **Import:** Fortress encrypts each file, then reads back and checks every chunk. Only once the
  index is saved does it delete the original. A file that changed meanwhile, and the vault
  folder itself, are left in place.
- **App:** a Rust server on `127.0.0.1` with a per-launch session cookie, shown in a native
  WebView2 window. The UI is TypeScript and is embedded in the executable. Only paths you drop
  on the window or pick in a native dialog can be imported.
- **Log:** errors the window cannot show go to `%APPDATA%\Fortress\fortress.log`, rotated to
  `fortress.log.1` past 1 MiB.

> [!WARNING]
> Originals are overwritten once with zeros before deletion. That is effective on hard drives,
> but best effort on SSDs and flash: wear levelling can keep old copies of the data in blocks
> the system cannot reach. File names may also remain in the file system journal. Encrypt your
> drive (BitLocker) for full protection.

## Build

Requirements: Rust 1.99+, Node.js 22+, and on Windows the WebView2 runtime (Windows 11 has it).

```sh
npm ci
npm run build        # compiles web/src to web/dist, which the binary embeds
cargo run --release
```

The cargo build stops with a message if `web/dist` is missing or older than `web/src`.

## License

[MIT](LICENSE)

## Checks

```sh
npm run check        # Prettier, tsc --strict, ESLint (typed, strict), Vitest
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test           # unit tests, plus HTTP tests against the real server
```

## Icons

`assets/logo.svg` is the source of the logo. After changing it, run
`python scripts/make_icons.py` to render `assets/fortress.ico` (embedded in the executable by
`build.rs`) and `assets/icon-256.png` (window icon). The script uses headless Edge as renderer.
