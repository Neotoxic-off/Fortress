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

**Updates.** At each start Fortress asks GitHub whether a newer version is out (Settings, Updates
turns this off; Check Now asks at once). A newer version shows in the sidebar: What’s New shows its
patch notes, and Install Update downloads it. Fortress installs it only if its signed manifest names
that version, its size and its SHA-256, so a file changed on the way, or an older release, is
refused. It runs from the next start; your vault and settings stay. To update by hand, lock the
vault, close Fortress and replace the file.

## Screenshots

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
| **Ctrl+K** finds actions, folders and files.                                                       | **Duplicates.** Fortress asks before importing files it already holds.                    |
| ![Share passphrase](docs/screenshots/share.png)                                                    | ![Re-key Vault](docs/screenshots/rekey.png)                                               |
| **Share as Package.** One encrypted file, opened with a passphrase shown once (a demo value here). | **Re-key Vault** encrypts every file again, so old passwords and old copies stop working. |
| ![Items sent from Explorer](docs/screenshots/explorer.png)                                         | ![Settings](docs/screenshots/settings.png)                                                |
| **Add to Fortress** in the Explorer menu sends files to Unsorted, after a question.                | **Settings.** Themes, privacy, Explorer menu, password, recovery key and vault care.      |

<sub>The screenshots show the real UI with demo content: rendered landscapes, generated audio and
video.</sub>

## Features

- **One master password** unlocks the vault; nothing is readable without it.
- **Recovery key:** setup shows a 52-character recovery key once. Write it down: it is the only
  way back in if you forget your password. On the lock screen, **Forgot password?** takes the key
  and a new password. Settings, under Security, makes a new key; the previous one then stops
  working. A vault made before recovery keys existed has none until you make one there. **Test
  Recovery Key…**, next to it, tells whether the key you wrote down opens the vault, and changes
  nothing.
- **Change password** in Settings, under Security. Your files are not encrypted again: the same
  vault key is sealed with the new password, in `vault.json` and its `vault.json.bak` copy. An
  old copy of `vault.json` kept elsewhere (a backup of the vault folder, for example) still opens
  with the old password, and with the recovery key of that time. If Fortress cannot update
  `vault.json.bak`, it shows a notice that names the file to delete by hand. After a change,
  Fortress reminds you to back up again.
- **Re-key Vault** in Settings, under Security, encrypts every file again with a new vault key,
  so old copies of `vault.json` and the passwords and recovery keys of their time stop opening
  anything in the vault. It asks for the password and runs in the background with a progress panel; the
  vault cannot lock, import, export or delete for good until it ends. Keep your current recovery
  key until then: the new one is shown once every file is done. If you do not confirm that you
  wrote it down, say because Fortress closed, a notice offers to make another one. If Fortress
  stops halfway, nothing is lost: the vault opens as before, with the same recovery key, and
  Re-key Vault finishes the work when run again. A file that was already damaged, so that no key
  opens it, does not stop the re-key: it is left as it is and listed by name. If an older backup
  holds it, open that backup, export the file and import it here. Afterwards, back up into a new, empty folder,
  check that backup, then delete the old backup folder yourself: it still opens with the old
  password and recovery key, and Fortress refuses to back up over it.
- **Auto-lock** after 1, 5 (default), 15 or 30 minutes without activity, set in Settings, under
  Privacy. Playing media, a slideshow, and a running check, repair, re-key or share package
  count as activity. A running import or export is cancelled first: what it already did stays.
  Waking the computer from sleep
  or hibernation locks at once. **Ctrl+L** locks at any time. If the window stops responding,
  the server locks the vault on its own a minute after the delay. It cancels a running import or
  export first; a check, repair, re-key or share package keeps the vault open until it ends.
- **Password rules:** at least 15 characters, not one character repeated and not a straight run
  like `abcdefghijklmnop`. They apply to a new password (setup, change, reset with the recovery key); a vault keeps opening with the password
  it has.
- **Import files and folders at once**, by drag and drop or the import button. The folder
  structure is kept.
