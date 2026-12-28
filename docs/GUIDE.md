# Fortress user guide

Everything Fortress does, in detail. The short version is in the [README](../README.md).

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
  Fortress reminds you to back up again. A new password or recovery key does not change the
  vault key: if you think someone got the vault key itself, or a copy of `vault.json` with a
  password they knew, only **Re-key Vault** locks them out.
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
  Privacy & Lock. Playing media, a slideshow, and a running check, repair, re-key or share package
  count as activity. While you add a PC, auto-lock waits, for ten minutes at most; locking Windows,
  sleep and a window that stopped responding still lock. A running import or export is cancelled first: what it already did stays.
  Waking the computer from sleep
  or hibernation locks at once. **Ctrl+L** locks at any time. If the window stops responding,
  the server locks the vault on its own a minute after the delay. It cancels a running import or
  export first; a check, repair, re-key or share package keeps the vault open until it ends.
  The server also locks on its own when Windows has seen no keyboard, mouse or touch input for
  the delay, in any program (media playing in Fortress counts as input), and at once when you
  lock Windows (Win+L), switch user, log off or the PC goes to sleep or hibernates. A job that
  keeps the vault open then delays that lock until it ends.
- **Confirm it's you** before Fortress lets files out or weakens its protection: export, download
  or save an unencrypted copy, copy text from the viewer (Ctrl+C; dragging it out and the context
  menu do nothing there), seal a share package, delete for good or empty the Trash, and in
  Settings a longer auto-lock, screen capture allowed or update checks off. Fortress asks for
  Windows Hello (face, fingerprint or PIN) when it is set up, or for the password. A confirmation
  holds for one minute and ends when the vault locks. Windows Hello is asked by Fortress itself,
  never by the page. Unlocking the vault always takes the password. Text selected in a PDF is the
  exception: the PDF viewer built into WebView2 copies it itself, out of the page's reach.
- **Password rules:** at least 15 characters, at least 6 different ones, not one chunk repeated
  (`horse!horse!`), and at least 10 characters left once runs of 4 or more (`abcd`, `4321`,
  `aaaa`, keyboard rows like `qwer` or `azer`), years from 1900 to 2099 and common words like
  `password` (also as `p@ssw0rd`) are set aside. So `Password1234567` is refused and a few
  unrelated words pass. They apply to a new password (setup, change, reset with the recovery key); a vault keeps opening with the password
  it has.
- **Import files and folders at once**, by drag and drop or the import button. The folder
  structure is kept.
