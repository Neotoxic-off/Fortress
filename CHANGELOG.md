# Changelog

What changed in each version of Fortress, newest first. Versions are `Major.Minor.Build`.
Fortress shows the section of a new version in its What’s New tab before you install it.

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
