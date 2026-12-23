# Security

What Fortress protects you from, what it does not, and how to report a security problem. How the
encryption works is in the [user guide](docs/GUIDE.md#how-it-works) and, byte by byte, in
[docs/FORMAT.md](docs/FORMAT.md).

## What Fortress protects against

- **Someone who copies your vault.** A stolen laptop, a lost backup drive, a cloud copy, a copy
  made while you were away: the vault folder holds only encrypted data. File contents, file names
  and the folder tree cannot be read without your password or your recovery key. Guessing the
  password is made slow on purpose (Argon2id), so a long password holds.
- **Someone at your PC while Fortress is locked.** The lock screen asks for the password. Nothing
  from the vault is shown or kept in readable form while it is locked.
- **Someone at your PC while Fortress is unlocked, who tries to take files out.** Fortress locks
  after a few minutes without activity (5 by default). From version 1.0, which is in development,
  exporting, sharing, deleting for good and changing security settings also ask for your password
  (or Windows Hello) again, and Fortress locks when you lock Windows (Win+L) and when the PC goes to
  sleep or hibernates. Until then, lock Fortress (Ctrl+L) before you step away. By default the
  window is hidden from screenshots,
  recordings and screen sharing.
- **Accidental loss while importing.** An original is erased only after its encrypted copy has
  been checked and saved in the vault.

## What Fortress does not protect against

- **Malware or a keylogger running as you, or as an administrator.** A program that runs with
  your rights can read your screen and your keystrokes, including your password, and can read
  files while the vault is unlocked. Keep Windows updated and do not run programs you do not trust.
- **Someone watching you type** your password or reading your recovery key.
- **A weak password.** Fortress asks for at least 15 characters and refuses obvious patterns, but
  a password used elsewhere, or one that is easy to guess about you, can still be found. Use a
  long passphrase you use nowhere else.
- **Someone at your PC while it is unlocked and you are away**, before the auto-lock delay has
  passed. They can look at what is on the screen. Lock Windows (Win+L) when you step away.
- **Traces Windows kept before the import**, such as thumbnails, recent-file lists, search indexes
  and older copies in backups. On SSDs and flash drives, erased originals may also survive in
  blocks Windows cannot reach. Turn on BitLocker for every drive. Details:
  [traces Windows may keep](docs/GUIDE.md#how-it-works).
- **Losing both your password and your recovery key.** There is no back door: nobody can open the
  vault then, including the authors of Fortress.

## Reporting a vulnerability

Please report security problems privately, not in a public issue: on GitHub, open the
repository's **Security** tab and choose **Report a vulnerability**
([private advisory](https://github.com/Neotoxic-off/Fortress/security/advisories/new)). Say what
you found, how to reproduce it, and which version you used.

Fortress is open source and keeps no secret in its code: its security rests on the published
design and on your password, not on hiding how it works.