- **Add to Fortress in Explorer** (off by default): turn on **Show Add to Fortress in Explorer** in
  Settings, under Explorer, then right-click files or folders and choose **Add to Fortress**. On
  Windows 11 the entry is under **Show more options** (or Shift+right-click). Fortress opens, or flashes
  in the taskbar when already open, and asks once for the whole selection, after unlock if the vault is locked, and
  imports it into a top folder named **Unsorted**. Nothing is imported before you click **Add**;
  Cancel leaves the files as they are. A folder is added with everything inside. Windows sends at
  most 100 items at a time; for more, add the folder that holds them. See [Turning off the Explorer
  menu](#turning-off-the-explorer-menu) before you remove Fortress.
- **Moved in, not copied:** each file is encrypted, read back and checked, then its original is
  overwritten with zeros and deleted. A file that fails, or changes during the import, keeps its
  original. A compressed or sparse original cannot be overwritten in place: it is deleted without
  that, and listed as not wiped. So is one that has another name on the drive (a hard link), as its
  content stays readable there. Extra NTFS streams that some programs attach to a file are not imported,
  except the mark of a downloaded file. A cloud original, from OneDrive say, is deleted without being
  overwritten too, since its provider keeps its own copies; the OneDrive notice says so.
- **No duplicates by accident:** when an import holds files whose content is already in the
  vault, Fortress asks once whether to skip them. Skipped files keep their originals.
- **Previews** for photos, videos, audio, PDF, plain text, Markdown, CSV, Word, Excel, PowerPoint,
  OpenDocument, e-mails (`.eml`) and the list of files in a ZIP. Documents show their text and tables,
  not their exact layout, and never run macros or load anything from the Internet. Thumbnails are generated
  and stored encrypted. Other files can be downloaded on demand.
- **Downloads ask first:** a download is an unencrypted copy, so Fortress asks where to save
  each one ("Save an unencrypted copy", Downloads folder by default). Cancel and nothing is
  written.
- **Export** files and folders, one or many, from the context menu or the selection bar. Fortress
  warns first that the copies are unencrypted, then writes them to a folder you pick in a native
  dialog, never inside the vault. Folders keep their whole tree and files their modified date.
  Nothing is overwritten: a taken name becomes `name (2).ext`. The vault keeps the items.
  A file downloaded from the web keeps the mark Windows gave it (`Zone.Identifier`), so Windows
  still warns before opening its exported copy; so does a file from a share package that was
  downloaded, marked as from the Internet.
  **Remove location and camera details from photos** is on by default in the export warning:
  JPEG, PNG and WebP photos lose their Exif (GPS, camera, dates), XMP, IPTC, comments and text
  blocks without being re-encoded; a JPEG keeps only its orientation. A photo Fortress cannot
  read to its end, one over 256 MB, and every other image or video (HEIC, TIFF, MP4…) are
  exported unchanged and listed as not cleaned. Other files are untouched.
- **Send a Copy…** seals the selection into one encrypted `<name>.fortress-share` file in a
  folder you pick, protected by a passphrase Fortress makes and shows once, to write down or
  read out (it cannot be copied). **Open Share Package…**, in the Import menu, asks for that
  passphrase, checks the whole package, then adds its content to a new `Shared – <date>` folder;
  the package file is left as it is. The format is in [docs/FORMAT.md](FORMAT.md).
- **Cancel** in the progress panel stops a running import or export within a moment, even in
  the middle of a large file. Files already saved in the vault stay there; the file in hand and
  the rest keep their originals. An export keeps what it finished and removes its partial copy.
- **Trash:** deleting moves items to the Trash in the sidebar, at once and without a question.
  From there, Put Back returns them to their folder (or to the top of the vault when that folder
  is gone), and Delete Permanently or Empty Trash, after a confirmation, overwrites their
  encrypted data with zeros and removes it. That is the only way to destroy an item.
- **Grid and list views**, multi-select, context menu, rename, move, move to Trash, new folders,
  search. Drag items onto a folder, in the grid or the sidebar, to move them there, or
  onto the Trash. After Move to Trash or a move, the toast offers **Undo** (or Ctrl+Z while it
  shows).
- **Replace with New Version…**, in the menu of a file, puts a file you pick in its place, with the same name, star
  and tags. The earlier one goes to the Trash, from where you can put it back. As with every import, the file you picked is
  then erased, except in a shared folder.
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
- **Command palette:** Ctrl+Space opens a search over every folder and file (fuzzy, accents and case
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
- **Search** finds names that hold every word. `"two words"` wants them together and `-word` leaves
  names out. `type:photos`, `is:starred`, `tag:taxes`, `before:2026` and `after:2025-06` narrow it down;
  the usual ones are buttons under the field.
- **Stars, tags and folder colors,** from the context menu (S stars the selection). Starred and each
  tag have a page under Library in the sidebar. They sync to your other PCs.
- **Passwords:** see [Passwords](#passwords).
- **Themes:** Graphite (default) and 21 others, nine of them for seasons and holidays, picked in
  Settings. **Your Look**, below them, sets the accent color, shapes, icons, folders, typeface, spacing
  and animated background over any theme. The theme, the
  grid or list view, the sort order and the lock screen light are saved in
  `%APPDATA%\Fortress\config.json`, next to the vault location, so they hold across launches
  and show on the lock screen too.
- **Protection settings in the vault:** screen capture, the auto-lock delay and update checks
  are kept encrypted in the vault (`settings.bin`), so editing `config.json` while Fortress is
  closed does not relax them. They change only while the vault is unlocked. Until it unlocks,
  Fortress runs with the strictest values: capture hidden, auto-lock after 1 minute, update
  checks on (so the check at start always runs). A vault without its settings (after the upgrade
  to this version, or if `settings.bin` was deleted) gets the defaults: capture hidden, auto-lock
  after 5 minutes, update checks on. Set them again once in Settings. `config.json` is never
  read for them, so editing it cannot relax them. A new vault keeps what you chose during setup.
- **Lock screen light:** a light crosses the dots behind the lock screen; turn it off in Settings,
  under Appearance. Reduced motion in Windows stops it too.
- **Hidden from screen capture** by default: screenshots, recordings and screen sharing show the
  window blank, including your own screenshots of Fortress. Turn it off in Settings, under
  Privacy & Lock.
- **Setup wizard** to pick where the vault is saved, or open an existing one.
- **Check Vault**, **Back Up Vault** and **Repair from Backup** in Settings, under Vault: see
  [Backup and moving to another PC](#backup-and-moving-to-another-pc).

## Passwords

**Passwords**, at the bottom left, keeps logins: a name, user name, password, website, notes and the
secret of one-time codes. They are encrypted like your files, and sync, back up and re-key with
them.

- **Hidden until you ask.** Showing, copying or deleting a login asks for Windows Hello or your
  password, then holds for 60 seconds. What you show hides again after 30 seconds, or as soon as you
  use another window.
- **Copy** keeps the password out of the Windows clipboard history and off your other devices, and
  clears it after 30 seconds, when the vault locks or when Fortress closes. Until then, any program running as you can read
  it.
- **Generate** makes a random password of 8 to 64 characters.
- **One-time codes:** paste the secret a site shows next to its QR code. A password and its codes in
  the same vault are only as separate as that vault: keep the codes elsewhere for your most important accounts.
- **Weak** and **Reused** list the passwords to change. This is worked out on your PC; nothing is sent
  to check whether a password leaked.
- **Earlier Passwords** keeps the last ten of each login.
- **Import…** reads the CSV file your browser or password manager exports (Chrome, Edge, Firefox, Safari,
  1Password, KeePassXC, LastPass, Bitwarden) or the unencrypted JSON of Bitwarden. That file holds every
  password in plain text, so Fortress offers to erase it. Logins already there are not added twice.
  Cards, identities and entries without a name are not imported: Fortress says how many before you
  erase the file. Bitwarden's own fields and further addresses go to the notes of the login.

Fortress does not fill in forms in your browser, and does not keep passkeys. A deleted login is gone
for good, without going through the Trash. If another PC changed it before it learned of the
deletion, that change brings it back: delete it again. An encrypted copy of what the login was may
also stay in the vault for a day after a change, so a lost PC takes no password with it.

**Use this version on every PC of the vault.** An older one shows logins, stars and tags as files
with a code for a name, and deleting them there deletes them everywhere.

## How it works

The on-disk format is published in [docs/FORMAT.md](FORMAT.md), precise enough to write an
independent decryptor.

- **Key:** your password goes through Argon2id (256 MiB, 3 passes) and the result unwraps a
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
  PDF viewer's toolbar are turned off, and so are the developer tools in release builds. The
  window loads only pages of its own server and opens no other window. Fortress does not start
  while a `WEBVIEW2_*` environment variable is set (such as `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`
  or `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER`): WebView2 would let it load another browser build or
  add switches, and the message names the variable to remove. The same settings can come from
  the `Software\Policies\Microsoft\Edge\WebView2` registry policies; Fortress does not check
  those, since only an administrator can write them, and an administrator controls the PC anyway.
- **Process hardening:** at start, Fortress sets an access list on its own process so other
  programs running as you can only see it, wait for it and end it: they cannot read its memory,
  inject code or take a dump. An administrator with the debug privilege still can. It also asks
  Windows Error Reporting not to collect a crash dump of `fortress.exe` (a setting kept for your
  account in the registry), and keeps the unlocked vault key in RAM (`VirtualLock`), out of the
  page file. The device key of a format 2 vault, in `%LOCALAPPDATA%\Fortress\devices`, is sealed
  with DPAPI for your Windows account; a key written in plain hex by an earlier version is sealed
  the next time it is read. A key Windows cannot open any more is kept as `<vault id>.json.bad`
  and the log says why; the device then starts a new log under a new key. All the Windows calls
  that need `unsafe` code live in one small crate,
  `win/` (fortress-win), behind a safe API; every other crate forbids `unsafe`.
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
  closed, or plug in the backup drive. Start Fortress, choose **Open a Vault on This PC** and pick
  that folder. Your password and recovery key work as before.
  A backup of a vault shared by several PCs opens, but no longer syncs: the PC counts as a new one in
  it. To share it again, run **Re-key Vault** there, then add the other PCs.
- **Check Vault** (Settings, under Vault) reads and decrypts every file and lists any that is
  damaged or missing, or holds the content of another file. It changes nothing. Fortress also
  refuses to show, export or share a file that holds the content of another file. Files imported by
  an older Fortress have no content hash, so for them the last case cannot be seen.
- **The vault is on a drive that is not plugged in:** Fortress says where it looked. Plug the drive
  in and choose **Try Again**, or open the vault from its new place.
- **The Recovered folder:** if the vault's list of files was lost or is older than the files
  themselves (for example after copying back an old copy of the vault folder), Fortress does not
  throw away the files it finds without a place. It puts them in a folder named **Recovered**,
  with their original names. Move them where you want, or delete them. After updating from an older Fortress, a file deleted for good with the older version may come back there once if a piece of it was left behind; delete it again.

### Upgrading a vault made before 1.1

To share a vault between PCs, it needs the new vault format. New vaults have it. For a vault made
with Fortress 1.0 or older, open Settings, under Vault, and choose **Upgrade Vault…**. Nothing forces
you to: a vault you do not upgrade keeps working on one PC.

**Back up first**: the question offers it, then asks again. Fortress 1.0 and older cannot open an
upgraded vault, and an upgrade cannot be undone from the app. Files, folders and the Trash are kept,
and the password and recovery key stay the same.

The old list of files stays in the vault folder as `index.bin.v1` until you re-key the vault. To
return to the vault as it was when upgraded, close Fortress, rename `index.bin.v1` to `index.bin`,
and in `vault.json` set `"version": 1` and delete the `vaultId` and `genesisDevice` lines. Fortress then says that the vault is older than the
one it last opened: choose **Open It**. Files
imported after the upgrade stay in the folder and show up under **Recovered**; other changes made
since are lost.

### One vault on several devices

A vault can live on several devices, which sync with each other directly: there is no account
and no server holding your files.

Put both devices on the same network, then:

1. On the device that created the vault, or upgraded it, choose **Devices** at the bottom left, then
   **Add a Device**. It waits ten minutes, and auto-lock waits with it.
2. On the other device, start Fortress, choose **Use a Vault from Another Device** and pick the first device in the
   list. If that device already has a vault, lock it and choose **Use Another Vault…** first.
3. The new device shows 6 digits. Type them on the first device. If you did not start this, choose **Don’t
   Add**.
4. On the new device, choose **Use This Vault**, then type the vault's password. Its files start to arrive.

If the devices are not on the same network, or the list stays empty, as on some guest networks, choose
**Copy an invitation** on the first device, send it to the other one, and there choose **Use an invitation**. The 6 digits
are asked for all the same.

- **Several vaults on one device:** Fortress opens one at a time, and only that one syncs. To change,
  lock it, choose **Use Another Vault…**, then **Open a Vault on This Device**. The other stays where it is.
- **When it syncs:** by itself, with all your devices, while the vault is unlocked on both ends. Fortress
  looks for changes every 30 seconds, at unlock, and when you come back to the app on a phone.
  Locking stops it, and the next sync goes on from there. **Sync Now** does it at once.
- **How far it is:** the sidebar and the menu of Settings show what is still to arrive and to send,
  shared folders included, with a progress bar and about how long it takes.
- **A file that has not arrived yet** is listed, but does not open: Fortress says so. Check Vault
  and Back Up Vault name such files too, so back up a new device only once it is up to date.
- **Speed:** devices on the same network, or that find a direct way to each other, sync fast. When they
  cannot, the data goes through a relay, which is slow for large files; Settings says so. For a
  large vault, make the first sync with both devices on the same network.
- **Relay:** devices find each other through a relay, so sync needs the Internet even at home, except
  the first time. Fortress uses the public relays of n0, or your own (iroh-relay) once you enter its
  address in Settings, under Devices, **Advanced**, on every device. Each vault has its own choice, tied to its folder:
  enter it again if you move the vault. [How to run one](RELAY.md).
- **Windows may ask** whether Fortress may use the network the first time. Allowing it helps devices
  connect directly.
- **A device named “New device” that never syncs** did not get the vault, say because the first device was locked
  while it was being added. Remove it, then add it again.
- **Removing a device** is final and stops new changes from reaching it, once your other devices learned of
  it at their next sync. It keeps what it already has, but changes it made that had not reached the
  device you remove it from are lost. Any device of the vault can remove another, except the one that
  upgraded, created or last re-keyed the vault. devices with Fortress 1.3.0 or earlier ignore a removal
  made on another device than that one: update them all.
- **Adding a device** is only for the device that upgraded, created or last re-keyed the vault. If it is lost,
  run **Re-key Vault** on another one: it takes over, and the other devices must be added again.
- **If a device is stolen**, remove it at once: unlocked, it could remove your other devices. Then run
  **Re-key Vault** and change the password.
- **Renaming a device:** choose **Rename…** next to it, on any device of the vault. devices with Fortress 1.3.0 or
  earlier keep showing the earlier name, unless you rename the device on itself.

### On an Android phone

The Android app holds a whole vault, like a PC. To put the vault of your PC on the phone, follow
[One vault on several devices](#one-vault-on-several-devices): choose **Use a Vault from Another Device**
on the phone. Fortress for Android needs a 64-bit phone with Android 11 or later.

- **Getting around:** Files, Photos, Passwords and Browse are at the bottom. Browse holds the library, the
  folders, the shared folders, Devices, Settings and Lock.
- **Gestures:** tap to open, hold to select, then use the bar at the bottom. In the viewer, swipe for the
  next file and pinch to zoom.
- **Importing:** Android hands Fortress copies of the files you pick. Once they are encrypted and
  checked, Fortress asks once whether to delete the originals. They are deleted, not overwritten, and a
  photo app may keep them in its own trash.
- **Syncing:** the vault syncs by itself while it is unlocked, also behind another app: Android shows a
  notification meanwhile. **A locked vault cannot sync**, and turning the screen off locks it. The
  screen stays on during an import, an export or a transfer.
- **Locking:** when the screen turns off, when you swipe the app away, and after the auto-lock time.
- **Uninstalling the app deletes its vault.** Keep it on a second device: the app has no Back Up Vault.
- **Not on the phone:** importing whole folders, Back Up and Repair from Backup, PDF previews, printing
  the recovery key, choosing where the vault is, and opening several vaults.

### Sharing a folder with other people

A shared folder is one several people keep in their own vault. What one adds or changes
reaches the others. They see that folder only, never the rest of your vault. There is no account and
no server holding the files.

1. Choose **+** next to **Shared** in the sidebar, or **New Shared Folder…** in the Import menu. Give it a
   name, and the name the others will see for you.
2. In the folder, choose **People**, pick what the new person may do, then **Invite Someone…**. Copy the
   invitation and send it by mail or chat. Leave the window open.
3. The other person needs a vault in Fortress 1.2 or later. They choose **Import**, then **Join a Shared Folder…**, and paste
   the invitation. Their Fortress shows 6 digits.
4. They read them to you by voice or in person, and you type them. Never take the digits from a
   message: someone who can read the invitation could have sent them.

An invitation works once, for ten minutes. A new person also gets the files that were there before.

| Role         | See and export | Add, rename, move, trash | Delete for good, rename the folder, invite, remove |
| ------------ | -------------- | ------------------------ | -------------------------------------------------- |
| **Can view** | yes            |                          |                                                    |
| **Can edit** | yes            | yes                      |                                                    |
| **Owner**    | yes            | yes                      | yes                                                |

Only the person who made the folder can name other owners. Name a second one: if the first PC is
lost, no one else can.

- **Moving files in:** select them, then **Copy to…**, or import straight into the folder. A copy goes
  to the top of the folder, and the original stays where it is. An import into a shared folder does not
  erase your originals.
- **When it syncs:** while Fortress is unlocked on both PCs at the same time.
- **Your other PCs** are not in the folder. Invite each one, as you would a person.
- **Removing someone** stops new files from reaching them, and the folder gets a new key. They keep
  what they already received. To come back they need a new invitation.
- **Activity…**, under People, lists who added, renamed, moved or deleted what, and who let whom in.
- **Leaving** removes the folder from your vault; the others keep theirs. A copy in an earlier backup stays there.
- **Backups:** Back Up Vault copies your shared folders too. Restored on another PC, such a folder
  opens but can only be read, until you are invited again.
- **Limits:** 20 shared folders per vault. Stars, tags, folder colors, Send a Copy and Show Only These do
  not work inside one, and passwords cannot be shared. **Re-key Vault** leaves shared folders as they are.

### Where do my originals go?

When you import, Fortress encrypts each file, checks the encrypted copy, then overwrites the
original with zeros and deletes it. The original does **not** go to the Recycle Bin. Export a file
to get an unencrypted copy back. Before your first import, Fortress says this once and waits for
**Continue**; when an import ends, it says how many items are now in Fortress.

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

## If something goes wrong

- **I forgot my password.** On the lock screen, click **Forgot password?**, type your recovery key,
  then choose a new password. Your files stay as they are.
- **I lost my recovery key, but I know my password.** Unlock, then make a new key in Settings, under
  Security. The lost one stops working.
- **I forgot my password and lost my recovery key.** Your files are gone for good. Nobody can open
  the vault without one of them: not Fortress, not its authors, not a repair shop. There is no back
  door. This is why the recovery key matters: print it or write it down, and keep it away from the
  computer.
- **My PC died.** If you have a backup of the vault folder (from **Back Up Vault** or a copy of the
  `Fortress Vault` folder), get Fortress on the new PC, choose **Open a Vault on This PC** and pick
  that folder. Your password and recovery key open it as before. Without a copy of the vault
  folder, the files cannot be brought back: Fortress keeps nothing anywhere else.
- **Fortress says the vault is older than expected.** Some of its files are earlier copies than
  the ones this PC last opened. That is expected after you put back a backup, or after an older
  version of Fortress changed the vault: choose **Open It**. If you did neither, someone may
  have replaced files in the vault folder to undo your changes: choose **Cancel**, and look at who
  can write to that folder before you open it.
  If it says the list of files was damaged and its previous copy was used, nobody undid anything:
  open it, then check that your latest changes are there, and add back what is missing.
- **Fortress says it cannot find the vault.** It shows where it looked. If the vault is on a drive
  that is not plugged in, plug it in and choose **Try Again**. If you moved the folder, choose
  **Open Existing Vault…** and pick it in its new place. Choose **New Vault…** only to start an
  empty vault: it does not delete the old one.
- **An import was interrupted** (a crash, a power cut, or you cancelled it). Nothing is lost. A file
  is erased from where it was only after its encrypted copy is checked and saved in the vault, so
  every file is either in the vault or still in its original place. At the next unlock Fortress
  cleans up the half-written copy of the file it was on. Import the rest again; files the vault
  already holds are offered to be skipped.
- **The vault looks damaged** (a file does not open, or Fortress says the vault is damaged).
  1. Do not delete anything in the vault folder.
  2. Run **Check Vault** (Settings, under Vault). It lists the files that are damaged or missing,
     and changes nothing.
  3. If you have a backup, run **Repair from Backup** and pick the backup folder. Each damaged
     file is replaced with its checked copy from the backup.
  4. Files the backup does not hold can still be opened from an older backup: open it as a vault
     (**Open a Vault on This PC**), export the file, then import it into your vault.

  Fortress also repairs some damage by itself: it keeps the previous list of files
  (`index.bin.bak`) and a copy of the header (`vault.json.bak`), and puts encrypted files it finds
  without a place in a folder named **Recovered**.

## Updates

At each start Fortress asks GitHub whether a newer version is out (Settings, Updates
turns this off; Check Now asks at once). A newer version shows in the sidebar: **Update Now** downloads
it, with a bar and the time left, and **What’s New** shows its patch notes. Fortress installs it only if its signed manifest names
that version, its size and its SHA-256, so a file changed on the way, or an older release, is
refused. **Restart Now** opens the new version at once, locked; otherwise it opens at the next start. Your
vault and settings stay. To update by hand, lock the
vault, close Fortress and replace the file.

On Android, **Get It on GitHub** opens the page of the release: download `fortress.apk` there and open
it. Android installs it over the app only when it carries the same signature, and the vault stays.
