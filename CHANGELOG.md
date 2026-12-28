# Changelog

What changed in each version of Fortress, newest first. Versions are `Major.Minor.Build`.
Fortress shows the section of a new version in its What’s New tab before you install it.

## [1.5.0] - 2026-12-28

Fortress is now on Android too, and your phone and PCs keep the same vault up to date by themselves.

### Added

- An Android app, `fortress.apk`, for 64-bit phones with Android 11 or later.
- An interface made for a phone: tabs at the bottom, tap to open, hold to select, swipe and pinch in the
  viewer, menus that rise from the bottom.
- The phone joins the vault of your PC under **Devices**, then syncs by itself while the vault is unlocked
  on both, also behind another app.

### Changed

- Fortress says “device” where it said “PC”, as a phone can now hold the vault.

## [1.4.0] - 2026-12-28

You now manage the PCs of your vault from any of them.

**Update every PC that shares the vault.** A PC with an older version ignores a removal made on another PC
than the one that created the vault, and goes on syncing with the removed PC.

### Added

- Any PC of the vault can remove another, but for the one that created the vault. Only that one adds PCs.
- **Rename…** next to a PC changes its name on every PC of the vault.
- A PC that was never added, but wrote to the vault folder, can be removed too.

### Changed

- Removed PCs are in a list of their own, folded away.
- Before you remove a PC, Fortress says that its changes that have not arrived yet are lost.

## [1.3.0] - 2026-12-28

You now see how far a sync is, and about how long it still takes, wherever you are in Fortress.

### Added

- While files go between your PCs, the sidebar and the menu of Settings show a progress bar, how much
  is done, and about how long the rest takes. Shared folders count too.
- The PC that sends the files shows it as well, once both PCs have this version.

## [1.2.0] - 2026-12-26

Fortress now keeps your passwords too, adding a PC no longer needs a long code, and the window can
look the way you like.

**Update every PC that shares the vault.** Passwords, stars and tags are kept as hidden files that
only this version knows: on a PC with an older one they show as files with a code for a name.
Deleting them there deletes your passwords.

### Added

- **Passwords:** keep your logins in the vault, with a generator, one-time codes, earlier passwords
  and a list of the weak and reused ones. Import them from Chrome, Edge, Firefox, Bitwarden, 1Password,
  KeePassXC and others. A copied password stays out of the Windows clipboard history and is cleared
  after 30 seconds.
- **Shared folders:** keep a folder in sync with other people, who never see the rest of your vault. Each can
  view, edit or own it. Invite someone from **People**, then type the 6 digits they read to you.
  Removing someone gives the folder a new key. **Activity** tells who did what. Both PCs must be unlocked at the same time to sync.
- **Copy to…** copies items between your vault and shared folders.
- **Replace with New Version…** puts a file in the place of an earlier one, which goes to the Trash.
- **Stars, tags and folder colors,** each star and tag with its page in the sidebar.
- **Better search:** `type:photos`, `is:starred`, `tag:taxes`, `before:2026`, `after:2025-06`, an exact
  `"phrase"` or `-word`. The usual ones are buttons under the search field.
- **More previews:** Word, Excel, PowerPoint and OpenDocument files, e-mails, CSV tables and the list
  of files in a ZIP.
- **22 themes,** nine of them for seasons and holidays, and **Your Look:** the accent color, shapes, icons,
  folders, typeface, spacing and animated background are yours to mix.
- **Add a PC in a few clicks:** on the new PC, pick your other PC in the list, then type the 6
  digits it shows on the first one. An invitation to copy remains for PCs on different networks.
- **Devices** has its own button at the bottom left, next to Settings.
- **Update Now**, in the sidebar, shows how far the update is and how long it still takes. **Restart
  Now** then opens the new version.
- Imports, exports, backups and other long jobs tell about how much time is left.
- An older vault can be upgraded for several PCs right from Devices.

### Changed

- The setup screen asks one question: create a vault, use one from another PC, or open one here.
- **Share as Package** is now **Send a Copy**; the files it makes are the same.
- Settings has a single menu, lighter rows and clearer switches, and the relay moved under Advanced.
- The window lost its inner frame and black title bar, and every theme its blur and colored glows.
- Auto-lock waits while you add a PC, for ten minutes at most. Win+L and sleep still lock at once.
- The sidebar says how many files are still to arrive from your other PCs.
- PCs find each other in the list only when both have this version; a copied invitation works with 1.1 too.

