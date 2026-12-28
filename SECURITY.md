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
- **Someone at your PC while Fortress is unlocked, who tries to take files out.** Exporting,
  downloading or saving an unencrypted copy, sealing a share package, copying text from the
  viewer, deleting for good and any setting that weakens protection (a longer auto-lock, screen
  capture allowed, update checks off) first ask you to confirm it is you, with Windows Hello when
  it is set up or with your password. Fortress asks Windows Hello itself; the page cannot answer
  for it. A confirmation holds for one minute and ends when the vault locks. By default the
  window is hidden from screenshots, recordings and screen sharing.
- **Someone who sits down after you leave.** Fortress locks when you lock Windows (Win+L), switch
  user or log off, and before the PC goes to sleep or hibernates. It also locks after a few minutes
  without input in any program (5 by default), not only in its own window. Ctrl+L locks at once.
- **Someone who edits Fortress's settings while it is closed.** The protection settings (screen
  capture, auto-lock, update checks) are kept encrypted inside the vault, not in `config.json`.
  Editing or deleting files can at most bring back the defaults, which protect.
- **Someone who puts back an older copy of the vault folder.** Copying earlier files over the
  vault could undo a deletion, a new password or a stronger setting. The list of files, the
  protection settings and the header each count their writes, under the vault key, and this PC
  records the counts it last saw, outside the vault folder and sealed for your Windows account. At
  unlock, a file older than that record, or changes from your PCs that it had and that are missing, makes Fortress say so before it opens anything. You can
  open it anyway, as after putting back a backup; Fortress then writes those files again, so a
  copy taken earlier still counts as older afterwards. The changes of your PCs are the exception: once
  you opened a vault without some of them, Fortress does not warn about that copy again. On another PC, or after the record was
  deleted, there is nothing to compare with: the first unlock there only starts a record.
- **Someone who has you import a file, then copies it over one of Fortress's own.** The list of files,
  the protection settings and the list of exports to clean carry a proof only Fortress can make, so
  another file of the vault put in their place is refused.
- **Other programs reading Fortress's memory.** Fortress denies other programs running as you
  the right to read its memory or take a dump of it, keeps Windows Error Reporting from collecting
  crash dumps of it, and keeps the unlocked vault key out of the page file. The device key of a
  format 2 vault is sealed with DPAPI for your Windows account.
- **A fake library beside the program.** Windows takes every library `fortress.exe` needs, and
  those they need in turn, from System32 only, so a DLL that a download left in the folder Fortress
  runs from, such as Downloads, is never loaded.
- **A PC of yours that turns hostile or breaks.** What it sends is checked before it is kept, has a
  size limit and a time limit, and a log that does not check out stops neither the vault nor the
  changes of your other PCs.
- **A stranger who tries to join or read a synced vault.** A PC gets a vault only while you add one,
  for ten minutes at most, and only once you typed on the PC that has the vault the 6 digits the new
  one shows. Another PC shows other digits, and three wrong tries end it. Neither the password nor
  the vault key is ever sent, and the keys of a shared folder go only to the people you let into it. The new PC writes nothing before you confirm that the vault is yours. The name of a PC on the network is cut to letters and digits, and hidden
  when it could pass for the code. Only the PCs you added are answered, each proved by its own key, and
  everything that arrives is checked before the vault takes it. A vault with no other PC never
  goes on the network to sync, and locking stops the sync.
- **The people of a shared folder, toward the rest of your vault.** A shared folder is a vault of its
  own, with its own keys: those you invite get what is in it and hold no key to anything else. They come
  in only once you typed the 6 digits they read to you. What a person may do is checked on
  every PC of the folder against signed changes, so a person who can only view cannot change
  anything, and one who can edit cannot delete for good, even with a modified Fortress.
- **Accidental loss while importing.** An original is erased only after its encrypted copy has
  been checked and saved in the vault.

## What Fortress does not protect against

- **Malware or a keylogger running as you, or as an administrator.** A program that runs with
  your rights can read your screen and your keystrokes, including your password, and can read
  files while the vault is unlocked. Keep Windows updated and do not run programs you do not trust.
  Denying memory reads to other programs raises the bar but does not change this: a program
  running as you can still capture the screen and the keyboard, and an administrator can read any
  process.
- **A copied password.** Fortress asks Windows to keep it out of the clipboard history and the cloud
  clipboard, and clears it after 30 seconds or at lock. Until then every program running as you can
  read it, and a program that ignores those requests can keep it.