- **Add to Fortress in Explorer** (off by default): turn on **Show Add to Fortress in Explorer** in
  Settings, under Explorer, then right-click files or folders and choose **Add to Fortress**. On
  Windows 11 the entry is under **Show more options** (or Shift+right-click). Fortress opens or
  comes to the front, asks once for the whole selection, after unlock if the vault is locked, and
  imports it into a top folder named **Unsorted**. Nothing is imported before you click **Add**;
  Cancel leaves the files as they are. A folder is added with everything inside. Windows sends at
  most 100 items at a time; for more, add the folder that holds them. See [Turning off the Explorer
  menu](#turning-off-the-explorer-menu) before you remove Fortress.
- **Moved in, not copied:** each file is encrypted, read back and checked, then its original is
  overwritten with zeros and deleted. A file that fails, or changes during the import, keeps its
  original.
- **No duplicates by accident:** when an import holds files whose content is already in the
  vault, Fortress asks once whether to skip them. Skipped files keep their originals.
- **Previews** for photos, videos, audio, PDF, plain text and Markdown. Thumbnails are generated
  and stored encrypted. Other files can be downloaded on demand.
- **Downloads ask first:** a download is an unencrypted copy, so Fortress asks where to save
  each one ("Save an unencrypted copy", Downloads folder by default). Cancel and nothing is
  written.
- **Export** files and folders, one or many, from the context menu or the selection bar. Fortress
  warns first that the copies are unencrypted, then writes them to a folder you pick in a native
  dialog, never inside the vault. Folders keep their whole tree and files their modified date.
  Nothing is overwritten: a taken name becomes `name (2).ext`. The vault keeps the items.
  **Remove location and camera details from photos** is on by default in the export warning:
  JPEG, PNG and WebP photos lose their Exif (GPS, camera, dates), XMP, IPTC, comments and text
  blocks without being re-encoded; a JPEG keeps only its orientation. A photo Fortress cannot
  read to its end, one over 256 MB, and every other image or video (HEIC, TIFF, MP4…) are
  exported unchanged and listed as not cleaned. Other files are untouched.
- **Share as Package…** seals the selection into one encrypted `<name>.fortress-share` file in a
  folder you pick, protected by a passphrase Fortress makes and shows once, to write down or
  read out (it cannot be copied). **Open Share Package…**, in the Import menu, asks for that
  passphrase, checks the whole package, then adds its content to a new `Shared – <date>` folder;
  the package file is left as it is. The format is in [docs/FORMAT.md](docs/FORMAT.md).
- **Cancel** in the progress panel stops a running import or export within a moment, even in
  the middle of a large file. Files already saved in the vault stay there; the file in hand and
  the rest keep their originals. An export keeps what it finished and removes its partial copy.
- **Trash:** deleting moves items to the Trash in the sidebar, at once and without a question.
  From there, Put Back returns them to their folder (or to the top of the vault when that folder
  is gone), and Delete Permanently or Empty Trash, after a confirmation, overwrites their
  encrypted data with zeros and removes it. That is the only way to destroy an item.
- **Grid and list views**, multi-select, context menu, rename, move, move to Trash, new folders,
  search by name. Drag items onto a folder, in the grid or the sidebar, to move them there, or
  onto the Trash. After Move to Trash or a move, the toast offers **Undo** (or Ctrl+Z while it
  shows).
- **Sort** by name, kind, date modified or size, either way, from the list column headers or the
  Sort By button; folders stay first.
- **Keyboard:** arrows, Home and End move between items (Shift extends the selection, Ctrl moves
  without selecting, Ctrl+Space toggles the item), Enter opens, Space previews and closes the
  preview, Backspace or Alt+Left goes back, Delete moves to Trash, F2 renames, Ctrl+Z undoes.
- **Photos:** once the vault holds a photo or a video, Photos appears under Library in the
  sidebar. It shows every photo and video outside the Trash, from any folder, newest first by the
  date the camera recorded (or the date modified when the file has none), under sticky headers
  with their counts. Years, Months or All Photos switch between a section per year, one per month
  and a single grid. Search there filters the timeline by name; selection, the context menu, the
  keyboard and drag work as in a folder, and the viewer's arrows and slideshow follow the timeline.
- **Command palette:** Ctrl+K opens a search over every folder and file (fuzzy, accents and case
  ignored) and the app's actions: Photos, New Folder, Import, Export, Back Up, Check, Settings,
  the view, Lock and each theme. Arrows move, Enter opens the folder or the file in the viewer, Esc closes.
- **Photo viewer:** double-click switches between fit and 100%, Ctrl+wheel or + and - zoom
  around the pointer, drag to pan, 0 fits again, F toggles full screen, S or the play button
  starts a slideshow (4 seconds a photo; any key or click stops it).
- **Show Only These…**, in the context menu, lets someone look at the selection and nothing else.
  The preview opens on those files alone, without their names, search, download or anything else
  of the vault, and the server refuses every other request. Closing the preview locks the vault;
  the password brings everything back. A selected folder stands for the files in it that have a
  preview. It guards Fortress, not Windows: whoever uses the PC can still switch to other windows.
- **Themes:** Graphite (default), Rose, Midnight and Sage, picked in Settings. The theme, the
  grid or list view, the sort order, the capture setting and the auto-lock delay are saved in
  `%APPDATA%\Fortress\config.json`, next to the vault location, so they hold across launches
  and show on the lock screen too.
- **Hidden from screen capture** by default: screenshots, recordings and screen sharing show the
  window blank, including your own screenshots of Fortress. Turn it off in Settings, under
  Privacy.
- **Setup wizard** to pick where the vault is saved, or open an existing one.
- **Check Vault**, **Back Up Vault** and **Repair from Backup** in Settings, under Vault: see
  [Backup and moving to another PC](#backup-and-moving-to-another-pc).

## How it works

The on-disk format is published in [docs/FORMAT.md](docs/FORMAT.md), precise enough to write an
independent decryptor.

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
  on the window, pick in a native dialog or agree to when Explorer sent them can be imported, and
  exports go only to a folder picked for that in a native dialog. While an export runs, the vault keeps an encrypted list of
  the files it is writing; if Fortress stops mid-export, the partial unencrypted copy is
  overwritten with zeros and deleted at the next unlock. The WebView runs in private
  (InPrivate) mode, so it keeps no history, cache or download list on disk. Its own data folder
  is `%LOCALAPPDATA%\Fortress\WebView2`; Fortress deletes WebView2's crash dumps there
  (`EBWebView\Crashpad\reports`) at each start, lock and exit, since a dump can hold decrypted
  content. Edge's context menu, its shortcuts (Save, Print, View source, developer tools) and the
  PDF viewer's toolbar are turned off.
- **Items from Explorer:** each selected item starts `fortress.exe --add "<path>"`, which leaves the
  path in `%LOCALAPPDATA%\Fortress\handoff` for the open window, or becomes the window when none is
  open. The path is in plain text there until the window reads it and deletes the file, normally
  within a second. If the window is closing, the new process takes over; if it is stuck, the path
  stays until a Fortress window next reads the folder, which deletes one older than an hour
  unused. While the setting is off, `--add` only opens Fortress with a notice (or does nothing if a
  window is open), and what was left in the folder is deleted. Any program you run can write there,
  so a path only makes Fortress ask. The question shows where each item really is, links followed,
  and an item that changed before you click **Add** is left out. Links, the vault, a folder that
  holds it, whole drives and relative paths are refused.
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

> [!WARNING]
> **Traces Windows may keep.** Fortress cannot erase what Windows saved about your files before
> they were imported:
>
> - **Explorer thumbnails** of your photos and videos stay in the thumbnail cache. Run Disk
>   Cleanup, tick **Thumbnails**, and clean.
> - **Windows Search** may have indexed the names and text of the originals.
> - **Recent files and jump lists** (Explorer, Start, the apps you opened them with) keep their
>   names and paths. After an import, Fortress offers to remove the shortcuts in Windows Recent
>   (`%APPDATA%\Microsoft\Windows\Recent`) that point to the originals it erased; jump lists and
>   the thumbnail cache are not covered.
> - **Earlier copies of the originals** may survive in shadow copies (System Restore), File
>   History, OneDrive version history or another backup.
> - **Memory written to disk:** the page file, the hibernation file (`hiberfil.sys`) and crash
>   dumps can hold whatever Fortress had decrypted in memory.
>
> Turn on BitLocker for the **system drive** (C:) too, not only the drive that holds the vault:
> that is where Windows keeps all of the above. WebView2 crash reporting cannot be switched to
> local-only without unsafe code, so a WebView2 crash may still be reported to Microsoft as your
> Windows diagnostic data settings allow.

## Backup and moving to another PC

Everything Fortress needs is in the vault folder, `Fortress Vault` (in Documents unless you chose
another place). Your password and recovery key open it on any PC. Settings are not needed: the
theme, the other preferences and the vault location are only remembered on each PC.

- **Back Up Vault** (Settings, under Vault) copies the vault, still encrypted, into a folder you
  pick, such as an external drive. Fortress makes a `Fortress Vault` folder there. The next
  backups copy only what changed, and remove from the backup what you deleted for good, so the
  backup matches the vault. Every file in the backup is checked, and a damaged one is copied
  again. Old files are removed from the backup only after its new list of files is saved, so a
  backup that stops halfway still opens. Settings says when the last backup finished and where it
  went (kept in `config.json` per vault, in plain text); **Back Up Now** then backs up there again
  in one click, as long as that folder still holds this vault's backup. If you opened the backup as
  a vault and added files to it, backing up over it is refused, since that would erase them. Once a vault with files was
  never backed up, or not for 14 days, the sidebar offers a backup.
- **Repair from Backup** (Settings, under Vault) checks the vault, then replaces each damaged or
  missing file with the copy from a backup folder you pick. A file is replaced only once its copy
  is written and checked, and the backup is not changed. What the backup does not hold, or holds
  damaged too, is listed and left as it was. A backup made before a re-key cannot be used.
- **Restore or move:** copy the `Fortress Vault` folder to the new place while Fortress is
  closed, or plug in the backup drive. Start Fortress, choose **Open Existing Vault…** and pick
  that folder. Your password and recovery key work as before.
- **Check Vault** (Settings, under Vault) reads and decrypts every file and lists any that is
  damaged or missing, or holds the content of another file. It changes nothing. Files imported by
  an older Fortress have no content hash, so for them the last case cannot be seen.
- **The vault is on a drive that is not plugged in:** Fortress says where it looked. Plug the drive
  in and choose **Try Again**, or open the vault from its new place.
- **The Recovered folder:** if the vault's list of files was lost or is older than the files
  themselves (for example after copying back an old copy of the vault folder), Fortress does not
  throw away the files it finds without a place. It puts them in a folder named **Recovered**,
  with their original names. Move them where you want, or delete them. After updating from an older Fortress, a file deleted for good with the older version may come back there once if a piece of it was left behind; delete it again.

### Where do my originals go?

When you import, Fortress encrypts each file, checks the encrypted copy, then overwrites the
original with zeros and deletes it. The original does **not** go to the Recycle Bin. Export a file
to get an unencrypted copy back.

### Turning off the Explorer menu

Turn off **Show Add to Fortress in Explorer** in Settings, under Explorer. Fortress then removes the
two registry keys it made for your Windows account:

- `HKEY_CURRENT_USER\Software\Classes\*\shell\AddToFortress`
- `HKEY_CURRENT_USER\Software\Classes\Directory\shell\AddToFortress`

Do it before you delete `fortress.exe`: otherwise the menu entry stays and does nothing, until you
delete those keys by hand. If you only move `fortress.exe`, start it once from its new place and the
entry follows.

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
npm run check          # Prettier, tsc --strict, ESLint (typed, strict), Vitest
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace  # unit tests, plus HTTP tests against the real server
```

## Release

Set the same `version` in `Cargo.toml` and `package.json`, commit, then push a tag with that version:

```sh
git tag v0.1.0
git push origin v0.1.0
```

The release workflow runs every check, builds the executable and leaves a draft release on GitHub.
Read it through, then publish it there.

The `sign` job writes `fortress.manifest.json` (product, version, size, SHA-256 of `fortress.exe`)
and signs it with Ed25519 into `fortress.manifest.sig`. It runs in the `release-signing`
environment, which waits for the maintainer’s approval and alone holds the `UPDATE_SIGNING_KEY`
secret (the PEM private key). The app trusts two public keys (`SIGNING_KEYS` in `src/update.rs`):
that one, and a backup key kept offline, which can sign a release that replaces a leaked key. A fork
that publishes its own releases puts its own public keys there, or its builds refuse its updates.

## Icons

`assets/logo.svg` is the source of the logo. After changing it, run
`python scripts/make_icons.py` to render `assets/fortress.ico` (embedded in the executable by
`build.rs`) and `assets/icon-256.png` (window icon). The script uses headless Edge as renderer.
