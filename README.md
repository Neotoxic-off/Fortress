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

|                                                                         |                                                            |
| ----------------------------------------------------------------------- | ---------------------------------------------------------- |
| ![Setup wizard](docs/screenshots/welcome.png)                           | ![Lock screen](docs/screenshots/lock.png)                  |
| **Setup.** Choose where the encrypted vault lives.                      | **Locked.** One master password opens everything.          |
| ![List view](docs/screenshots/list.png)                                 | ![Context menu](docs/screenshots/context-menu.png)         |
| **List view.** Kind, size and date, next to the grid view.              | **Organize.** Select, open, move, export, trash.           |
| ![Photo preview](docs/screenshots/viewer.png)                           | ![Video playback](docs/screenshots/video.png)              |
| **Photos.** Full-window preview with a filmstrip.                       | **Videos and audio** play inside the vault.                |
| ![Markdown preview](docs/screenshots/markdown.png)                      | ![PDF preview](docs/screenshots/pdf.png)                   |
| **Text and Markdown** render in the vault, never as live HTML.          | **PDFs** open in the built-in viewer.                      |
| ![Export](docs/screenshots/export.png)                                  | ![Trash](docs/screenshots/trash.png)                       |
| **Export** files and folders as unencrypted copies, after a warning.    | **Trash.** Put Back, or delete for good.                   |
| ![Recovery key](docs/screenshots/recovery-key.png)                      | ![Reset password](docs/screenshots/forgot.png)             |
| **Recovery key.** Shown once at setup, to write down.                   | **Forgot your password?** The recovery key sets a new one. |
| ![Settings](docs/screenshots/settings.png)                              |                                                            |
| **Settings.** Themes, screen-capture hiding, password and recovery key. |                                                            |

<sub>The screenshots show the real UI with demo content: rendered landscapes, generated audio and
video.</sub>

## Features

- **One master password** unlocks the vault; nothing is readable without it.
- **Recovery key:** setup shows a 52-character recovery key once. Write it down: it is the only
  way back in if you forget your password. On the lock screen, **Forgot password?** takes the key
  and a new password. Settings, under Security, makes a new key; the previous one then stops
  working. A vault made before recovery keys existed has none until you make one there.
- **Change password** in Settings, under Security. Your files are not encrypted again: the same
  vault key is sealed with the new password, in `vault.json` and its `vault.json.bak` copy. An
  old copy of `vault.json` kept elsewhere (a backup of the vault folder, for example) still opens
  with the old password, and with the recovery key of that time. If Fortress cannot update
  `vault.json.bak`, it shows a notice that names the file to delete by hand.
- **Auto-lock** after 5 minutes without activity. Playing media and a running import count as
  activity; waking the computer after the limit locks at once.
- **Import files and folders at once**, by drag and drop or the import button. The folder
  structure is kept.
- **Moved in, not copied:** each file is encrypted, read back and checked, then its original is
  overwritten with zeros and deleted. A file that fails, or changes during the import, keeps its
  original.
- **Previews** for photos, videos, audio, PDF, plain text and Markdown. Thumbnails are generated
  and stored encrypted. Other files can be downloaded on demand.
- **Downloads ask first:** a download is an unencrypted copy, so Fortress asks where to save
  each one ("Save an unencrypted copy", Downloads folder by default). Cancel and nothing is
  written.
- **Export** files and folders, one or many, from the context menu or the selection bar. Fortress
  warns first that the copies are unencrypted, then writes them to a folder you pick in a native
  dialog, never inside the vault. Folders keep their whole tree and files their modified date.
  Nothing is overwritten: a taken name becomes `name (2).ext`. The vault keeps the items.
- **Trash:** deleting moves items to the Trash in the sidebar, at once and without a question.
  From there, Put Back returns them to their folder (or to the top of the vault when that folder
  is gone), and Delete Permanently or Empty Trash, after a confirmation, overwrites their
  encrypted data with zeros and removes it. That is the only way to destroy an item.
- **Grid and list views**, multi-select, context menu, rename, move, move to Trash, new folders,
  search by name.
- **Themes:** Graphite (default), Rose, Midnight and Sage, picked in Settings. The theme, the
  grid or list view and the capture setting are saved in `%APPDATA%\Fortress\config.json`,
  next to the vault location, so they hold across launches and show on the lock screen too.
- **Hidden from screen capture** by default: screenshots, recordings and screen sharing show the
  window blank, including your own screenshots of Fortress. Turn it off in Settings, under
  Privacy.
