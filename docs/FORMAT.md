# Fortress on-disk format

This document describes the files Fortress keeps in a vault folder, byte by byte where it
matters. It is written so that someone could build an independent decryptor in another
language from it alone. Facts cite the code they come from as a file and the function, constant
or type in it, written `core/src/file.rs` (`name`), or `src/file.rs` for the desktop app. Where the
code does not settle a detail, this document says so.

Format versions described: **vault format 1** (`core/src/vault.rs`, `FORMAT_VERSION`), and
**vault format 2** (`LOG_FORMAT_VERSION`), whose index is kept in change logs, so that several
devices can share a vault. New vaults are of format 2; an older one stays of format 1 until the user
upgrades it. In `vault.json`, format 2 is written as `version` 3 (section 20, "Header").
Sections 1 to 19 describe format 1; what format 2 changes is in section 20.

## Contents

1. [Primitives](#1-primitives)
2. [Folder layout](#2-folder-layout)
3. [The header: `vault.json`](#3-the-header-vaultjson)
4. [Unwrapping the master key](#4-unwrapping-the-master-key)
5. [The encrypted container: FTB1](#5-the-encrypted-container-ftb1)
6. [The index: `index.bin`](#6-the-index-indexbin)
7. [File blobs: `blobs/<id>`](#7-file-blobs-blobsid)
8. [Sidecars: `blobs/<id>.meta`](#8-sidecars-blobsidmeta)
9. [Thumbnails: `thumbs/<id>`](#9-thumbnails-thumbsid)
10. [Exports in progress: `exports.bin`](#10-exports-in-progress-exportsbin)
11. [The writer lock: `vault.lock`](#11-the-writer-lock-vaultlock)
12. [Temporary and backup files](#12-temporary-and-backup-files)
13. [What unlock repairs](#13-what-unlock-repairs)
14. [Backup folders](#14-backup-folders)
15. [Versioning](#15-versioning)
16. [Decrypting a file, step by step](#16-decrypting-a-file-step-by-step)
17. [Pseudo-code decryptor](#17-pseudo-code-decryptor)
18. [Details the code does not settle](#18-details-the-code-does-not-settle)
19. [Share packages: `.fortress-share`](#19-share-packages-fortress-share)
20. [Format 2: the change log](#20-format-2-the-change-log)
21. [Records: passwords, stars and tags](#21-records-passwords-stars-and-tags)
22. [Shared folders: `shared/<id>`](#22-shared-folders-sharedid)

## 1. Primitives

| What           | Value                                                                          | Source                                                                          |
| -------------- | ------------------------------------------------------------------------------ | ------------------------------------------------------------------------------- |
| Key derivation | Argon2id, version 0x13 (19), 32-byte output, no secret, no associated data     | `core/src/crypto.rs` (`derive_key`)                                             |
| AEAD           | XChaCha20-Poly1305: 32-byte key, 24-byte nonce, 16-byte tag                    | `core/src/crypto.rs` (`cipher_for`, `chunk_nonce`, `TAG_SIZE`)                  |
| Master key     | 32 random bytes from the system generator                                      | `core/src/crypto.rs` (`MasterKey::generate`, `random_bytes`)                    |
| Byte order     | Big-endian for every binary integer of a vault (chunk index in nonces and AAD) | `core/src/crypto.rs` (`chunk_nonce`, `chunk_aad`)                               |
| Text encoding  | All JSON is UTF-8, written by `serde_json`                                     | `core/src/vault/header.rs` (`write_header`), `core/src/vault.rs` (`save_index`) |
| Times          | Whole seconds since the Unix epoch, as JSON integers                           | `core/src/vault.rs` (`now`), `core/src/index.rs` (`Trashed`)                    |

Share packages (section 19) use the same primitives, with little-endian integers in their own
layout.

The AEAD tag placement (ciphertext followed by its 16-byte tag, in one byte string) comes from
the `chacha20poly1305` crate's `Aead::encrypt`, which `wrap_key` and `BlobWriter::write_chunk`
in `core/src/crypto.rs` call. This is the standard XChaCha20-Poly1305 construction (for example
libsodium's `crypto_aead_xchacha20poly1305_ietf_*`). The size formula in the code assumes
exactly 16 extra bytes per sealed message (`core/src/crypto.rs`, `encrypted_size`).

### Ids

Every item in the vault has an id: 16 random bytes written as 32 lowercase hex digits
(`core/src/index.rs`, `NodeId::generate`). An id read back must be exactly 32 characters of
`0-9a-f`, or it is refused (`core/src/index.rs`, `NodeId::try_from`). The same id names the item's
blob, sidecar and thumbnail files (`core/src/vault.rs`, `blob_path`, `meta_path`, `thumbnail_path`).

## 2. Folder layout

A new vault is the `Fortress Vault` folder inside the location the user chose
(`core/src/config.rs`, `VAULT_FOLDER_NAME`, `vault_root`). Creating it makes `blobs/` and
`thumbs/`, takes the lock, then writes the index and then the header (`core/src/vault.rs`,
`Vault::create`).

```
Fortress Vault/
  vault.json            header: format version and key slots (plain JSON)
  vault.json.bak        byte copy of vault.json
  index.bin             encrypted index (FTB1 container holding JSON)
  index.bin.bak         previous save of index.bin
  exports.bin           encrypted list of exports in progress (optional)
  exports.bin.bad       a damaged exports.bin set aside (optional)
  settings.bin          encrypted protection settings (optional)
  settings.bin.bad      a settings.bin that did not open, set aside (optional)
  backup.mark           only in a backup: BLAKE3 (hex) of the index or logs the backup wrote
  vault.lock            empty file, locked while a window has the vault open
  index.bin.v1          format 2 only: the format 1 index the upgrade kept (section 20)
  log/                  format 2 only (section 20)
    <device id>.log     one device's change log (FTL1)
  rekeyed/log/          format 2 only: the new log of a re-key about to finish (section 20)
  blobs/
    <id>                one encrypted file (FTB1)
    <id>.meta           encrypted sidecar: the file's name, type, date, size (FTB1)
    <id>.part           a blob being written, not yet committed (FTB1)
  thumbs/
    <id>                encrypted JPEG thumbnail (FTB1)
  shared/
    <vaultId>/Fortress Vault/   one shared folder, a vault of its own (section 22)
```

Short-lived `*.tmp` and `*.rekey` files may also be there (section 12).

| Name              | Source                                               |
| ----------------- | ---------------------------------------------------- |
| `vault.json`      | `core/src/vault.rs` (`HEADER_FILE`)                  |
| `index.bin`       | `core/src/vault.rs` (`INDEX_FILE`)                   |
| `backup.mark`     | `core/src/vault/backup.rs` (`MARK_FILE`)             |
| `vault.lock`      | `core/src/vault.rs` (`LOCK_FILE`)                    |
| `blobs/`          | `core/src/vault.rs` (`BLOBS_DIR`)                    |
| `.part`           | `core/src/vault.rs` (`STAGING_EXTENSION`)            |
| `.meta`           | `core/src/vault.rs` (`META_EXTENSION`)               |
| `thumbs/`         | `core/src/vault.rs` (`THUMBS_DIR`)                   |
| `exports.bin`     | `core/src/vault/pending_exports.rs` (`EXPORTS_FILE`) |
| `<name>.bak`      | `core/src/vault.rs` (`backup_of`)                    |
| `exports.bin.bad` | `core/src/vault/pending_exports.rs` (`set_aside`)    |
| `settings.bin`    | `core/src/vault/settings.rs` (`SETTINGS_FILE`)       |
| `.rekey`          | `core/src/vault/rekey.rs` (`REKEY_EXTENSION`)        |
| `index.bin.v1`    | `core/src/vault/migrate.rs` (`FORMAT_1_INDEX`)       |
| `log/<id>.log`    | `core/src/oplog/log.rs` (`log_folder`, `log_path`)   |
| `rekeyed/`        | `core/src/vault/log_rekey.rs` (`REKEYED_FOLDER`)     |

In format 2 the index is not kept in `index.bin`: it is merged from the logs in `log/`. The logs,
the device keys kept outside the folder, device removal and the upgrade from format 1 are in
section 20.

A folder holds a vault when `vault.json` is a file (`core/src/vault.rs`, `Vault::exists_at`); an
existing vault opens whatever its folder is called (`src/server/session.rs`, `open_existing`).

## 3. The header: `vault.json`

`vault.json` is **not encrypted**. It is pretty-printed JSON (`core/src/vault/header.rs`,
`write_header`). Its shape comes from the structs `Header`, `KeySlot` and `Rekey` in
`core/src/vault/header.rs`, and `KdfParams` and `WrappedKey` in `core/src/crypto.rs`.

The password slot is **flattened** into the top level (`Header`, field `password`). The
recovery slot is a nested object, absent in vaults made before recovery keys existed (`Header`,
field `recovery`).

```json
{
  "version": 1,
  "kdf": { "memoryKib": 262144, "iterations": 3, "parallelism": 1 },
  "salt": [16 integers 0-255],
  "wrappedKey": {
    "nonce": [24 integers 0-255],
    "ciphertext": [48 integers 0-255]
  },
  "recovery": {
    "kdf": { "memoryKib": 262144, "iterations": 3, "parallelism": 1 },
    "salt": [16 integers 0-255],
    "wrappedKey": { "nonce": [...24], "ciphertext": [...48] }
  }
}
```

| Field                    | Type                 | Meaning                                                                             | Source                                          |
| ------------------------ | -------------------- | ----------------------------------------------------------------------------------- | ----------------------------------------------- |
| `version`                | integer              | `1` for format 1, `3` for format 2 (`2` in a preview)                               | `core/src/vault/header.rs` (`read_header`)      |
| `vaultId`                | string or absent     | 64 hex digits naming the vault in its logs: required in format 2, absent in 1       | `core/src/vault/header.rs` (`Header`)           |
| `genesisDevice`          | string or absent     | 64 hex digits: the device that created the vault; required in format 2, absent in 1 | `core/src/vault/header.rs` (`Header`)           |
| `kdf.memoryKib`          | integer              | Argon2 memory cost in KiB                                                           | `core/src/crypto.rs` (`KdfParams`)              |
| `kdf.iterations`         | integer              | Argon2 time cost (passes)                                                           | `core/src/crypto.rs` (`KdfParams`)              |
| `kdf.parallelism`        | integer              | Argon2 lanes                                                                        | `core/src/crypto.rs` (`KdfParams`)              |
| `salt`                   | array of byte values | 16 random bytes, new for every slot written                                         | `core/src/vault/header.rs` (`KeySlot::seal`)    |
| `wrappedKey.nonce`       | array of byte values | 24 random bytes                                                                     | `core/src/crypto.rs` (`wrap_key`)               |
| `wrappedKey.ciphertext`  | array of byte values | the 32-byte master key sealed, plus its 16-byte tag: 48 bytes                       | `core/src/crypto.rs` (`wrap_key`)               |
| `recovery`               | object or absent     | the same three fields for the recovery key                                          | `core/src/vault/header.rs` (`Header`)           |
| `rekey`                  | object or absent     | present while a re-key is unfinished (below)                                        | `core/src/vault/header.rs` (`Header`, `Rekey`)  |
| `recoveryKeyUnconfirmed` | `true` or absent     | the current recovery key was not confirmed as saved (below)                         | `core/src/vault/header.rs` (`Header`)           |
| `generation`             | object or absent     | how many times the header was written, sealed with the vault key (section 13)       | `core/src/vault/header.rs` (`SealedGeneration`) |

**Byte arrays are JSON arrays of integers**, one per byte. That is `serde_json`'s default
encoding of `Vec<u8>`; the structs `KeySlot` and `WrappedKey` carry no attribute that would
change it.

**KDF parameters.** New slots use `memoryKib` 262144 (256 MiB), `iterations` 3, `parallelism` 1
(`core/src/crypto.rs`, `KdfParams::RECOMMENDED`): creating a vault, changing or recovering the
password, replacing the recovery key and a re-key. Releases up to 0.2.1 wrote `memoryKib` 65536
(64 MiB) with the same passes and lanes. Each slot stores its own parameters and is opened with
them (`core/src/vault/header.rs`, `KeySlot::open`), so a vault keeps opening with what it was
written with until one of those steps rewrites the slot. Fortress refuses, before running
Argon2, parameters above `memoryKib` 262144, `iterations` 12 or `parallelism` 4
(`core/src/crypto.rs`, `KdfParams::MOST`, `KdfParams::is_within_limits`, `derive_key`). No
release of Fortress wrote more, so no vault it made is refused.

**Unknown fields.** `Header`, `Rekey` and `KeySlot` do not set `deny_unknown_fields`, so
`serde` ignores extra fields when reading. The next header write drops them.

**Size.** A `vault.json` or `vault.json.bak` longer than 1 MiB is refused unread; Fortress writes
a few kilobytes (`core/src/vault/header.rs`, `MAX_HEADER_BYTES`, `read_limited`).

**When it is written.** Each of these rewrites the whole header (`core/src/vault/header.rs`):
creating a vault (`write_new_header`), changing the password (`change_password`), replacing the
recovery key (`replace_recovery_key`), confirming it (`confirm_recovery_key`), recovering the
password (`recover_password`), and starting and finishing a re-key (`start_rekey_header`,
`finish_rekey_header`). Changing the password re-wraps the **same** master key; no blob is
re-encrypted. Only Re-key Vault replaces the master key.

### During a re-key: `rekey`

Re-key Vault (`core/src/vault/rekey.rs`) gives the vault a new master key, so a password or recovery
key kept with an older copy of `vault.json` (a backup, a synced history) no longer opens any
file. While it is unfinished the header holds a `rekey` object (`core/src/vault/header.rs`,
`Rekey`), absent otherwise:

```json
  "rekey": {
    "nextKey": { "nonce": [...24], "ciphertext": [...48] },
    "password": { "kdf": {...}, "salt": [...16], "wrappedKey": {...} }
  }
```

| Field      | Meaning                                                                                                                                                                       |
| ---------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `nextKey`  | the new master key sealed like `wrappedKey` (same AAD `fortress/master-key/v1`), but with the **old master key** as the XChaCha20 key (`core/src/crypto.rs`, `wrap_key_with`) |
| `password` | a key slot (section 4) holding the new master key under the current password                                                                                                  |

The steps, each safe to interrupt:

1. **Start** (`begin_rekey`, `start_rekey_header`). The password opens the old key; the new key
   is generated, or unwrapped from `nextKey` when an earlier run did not finish. The header is
   written with `rekey`. From now on every write uses the new key.
2. **Re-encrypt** (`rekey`, `rekey_file`). The index is saved twice with the new key, so
   `index.bin.bak` opens with it too. Then every `blobs/<id>`, `blobs/<id>.part`,
   `blobs/<id>.meta`, `thumbs/<id>` and `exports.bin` is handled on its own, several at once but
   never two that share a `.rekey` name (`each_file`): a file whose first chunk opens with the
   new key is done; any other is decrypted with the old key into `<stem>.rekey` (section 12),
   which is flushed to disk, decrypted whole with the new key, then renamed over the file. A
   file that fails is listed and the run stops before step 3: one that could not be read or
   written (another program holds it, a drive went away), or one of which the old key still
   opens some chunk but not all. A file whose content was read and of which
   neither key opens any chunk gains nothing from the old key, so it does not stop the run
   (`rekey_or_settle`):
   - `thumbs/<id>` is deleted: it is a cache, made again when the item is next shown.
   - `blobs/<id>.meta` of a listed file is written again from the index.
   - `exports.bin` is renamed to `exports.bin.bad`, as at unlock.
   - Any other file is left byte for byte where it is and listed in the panel: a listed file by
     its name, as damaged; one the index does not list by its file name.
3. **Finish** (`finish_rekey`, `finish_rekey_header`). The files are listed again and any not
   under the new key is handled as in step 2. `index.bin` and `index.bin.bak` are read back with
   the new key. Then one header write puts `rekey.password` in the password slot, seals the new
   key under a new recovery key in `recovery`, sets `recoveryKeyUnconfirmed` and removes `rekey`;
   the old key is no longer anywhere in the header. Only then is the new recovery key shown.

In format 2 there is no index file to save or read back; section 20 says what becomes of the logs.

`recoveryKeyUnconfirmed` is `true` from a re-key or a recovery key replacement until the user
confirms that they wrote the new key down, and absent otherwise, also after creating a vault. It
opens nothing: a reader may ignore it. While it is set, Fortress offers to replace the recovery
key.

**Reading while a re-key is unfinished.** The top-level password slot and `recovery` still open
the **old** key; `nextKey` then gives the new one (`core/src/vault/header.rs`, `Header::files_key`).
Every FTB1 container is read with the new key, or with the old one when the new key does not open
its first chunk (`core/src/crypto.rs`, `BlobReader::open`). So a crash at any step leaves every file
readable with the password and with the recovery key held before the re-key; running Re-key Vault
again takes up the work. Changing or recovering the password during that time seals the new one
into both the current slot and `rekey.password` (`Header::set_password`). A recovery key replaced
during that time holds the old key, so it works until the re-key finishes
(`replace_recovery_key`).

**What it does not reach.** Backups and other copies made before keep the old key and open
with the old secrets until deleted. A backup folder that holds such a copy is refused as a
backup target, because its index no longer opens with the vault key (section 14).

### `vault.json.bak`

Every header write first writes `vault.json`, then writes the same bytes to `vault.json.bak`
with an atomic replace. If the copy cannot be updated it is removed, so it never keeps an old
secret working (`core/src/vault/header.rs`, `write_header`, `update_header_copy`): once a
password change, a password recovery or a recovery key replacement returns, the previous
password or recovery key opens neither file (the tests
`change_password_rewrites_the_header_backup_too`, `recover_password_rewrites_the_header_backup_too`
and `replace_recovery_key_rewrites_the_header_backup_too` restore the header from the copy by
hand). At unlock and before every header write, a copy that differs from `vault.json` is
overwritten with `vault.json`'s bytes (`heal_header_copy`). Fortress never reads
`vault.json.bak` to unlock: it is a copy for manual repair. It has the same format as
`vault.json`.

**What a new password does not revoke.** Changing the password or the recovery key re-wraps the
same master key. Whoever holds the master key itself (read from memory, or unwrapped from a copy
of `vault.json` made earlier with a secret they knew) still decrypts every file. Only Re-key
Vault replaces the master key and so revokes a leaked one.

## 4. Unwrapping the master key

The master key is the one key that encrypts every FTB1 container in the vault (`core/src/crypto.rs`,
`MasterKey`); only an unfinished re-key has two (section 3). Each key slot holds it wrapped by a
key derived from a secret.

### From the password

1. Read `vault.json`. Check that `version` is 1, 2 or 3 (`core/src/vault/header.rs`, `read_header`);
   the key slots are the same in both formats.
2. Derive the wrapping key: Argon2id v0x13 with the slot's `memoryKib`, `iterations` and
   `parallelism`, output length 32, salt = the slot's 16 `salt` bytes, password = **the UTF-8
   bytes of the password exactly as typed** (`core/src/crypto.rs`, `derive_key`). No Unicode
   normalization or trimming is applied anywhere on the way (`src/server/session.rs`, `unlock`,
   passes the request string unchanged).
3. Decrypt `wrappedKey.ciphertext` with XChaCha20-Poly1305: key = the derived key, nonce = the
   24 `wrappedKey.nonce` bytes, associated data = the 22 ASCII bytes `fortress/master-key/v1`
   (`core/src/crypto.rs`, `KEY_WRAP_AAD`, `unwrap_key`).
4. The result must be exactly 32 bytes; that is the master key (`unwrap_key`). A tag failure
   means a wrong password or an altered slot (`core/src/vault/header.rs`, `KeySlot::open`).
5. If the header holds `rekey`, that key is the old one: also decrypt `rekey.nextKey` with it,
   as in step 3, to get the new one (section 3).

The password slot is the top-level `kdf`, `salt` and `wrappedKey` (`core/src/vault/header.rs`,
`open_with_password`).

### From the recovery key

The recovery slot is `recovery`. Fortress itself only uses it to set a new password
(`core/src/vault/header.rs`, `recover_password`). The steps are the same as for the password, with one
difference: **the Argon2 input is the canonical text of the recovery key**, not its raw bytes
(`new_recovery_slot`, `recover_password`).

The recovery key is 32 random bytes (`core/src/recovery.rs`, `generate`) written in Crockford base32
(`core/src/recovery.rs`, `format`):

- Alphabet: `0123456789ABCDEFGHJKMNPQRSTVWXYZ` (`ALPHABET`).
- 52 symbols of 5 bits each, read from the bytes most significant bit first; the 4 bits past
  the 256th are zero (`KEY_SYMBOLS`, `bit_at`, `symbol_at`).
- Groups of 4 symbols joined by `-`: 13 groups, 64 characters, uppercase (`GROUP_SIZE`).

Example of the shape: `0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ-0123-4567-89AB-CDEF-GHJ0`
(`KEY` in the tests of `core/src/recovery.rs`).

To turn what a user typed into the canonical text, as Fortress does (`core/src/recovery.rs`, `parse`
then `format`):

1. Drop whitespace and `-` (`is_separator`). Exactly 52 characters must remain (`parse`).
2. Uppercase each character; read `O` as `0`, and `I` or `L` as `1`. Any other character outside
   the alphabet is refused (`symbol_value`).
3. Decode the 52 symbols to 32 bytes; the 4 trailing bits must be zero (`decode`).
4. Re-encode those bytes as above. The result, with its dashes, is the Argon2 password input.

## 5. The encrypted container: FTB1

Every encrypted file in the vault uses this one container: the index (`core/src/vault.rs`,
`save_index`), file blobs (`core/src/vault.rs`, `encrypt_stream`), sidecars (`core/src/blob_meta.rs`,
`encode`), thumbnails (`core/src/vault.rs`, `write_thumbnail`) and the export list
(`core/src/export_list.rs`, `encode`). In a vault the key is always the master key; a share package
(section 19) uses the same container with its own keys.

### Layout

| Offset | Size | Content                                 | Source                                                        |
| ------ | ---- | --------------------------------------- | ------------------------------------------------------------- |
| 0      | 4    | ASCII `FTB1` (`46 54 42 31`)            | `core/src/crypto.rs` (`BLOB_MAGIC`)                           |
| 4      | 16   | nonce prefix: random, one per container | `core/src/crypto.rs` (`NONCE_PREFIX_SIZE`, `BlobWriter::new`) |
| 20     | ...  | chunks, back to back, no separators     | `core/src/crypto.rs` (`BlobWriter::write_chunk`)              |

The header is 20 bytes (`BLOB_HEADER_SIZE`). There is no length field, no chunk count and no
version byte other than the magic.

### Chunks

All in `core/src/crypto.rs`:

- The plaintext is cut into chunks of `CHUNK_SIZE` = 1 048 576 bytes (2^20). Every chunk but the
  last holds exactly that many bytes; the last holds 0 to 2^20 bytes (`BlobWriter::write_chunk`).
- There is always at least one chunk. An empty plaintext is one empty last chunk (`chunk_count`,
  `encrypt_bytes`). A plaintext that is an exact multiple of 2^20 ends with a full chunk flagged
  last; no empty chunk is added after it (`encrypt_bytes`, and `encrypt_stream` in
  `core/src/vault.rs`).
- Chunk count = `max(1, ceil(plain_size / 2^20))` (`chunk_count`).
- Each chunk is stored as its ciphertext followed by its 16-byte tag, so a sealed chunk is
  `plain_len + 16` bytes (`BlobReader::read_chunk`).
- Chunk `i` starts at byte `20 + i * (2^20 + 16)` (`BlobReader::read_chunk`).

### Nonce of chunk `i` (24 bytes)

```
nonce = prefix (16 bytes) || i as unsigned 64-bit big-endian (8 bytes)
```

(`core/src/crypto.rs`, `chunk_nonce`). The first chunk is index 0 (`BlobWriter::new`).

### Associated data of chunk `i` (9 bytes)

```
aad = i as unsigned 64-bit big-endian (8 bytes) || last (1 byte: 0x01 for the last chunk, else 0x00)
```

(`core/src/crypto.rs`, `chunk_aad`). When reading, `last` is true exactly for index
`chunk_count - 1` (`BlobReader::read_chunk`).

### Sizes

```
file_size = 20 + plain_size + chunk_count(plain_size) * 16
```

(`core/src/crypto.rs`, `encrypted_size`). Examples: 0 plain bytes give 36 bytes; 1 byte gives 37;
2^20 bytes give 1 048 612; 2^20 + 1 bytes give 1 048 629.

**When the plain size is known** (file blobs: the index stores it), the reader refuses a file
whose length differs from the formula (`core/src/crypto.rs`, `BlobReader::open`).

**When it is not** (index, sidecar, thumbnail, export list), it is derived from the file length
(`core/src/crypto.rs`, `decrypt_bytes`; the same in `core/src/repair.rs`, `plain_size`):

```
body        = file_size - 20                      (fail if negative)
chunk_count = max(1, ceil(body / (2^20 + 16)))
plain_size  = body - chunk_count * 16             (fail if negative)
```

The reader then re-checks the length with the formula above, which rejects lengths that no
plaintext size produces.

### What is detected

The names in this table are in `core/src/crypto.rs`.

| Change                                 | Why it fails                                                                 | Source                                                            |
| -------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------------------- |
| Any flipped bit in a chunk             | Poly1305 tag of that chunk fails                                             | `BlobReader::read_chunk`, test `decrypt_with_a_flipped_bit_fails` |
| Any flipped bit in the nonce prefix    | every tag fails                                                              | `chunk_nonce`                                                     |
| Wrong key                              | every tag fails                                                              | test `decrypt_with_another_key_fails`                             |
| Chunks reordered                       | index is in the nonce and in the AAD                                         | `chunk_nonce`, `chunk_aad`                                        |
| Chunk moved from another container     | other container has another random prefix                                    | `BlobWriter::new`                                                 |
| Truncation at a chunk boundary         | the new final chunk was sealed with `last = 0`, so its AAD no longer matches | `chunk_aad`, test `decrypt_with_the_last_chunk_removed_fails`     |
| Truncation or extension of a file blob | length differs from the size the index stores                                | `BlobReader::open`                                                |
| Wrong magic                            | refused before decryption                                                    | `BlobReader::open`                                                |

A decryptor must authenticate a chunk before it uses its bytes. Fortress authenticates every
chunk of a new blob before it deletes the original (`core/src/vault.rs`, `stage_stream`).

A container does not say which file it is: two whole blobs of the same size swapped on disk both
still decrypt. The index's `hash` (section 6) tells them apart, and Check Vault, Back Up Vault and
Repair from Backup compare it (`core/src/crypto.rs`, `verify_content`); the `kind` field does the same for
sidecars and the export list (sections 8 and 10). Viewing a file compares it before the first byte
is served, once per unlock for each container, which its nonce prefix names (`core/src/vault.rs`,
`open_file`); exporting and sealing a share package compare it while they copy, and a copy that
differs is removed, never renamed into place (`core/src/crypto.rs`, `CheckedReader`;
`core/src/exporter.rs`, `fill`; `core/src/share.rs`, `write_files`). A file without a `hash` is
not compared.

### The files Fortress acts on: `proof`

An imported document is encrypted with the same key as `index.bin`, `settings.bin` and
`exports.bin`. So that one copied over them is not taken for the real file, the JSON of these three
starts with a field only Fortress can make (`core/src/trusted_file.rs`, `TrustedFile`):

```
{"proof":"<64 hex>","kind":"fortress-settings", ...}
```

`proof` is BLAKE3 keyed with the key `derive_key` makes from the vault key with the context
`fortress index proof v1`, `fortress settings proof v1` or `fortress export list proof v1`, over
every byte that follows `"<64 hex>",` to the end of the JSON (`MasterKey::proof`). Without a proof
that checks, the settings and the export list count as damaged, and the index as generation 0
(section 13), which makes unlock ask before it opens the vault.

Versions before 1.2.0 write no proof, and skip the field when they read. The first unlock by a newer
one adds it to the files of a vault this PC already has a record of (section 13). Without a
record, only the index gets it: the settings go back to the defaults
(`core/src/vault/adoption.rs`). A re-key makes each proof again with the new key.

## 6. The index: `index.bin`

`index.bin` is an FTB1 container (section 5) whose plaintext is compact UTF-8 JSON
(`core/src/vault.rs`, `save_index`, `decode_index`). Its `version` field says which format wrote it
(see "Version" below).

### Top-level shape

```json
{"version":2,"nodes":[ <node>, ... ],"purged":[ "<id>", ... ],"generation":7}
```

(`core/src/index.rs`, `StoredIndex`). Nodes are written in ascending id order and tombstones in
ascending order, because both come from sorted collections (`Index`). `purged` may be missing; it
then defaults to empty. `generation` counts the saves of `index.bin` (section 13); it may be missing, and then
is 0. An older shape is also accepted: a bare JSON array of nodes, with no
tombstones (test `index_saved_before_the_trash_existed_loads_with_nothing_trashed`).

### Version

`version` is an integer, written as 2 by this build (`core/src/index.rs`, `INDEX_VERSION`). Indexes
saved before the field existed have none and count as version 1 (`UNVERSIONED`); so does the
bare-array shape. Version 2 added `taken` and `hash` to file nodes. A build reads `version`
before the rest of the index and refuses one newer than it knows, with "This vault was saved by a
newer Fortress: update the app." (`check_version`): saving it would silently drop the fields
it does not know. An older index is read as it is and upgraded by the next save, which writes
the current version. The version is raised whenever the index gains something an older build
would lose on its next save. Builds from before the field existed ignore it and still open a
version 2 index; they drop `taken` and `hash` when they save it.

### Node

Fields of `Node` and `NodeKind` in `core/src/index.rs`:

| Field      | Type                            | Meaning                                                                                           |
| ---------- | ------------------------------- | ------------------------------------------------------------------------------------------------- |
| `id`       | string                          | 32 lowercase hex digits (section 1)                                                               |
| `parent`   | string or `null`                | id of the folder holding it; `null` at the vault root, and for an item moved to the Trash (below) |
| `name`     | string                          | its name, 1 to 255 UTF-8 bytes (`validate_name`)                                                  |
| `modified` | integer                         | seconds since the epoch                                                                           |
| `kind`     | string                          | `"folder"` or `"file"`                                                                            |
| `size`     | integer                         | files only: plaintext size in bytes                                                               |
| `mime`     | string                          | files only: media type guessed from the name (`core/src/vault.rs`, `mime_of`)                     |
| `taken`    | string or `null`                | files only: when a photo was taken (below)                                                        |
| `hash`     | string, absent when unknown     | files only: BLAKE3 of the plain content, 64 lowercase hex digits                                  |
| `zone`     | object, absent when none        | files only: the Mark of the Web the original had (below)                                          |
| `trashed`  | object, absent when not trashed | see "Trash" below                                                                                 |

`kind`, `size`, `mime`, `taken` and `hash` sit at the node's top level: the enum `NodeKind` is
internally tagged by `kind` and flattened into `Node`. Example:

```json
{
  "id": "0123456789abcdef0123456789abcdef",
  "parent": null,
  "name": "a.jpg",
  "modified": 1700000000,
  "kind": "file",
  "size": 3,
  "mime": "image/jpeg",
  "taken": "2021-07-04T09:30:15",
  "hash": "<64 hex digits>"
}
```

`taken` is the Exif `DateTimeOriginal` (tag `0x9003` in the Exif directory), else `DateTime`
(tag `0x0132` in the first directory), of a JPEG whose Exif block lies in its first 1 MiB,
written `"YYYY-MM-DDTHH:MM:SS"` in the camera's local time, with no time zone (`core/src/exif.rs`,
`date_taken`; `core/src/vault.rs`, `encrypt_stream`). It is `null` for any other file, and missing
(read as `null`) in version 1 indexes. `hash` is unkeyed BLAKE3 with 32 bytes of output,
computed while the file is encrypted (`encrypt_stream`); files imported before version 2, or
recovered from a blob, have none. An import compares it with the hashes of the files outside the
Trash to find content the vault already holds, and asks whether to skip those files
(`core/src/index.rs`, `Index::content_hashes`; `core/src/importer.rs`, `import_files`).

`zone` is what Fortress kept of the original's `Zone.Identifier` stream, the mark Windows gives a
downloaded file: `{"zoneId": 3, "referrerUrl": "...", "hostUrl": "..."}`, the two addresses absent
when unknown (`core/src/zone.rs`, `Zone`). Import reads the stream as UTF-8, with or without its byte
order mark, or as UTF-16 after its mark, and keeps the `ZoneId` (0 to 4) of its `[ZoneTransfer]`
section with its `ReferrerUrl` and `HostUrl`. Every other key is dropped, and so is an address
longer than 2048 characters, holding a control character or a byte that is not UTF-8 (`parse`,
`decode`). A stream that exists but cannot be read, is longer than 4096 bytes or gives no known
`ZoneId` still marks the file: as zone 3 (Internet), without addresses (`read`, `mark_of`,
`MAX_STREAM_BYTES`). No stream, or a drive that keeps none, gives no mark. Export writes it back as the copy's `Zone.Identifier`, as
`[ZoneTransfer]`, `ZoneId=`, `ReferrerUrl=` and `HostUrl=` lines ended by CR LF (`write`;
`core/src/exporter.rs`, `mark`). A file added from a share package whose own file has the mark gets
that mark, with `zoneId` raised to 3 (Internet) when lower (`Zone::from_elsewhere`;
`core/src/share.rs`, `open`). Older Fortress versions ignore the field and drop it when they save the
index; that loses the mark, nothing else. The index `version` stays 2 for it, so they still open the
vault.

A file node's `id` is also the name of its blob (`core/src/vault.rs`, `blob_path`). A folder has no
blob. For a file, `modified` is the original file's last change, or the import time when unknown
(`core/src/vault.rs`, `modified_secs`); a new folder gets the time it was made (`Vault::create_folder`).
Names are unique among the items outside the Trash in one folder, compared by their lowercase
form (`core/src/index.rs`, `name_key`, `Children`). They may not be `.` or `..`, hold `/`, `\` or
control characters, or start or end with whitespace (`validate_name`). Other names Windows cannot
hold, such as `a:b` or `CON`, are allowed (section 18).

### Trash

`trashed` is `{"at": <seconds>, "fromParent": <id or null>}` (`core/src/index.rs`, `Trashed`). Moving
an item to the Trash sets `trashed` on that item only, moves its `parent` into `fromParent` and
leaves `parent` `null` (`Index::trash`). Items inside a trashed folder keep their `parent` and
have no `trashed` field; an item is in the Trash when it or any ancestor has `trashed`
(`Index::in_trash`). Putting back clears `trashed` and restores `parent`, or the root when that
folder is gone or itself in the Trash; a taken name gets a number (`Index::restore`).

### Tombstones

`purged` lists ids of files deleted for good whose blob may still be on disk (`core/src/index.rs`,
`Index`). Deleting for good removes the nodes (a folder with everything under it) and adds their
**file** ids to `purged` (`Index::purge`); the vault then overwrites the blob, sidecar and
thumbnail with zeros and removes them (`core/src/vault.rs`, `Vault::purge`, `wipe_item_files`;
`core/src/repair.rs`, `wipe_file`). Unlock drops a tombstone once neither `blobs/<id>` nor
`blobs/<id>.meta` exists (`core/src/vault/repair.rs`, `Vault::repair`).

### How it is saved: `index.tmp`, `index.bin.bak`

Every save (`core/src/vault.rs`, `save_index`, `write_keeping_backup`):

1. writes the new container to `index.tmp` and flushes it to disk;
2. copies the current `index.bin` to `index.bin.bak` (skipped when there is none);
3. renames `index.tmp` to `index.bin`.

So `index.bin.bak` is the save before the last one. The index is saved after every change
(`core/src/vault.rs`, `mutate`), and again when unlock repairs it (`core/src/vault/repair.rs`,
`Vault::repair`).

### How it is read

At unlock, Fortress tries `index.bin`, then `index.tmp`, then `index.bin.bak`, and takes the
first that is present and decrypts and parses. A missing or damaged file is skipped
(`core/src/vault.rs`, `read_index`, `load_index`). Two cases stop the unlock instead: a `version` newer
than the build knows, because an older copy would lose its latest changes, and a file that exists
but cannot be read from disk. When a fallback is used, its bytes are written back to `index.bin`
(`read_index`).

## 7. File blobs: `blobs/<id>`

A file's content is one FTB1 container at `blobs/<id>`, where `<id>` is the file node's id
(`core/src/vault.rs`, `blob_path`). Its plain size is the node's `size` (`core/src/vault.rs`, `open_file`).
It is written chunk by chunk with no compression or padding (`core/src/vault.rs`, `encrypt_stream`).

While it is being written and until the index lists it, the blob is named `blobs/<id>.part`
(`core/src/vault.rs`, `STAGING_EXTENSION`, `stage_stream`). The order of an import commit is
(`core/src/vault.rs`, `commit_files`):

1. the sidecar `blobs/<id>.meta` is written (`write_sidecars`);
2. the index is saved with the new node (`list_files`);
3. `blobs/<id>.part` is renamed to `blobs/<id>` (`promote`).

If step 3 fails, the node is taken out of the index again (`core/src/vault.rs`, `unlist`); if that
save fails too, the next unlock finishes the rename (`core/src/vault/repair.rs`,
`promote_listed_staging`).

A decryptor that finds a listed id with only `blobs/<id>.part` can decrypt the `.part` file the
same way: it is the same format under another name.

## 8. Sidecars: `blobs/<id>.meta`

An FTB1 container holding compact JSON (`core/src/blob_meta.rs`, `encode`, `Sealed`, `BlobMeta`):

```json
{
  "kind": "fortress-blob-meta",
  "version": 1,
  "meta": { "name": "Été.jpg", "mime": "image/jpeg", "modified": 1700000000, "size": 42 }
}
```

| Field           | Meaning                                 | Source                                        |
| --------------- | --------------------------------------- | --------------------------------------------- |
| `kind`          | must be `fortress-blob-meta`            | `core/src/blob_meta.rs` (`KIND`, `decode`)    |
| `version`       | must be `1`                             | `core/src/blob_meta.rs` (`VERSION`, `decode`) |
| `meta.name`     | the file's name at import               | `core/src/vault.rs` (`write_sidecars`)        |
| `meta.mime`     | media type guessed from that name       | `core/src/vault.rs` (`mime_of`)               |
| `meta.modified` | seconds since the epoch, as in the node | `core/src/vault.rs` (`modified_secs`)         |
| `meta.size`     | plaintext size                          | `core/src/vault.rs` (`write_sidecars`)        |

It is written before the index save that lists the file. Only unlock repair uses its content, to
name a blob the index lost (`core/src/vault/repair.rs`, `recovered_entry`). It is not updated when a
file is renamed or moved. A re-key replaces a damaged one with the item's name, type, date and
size in the index (`core/src/vault/rekey.rs`, `sidecar_of`). The index is authoritative.

## 9. Thumbnails: `thumbs/<id>`

An FTB1 container whose plaintext is a JPEG (`core/src/vault.rs`, `write_thumbnail`). The JPEG fits in
480 x 480 pixels, quality 82, RGB, with the EXIF rotation already applied (`core/src/thumbnail.rs`,
`MAX_EDGE`, `JPEG_QUALITY`, `from_image_bytes`). `<id>` is the file node's id (`core/src/vault.rs`,
`thumbnail_path`). It is made on first request from images of type JPEG, PNG, GIF, WebP or BMP up
to 96 MiB (`core/src/vault.rs`, `THUMBNAIL_SOURCE_TYPES`, `MAX_THUMBNAIL_SOURCE_BYTES`, `thumbnail`),
or from a frame the page sends (`core/src/vault.rs`, `store_thumbnail`). A thumbnail is optional: a
decryptor can ignore `thumbs/`.

**Bound to its item.** Right after its start marker (`FF D8`), the JPEG holds a comment segment
(`FF FE`, then a big-endian 2-byte length that counts itself) whose text is the ASCII
`fortress-item:` followed by the item's id (`core/src/thumbnail.rs`, `bind`, `ITEM_MARK`). It is
inside the encrypted container, so it cannot be changed, and a thumbnail moved to another item
names the wrong one. Fortress shows a thumbnail only when it names its own item, and otherwise
makes it again (`is_bound`; `core/src/vault.rs`, `cached_thumbnail`). Image viewers skip comment
segments, so older Fortress versions show a bound thumbnail as before; thumbnails they wrote have
no comment and are made again once by a newer Fortress.

## 10. Exports in progress: `exports.bin`

Optional. An FTB1 container holding compact JSON (`core/src/export_list.rs`, `encode`, `ExportList`,
`PendingExport`):

```json
{
  "kind": "fortress-exports",
  "version": 1,
  "entries": [{ "part": "D:\\Out\\.<32 hex>.part", "placeholder": "D:\\Out\\notes.txt" }]
}
```

| Field                   | Meaning                                                                    | Source                                             |
| ----------------------- | -------------------------------------------------------------------------- | -------------------------------------------------- |
| `kind`                  | must be `fortress-exports`                                                 | `core/src/export_list.rs` (`KIND`, `decode`)       |
| `version`               | must be `1`                                                                | `core/src/export_list.rs` (`VERSION`, `decode`)    |
| `entries[].part`        | path of a partial plaintext copy outside the vault, named `.<32 hex>.part` | `core/src/export_list.rs` (`PendingExport::start`) |
| `entries[].placeholder` | path of the empty file that reserves the final name, in the same folder    | `core/src/export_list.rs` (`PendingExport::start`) |

Entries that do not match that pattern are ignored when read (`PendingExport::is_valid`). The
list is rewritten with every change (`core/src/vault/pending_exports.rs`,
`change_pending_exports`). An export lists up to 256 files in one change before writing the
first of them, and forgets them in one change after the last (`core/src/exporter.rs`,
`LISTED_AT_ONCE`, `list_from`, `forget_listed`): an entry whose partial copy does not exist is
cleaned without touching anything. At unlock, listed leftovers are wiped and the list is saved
again with only the entries that could not be cleaned (`clean_interrupted_exports`); a list that does not decrypt or parse is renamed
`exports.bin.bad` (`load_pending_exports`, `set_aside`). It holds no file content; a decryptor
does not need it.

### Protection settings: `settings.bin`

Optional. An FTB1 container holding compact JSON (`core/src/vault/settings.rs`, `Stored`,
`encode`), with the settings that protect the vault (`core/src/config.rs`, `Protection`):

```json
{
  "kind": "fortress-settings",
  "version": 1,
  "protection": { "contentProtection": true, "autoLockMinutes": 5, "checkUpdates": true },
  "generation": 3
}
```

`autoLockMinutes` is one of 1, 5, 15 or 30. While the vault is open the file's values apply.
A vault without the file, or with one that does not open with the vault key (renamed
`settings.bin.bad`, `Vault::protection`), gets the defaults: capture hidden, auto-lock after 5
minutes, update checks on (`src/server.rs`, `kept_protection`). The values in `config.json` are
never read for a vault, since nothing in the folder tells a deleted `settings.bin` from one never
written: deleting it and editing `config.json` brings back the defaults at most, and on a PC that
saw it saved, unlock first asks (section 13, "Older copies"). So after the upgrade to
the first version with this file, a vault starts from the defaults and the user sets these again
once. Setup is the exception: a new vault keeps what was chosen before it existed
(`keep_chosen_protection`). Until a vault unlocks, the app runs with the strictest values:
capture hidden, auto-lock after 1 minute, update checks on (`core/src/config.rs`,
`Protection::STRICTEST`, `Config::starting_preferences`). A re-key encrypts the file again with
the new key, or sets it aside when no key opens it.

An older Fortress ignores the file: the vault opens as before, with the protection `config.json`
holds. A re-key by an older Fortress leaves the file under the previous key; a newer Fortress
then sets it aside and uses the defaults. A format 2 vault keeps the same file. A decryptor does
not need it.

## 11. The writer lock: `vault.lock`

An empty file in the vault folder. It is created if missing and never truncated, written to
or deleted (`core/src/vault.rs`, `acquire_writer_lock`). A window that unlocks or creates the vault
takes an exclusive lock on it with Rust's `File::try_lock` and holds it until it locks the vault
(`core/src/vault.rs`, `Session`, `Vault::lock`). Setting a new password with the recovery key while the
vault is locked takes it for that one change (`core/src/vault/header.rs`, `writer_lock_while_locked`).
If the lock is held elsewhere, the open is refused (`core/src/vault.rs`, `OPEN_ELSEWHERE`). A backup
run locks the backup folder's `vault.lock` the same way (`core/src/vault/backup.rs`, `BackupTarget`,
`backup_target`). The file's content means nothing. A read-only decryptor does not need the lock,
but should not run while Fortress has the vault open, because files may be mid-rename.

## 12. Temporary and backup files

| File               | Written by                                                                                                | Meaning                                                                               |
| ------------------ | --------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `<stem>.tmp`       | `core/src/vault.rs` (`write_atomic`, `write_keeping_backup`), `core/src/vault/backup.rs` (`copy_checked`) | an interrupted write: the file is written here, flushed, then renamed over the target |
| `<stem>.rekey`     | `core/src/vault/rekey.rs` (`rekey_file`)                                                                  | a re-encrypted copy not yet checked and renamed; unlock removes it                    |
| `blobs/<id>.part`  | `core/src/vault.rs` (`stage_stream`)                                                                      | a blob not yet committed, or committed but not yet renamed (section 7)                |
| `index.bin.bak`    | `core/src/vault.rs` (`write_keeping_backup`)                                                              | the previous index                                                                    |
| `vault.json.bak`   | `core/src/vault/header.rs` (`write_header`)                                                               | a byte copy of the header                                                             |
| `exports.bin.bad`  | `core/src/vault/pending_exports.rs` (`set_aside`)                                                         | a damaged export list set aside                                                       |
| `settings.bin.bad` | `core/src/vault/settings.rs` (`Vault::protection`)                                                        | protection settings that did not open, set aside                                      |

`.tmp` and `.rekey` **replace** the last extension (`std::path::Path::with_extension`):
`vault.json` uses `vault.tmp`, `vault.json.bak` uses `vault.json.tmp`, `index.bin` uses
`index.tmp`, `exports.bin` uses `exports.tmp` and `exports.rekey`, `thumbs/<id>` uses
`thumbs/<id>.tmp` and `thumbs/<id>.rekey`, `blobs/<id>.meta` uses `blobs/<id>.tmp`, and
`blobs/<id>`, `blobs/<id>.part` and `blobs/<id>.meta` all use `blobs/<id>.rekey`.

An `index.tmp` left by a crash may be complete or cut short. Unlock still tries it before
`index.bin.bak`, and skips it when it does not decrypt (`core/src/vault.rs`, `read_index`).

## 13. What unlock repairs

Unlock opens the password slot, takes the lock, heals `vault.json.bak`, reads the index, then
repairs (`core/src/vault.rs`, `Vault::unlock`; `core/src/vault/repair.rs`, `Vault::repair`). The repair
never blocks unlocking. In order (functions in `core/src/vault/repair.rs`):

1. **Committed staging blobs.** A `blobs/<id>.part` whose id the index lists is renamed to
   `blobs/<id>` (`promote_listed_staging`).
2. **Interrupted writes.** Every other `*.part`, `*.tmp` and `*.rekey` file in the vault folder,
   `blobs/` and `thumbs/` is removed (`remove_interrupted_writes`; `core/src/repair.rs`,
   `TEMP_EXTENSIONS`, `remove_temp_files`).
3. **Unlisted blobs.** For each `blobs/<id>` the index does not list (`settle_unlisted_blobs`):
   - if `purged` holds the id, its blob, sidecar and thumbnail are overwritten with zeros and
     removed;
   - otherwise, if its first chunk decrypts (size derived from its length), it is listed again
     in a root folder named `Recovered`, under the sidecar's name, type and date, or under its
     id when the sidecar is missing or damaged (`recover_unlisted_blobs`, `recovered_entry`,
     `RECOVERED_FOLDER`);
   - otherwise it stays where it is, unlisted (`readable_size`).

   Only a tombstone makes this step delete a blob, because the index may be older than the blobs.

4. **Orphan sidecars.** A `blobs/<id>.meta` with no listed node and no `blobs/<id>` is wiped
   (`wipe_orphan_sidecars`).
5. **Tombstones.** Ids whose blob and sidecar are both gone leave `purged` (`core/src/index.rs`,
   `Index::forget_purged`).
6. The index is saved if any of this changed it.

Then interrupted exports are cleaned (section 10).

In format 2, unlock runs steps 1 and 2 only, against the merged index (section 20): unlisted
blobs are neither listed under `Recovered` nor wiped, and no index is saved
(`core/src/vault.rs`, `load`; `core/src/vault/repair.rs`, `repair_files`).

### Older copies: generations

Before it repairs anything, unlock checks that the vault is no older than this PC last saw it, so
that files put back from an earlier copy, to undo a deletion or a stronger setting, do not go
unnoticed (`core/src/vault/rollback.rs`; `core/src/vault.rs`, `load`). Three files carry a
`generation`, a count each write raises past both the file's and the highest this PC ever saw
(the record's `floor`, below) (`Vault::next_generation`):

- `index.bin`: in its encrypted JSON (`StoredIndex`), raised by every save (`Vault::write_index`).
  A format 2 vault keeps its index in logs and has none to check. The log of the device that created
  it is compared instead, by the number of its last frame (`Vault::creator_log`): it only grows,
  and a copy put back from earlier could hide the removal of a device. A damaged one counts up to
  the damage. The logs of the other devices are compared the same way (`Vault::check_logs`). None is
  during a re-key.
- `settings.bin`: in its encrypted JSON, raised by every save (`Vault::save_protection`). A
  missing file counts as 0; one that does not open is not compared (section 10 sets it aside).
- `vault.json`: `generation` is `{"value": n, "nonce": "<48 hex>", "tag": "<32 hex>"}`. `tag` is
  the XChaCha20-Poly1305 tag of an empty message, under the key BLAKE3 `derive_key` makes with the
  context `fortress header generation v1` from the key that opens the vault's files (during a
  re-key, the new one), with `nonce`, and with as associated data
  `fortress/header-generation/v1`, then `n` as 8 big-endian bytes, then the header without
  `generation` as `serde_json` writes it (`generation_aad`, `Header::seal_generation`). A header
  whose tag does not check counts as 0.

The record lives outside the vault folder, in `%LOCALAPPDATA%\Fortress\generations` (`core/src/config.rs`,
`generations_folder`), one file per vault named by 64 hex digits that BLAKE3 `derive_key` makes with
the context `fortress rollback record name v1` from the vault key (`RollbackRecords::path`). It
holds `{"seen": {"index": n, "settings": n, "header": n, "creatorLog": n}, "floor": {...}, "logs":
{"<device id>": n}, "proved": true}` (`Record`): `seen` is
what the vault held when last opened or written on this PC, `floor` the highest generation
of each file this PC ever saw, never lowered, `logs` the last frame seen in the log of each device but
the creator, and `proved` says that the files carry a proof (section 5). It is sealed with XChaCha20-Poly1305 under the key
derived with `fortress rollback record v1`, the file name as associated data, as a 24-byte nonce
then the sealed bytes, then protected by DPAPI for the Windows account (`RollbackRecords::save`).

A file older than `seen` refuses the unlock with a message naming it; the page then asks whether
to open the vault anyway, which a restored backup needs (`OlderCopy`, `src/server/error.rs` code
`olderCopy`). When the index is older because `index.bin` was damaged and its previous copy was
read (section 6), the message says so instead (`INDEX_DAMAGED`), and the copy is only put back as
`index.bin` once the unlock goes on (`Vault::restore_index`). Opening an older vault writes each
older file again as it is, past `floor`, the settings with the defaults when there were none
(`Vault::raise_stale`, `raise_index`, `raise_settings`, `raise_header`): so no copy taken
before, even one newer than the vault just opened, passes later. Any unlock that goes on sets
`seen` to what the vault holds and keeps `floor`. No record, or one that does not open (deleted, altered, from another account), is
no alarm: it is journaled and a new one made. A re-key gives the vault a new key and so starts a
new record. Backups (section 14) hold the generations of the moment they were made, so opening
one after the vault changed asks first.

Older Fortress versions ignore the three fields and drop them when they write the file. A file
an older version wrote then counts as 0, so the next unlock by a newer one asks before opening.

## 14. Backup folders

"Back up vault" writes a mirror that has **the same format** and opens with the same password
and recovery key (`core/src/vault/backup.rs`). It goes into the chosen folder if that holds a
`vault.json`, else into a `Fortress Vault` folder inside it (`backup_target`). A folder that
already exists is accepted only when its `index.bin` or `index.bin.bak` opens with the vault key
or, when it has neither, when every blob, sidecar and thumbnail in it does (`require_same_vault`).

For each listed file, the blob, sidecar and thumbnail are copied byte for byte unless the backup
already holds one that decrypts with the vault key (`copy_item`). A sidecar or thumbnail there that
does not decrypt is removed when the vault has none to replace it (`copy_unless_open`). Then the
index is saved there (re-encrypted, so its bytes differ from the vault's), `vault.json` and
`vault.json.bak` are written as byte copies of the vault's header, and blobs, sidecars and
thumbnails the index does not list are wiped (`back_up`, `remove_unlisted`). `exports.bin` and `settings.bin` are not
copied.

A backup made while a re-key is unfinished may hold files under both keys and has a header with
`rekey`, so it opens as in section 3. A later backup into the same folder, once the re-key
finished, replaces every file that only the old key opens.

## 15. Versioning

| Item              | Version marker                                                | Source                                                       |
| ----------------- | ------------------------------------------------------------- | ------------------------------------------------------------ |
| Vault             | `vault.json` `version`, 1, or 3 for format 2 (2 in a preview) | `core/src/vault.rs` (`FORMAT_VERSION`, `LOG_FORMAT_VERSION`) |
| Shared folder     | `vault.json` `version` 4                                      | `core/src/vault.rs` (`SHARED_FORMAT_VERSION`)                |
| Log file          | the magic `FTL1`                                              | `core/src/oplog/log.rs` (`MAGIC`)                            |
| Log frame         | version byte 1, signing domain `fortress/log-frame/v1`        | `core/src/oplog/frame.rs` (`VERSION`, `DOMAIN`)              |
| FTB1 container    | the magic `FTB1`                                              | `core/src/crypto.rs` (`BLOB_MAGIC`)                          |
| Key wrap          | the AAD string `fortress/master-key/v1`                       | `core/src/crypto.rs` (`KEY_WRAP_AAD`)                        |
| Sidecar           | `kind` + `version` 1                                          | `core/src/blob_meta.rs` (`KIND`, `VERSION`)                  |
| Export list       | `kind` + `version` 1                                          | `core/src/export_list.rs` (`KIND`, `VERSION`)                |
| Settings          | `kind` + `version` 1                                          | `core/src/vault/settings.rs` (`KIND`, `VERSION`)             |
| Share package     | the magic `FTSP` + `version` 1                                | `core/src/share.rs` (`MAGIC`, `VERSION`)                     |
| Index             | `version`, at most 2; missing means 1 (and the bare array)    | `core/src/index.rs` (`INDEX_VERSION`, `check_version`)       |
| Recovery slot     | optional; older vaults lack it                                | `core/src/vault/header.rs` (`Header`)                        |
| Re-key            | optional `rekey` object, present only while one is unfinished | `core/src/vault/header.rs` (`Rekey`)                         |
| Trash, tombstones | optional fields; older indexes lack them                      | `core/src/index.rs` (`Node`, `StoredIndex`)                  |

### Stability promise for format 1

- Every Fortress 1.x opens a format 1 vault, reads all of its files and can export them. No 1.x
  release drops that or asks you to convert a vault first.
- Format 1 stays documented here, precise enough to write an independent decryptor, so a vault
  does not depend on Fortress being available.

## 16. Decrypting a file, step by step

1. Read `vault.json` as UTF-8 JSON. Check `version == 1`.
2. Take the password slot (top-level `kdf`, `salt`, `wrappedKey`), or `recovery` with the
   canonical recovery key text (section 4).
3. Derive the wrapping key: Argon2id v0x13 of the secret's UTF-8 bytes with the slot's `salt`,
   `m = kdf.memoryKib`, `t = kdf.iterations`, `p = kdf.parallelism`, 32 bytes out.
4. Decrypt `wrappedKey.ciphertext` with XChaCha20-Poly1305 under the wrapping key, nonce
   `wrappedKey.nonce`, AAD `fortress/master-key/v1`. The result is the 32-byte master key. If the
   header has `rekey`, decrypt `rekey.nextKey` the same way under that master key: this gives the
   new master key. Then read each container below with the new key if it opens the container's
   first chunk, else with the old one (section 3).
5. Decrypt `index.bin` as an FTB1 container with the size derived from its length (section 5).
   If it fails, try `index.tmp`, then `index.bin.bak`.
6. Parse the plaintext as JSON. If it is an array, it is the node list; otherwise check that
   `version` is absent or at most 2, and take `nodes`.
7. Pick a node with `"kind":"file"`. Build its path by following `parent` up to `null`. For a
   trashed item, `parent` is `null` and `trashed.fromParent` is where it came from.
8. Open `blobs/<id>` (or `blobs/<id>.part`, section 7). Check that its length is
   `20 + size + max(1, ceil(size / 2^20)) * 16` and that it starts with `FTB1`.
9. Read the 16-byte prefix at offset 4. For `i` from 0 to `chunk_count - 1`: read
   `min(2^20, size - i * 2^20) + 16` bytes at `20 + i * (2^20 + 16)`, build the nonce and the
   AAD (with `last` = 1 only for the final `i`), and decrypt. Write out each chunk only after
   its tag checks.
10. Optionally compare BLAKE3 of the content with the node's `hash`, and set the output file's
    modification time to the node's `modified`.

For a file the index lost, derive its size from the blob length (section 5) and read its name
from `blobs/<id>.meta` (section 8).

In a vault of format 2, step 1 accepts `version` 2 and 3, and steps 5 and 6 become reading and merging
the logs (section 20); blobs are read as above. The pseudo-code below reads format 1 only.

## 17. Pseudo-code decryptor

Python, except for the two primitives it names (`argon2_hash_raw`, `xchacha20poly1305_decrypt`)
and `canonical_recovery_key` (section 4). It was run, with PyNaCl and argon2-cffi
for the primitives, against vaults this code made, one of them in an unfinished re-key.

```python
import json, math, os, re

CHUNK = 1 << 20
TAG = 16
HEADER = 20
WRAP_AAD = b"fortress/master-key/v1"

def argon2id(secret: bytes, salt: bytes, kdf) -> bytes:
    # Argon2id, version 0x13, 32-byte output, no secret key, no associated data.
    assert kdf["memoryKib"] <= 262144 and kdf["iterations"] <= 12 and kdf["parallelism"] <= 4
    return argon2_hash_raw(secret, salt, t=kdf["iterations"], m_kib=kdf["memoryKib"],
                           p=kdf["parallelism"], out_len=32, type="id", version=0x13)

def xchacha_open(key, nonce, aad, sealed) -> bytes:
    # crypto_aead_xchacha20poly1305_ietf_decrypt; sealed = ciphertext || 16-byte tag.
    return xchacha20poly1305_decrypt(key, nonce, aad, sealed)  # raises on a bad tag

def unwrap(wrapped, key) -> bytes:
    plain = xchacha_open(key, bytes(wrapped["nonce"]), WRAP_AAD, bytes(wrapped["ciphertext"]))
    assert len(plain) == 32
    return plain

def master_keys(vault_dir, secret: str, use_recovery=False) -> list:
    """The master key; during an unfinished re-key, the new one then the old one."""
    with open(os.path.join(vault_dir, "vault.json"), encoding="utf-8") as f:
        header = json.load(f)
    assert header["version"] == 1
    slot = header["recovery"] if use_recovery else header
    if use_recovery:
        secret = canonical_recovery_key(secret)
    key = unwrap(slot["wrappedKey"], argon2id(secret.encode("utf-8"), bytes(slot["salt"]), slot["kdf"]))
    if "rekey" in header:
        return [unwrap(header["rekey"]["nextKey"], key), key]
    return [key]

def chunk_count(plain_size):
    return max(1, math.ceil(plain_size / CHUNK))

def plain_size_from_length(file_size):
    body = file_size - HEADER
    assert body >= 0
    size = body - max(1, math.ceil(body / (CHUNK + TAG))) * TAG
    assert size >= 0
    return size

def decrypt_ftb1(keys, f, plain_size=None):
    """Yields authenticated plaintext chunks of an FTB1 container."""
    length = f.seek(0, os.SEEK_END)
    if plain_size is None:
        plain_size = plain_size_from_length(length)
    n = chunk_count(plain_size)
    assert length == HEADER + plain_size + n * TAG
    f.seek(0)
    assert f.read(4) == b"FTB1"
    prefix = f.read(16)

    def chunk(key, i):
        last = i == n - 1
        f.seek(HEADER + i * (CHUNK + TAG))
        sealed = f.read((plain_size - i * CHUNK if last else CHUNK) + TAG)
        aad = i.to_bytes(8, "big") + (b"\x01" if last else b"\x00")
        return xchacha_open(key, prefix + i.to_bytes(8, "big"), aad, sealed)

    key = keys[-1]
    if len(keys) > 1:
        try:
            chunk(keys[0], 0)
            key = keys[0]
        except Exception:
            pass  # not re-encrypted yet: the old key reads it
    for i in range(n):
        yield chunk(key, i)

def read_index(vault_dir, keys):
    for name in ("index.bin", "index.tmp", "index.bin.bak"):
        try:
            with open(os.path.join(vault_dir, name), "rb") as f:
                data = json.loads(b"".join(decrypt_ftb1(keys, f)))
        except Exception:
            continue
        if isinstance(data, list):
            return data
        assert data.get("version", 1) <= 2, "saved by a newer Fortress"
        return data["nodes"]
    raise ValueError("no readable index")

def safe_name(name):
    # Section 18: a name may hold characters that Windows gives a meaning in a path.
    return re.sub(r'[<>:"/\\|?*]', "_", name).rstrip(". ") or "_"

def path_of(nodes, node):
    parts, seen = [], set()
    while node is not None:
        assert node["id"] not in seen, "folders in a cycle"
        seen.add(node["id"])
        parts.append(safe_name(node["name"]))
        if "trashed" in node:
            parts.append("Trash-" + node["id"])  # its name may be taken again at the root
        node = nodes.get(node["parent"])
    return os.path.join(*reversed(parts))

def export_all(vault_dir, out_dir, secret, use_recovery=False):
    keys = master_keys(vault_dir, secret, use_recovery)
    nodes = {n["id"]: n for n in read_index(vault_dir, keys)}
    for n in nodes.values():
        if n["kind"] != "file":
            continue
        blob = os.path.join(vault_dir, "blobs", n["id"])
        if not os.path.exists(blob):
            blob += ".part"
        target = os.path.join(out_dir, path_of(nodes, n))
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with open(blob, "rb") as f, open(target, "xb") as out:  # "x": never overwrite
            for plain in decrypt_ftb1(keys, f, n["size"]):
                out.write(plain)
        os.utime(target, (n["modified"], n["modified"]))
```

## 18. Details the code does not settle

- **AEAD tag position.** The repository relies on the `chacha20poly1305` crate (0.11) to append
  the 16-byte tag after the ciphertext; no repository line spells this out. The size formulas
  (`core/src/crypto.rs`, `encrypted_size`) only fix the tag's length.
- **Lock semantics.** `vault.lock` uses Rust's `File::try_lock`; what kind of OS lock that is
  is the standard library's choice, not the code's.
- **Index consistency.** Loading the index checks only the JSON shape, the version and the id
  format (`core/src/index.rs`, `check_version`, `StoredIndex`, `NodeId`). Folders inside each
  other are the one thing repaired: walking up from each item in id order, the item where the walk
  comes back is moved to the root (`cut_loops`). Nothing checks names, that every `parent` exists,
  or that ids are unique; with a repeated id the later node wins (`From<Vec<Node>>` for `Index`).
  How Fortress shows such an index is not defined. A decryptor should guard against a missing
  parent, cycles, and names that would leave its output folder.
- **Names on disk.** A name may hold characters or be a word that Windows treats specially in a
  path (`a:b`, `CON`, a trailing dot). Fortress changes such names when it exports, and never
  overwrites a file (`core/src/exporter.rs`, `safe_name`, `reserve`). A decryptor must do the same.
- **Large integers.** `size`, `modified` and `at` are unsigned 64-bit integers (`core/src/index.rs`,
  `Node`, `NodeKind`, `Trashed`). JSON readers that use doubles lose precision above 2^53.
- **Paths in `exports.bin`.** The paths are serialized as JSON strings by `serde`'s `PathBuf`
  support; how a path that is not valid Unicode would be handled is up to `serde`, not this
  code.
- **Header backup selection.** No code chooses between `vault.json` and `vault.json.bak`
  automatically. If `vault.json` is damaged, the `.bak` is the only other copy. It normally
  holds the same bytes. It differs only when the last header write could neither update nor
  remove it, and it then opens with the earlier secrets (`core/src/vault/header.rs`,
  `update_header_copy`, `stale_header_copy`).
- **Sidecar freshness.** The sidecar keeps the name at import; whether it should follow
  renames is not handled (section 8).

## 19. Share packages: `.fortress-share`

A share package is not part of a vault. It is one file holding a selection of a vault, sealed
with a passphrase Fortress generates and shows once (`core/src/share.rs`, `SealJob`,
`new_passphrase`). The passphrase has the shape of a recovery key: 32 random bytes in Crockford
base32, 13 groups of 4 (section 4). Fortress reads it back the same way, ignoring case, spaces
and dashes, and derives the key from its **canonical text** (`canonical`). Every name cited in
this section without a file is in `core/src/share.rs`.

### Layout

| Offset             | Size           | Content                                                                             |
| ------------------ | -------------- | ----------------------------------------------------------------------------------- |
| 0                  | 4              | ASCII `FTSP` (`MAGIC`)                                                              |
| 4                  | 4              | version, little-endian `u32`, must be 1 (`VERSION`)                                 |
| 8                  | 4              | header length `h`, little-endian `u32`, at most 4096 (`MAX_HEADER_BYTES`)           |
| 12                 | `h`            | header, UTF-8 JSON (below)                                                          |
| 12 + `h`           | `manifestSize` | the manifest: one FTB1 container (section 5), at most 64 MiB (`MAX_MANIFEST_BYTES`) |
| after the manifest | one per file   | each file's content: one FTB1 container, in manifest order                          |

The file ends exactly after the last container: its length must equal
`12 + h + manifestSize + sum(encrypted size of each file)`, where the encrypted size is the
FTB1 size of section 5. A package one byte shorter or longer is refused (`check_entries`).

### Header

```json
{
  "kdf": { "memoryKib": 65536, "iterations": 3, "parallelism": 1 },
  "salt": [16 bytes as numbers],
  "key": { "nonce": [24 numbers], "ciphertext": [48 numbers] },
  "manifestSize": 1234
}
```

Unknown fields are refused (`Header`), here and in the manifest. `salt` must be 16 bytes
(`SALT_SIZE`). The **passphrase key** is Argon2id over the canonical passphrase text with `kdf`
and `salt`, as for the password (section 4). Each `kdf` value may not exceed the cost Fortress
seals with (64 MiB, 3 passes, 1 lane, `MOST_KDF`, also for a vault whose own slots cost more:
`sealing_kdf`): a package asking for more is refused before Argon2 runs (`affordable`). `key` is the **manifest key**, wrapped with the passphrase key exactly like the
master key (same AAD `fortress/master-key/v1`). A tag failure there means a wrong passphrase.

### Manifest

The manifest container, decrypted with the manifest key, holds UTF-8 JSON: an array of entries
(`Entry`, `SealedFile`). Fortress writes parents before their children; a reader does not check
this order.

```json
[
  { "path": ["Trip"], "modified": 1766000000, "file": null },
  { "path": ["Trip", "photo.jpg"], "modified": 1766000000,
    "file": { "size": 123456, "key": { "nonce": [...], "ciphertext": [...] } } }
]
```

- `path`: the names from the top of the package, 1 to 64 of them (`MAX_DEPTH`). Each must be a
  name the vault accepts (`core/src/index.rs`, `validate_name`): not empty, at most 255 bytes, not `.`
  or `..`, no leading or trailing whitespace, no `/`, `\` or control character. So no entry can
  point outside the folder it is opened into. A decryptor that writes to disk also needs the care
  of section 18, "Names on disk".
- `modified`: seconds since the Unix epoch.
- `file`: `null` for a folder. For a file, its plain `size` and its own random **file key**,
  wrapped with the passphrase key like the manifest key. Each file has its own key, so the
  containers cannot be swapped between entries without failing authentication.
- At most 100,000 entries, 200,000 names across all paths and 100,000 distinct folders
  (`within_limits`).

### Opening a package

Fortress checks the magic, the version, the header, the passphrase, the manifest and every
entry before it reads any file (`open`). It then decrypts each file container, authenticating
every chunk, into the vault's staging names (section 7). Only when every file decrypted does it
create a new folder at the top of the vault, named by the page `Shared – <date>`, then the folders
inside it, and list all the files in one index save (`Package::add_to`). If one file fails to
decrypt, every staged file is removed and nothing is listed. The package file is only read, never
changed or deleted.

While Fortress seals a package it writes `<name>.fortress-share.part` next to an empty
`<name>.fortress-share` that holds the name, and renames the first over the second once
complete. A failed seal removes both (`SealJob::run`).

## 20. Format 2: the change log

In format 2 there is no `index.bin`: each device appends what it changes to
its own log in `log/`, and the index is rebuilt at unlock by merging every log, with the same
result on every device whatever order the entries arrived in (`core/src/oplog.rs`). Blobs,
sidecars, thumbnails, `exports.bin`, `vault.lock` and the FTB1 container are as in format 1, under
the same master key. Every name cited in this section without a file is in `core/src/oplog/` or
`core/src/oplog.rs`.

### Turning it on

Setup makes a vault of format 1, then upgrades it at once (`src/server/session.rs`, `setup`); were that
to fail, the vault stays of format 1 and works. A vault of format 1 made before is upgraded when the
user asks (`upgrade`), after a question that offers a backup first.

### Backups

A backup of a vault of format 2 is as in section 14, with the logs in place of the index
(`core/src/vault/log_backup.rs`). The logs and their lengths are listed at the same moment as the
files (`backup_snapshot`, `listed_logs`); once every blob is copied, each log is copied up to that
length through a `.tmp` file (`copy_logs`), so the backup never names a file it does not hold. Then
the header is written, other logs and any `index.bin` left by a backup of format 1 are removed
(`remove_other_indexes`), and `backup.mark` is written last: BLAKE3, over the logs in the order of
their names, of each file name followed by the BLAKE3 hash of its content (`logs_mark`).

A folder is this vault's backup when a frame of one of its logs, or its index, opens with the vault
key (`holds_same_vault`, `logs_open`). The device keys are not in a backup: opened on another PC,
it gets a log of that PC's own.

`backup.mark` holds `unfinished` from before the first log is copied until the end. A backup whose
mark is missing or matches neither its logs nor its index is compared with the vault first: it is
refused when it lists a file the vault does not know, or when one of its logs is damaged or cannot
be read (`holds_more`, `merged_logs`). In both formats, a backup whose `blobs`, `thumbs` or `log`
is a link or a junction is refused (`refuse_links`).

### Re-keying

A device cannot sign the logs of the others again, so a re-key does not rewrite the logs: the vault
goes on in one new log under a new `vaultId` (`core/src/vault/log_rekey.rs`). Every frame is sealed
under key epoch 0 (`core/src/vault/log_session.rs`, `EPOCH`).

While the header holds `rekey`, every other file is written with the new key but the logs stay
under the old one (`log_key`), changes made meanwhile included. The last step of section 3 is then
(`finish_log_rekey`), with the vault closed to changes:

1. Refuse, keeping the old key, when a log cannot be read or holds a frame of a newer Fortress
   (`require_readable_logs`).
2. Write into `rekeyed/log/` the log of a new device key under a new `vaultId`, as an upgrade does,
   and read it back: it must give the index exactly (`write_genesis_log`).
3. Record that device key (section "Device ids"), and delete `index.bin.v1`, which the old key
   opens.
4. Write the header of section 3's last step, which also names the new `vaultId` and
   `genesisDevice`. **This write is the commit point.**
5. Remove `log/`, move `rekeyed/log/` in its place and remove `rekeyed/` (`replace_logs`).

At unlock, a `rekeyed/` folder holding the log of the header's `genesisDevice`, which `log/` lacks,
means that step 5 did not end: it is done then, or the unlock fails. Any other `rekeyed/` is left by
a run that stopped before step 4, and is removed (`settle_rekeyed_logs`). When step 5 fails while
the vault is open, its logs stay in use in `rekeyed/log/`, and another re-key ends step 5 before
anything else, or is refused. Unlock reads the header again once it holds the writer lock, and
refuses when another window changed it meanwhile (`require_same_header`).

The device that re-keys is the creator from then on. The other devices keep the old vault and must
join the new one.

### Header

The header of section 3 with `version` 3 and two more fields (`core/src/vault/header.rs`,
`Header`):

```json
{
  "version": 3,
  "vaultId": "<64 lowercase hex digits>",
  "genesisDevice": "<64 lowercase hex digits>",
  "kdf": {...}, "salt": [...], "wrappedKey": {...}, "recovery": {...}
}
```

- `vaultId`: 32 random bytes naming the vault, so a log can never be read as part of another
  vault (`VaultId`, `VaultId::generate`). Read back as exactly 64 lowercase hex digits
  (`core/src/crypto.rs`, `from_hex`).
- `genesisDevice`: the device id (below) of the device that created the vault. Only its log may
  open with `Genesis`, and only it may remove devices (`Origin`).

Fortress 1.0 wrote format 2 as `version` 2, behind an opt-in, and reads no log that names devices: it
would show such a vault as empty. So `version` 2 is still read, means the same, and becomes 3 at the
next unlock (`PREVIEW_LOG_FORMAT_VERSION`), which Fortress 1.0 refuses as made by a newer one.

`read_header` refuses a `version` above 3 as made by a newer Fortress (`VaultError::NewerFormat`),
a version 2 or 3 header that lacks either field, and a version 1 header that has either. Format 1 never
writes the two fields; serde skips them when absent (`skip_serializing_if`).

### Device ids and the device key store

A device id is the device's 32-byte Ed25519 public key as 64 lowercase hex digits; nothing else is
accepted (`DeviceId`, `DEVICE_ID_LENGTH`, `DeviceId::try_from`). It names the device's log file,
`log/<device id>.log` (`core/src/oplog/log.rs`, `log_path`). A file in `log/` named otherwise is
skipped (`core/src/vault/log_session.rs`, `device_of`, `read_logs`).

The device's signing key is never in the vault folder, which backups and copies take to other
machines. It is kept per OS account in `devices/<vaultId>.json` inside the folder `Fortress` under
`%LOCALAPPDATA%`, else `$XDG_CACHE_HOME`, else `~/.cache` (`core/src/config.rs`,
`DEVICES_FOLDER_NAME`, `devices_folder`, `local_folder`; `core/src/oplog/device.rs`,
`Devices::path`). It is compact JSON, written through a `.tmp` file and a rename
(`Devices::save`, `core/src/vault.rs`, `write_atomic`):

```json
{ "sealedSecret": "<hex digits>", "headSeq": 12, "headHash": "<64 hex digits>" }
```

| Field          | Meaning                                                                                                                                 |
| -------------- | --------------------------------------------------------------------------------------------------------------------------------------- |
| `sealedSecret` | the 32-byte Ed25519 secret key (seed) of this device in this vault, sealed with DPAPI for the Windows account, hex                      |
| `secret`       | the same key unsealed, in place of `sealedSecret`: written where nothing can seal it, and sealed at the next unlock where something can |
| `headSeq`      | `seq` of the last frame this device wrote to its log; 0 before the first                                                                |
| `headHash`     | the hash (below) of that frame; 64 zero digits before the first                                                                         |

Unknown fields are refused (`deny_unknown_fields`); a file that does not parse is treated as
absent (`Devices::load`). At unlock the device keeps its key only when its log is in the folder,
undamaged, and was written by it: the log ends at the recorded head, or one batch past it, when
Fortress stopped between writing a batch and recording the head (`Device::wrote`;
`core/src/vault/log_session.rs`, `Tail::kept`). It also keeps a key recorded with `headSeq` 0 when it has
no log yet, as after joining (`Vault::write_joined`). Otherwise (no key, a damaged log, or a log that
ends elsewhere, as in a copied folder or one put back from a backup) the device makes a new key
and starts a new log rather than write a second history under the same id (`Tail::fresh`). The key it
had is set apart in `devices/<vaultId>.<device id>.json` (`Devices::set_apart`), and is in use again
once the copy of the vault that holds its log is opened (`own_tail`). The
head is recorded after every batch; a failure to record it is only journaled
(`LogSession::write_batch`, `record_head`).

### The log file: FTL1

A log file is the 4 ASCII bytes `FTL1` (`46 54 4C 31`), then frames back to back, with nothing
between them and no count (`core/src/oplog/log.rs`, `MAGIC`, `append_frame`). A file that does not
start with the magic is no log; one longer than `MAX_LOG_BYTES` = 2^30 bytes (1 GiB) is not read.
Either way that log is left out of the merge, as is one that holds a frame from a newer Fortress
(below) (`read_log`, `read_log_file`; `core/src/vault/log_session.rs`, `read_logs`). A missing
file is an empty log.

### A frame

All integers are little-endian, unlike the FTB1 container (`core/src/oplog/frame.rs`,
`seal_body`, `position_bytes`).

| Offset   | Size | Content                                                                   |
| -------- | ---- | ------------------------------------------------------------------------- |
| 0        | 4    | `length`: `u32`, the number of bytes after this field                     |
| 4        | 1    | version, `VERSION` = 1                                                    |
| 5        | 4    | `epoch`: `u32`, the key epoch; always 0 so far                            |
| 9        | 8    | `seq`: `u64`, 1 for the device's first frame, then one more for each      |
| 17       | 32   | `prev`: the hash of the device's previous frame; 32 zero bytes for seq 1  |
| 49       | 24   | nonce: random, new for each frame                                         |
| 73       | `s`  | sealed body: XChaCha20-Poly1305 ciphertext of the padded body, then a tag |
| 73 + `s` | 64   | Ed25519 signature                                                         |

So `length` = 69 + `s` + 64 and a frame takes `4 + length` bytes. Bytes 4 to 48 (45 bytes) are the
**position** (`POSITION_BYTES`), bytes 4 to 72 (69 bytes) the frame **header** (`HEADER_BYTES`).
A reader refuses as damaged, before reading further, a `length` below `MIN_FRAME_BYTES` = 149
(69 + 16 + 64) or above `MAX_FRAME_BYTES` = 1 048 725 (69 + `MAX_BODY_BYTES` + 16 + 64)
(`open_frame`).

**The frame's hash** is BLAKE3 (unkeyed, 32 bytes) of all `4 + length` bytes, the length field
included (`Frame::hash`, `open_frame`). The next frame of the same log names it as `prev`.

**The padded body** is the batch JSON's length as a `u32`, the JSON, then zero bytes up to the
next multiple of `PADDING_BUCKET` = 256, so a frame's size says little about its changes
(`padded`). It may not exceed `MAX_BODY_BYTES` = 2^20 bytes: a larger batch is split over several
frames (below). A reader takes the JSON from its length and ignores the bytes after it; it does not
check that they are zeros or that the body is a multiple of 256 (`read_batch`).

**The sealing key** is the master key run through BLAKE3's key derivation with the context string
`fortress log frame v1` (`KEY_CONTEXT`): `blake3::derive_key("fortress log frame v1",
master_key)`, 32 bytes (`core/src/crypto.rs`, `MasterKey::derive`). It is used only for frames.

**The associated data** of the seal binds the vault, the device and the position:

```
aad = "fortress/log-frame/v1" (21 ASCII bytes, DOMAIN)
   || vaultId (32 raw bytes)
   || device id (its 64 lowercase hex digits as ASCII)
   || position (45 bytes: offsets 4 to 48 of the frame)
```

(`bound`). The sealed body is `body length + 16` bytes, the 16-byte Poly1305 tag last, as in
section 1. The nonce is not in the associated data; it is in the signature.

**The signature** is Ed25519 by the device's key, over the associated data above followed by the
nonce and the sealed body:

```
message = "fortress/log-frame/v1" || vaultId (32) || device id (64 ASCII) || header (69 bytes:
          offsets 4 to 72, position then nonce) || sealed body
```

(`signed`, `seal_body`). The device id from the file name gives the public key; it is checked with
`ed25519_dalek`'s `verify_strict` (`open_frame`). So a frame can be neither changed nor moved to
another vault, another device's log or another position, and only that device's key could have
made it.

**Opening a frame**, in this order (`open_frame`, `read_batch`):

1. Fewer than 4 bytes: **torn**. A `length` out of bounds: **damaged**. Fewer than `4 + length`
   bytes: **torn**.
2. A device id that is no Ed25519 key, or a bad signature: **damaged**.
3. Version byte above 1: **newer**; below 1: **damaged**.
4. The seal does not open: **damaged**.
5. The body's JSON length runs past the body: **damaged**. The JSON does not parse as a batch:
   **newer**, since only a holder of the vault key could have sealed it.
6. A change fails its check (see "Ops"): **damaged**.

### The batch

The body's JSON (`Batch`, `StoredBatch`, `Change`, `Hlc`):

```json
{
  "changes": [{ "hlc": { "millis": 1766000000000, "counter": 0 }, "op": { "op": "rename", ... } }],
  "continues": false
}
```

A **batch** is the changes of one vault action, written together. When a batch does not fit in one
frame it is halved, again and again, over consecutive frames; every frame of it but the last has
`continues` `true` (`core/src/vault/log_session.rs`, `BatchSealer::seal`). Frames of one batch are
appended one after the other, then the head is recorded (`LogSession::write_batch`).

### Reading a log

`read_log` reads the frames in order. For each, the expected position is `seq` = previous `seq` + 1
(1 for the first), `prev` = previous frame's hash (zeros for the first), and `epoch` at least the
previous frame's (`Log::next`, `check_place`). It stops at the first frame that:

- is torn: the log is marked torn, as a crash during an append leaves it;
- is newer: the **whole log** is refused (`LogError::Newer`) and left out of the merge;
- is damaged, has another `seq` ("missing"), another `prev` ("not chained to the frame before
  it"), a lower `epoch` ("sealed with an older key"), or holds a change whose stamp is not strictly
  later than the change before it in the log, this frame's or an earlier one's (`check_stamps`,
  `NOT_LATER`): the log is marked damaged at that `seq`.

The frames before the stop are kept: damage costs only what follows it. Then, while the last kept
frame has `continues` `true`, it is dropped: a batch whose closing frame never landed is no part of
the log (`drop_unfinished_batch`). Torn bytes and dropped frames lie past the end of the kept frames;
the device cuts them away (`set_len`) before its next append (`append_frame`). Logs of other devices
are never written to.

The **entries** of a log are its kept changes in order, numbered from 1 across frames: an entry's
`seq` counts changes, not frames (`core/src/vault/log_session.rs`, `entries_of`; `Entry`). Head and
frame `seq` count frames; `DeviceRemove`'s `lastSeq` counts entries.

### Ops

`op` is internally tagged by `"op"`; tags and field names are camelCase (`Op`). Unknown fields are
ignored; an unknown `op` makes the batch unparsable, so the frame counts as newer.

| `op`           | Fields                                                       | Meaning                                                                                     |
| -------------- | ------------------------------------------------------------ | ------------------------------------------------------------------------------------------- |
| `genesis`      | `vault`: the `vaultId`                                       | first entry of the creator's log                                                            |
| `deviceJoin`   | none                                                         | first entry of every other device's log                                                     |
| `deviceAdd`    | `device`: a device id, `name`: as in `deviceName`, or absent | the creator approves the device: its log may be sent on; `name` is what the author calls it |
| `deviceName`   | `name`: 1 to 64 characters, no control character             | what the device whose log holds it calls itself                                             |
| `deviceRemove` | `device`: a device id, `lastSeq`: integer                    | the device's entries numbered past `lastSeq` stop counting                                  |
| `create`       | `id`, `name`, `place`, `modified`, `kind`                    | a new item, with its first name and place                                                   |
| `rename`       | `id`, `name`                                                 | the item's name                                                                             |
| `place`        | `id`, `place`                                                | where the item is                                                                           |
| `purge`        | `ids`: array of ids, at most `MAX_PURGE_IDS` = 10 000        | items deleted for good; nothing brings them back                                            |

- `place` is `{"in":"folder","parent":<id or null>}` (`null` is the vault root) or
  `{"in":"trash","at":<seconds>,"fromParent":<id or null>}` (`Place`): one field, so a move and a
  trash made at once cannot both win. It maps to the node's `parent` and `trashed` of section 6.
- `kind` is the node kind of section 6 as a nested object: `{"kind":"folder"}` or
  `{"kind":"file","size":…,"mime":…,"taken":…,"hash":…,"zone":…}` (`core/src/index.rs`, `NodeKind`).
  `kind` and `modified` are fixed at creation: no op changes them (`core/src/oplog/diff.rs`,
  `ImmutableChange`).
- A `create` or `rename` whose name the index refuses (`validate_name`, section 6), or a `purge` of
  more than 10 000 ids, makes the frame damaged (`Op::is_valid`). Where a roster op stands is
  checked by the merge, below.

Example: `{"op":"deviceRemove","device":"<64 hex>","lastSeq":4}`.

Each vault action is logged as the ops that take the old index to the new one, in this order:
creations, renames, places, then purges of items gone and tombstones added
(`core/src/oplog/diff.rs`, `diff`). A device's first batch opens with `deviceJoin`, then its
`deviceName` when it has one (`core/src/vault/log_session.rs`, `append_after_opening`).

### Clocks: `hlc`

A stamp is a hybrid logical clock (`core/src/oplog/hlc.rs`, `Hlc`): `millis` (`u64`, wall-clock
milliseconds since the Unix epoch) and `counter` (`u32`). Stamps compare by `millis`, then
`counter`.

- Each change takes `tick`: `(now, 0)` when the wall clock `now` is past the latest stamp, else the
  latest stamp with `counter` + 1; after a full counter, `millis` + 1 and 0 (`Hlc::tick`).
- At unlock the latest stamp is the highest of every log's stamps that is at most
  `now + MAX_DRIFT_MILLIS`, where `MAX_DRIFT_MILLIS` = 300 000 (5 minutes), and of this device's
  own last stamp. A stamp further ahead moves no clock, so a bad or hostile log cannot pin or
  exhaust it; each log holding one is journaled (`Hlc::observe`;
  `core/src/vault/log_session.rs`, `clock_after`, `Vault::open_logs`).

### Who counts: the roster

Only entries of logs that count are applied (`core/src/oplog/roster.rs`, `counted`, `members`):

- The log of the device named `genesisDevice` counts when its entry 1 is `genesis` naming the
  header's `vaultId`.
- Any other log counts when its entry 1 is `deviceJoin`.
- A log holding `genesis` or `deviceJoin` past entry 1 is damaged: none of it counts.

Whoever has the vault folder and the password can write a log there, so no approval is needed for a
log in the folder to count. An approval decides which logs travel between devices: a device is
**approved** when the creator's log, if it counts, holds a `deviceAdd` naming it and no
`deviceRemove` that counts names it, in any order (`Roster::standing`). A removal is final: at its next unlock a
removed device takes a new id, which waits for an approval (`Vault::open_logs`). A device's name is
the one with the latest stamp among the `deviceName`s of its log that count and the `name`s that a
`deviceAdd` in the log of the creator or of an approved device gives it (`Roster::name`). A
`deviceAdd` outside the creator's log approves nothing. Fortress 1.3.0 and earlier ignore its `name`.

While the creator's log is missing or damaged, a removal may be lost: no device then counts as
approved, and a device starts a new log rather than add to one that may be cut. When that log is there
but cannot be read, or is from a newer Fortress, the unlock fails (`require_creator_log`). A
creator's log cut exactly at the end of a frame, or replaced by an older copy, reads as whole: a sync
must remember where the creator's log ended when it last saw it. A device is not removed while its
own log is damaged or cannot be read, as the cut would lose the entries that are not seen.

The creator, and any device its log holds a `deviceAdd` for, remove a device (`cuts`): when the
creator's log counts, each `deviceRemove` in one of their logs cuts the named device's entries
numbered past `lastSeq`; two removals of one device keep the lower number. A `deviceRemove` in any
other log is ignored, and so is one naming the creator. A removal also stops counting when it is
itself past a cut the creator made, and only then: two devices that remove each other are both out,
whatever the order the logs arrive in. A stolen device can thus remove the others, but not the
creator, until the creator removes it. When the creator device is lost, a re-key on another device
makes that one the creator.

Fortress 1.3.0 and earlier ignore a `deviceRemove` outside the creator's log: they go on syncing with
the removed device until they are updated.

### The merge

`merge` (`core/src/oplog/merge.rs`) gives the index for a set of entries, in any order, with
repeats, on a device whose wall clock reads `now`:

1. **Order.** Sort every entry by, in turn (`merge`, `rank`):
   1. `create` before any other op, so every edit finds its item;
   2. within each, entries stamped later than `now + MAX_DRIFT_MILLIS` before the others; roster
      ops (`genesis` and those that start with `device`) are never held back this way;
   3. the stamp, then the device id (as text);
   4. the entry's `seq`, then the op itself (Rust's derived order of `Op`), which only a device
      that forked its log can need.

   Then drop entries equal in every field. No entry is dropped for its stamp: one far ahead is only
   applied before the rest, so a device whose clock is set ahead loses every conflict until the
   clock reaches its stamps.

2. **Roster.** Keep only the entries that count (above).
3. **Replay**, in that order (`replay`). A `create` adds the item unless its id already exists (the
   first wins). A `rename` or `place` of an existing item sets that field and records the entry's
   stamp; one of an unknown item is ignored. So each field ends with the value of the last entry
   applied: **per-field last-writer-wins** by (stamp, device id). A `purge` adds its ids to the
   tombstones. Roster ops change nothing here.
4. **Purges win.** Every item a `purge` names is removed, whatever came after.
5. **Orphans.** An item in a folder that is missing or is not a folder goes to the Trash, with `at`
   = its place stamp's `millis` / 1000 and `fromParent` `null` (`rehome_orphans`).
6. **Loops.** While some folders form a loop through their parents, the one whose place has the
   highest (stamp, device id) moves to the root (`cut_loops`).
7. **Names.** In each folder, among items outside the Trash, sorted by name stamp then id, the
   first to hold a name (compared by lowercase form) keeps it; each later one takes the first free
   `name (2)`, `name (3)`, … the index would give it (`settled_names`, `core/src/index.rs`,
   `numbered_name`).

The result is the index of section 6, with the purged ids as tombstones (`Index::from_parts`). It
is held in memory only; nothing writes `index.bin` in format 2.

### Sync between devices

Devices exchange logs and blobs over QUIC (iroh 1.x), each known by the Ed25519 key of its log: the
TLS handshake proves the key on both sides (`sync/src/lib.rs`). A device is found by its id through
the relays, the public ones of n0 or the one `config.json` holds for the vault folder
(`syncRelays`). A device answers only
those that count as the creator or as approved (`Vault::may_sync_with`), asked again at each request.

ALPN `fortress/sync/1` (`sync/src/wire.rs`). Each request is one bidirectional stream: a JSON object
of at most 4096 bytes, then the end of the stream. The answer is any number of bytes 2 ("wait", one
about every 10 s), then 0 and the content, or 1 and why it was refused (at most 1200 bytes).

| `ask`        | Fields                          | Answer                                                   |
| ------------ | ------------------------------- | -------------------------------------------------------- |
| `logEnds`    | none                            | JSON list of where each log ends: device, seq, hash      |
| `logPart`    | `after`: where the asker's ends | the frames that follow, whole batches                    |
| `blobPart`   | `id`, `offset`                  | encrypted bytes of the blob from `offset`, at most 8 MiB |
| `fetchLogs`  | none                            | empty, once the asked device fetched the asker's logs    |
| `fetchFiles` | none                            | empty, once the asked device fetched the files it lacks  |

The device that connects leads: it fetches logs, asks for `fetchLogs`, fetches logs again, then both
fetch files, and it exchanges the logs again every 30 s until they are done; the led device may not ask for a fetch. A device fetches files from one other at a time:
asked meanwhile, it answers at once and fetches the rest at a later sync. Frames are verified as in "Reading a log"
before they are appended (`receive_log_part`). A blob grows in `blobs/<id>.incoming` and is renamed
only once its whole content decrypts and matches its hash (`receive_blob_part`), so a cut transfer
goes on where it stopped. Silence of 45 s ends a connection.

### Adding a device

The creator makes a code (`sync/src/pairing.rs`): `fortress1-`, then in hex its device id (32 bytes),
a random secret (16), the length of its relay's address (1) and that address, then for each of up to
8 IP addresses its length (4 or 16), its bytes and its port (2, big-endian). It works once, for ten
minutes, while the vault is unlocked, and is kept in memory only.

Until a device uses it, the creator announces the code with the DNS-SD of Windows (`src/nearby.rs`,
`win/src/nearby.rs`), as `fortress-<8 hex>._fortress._udp.local`, with the properties `name` (15
characters at most) and `code0`, `code1`... (the code, in parts of 200 characters). The port means
nothing: the addresses are in the code. Everything there is public to the local network.

The new device makes its key and connects with ALPN `fortress/pair/1`, framed as above:

1. `hello` with `secret` (hex), `name` and `commitment`: the hex of BLAKE3 in key derivation mode,
   context `fortress pairing commitment v1`, over a random 16-byte nonce. A wrong, used or expired
   secret is refused. The answer is a random 16-byte nonce of the creator.
2. `reveal` with `nonce` (hex), which must match the commitment. Both devices then know a number, which the new one shows:
   the first 8 bytes of BLAKE3 in key derivation mode, context `fortress pairing number v1`, over
   the creator's id and the new device's id (64 hex digits each), the secret, the creator's nonce
   and the new device's, read as a little-endian `u64`, modulo 1 000 000. The ids are those the
   handshake proved. Each side is bound to its part before it knows the other's, so a device between
   the two, even one that altered the code, has one chance in a million to have the same number.
3. `files`, answered once the user typed the number on the creator (the third wrong one ends the
   code; the first device to use a code is the only one), which then writes the
   `deviceAdd` (`Vault::let_in`): the length of `vault.json` (4 bytes, big-endian), `vault.json`, and
   the creator's log.

The new device takes 256 MiB at most, asks the user to confirm, then writes its vault and closes the
connection with code 0. When it closes with
another code, does not confirm within 15 minutes, or the user cancels on the creator, or the files
could not be sent, the creator closes the connection and removes it again (`bring_in`). The new
device writes nothing once the connection is closed.

The new device refuses a `vault.json` whose `genesisDevice` is not the device it connected to, and
makes the folder with the header last (`Vault::write_joined`). It got nothing that opens the vault:
the user types the password on it.

### Upgrading from format 1

`Vault::upgrade` (`core/src/vault/migrate.rs`), on an unlocked vault of format 1:

1. Refuse when the vault is already of format 2, a re-key is unfinished, or the export list is not
   known to be empty (`require_upgradable`), or when no device key folder is configured
   (`Vault::devices`).
2. Refuse when `vault.json` on disk is no longer of format 1 (`header_is_format_1`), then remove
   any `log/` folder: format 1 never reads it, so it is left by an interrupted upgrade
   (`write_log`).
3. Make a new `vaultId` and a new device key, and write this device's log: `genesis` in a batch of
   its own, then the device's name, then the ops that recreate the index in batches of at most `UPGRADE_BATCH_OPS` = 256
   ops, so a damaged frame loses only the items after it (`core/src/vault/log_session.rs`,
   `write_genesis_log`).
4. Read the logs back as an unlock would; refuse unless the merge gives back the index exactly.
5. Copy `index.bin` to `index.bin.v1`, flushed to disk (`keep_format_1_index`).
6. Record this device's key and head in the device key store (`LogSession::save_device`); a failure
   stops the upgrade. A crash after this step leaves a key no vault uses.
7. Rewrite `vault.json` (and its copy, section 3) as version 3 with `vaultId` and this device as
   `genesisDevice`, keeping the key slots and flags (`write_upgraded_header`). **This write is the
   commit point:** before it the folder is a vault of format 1, which never reads `log/`; after it,
   one of format 2, which never reads `index.bin`.
8. Remove `index.tmp`, `index.bin.bak` and `index.bin` (`remove_format_1_index`).

`index.bin.v1` stays, unread: it is the way back to format 1. Put it back as
`index.bin`, and return `vault.json` and `vault.json.bak` to version 1 without `vaultId` and
`genesisDevice`.

## 21. Records: passwords, stars and tags

A record is a file node of its own type, at the vault root, that Fortress never shows as an item
(`core/src/index.rs`, `RecordKind`, `Node::is_record`; `core/src/vault/records.rs`). Its name is its id.
Its blob holds UTF-8 JSON followed by spaces, up to a multiple of 4096 bytes, so its size tells
little about its content. One over 8 MiB is not read. In every other way it is a file: it is backed up,
re-keyed, checked and synced like the rest, in both formats. A type that starts with
`application/vnd.fortress.` and is not in this table is hidden too, and kept.

| `mime`                           | Content                                    | Source                     |
| -------------------------------- | ------------------------------------------ | -------------------------- |
| `application/vnd.fortress.marks` | the stars, tags and folder colors of items | `core/src/vault/marks.rs`  |
| `application/vnd.fortress.login` | one login                                  | `core/src/vault/logins.rs` |
| `application/vnd.fortress.share` | how a shared folder opens (section 22)     | `core/src/vault/shares.rs` |

A record is never changed in place: a new one is written, then those it merges are deleted for good,
but one: the newest that is at least a day old, or the oldest when none is (`replaceable`). Were this
device lost before the new record reached the others, they would still have that one. A record that
cannot be parsed, or whose `version` is newer, is neither used nor deleted. Two devices that change the same thing apart leave two records. A reader merges all records of
the marks, and all login records with the same `id`: each value is stored as `{"at": <milliseconds
since the epoch>, "value": ...}`, the one with the greater `at` wins, and the greater value when both
are equal (`core/src/vault/stamped.rs`, `Stamped`). An `at` after the year 2200 counts as 0. The next change writes the merged record.

A login record is `{"version": 1, "id": "<32 hex digits>", "fields": {...}, "past": [...]}`. `id` names
the login, not the record. `fields` maps `title`, `username`, `password`, `website`, `notes` and `otp` to
stamped texts; an empty text is a field that was cleared. `otp` is a Base32 secret or an
`otpauth://totp/` address (`core/src/otp.rs`, RFC 6238). `past` holds up to 10 stamped passwords the
login had before, newest first; a password that lost a merge goes there.

## 22. Shared folders: `shared/<id>`

A folder shared between people is a vault of format 2 of its own, with its own keys, logs and
blobs. Its people hold no key of the vault it is listed in. It is at
`shared/<vaultId of the folder>/Fortress Vault/` inside the user's vault, and at the same place in a
backup (`core/src/vault/shares.rs`, `share_location`). Everything in section 20 holds for it, but
what follows.

### The record that opens it

Each copy of a shared folder is opened by a secret of its own, 32 random bytes in hex, used as the
password of its `vault.json`, with Argon2id at 1 MiB and one pass (`SHARED_KDF`), as nobody can guess
it. The secret is in a record of the user's vault (section 21):
`{"version": 1, "folder": <vaultId>, "device": <device id>, "secret": <64 hex digits>, "name": <text>}`.
`device` is the device that takes part in the folder. The user's other PCs receive this record but not
the folder: each is invited on its own and adds its own record.

### Keys

A shared folder has one key at first, and one more each time someone is removed; what was written
before stays under its key. In `vault.json`, whose `version` is 4:

- the password slot holds the **home key**: random, made for this copy, never sent. It seals what
  only this copy keeps, such as `settings.bin`, and the generation of the header;
- `folderKeys` is the list of the folder's keys in the order they came, 1000 at most, each wrapped
  by the home key as a master key is by the password (section 4);
- there is no recovery slot, and a shared folder is not re-keyed.

The name of a key is the hex of BLAKE3 in key derivation mode, context
`fortress shared folder key name v1`, over the key (`MasterKey::folder_key_name`). What is written
is sealed with the key that the `keyChange` with the highest `turn`, of an author who was not removed,
names; the first key when there is none. A reader tries every key it has.

### Ops of shared folders

These appear only in the logs of shared folders (`core/src/oplog.rs`, `Op`):

| `op`         | Fields                                         | Meaning                                                 |
| ------------ | ---------------------------------------------- | ------------------------------------------------------- |
| `grant`      | `device`, `role`, `afterSeq`, `turn`: integers | from its entry `afterSeq` + 1 on, the device has `role` |
| `keyChange`  | `name`: of the key, `turn`, `without`: ids     | the new key, and the removed devices its author knew of |
| `folderName` | `name`                                         | what the folder is called                               |

`role` is `viewer`, `editor` or `owner`. The change with the highest `turn` wins, not the latest
clock, so a clock set ahead does not win for ever; for one `turn`, that of the device that made the
folder wins. An author takes the highest `turn` it saw plus one, so a `turn` above the number of `grant`
and `keyChange` entries of the owners counts as 0. Of the `keyChange` entries of any other owner, only
the first 100 count.

### Who may do what

Its people do not all trust each other, so every device works out from the signed entries which of
them count (`core/src/oplog/members.rs`, `Members`), and all get the same answer whatever order the
entries arrived in. An entry counts when its author had the role for it at that point of its log:

| Role     | Its entries that count                                                                                  |
| -------- | ------------------------------------------------------------------------------------------------------- |
| any      | `deviceJoin`, `deviceName`                                                                              |
| `editor` | the above, `create`, `rename`, `place`                                                                  |
| `owner`  | the above, `purge`, `folderName`, `keyChange`, and `grant` and `deviceRemove` of those who are no owner |

- The device that made the folder (`genesisDevice`) owns it for good, and it alone names other owners,
  takes that role back or removes them.
- `deviceAdd` never counts here: a `grant` lets a device in. A removal is final.
- The last 16 hex digits of an item's id are the first 8 bytes of BLAKE3 in key derivation mode, context
  `fortress shared item maker v1`, over the device id then the first 16 digits (`NodeId::is_made_by`).
  A `create` whose id was made by another device does not count, so nobody can take the id of
  someone else's item.
- A `create` of a file without its `hash`, or of a record, does not count.
- A device takes at most 64 MiB and 200,000 entries from the log of someone who was ever an editor or
  an owner, and 1 MiB and 1,000 entries from that of anyone else.
- An item more than 64 folders deep goes to the root with all it holds, and a date past the year 9999
  is taken as its last second.

A removal and the new key's name are one batch, sealed with the former key. When a removal and a new
key were made apart, a `keyChange` whose `without` lacks a removed device is followed by another
(`Vault::renew_folder_key`).

### Sync of shared folders

Each open folder is on the network with the key of its own device. Its people sync as in section 20,
with one more request: `folderKeys`, without fields, answered with every key the asked device has, 32
bytes each, one after the other. Like the others it is answered only to those who take part, asked
again at each request. A key received is kept only once a `keyChange` that counts names it.

### Inviting someone

As in "Adding a device", with these differences (`sync/src/pairing.rs`, `Kind::Folder`): the code
starts with `fortressfolder1-`, the ALPN is `fortress/share/1`, and nothing is announced on the local
network. Any owner can invite. `files` is answered with the length of a JSON object (4 bytes,
big-endian) and that object, `{"vault": <vaultId>, "genesis": <device id>}`, the length of the keys and the keys,
then the log of the device that made the folder. The host writes a `grant` with the chosen role just
before. The new device refuses a folder whose log does not make the host an owner
(`Vault::write_shared`).

Keys therefore travel, unlike those of a vault: only inside a connection whose two ends proved
their device keys, after the 6 digits were typed.