### Fixed

- A vault whose empty thumbnails folder was lost, by a ZIP or a cloud copy say, can be re-keyed again.

### Security

- The number is now typed instead of compared, so it cannot be confirmed without a look at the other
  PC. Three wrong tries end the attempt.
- The new PC asks you to confirm before it writes the vault it received.
- A full security review of the app was made for this version, and what it found is fixed:
  - Libraries are loaded from Windows only, so a fake one left beside the program is never run.
  - A file you imported can no longer pass for the vault's settings or list of files when someone who can
    write in the vault folder copies it there. A vault opened on a PC for the first time starts from
    the default protection settings.
  - Changes of your PCs that go missing from the vault folder, or a damaged log, are told at unlock.
  - A PC that stalls, sends too much or sends a log that does not check out no longer holds the others
    back, and its removal always reaches your other PCs.
  - A PC on the network can no longer show digits as its name to be taken for the code.
  - An original that has another name on the drive is reported after an import, as its content stays
    readable there.
- While you add a PC, its name and a one-time code are visible on the local network. See SECURITY.md.

## [1.1.0] - 2026-12-24

Your PCs can now share a vault: add one with a code, and changes made on either reach the other.

### Added

- **Sync between your PCs:** files and changes go encrypted from one PC to the other while the vault
  is unlocked on both. There is no account, and no server keeps your files. An interrupted sync goes
  on from where it stopped.
- **Add Device:** Settings › Devices gives a code for the new PC, valid 10 minutes. Both PCs then
  show a number, and nothing is sent before you confirm that it is the same. The password is typed
  on the new PC.
- **Devices:** see your PCs by name and when each last synced, and remove one. Only the PC that upgraded,
  created or last re-keyed the vault can add or remove others.