- **Setup wizard** to pick where the vault is saved, or open an existing one.
- **Check Vault** and **Back Up Vault** in Settings, under Vault: see
  [Backup and moving to another PC](#backup-and-moving-to-another-pc).

## How it works

- **Key:** your password goes through Argon2id (64 MiB, 3 passes) and the result unwraps a
  random 256-bit vault key (XChaCha20-Poly1305). The recovery key (32 random bytes, shown in
  Crockford base32) unwraps the same vault key from a second slot of `vault.json`, through the
  same Argon2id with its own salt. Neither the password nor the recovery key is stored.
- **Files:** each file is sealed in 1 MiB chunks with XChaCha20-Poly1305. Every chunk is
  authenticated, and so are its position and the end of the file. The folder tree and the file
  names are stored in an encrypted index.
- **Import:** Fortress encrypts each file, then reads back and checks every chunk. Only once the
  index is saved does it delete the original. A file that changed meanwhile, and the vault
  folder itself, are left in place.
- **App:** a Rust server on `127.0.0.1` with a per-launch session cookie, shown in a native
  WebView2 window. The UI is TypeScript and is embedded in the executable. Only paths you drop
  on the window or pick in a native dialog can be imported, and exports go only to a folder
  picked for that in a native dialog. While an export runs, the vault keeps an encrypted list of
  the files it is writing; if Fortress stops mid-export, the partial unencrypted copy is
  overwritten with zeros and deleted at the next unlock. The WebView runs in private
  (InPrivate) mode, so it keeps no history, cache or download list on disk.
- **Safety nets:** one Fortress window at a time can open a vault (`vault.lock`). Each save of
  the index keeps the previous one as `index.bin.bak`, and the header has a `vault.json.bak`
  copy. A copy that differs from `vault.json` is rewritten from it, or removed, at each
  unlock and before each header change; one that can be neither stays, and a notice says so. If
  the index cannot be read at unlock, Fortress opens the backup. An imported file keeps a
  temporary name until the index lists it, and next to it a small encrypted note of its name and
  type. Deleting for good keeps the file's id in the index until its encrypted data is gone. At
  unlock, Fortress wipes the leftovers of an unfinished import or of a deletion; any other
  encrypted file the index does not list comes back in the **Recovered** folder, never wiped.
  Imported files keep their original modified date.
- **Log:** errors the window cannot show go to `%APPDATA%\Fortress\fortress.log`, rotated to
  `fortress.log.1` past 1 MiB.

> [!WARNING]
> Originals are overwritten once with zeros before deletion. That is effective on hard drives,
> but best effort on SSDs and flash: wear levelling can keep old copies of the data in blocks
> the system cannot reach. File names may also remain in the file system journal. Encrypt your
> drive (BitLocker) for full protection.

## Backup and moving to another PC

Everything Fortress needs is in the vault folder, `Fortress Vault` (in Documents unless you chose
another place). Your password and recovery key open it on any PC. Settings are not needed: the
theme and the vault location are only remembered on each PC.

- **Back Up Vault** (Settings, under Vault) copies the vault, still encrypted, into a folder you
  pick, such as an external drive. Fortress makes a `Fortress Vault` folder there. The next
  backups copy only what changed, and remove from the backup what you deleted for good, so the
  backup matches the vault. Every file in the backup is checked, and a damaged one is copied
  again. Old files are removed from the backup only after its new list of files is saved, so a
  backup that stops halfway still opens.
- **Restore or move:** copy the `Fortress Vault` folder to the new place while Fortress is
  closed, or plug in the backup drive. Start Fortress, choose **Open Existing Vault…** and pick
  that folder. Your password and recovery key work as before.
- **Check Vault** (Settings, under Vault) reads and decrypts every file and lists any that is
  damaged or missing. It changes nothing.
- **The Recovered folder:** if the vault's list of files was lost or is older than the files
  themselves (for example after copying back an old copy of the vault folder), Fortress does not
  throw away the files it finds without a place. It puts them in a folder named **Recovered**,
  with their original names. Move them where you want, or delete them. After updating from an older Fortress, a file deleted for good with the older version may come back there once if a piece of it was left behind; delete it again.

### Where do my originals go?

When you import, Fortress encrypts each file, checks the encrypted copy, then overwrites the
original with zeros and deletes it. The original does **not** go to the Recycle Bin. Export a file
to get an unencrypted copy back.

### OneDrive

Do not keep the vault in a folder OneDrive syncs. OneDrive can sync the vault's files while
Fortress writes them, and its sync conflicts can damage the vault. OneDrive also keeps its own
copies of everything in its version history. Fortress shows a warning when the vault, or a place
you are about to choose for it, is inside OneDrive.

Files you import from a OneDrive folder are deleted from this PC, but OneDrive may keep copies in
its version history and its online recycle bin. Delete them there too if they must be gone.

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