- **The page's own memory.** What you view is drawn by WebView2, whose processes do not have the
  protection above: a program running as you can read there the file on screen, though never the
  vault key.
- **What the vault folder shows without the password.** Someone who sees the folder learns how many
  files it holds, their sizes and when each was added, but no name and no content.
- **A PC you added, once someone knows its password.** Every PC of the vault can read, change and
  delete everything in it for good, on all your PCs. Keep a backup.
- **Text copied from a PDF.** The PDF viewer built into WebView2 copies selected text by itself,
  so that copy does not ask you to confirm it is you. Copying from other previews does.
- **Someone watching you type** your password or reading your recovery key.
- **A weak password.** Fortress asks for at least 15 characters and refuses obvious patterns, but
  a password used elsewhere, or one that is easy to guess about you, can still be found. Use a
  long passphrase you use nowhere else.
- **Someone at your PC while it is unlocked and you are away**, before the auto-lock delay has
  passed. They can look at what is on the screen. While you add a PC, auto-lock waits for up to ten
  minutes. Lock Windows (Win+L) when you step away.
- **Traces Windows kept before the import**, such as thumbnails, recent-file lists, search indexes
  and older copies in backups. On SSDs and flash drives, erased originals may also survive in
  blocks Windows cannot reach. Turn on BitLocker for every drive. Details:
  [traces Windows may keep](docs/GUIDE.md#how-it-works).
- **Losing both your password and your recovery key.** There is no back door: nobody can open the
  vault then, including the authors of Fortress.
- **A removed device keeps what it has.** Removing a PC from a synced vault stops it from receiving anything new once your other PCs learned of it, at their
  next sync, and it cannot join again without a new code that you confirm. It still opens the copy it already holds with the password. If it was stolen,
  run Re-key Vault **and** change the password: one without the other is not enough. Then add your
  other PCs again.
- **What someone in a shared folder does with what they received.** They can copy it, export it or pass it
  on, whatever their role. Removing someone gives the folder a new key, so they cannot read what is added
  afterwards; they keep what they had. Until the other people's PCs learned of the removal, at
  their next sync, those can still send that person new files. Someone who can edit can also move
  everything to the Trash, from where it can be put back. One person can also keep file transfers of
  the folder waiting for up to half an hour at a time, by sending slowly.
- **A stolen PC that takes part in a shared folder.** Re-key Vault does not change the keys of shared folders.
  Ask an owner to remove that PC from each of them.
- **A mistake in the design of shared folders or sync.** They are new and have not been reviewed by
  outside experts. For what must never leak, use a vault on a single PC.
- **Who sees that your PCs sync.** What syncs is encrypted between your PCs, and a relay only
  carries encrypted data. A relay, yours or the public ones of n0, does see the IP addresses of
  your PCs, when they are on and how much they exchange. So does your network. Someone who knows
  the id of one of your devices and how to reach it can also learn its other network addresses,
  though nothing of the vault: a device id appears only in the vault folder, in a pairing code and
  to the relay.
- **Who sees that you are adding a PC.** Until the new PC is picked, for ten minutes at most, Fortress
  announces this PC on the local network: its name, its device id, its addresses, its relay and the
  one-time code. Someone on that network can use the code first, which only makes you start again: they
  do not have the digits you type. On a network you do not trust, add the PC later.
- **A phone is not a PC.** On Android, the deleted originals are not overwritten, and the photo app or a cloud
  copy may keep them. The vault is in the private folder of the app, so uninstalling deletes it. The
  Android app was built and tested on a computer only: locking when the screen turns off, the fingerprint
  prompt and the hidden screen have not been checked on a real phone yet.
- **What could not be tested without real hardware.** The automated tests check the server side
  of each protection with simulated events. Locking on Win+L, on sleep (including Modern Standby),
  the Windows Hello prompt and the refusal of a real memory dumper have not been checked on real
  hardware yet.

## Reporting a vulnerability

Please report security problems privately, not in a public issue: on GitHub, open the
repository's **Security** tab and choose **Report a vulnerability**
([private advisory](https://github.com/Neotoxic-off/Fortress/security/advisories/new)). Say what
you found, how to reproduce it, and which version you used.

Fortress is open source and keeps no secret in its code: its security rests on the published
design and on your password, not on hiding how it works.
