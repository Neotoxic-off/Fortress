# Changelog

What changed in each version of Fortress, newest first. Versions are `Major.Minor.Build`.
Fortress shows the section of a new version in its What’s New tab before you install it.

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