- **Relay:** PCs find each other through a relay, which also carries the encrypted data when they
  cannot connect directly. You can [run your own](https://github.com/Neotoxic-off/Fortress/blob/master/docs/RELAY.md).
- **Upgrade Vault:** new vaults can be shared from the start. An older one is converted only when you
  ask, in Settings › Vault, and Fortress offers a backup first.
- **Use Another Vault…**, on the lock screen, joins, opens or creates another vault and leaves the
  current one where it is.

### Changed

- Fortress 1.0 and older cannot open a new or upgraded vault: update Fortress on every PC that
  opens it.
- Re-key Vault cuts the other PCs off from a shared vault: add them again afterwards.

### Security

- Every change is signed by the PC that made it, and a PC accepts changes and files only from the
  PCs the vault approved.
- Fortress warns you if the list of approved PCs is older than what this PC last saw, which could
  hide a removal.
- A relay sees the IP addresses of your PCs, when they are on and how much they exchange, never what
  the vault holds. See SECURITY.md.

## [1.0.0] - 2026-12-23

Fortress now guards an unlocked vault against someone at your PC, checks every file it hands back,
and runs bulk work several times faster. Your vault stays readable by 0.2.x.

### Added

- **Confirm it is you:** exporting, downloading, sharing, emptying the Trash, copying text from the
  viewer and weakening a protection setting ask for Windows Hello or your password. After that,
  nothing is asked again for 60 seconds.
- **Lock with Windows:** the vault locks on Win+L, a user switch, sign-out and sleep. Auto-lock now
  counts input anywhere in Windows, not only in the Fortress window.
- **Older copies:** Fortress warns you if the vault's index, settings or header is older than what
  this PC last saw (a copy put back, a restored backup) and asks before opening it.
- **Swapped files:** a file whose stored content does not match it is refused when you view,
  export or share it, and thumbnails are tied to their file.
- **Mark of the Web:** a file downloaded from the Internet keeps that mark through Fortress, so
  Windows still warns before you open an exported program or document.
- **Disguised names:** characters that can reverse or hide part of a name are shown as their code,
  and are replaced in exported names.
- A new title bar, a quieter unlock screen, the citadel logo, and a [website](https://neotoxic-off.github.io/Fortress/).
- The recovery key can be printed on a sheet of its own; the password hint says its strength.
- The first import explains once that the originals are erased, including items sent from Explorer.
- The unlock button shows that the password is being checked.

### Changed

- **Protection settings live in the vault:** capture protection, auto-lock and update checks are
  encrypted with the vault, so editing files cannot weaken them. After this update they start at
  the strict defaults (capture hidden, 5 minute auto-lock, update checks on): set them again once.
- New passwords that are easy to guess are refused, and new vaults use 256 MiB for password
  hashing.
- Import, export, backup, check, repair, emptying the Trash and Re-key Vault run several files at
  once: three to six times faster on many small files.
- The command palette opens with Ctrl+Space. Settings is a full page.

### Security

- Other programs can no longer read Fortress's memory, crash dumps of it are not written, and the
  vault key stays out of the page file. The device key is sealed for your Windows account.
- A library planted beside fortress.exe is never loaded, and Fortress refuses to start with
  WebView2 settings injected through the environment.
- A vault folder holding links cannot make Fortress delete files elsewhere; a crafted index with
  looping folders or a huge vault.json can no longer hang Fortress.
- See SECURITY.md for what is protected and the known limits.

## [0.2.1] - 2026-12-23

Security fixes from a full audit. Nothing changes in your vault.

### Fixed

- **Backups:** a link planted in a backup folder (on a shared drive, say) could make Fortress
  overwrite one of your files. Links are now only removed, never written through.
- **Import:** an original is deleted only while its name still holds the file that was checked and
  wiped, so another program cannot swap in a file that was never imported.
- **Import:** a compressed or sparse original cannot be overwritten in place; Fortress now says it
  was deleted but not wiped. Originals in OneDrive are covered by the OneDrive notice.
- **Thumbnails:** an image with huge dimensions is refused before it is decoded, and at most two
  are made at once, so a hostile image cannot exhaust memory.
- **Export:** more Windows device names (COM0, LPT0, COM¹…) get a safe name, and a damaged WebP is
  exported unchanged instead of being called cleaned.
- **Unlock:** a tampered `vault.json` can no longer ask for very costly password hashing.

### Changed

- **Add to Fortress** flashes the taskbar instead of bringing an open window to the front, which
  may show an unlocked vault.
- Locking forgets the folders you picked; pick them again after unlocking.
- The log no longer names the export folder.

### Under the hood

- The release executable is built apart from the checks, and dependencies are scanned for
  advisories and licenses on every push.
- Groundwork for format 2: log frames and the translation of index changes into log entries.

## [0.2.0] - 2026-12-23

### Added

- **Updates from inside the app.** At each start Fortress checks whether a newer version is out
  (Settings, Updates turns this off; Check Now checks at once). What’s New shows its notes, and
  Install Update downloads it. Fortress installs only a file whose signed manifest names that
  version, its size and its fingerprint.

### Changed

- A vault upgraded by a newer Fortress now says so and asks you to update, instead of showing
  “Something went wrong”. The vault is left untouched.

### Under the hood

- Groundwork for syncing one vault between your devices: an encrypted, signed change log and the
  rules that merge it. Nothing uses it yet; your vault is unchanged.
- The checks run on every push, not only on releases.

## [0.1.5] - 2026-12-22

### Fixed

- An import or export left running by a window that stopped responding is now stopped.
- WebView2 crash dumps, which can hold decrypted content, are erased at each lock too.

## [0.1.4] - 2026-12-22

### Fixed

- Auto-lock now ends a running import or export instead of waiting for it.

## [0.1.3] - 2026-12-22

### Added

- GitHub signs a statement that its release workflow built each `fortress.exe`; check it with
  `gh attestation verify fortress.exe -R Neotoxic-off/Fortress`.

### Fixed

- File names no longer reach the log file.
- An import that crashes is ended cleanly, and nothing is saved while Show Only These is open.
- Smoother grid: unchanged thumbnails are kept, and closing panels animate.

## [0.1.2] - 2026-12-22

### Fixed

- Large folders scroll smoothly.
- A share package with an impossible date is refused, and a job that crashes is ended.

## [0.1.1] - 2026-12-21

### Fixed

- Tests run on machines whose temporary folder has two spellings.

## [0.1.0] - 2026-12-21

First release.

- An encrypted vault behind one master password, with a recovery key.
- Import moves files in: each is encrypted, checked, then its original is wiped.
- Previews of photos, videos, audio, PDF, text and Markdown, and a Photos timeline.
- Export, with location and camera details removed from photos; Share as Package.
- Trash, Back Up Vault, Check Vault, Repair from Backup and Re-key Vault.
- Auto-lock, hidden from screen capture, Show Only These, Ctrl+K command palette.
- Add to Fortress in the Explorer menu (off by default).
