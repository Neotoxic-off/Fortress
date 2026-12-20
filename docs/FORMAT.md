# Fortress on-disk format

This document describes the files Fortress keeps in a vault folder, byte by byte where it
matters. It is written so that someone could build an independent decryptor in another
language from it alone. Every fact cites the code it comes from (`file:line`). The files
`src/importer.rs`, `src/exporter.rs`, `src/share.rs`, `src/server.rs` and `src/server/` change often, so they
are cited by function name. Where the code does not settle a detail, this document says so.

Format version described: **vault format 1** (`src/vault.rs:44`).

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

## 1. Primitives

| What           | Value                                                                      | Source                                                        |
| -------------- | -------------------------------------------------------------------------- | ------------------------------------------------------------- |
| Key derivation | Argon2id, version 0x13 (19), 32-byte output, no secret, no associated data | `src/crypto.rs:93-103`                                        |
| AEAD           | XChaCha20-Poly1305: 32-byte key, 24-byte nonce, 16-byte tag                | `src/crypto.rs:14`, `src/crypto.rs:20`, `src/crypto.rs:65-67` |
| Master key     | 32 random bytes from the system generator                                  | `src/crypto.rs:52-57`, `src/crypto.rs:32-34`                  |
| Byte order     | Big-endian for every binary integer (chunk index in nonces and AAD)        | `src/crypto.rs:167`, `src/crypto.rs:173`                      |
| Text encoding  | All JSON is UTF-8, written by `serde_json`                                 | `src/vault/header.rs:102`, `src/vault.rs:231`                 |
| Times          | Whole seconds since the Unix epoch, as JSON integers                       | `src/vault.rs:176-183`, `src/index.rs:67-68`                  |

The AEAD tag placement (ciphertext followed by its 16-byte tag, in one byte string) comes from
the `chacha20poly1305` crate's `Aead::encrypt`, which the code calls at `src/crypto.rs:115-122`
and `src/crypto.rs:210-218`. This is the standard XChaCha20-Poly1305 construction (for example
libsodium's `crypto_aead_xchacha20poly1305_ietf_*`). The repository code does not spell out
the tag position itself; it relies on the crate. The size formulas in the code assume exactly
16 extra bytes per sealed message (`src/crypto.rs:160-162`).

### Ids

Every item in the vault has an id: 16 random bytes written as 32 lowercase hex digits
(`src/index.rs:10`, `src/index.rs:18-20`, `src/crypto.rs:36-48`). An id read back must be
exactly 32 characters of `0-9a-f`, or it is refused (`src/index.rs:30-41`). The same id names
the item's blob, sidecar and thumbnail files (`src/vault.rs:349-363`).

## 2. Folder layout

The vault folder is the `Fortress Vault` folder inside the location the user chose
(`src/config.rs:17`, `src/config.rs:261-263`). Creating a vault makes `blobs/` and `thumbs/`,
takes the lock, then writes the index and then the header (`src/vault.rs:408-418`).

```
Fortress Vault/
  vault.json            header: format version and key slots (plain JSON)
  vault.json.bak        byte copy of vault.json
  index.bin             encrypted index (FTB1 container holding JSON)
  index.bin.bak         previous save of index.bin
  exports.bin           encrypted list of exports in progress (optional)
  exports.bin.bad       a damaged exports.bin set aside (optional)
  vault.lock            empty file, locked while a window has the vault open
  blobs/
    <id>                one encrypted file (FTB1)
    <id>.meta           encrypted sidecar: the file's name, type, date, size
    <id>.part           a blob being written, not yet committed
  thumbs/
    <id>                encrypted JPEG thumbnail (FTB1)
```

| Name              | Source                               |
| ----------------- | ------------------------------------ |
| `vault.json`      | `src/vault.rs:33`                    |
| `index.bin`       | `src/vault.rs:34`                    |
| `vault.lock`      | `src/vault.rs:35`                    |
| `blobs/`          | `src/vault.rs:36`                    |
| `.part`           | `src/vault.rs:38`                    |
| `.meta`           | `src/vault.rs:40`                    |
| `thumbs/`         | `src/vault.rs:42`                    |
| `exports.bin`     | `src/vault/pending_exports.rs:16`    |
| `<name>.bak`      | `src/vault.rs:197-201`               |
| `exports.bin.bad` | `src/vault/pending_exports.rs:20-30` |

A folder holds a vault when `vault.json` is a file (`src/vault.rs:331-333`).

## 3. The header: `vault.json`

`vault.json` is **not encrypted**. It is pretty-printed JSON (`serde_json::to_vec_pretty`,
`src/vault/header.rs:102`). Its shape comes from the `Header` and `KeySlot` structs
(`src/vault/header.rs:23-41`), the `KdfParams` struct (`src/crypto.rs:69-75`) and the
`WrappedKey` struct (`src/crypto.rs:107-111`).

The password slot is **flattened** into the top level (`src/vault/header.rs:27-28`). The
recovery slot is a nested object, absent in vaults made before recovery keys existed
(`src/vault/header.rs:29-31`).

```json
{
  "version": 1,
  "kdf": { "memoryKib": 65536, "iterations": 3, "parallelism": 1 },
  "salt": [16 integers 0-255],
  "wrappedKey": {
    "nonce": [24 integers 0-255],
    "ciphertext": [48 integers 0-255]
  },
  "recovery": {
    "kdf": { "memoryKib": 65536, "iterations": 3, "parallelism": 1 },
    "salt": [16 integers 0-255],
    "wrappedKey": { "nonce": [...24], "ciphertext": [...48] }
  }
}
```

| Field                   | Type                 | Meaning                                                       | Source                                                                     |
| ----------------------- | -------------------- | ------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `version`               | integer              | Format version; only `1` is accepted                          | `src/vault/header.rs:26`, `src/vault/header.rs:160-165`, `src/vault.rs:44` |
| `kdf.memoryKib`         | integer              | Argon2 memory cost in KiB                                     | `src/crypto.rs:70-72`                                                      |
| `kdf.iterations`        | integer              | Argon2 time cost (passes)                                     | `src/crypto.rs:73`                                                         |
| `kdf.parallelism`       | integer              | Argon2 lanes                                                  | `src/crypto.rs:74`                                                         |
| `salt`                  | array of byte values | 16 random bytes, new for every slot written                   | `src/vault/header.rs:45-50`                                                |
| `wrappedKey.nonce`      | array of byte values | 24 random bytes                                               | `src/crypto.rs:114`, `src/crypto.rs:124-127`                               |
| `wrappedKey.ciphertext` | array of byte values | the 32-byte master key sealed, plus its 16-byte tag: 48 bytes | `src/crypto.rs:115-123`                                                    |
| `recovery`              | object or absent     | the same three fields for the recovery key                    | `src/vault/header.rs:29-31`                                                |

**Byte arrays are JSON arrays of integers**, one per byte. That is `serde_json`'s default
encoding of `Vec<u8>`; the structs carry no `serde(with = ...)` attribute that would change it
(`src/crypto.rs:107-111`, `src/vault/header.rs:35-41`).

**KDF parameters.** New slots use `memoryKib` 65536 (64 MiB), `iterations` 3, `parallelism` 1
(`src/crypto.rs:79-83`, `src/main.rs:82`). Each slot stores its own parameters and is opened
with them (`src/vault/header.rs:55-58`). Fortress refuses parameters above `memoryKib`
1048576, `iterations` 32 or `parallelism` 16 (`src/crypto.rs:28-30`, `src/crypto.rs:87-92`).

**Unknown fields.** No `deny_unknown_fields` attribute is set on `Header` or `KeySlot`
(`src/vault/header.rs:23-41`), so `serde` ignores extra fields when reading.

**When it is written.** Creating a vault, changing the password, replacing the recovery key
and recovering the password each rewrite the whole header (`src/vault/header.rs:175-248`).
Changing the password re-wraps the **same** master key; no blob is re-encrypted
(`src/vault/header.rs:198-212`).

### `vault.json.bak`

Every header write first writes `vault.json`, then writes the same bytes to `vault.json.bak`.
If the copy cannot be updated it is removed, so it never keeps an old secret working
(`src/vault/header.rs:77-84`, `src/vault/header.rs:101-110`). At unlock, a copy that differs
from `vault.json` is overwritten with `vault.json`'s bytes (`src/vault/header.rs:117-133`,
`src/vault.rs:435-437`). Fortress never reads `vault.json.bak` to unlock: it is a copy for
manual repair (a test restores the header from it by hand, `src/vault/header.rs:361-362`). It
has the same format as `vault.json`.

## 4. Unwrapping the master key

The master key is the one key that encrypts every FTB1 container in the vault
(`src/crypto.rs:50-52`). Each key slot holds it wrapped by a key derived from a secret.

### From the password

1. Read `vault.json`. Check `version == 1` (`src/vault/header.rs:152-167`).
2. Derive the wrapping key: Argon2id v0x13 with the slot's `memoryKib`, `iterations` and
   `parallelism`, output length 32, salt = the slot's 16 `salt` bytes, password = **the UTF-8
   bytes of the password exactly as typed** (`src/crypto.rs:86-105`). No Unicode
   normalization or trimming is applied anywhere on the way (`src/crypto.rs:102`; the
   `unlock` handler in `src/server/session.rs` passes the request string unchanged).
3. Decrypt `wrappedKey.ciphertext` with XChaCha20-Poly1305: key = the derived key, nonce = the
   24 `wrappedKey.nonce` bytes, associated data = the 22 ASCII bytes
   `fortress/master-key/v1` (`src/crypto.rs:24`, `src/crypto.rs:131-147`).
4. The result must be exactly 32 bytes; that is the master key (`src/crypto.rs:148-153`).
   A tag failure means a wrong password or an altered slot (`src/vault/header.rs:57`).

The password slot is the top-level `kdf`, `salt` and `wrappedKey` (`src/vault/header.rs:170-172`).

### From the recovery key

The recovery slot is `recovery` (`src/vault/header.rs:238-243`). The steps are the same as for
the password, with one difference: **the Argon2 input is the canonical text of the recovery
key**, not its raw bytes (`src/vault/header.rs:194-195`, `src/vault/header.rs:234`,
`src/recovery.rs:36-37`).

The recovery key is 32 random bytes (`src/recovery.rs:11`, `src/recovery.rs:19-21`) written in
Crockford base32:

- Alphabet: `0123456789ABCDEFGHJKMNPQRSTVWXYZ` (`src/recovery.rs:10`).
- 52 symbols of 5 bits each, read from the bytes most significant bit first; the 4 bits past
  the 256th are zero (`src/recovery.rs:12`, `src/recovery.rs:23-34`, `src/recovery.rs:1-2`).
- Groups of 4 symbols joined by `-`: 13 groups, 64 characters, uppercase
  (`src/recovery.rs:13`, `src/recovery.rs:37-48`).

Example of the shape: `0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ-0123-4567-89AB-CDEF-GHJ0`
(`src/recovery.rs:114`).

To turn what a user typed into the canonical text, as Fortress does
(`src/recovery.rs:89-105`, `src/vault/header.rs:234`):

1. Drop whitespace and `-` (`src/recovery.rs:50-52`). Exactly 52 characters must remain
   (`src/recovery.rs:91-99`).
2. Uppercase each character; read `O` as `0`, and `I` or `L` as `1`
   (`src/recovery.rs:54-70`). Any other character outside the alphabet is refused.
3. Decode the 52 symbols to 32 bytes; the 4 trailing bits must be zero
   (`src/recovery.rs:72-87`).
4. Re-encode those bytes as above. The result is the Argon2 password input.

## 5. The encrypted container: FTB1

Every encrypted file in the vault uses this one container: the index, file blobs, sidecars,
thumbnails and the export list (`src/vault.rs:230-233`, `src/vault.rs:287-315`,
`src/blob_meta.rs:30-38`, `src/vault.rs:769`, `src/export_list.rs:65-73`). The key is always
the master key.

### Layout

| Offset | Size | Content                                 | Source                                       |
| ------ | ---- | --------------------------------------- | -------------------------------------------- |
| 0      | 4    | ASCII `FTB1` (`46 54 42 31`)            | `src/crypto.rs:22`, `src/crypto.rs:190`      |
| 4      | 16   | nonce prefix: random, one per container | `src/crypto.rs:21`, `src/crypto.rs:189-191`  |
| 20     | ...  | chunks, back to back, no separators     | `src/crypto.rs:220`, `src/crypto.rs:283-285` |

The header is 20 bytes (`src/crypto.rs:23`). There is no length field, no chunk count and no
version byte other than the magic.

### Chunks

- The plaintext is cut into chunks of `CHUNK_SIZE` = 1 048 576 bytes (2^20)
  (`src/crypto.rs:18`). Every chunk but the last holds exactly that many bytes; the last
  holds 0 to 2^20 bytes (`src/crypto.rs:202-209`).
- There is always at least one chunk. An empty plaintext is one empty last chunk
  (`src/crypto.rs:156-158`, `src/crypto.rs:330-332`). A plaintext that is an exact multiple of
  2^20 ends with a full chunk flagged last; no empty chunk is added after it
  (`src/crypto.rs:333-335`, `src/vault.rs:294-308`).
- Chunk count = `max(1, ceil(plain_size / 2^20))` (`src/crypto.rs:156-158`).
- Each chunk is stored as its ciphertext followed by its 16-byte tag, so a sealed chunk is
  `plain_len + 16` bytes (`src/crypto.rs:20`, `src/crypto.rs:286`).
- Chunk `i` starts at byte `20 + i * (2^20 + 16)` (`src/crypto.rs:283-285`).

### Nonce of chunk `i` (24 bytes)

```
nonce = prefix (16 bytes) || i as unsigned 64-bit big-endian (8 bytes)
```

(`src/crypto.rs:164-169`). The first chunk is index 0 (`src/crypto.rs:196`).

### Associated data of chunk `i` (9 bytes)

```
aad = i as unsigned 64-bit big-endian (8 bytes) || last (1 byte: 0x01 for the last chunk, else 0x00)
```

(`src/crypto.rs:171-176`). When reading, `last` is true exactly for index `chunk_count - 1`
(`src/crypto.rs:277`).

### Sizes

```
file_size = 20 + plain_size + chunk_count(plain_size) * 16
```

(`src/crypto.rs:160-162`). Examples: 0 plain bytes give 36 bytes; 1 byte gives 37;
2^20 bytes give 1 048 612; 2^20 + 1 bytes give 1 048 629.

**When the plain size is known** (file blobs: the index stores it), the reader refuses a file
whose length differs from the formula (`src/crypto.rs:246-251`).

**When it is not** (index, sidecar, thumbnail, export list), it is derived from the file
length (`src/crypto.rs:339-346`, mirrored by `src/repair.rs:17-22`):

```
body        = file_size - 20                      (fail if negative)
chunk_count = max(1, ceil(body / (2^20 + 16)))
plain_size  = body - chunk_count * 16             (fail if negative)
```

The reader then re-checks the length with the formula above (`src/crypto.rs:347`), which
rejects lengths that no plaintext size produces.

### What is detected

| Change                                 | Why it fails                                                                 | Source                                                |
| -------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| Any flipped bit                        | Poly1305 tag of that chunk fails                                             | `src/crypto.rs:288-296`, test `src/crypto.rs:404-412` |
| Wrong key                              | every tag fails                                                              | test `src/crypto.rs:397-402`                          |
| Chunks reordered                       | index is in the nonce and in the AAD                                         | `src/crypto.rs:164-176`                               |
| Chunk moved from another container     | other container has another random prefix                                    | `src/crypto.rs:189`, `src/crypto.rs:1-7`              |
| Truncation at a chunk boundary         | the new final chunk was sealed with `last = 0`, so its AAD no longer matches | `src/crypto.rs:277`, test `src/crypto.rs:414-421`     |
| Truncation or extension of a file blob | length differs from the size the index stores                                | `src/crypto.rs:246-251`                               |
| Wrong magic                            | refused before decryption                                                    | `src/crypto.rs:253-257`                               |

A decryptor must authenticate a chunk before it uses its bytes. Fortress authenticates every
chunk of a new blob before it deletes the original (`src/crypto.rs:318-324`,
`src/vault.rs:618-620`).

## 6. The index: `index.bin`

`index.bin` is an FTB1 container (section 5) whose plaintext is compact UTF-8 JSON
(`serde_json::to_vec`, `src/vault.rs:230-234`; read back at `src/vault.rs:264-271`). Its
`version` field says which format wrote it (see "Version" below).

### Top-level shape

```json
{"version":2,"nodes":[ <node>, ... ],"purged":[ "<id>", ... ]}
```

(`src/index.rs:231-241`, `src/index.rs:255-262`). Nodes are written in ascending id order and
tombstones in ascending order, because both come from sorted maps (`src/index.rs:225-228`).
`purged` may be missing; it then defaults to empty (`src/index.rs:237`). An older shape is
also accepted: a bare JSON array of nodes, with no tombstones (`src/index.rs:231`,
`src/index.rs:240`, test `src/index.rs:1228-1234`).

### Version

`version` is an integer, written as 2 by this build (`src/index.rs:13`). Indexes saved before
the field existed have none and count as version 1 (`src/index.rs:15`); so does the bare-array
shape. Version 2 added `taken` and `hash` to file nodes. A build reads `version` before the
rest of the index and refuses one newer than it knows, with "This vault was saved by a newer
Fortress: update the app." (`src/index.rs:294-305`): saving it would silently drop the fields
it does not know. An older index is read as it is and upgraded by the next save, which writes
the current version. The version is raised whenever the index gains something an older build
would lose on its next save. Builds from before the field existed ignore it and still open a
version 2 index; they drop `taken` and `hash` when they save it.

### Node

| Field      | Type                            | Meaning                                                | Source                                    |
| ---------- | ------------------------------- | ------------------------------------------------------ | ----------------------------------------- |
| `id`       | string                          | 32 lowercase hex digits                                | `src/index.rs:53`, `src/index.rs:13-15`   |
| `parent`   | string or `null`                | id of the folder holding it; `null` is the vault root  | `src/index.rs:54`                         |
| `name`     | string                          | its name, 1 to 255 UTF-8 bytes                         | `src/index.rs:55`, `src/index.rs:121-135` |
| `modified` | integer                         | seconds since the epoch                                | `src/index.rs:56`                         |
| `kind`     | string                          | `"folder"` or `"file"`                                 | `src/index.rs:73-78`                      |
| `size`     | integer                         | files only: plaintext size in bytes                    | `src/index.rs:77`                         |
| `mime`     | string                          | files only: media type guessed from the name           | `src/index.rs:77`, `src/vault.rs:139-151` |
| `taken`    | string or `null`                | files only: when a photo was taken (below)             | `src/index.rs:84-86`                      |
| `hash`     | string, absent when unknown     | files only: BLAKE3 of the plain content, 64 hex digits | `src/index.rs:87-89`                      |
| `trashed`  | object, absent when not trashed | see below                                              | `src/index.rs:59-61`                      |

`kind`, `size` and `mime` sit at the node's top level: the kind enum is internally tagged
by `kind` and flattened (`src/index.rs:57-58`, `src/index.rs:74`). Example
(`src/index.rs:1229`):

```json
{
  "id": "0123456789abcdef0123456789abcdef",
  "parent": null,
  "name": "a.jpg",
  "modified": 1,
  "kind": "file",
  "size": 3,
  "mime": "image/jpeg"
}
```

`taken` is the Exif `DateTimeOriginal` (tag `0x9003` in the Exif directory), else `DateTime`
(tag `0x0132` in the first directory), of a JPEG whose Exif block lies in its first 1 MiB,
written `"YYYY-MM-DDTHH:MM:SS"` in the camera's local time, with no time zone (`src/exif.rs`).
It is `null` for any other file, and missing (read as `null`) in version 1 indexes. `hash` is
computed while the file is encrypted at import (`src/vault.rs:320-357`); files imported
before version 2, or recovered from a blob, have none. An import compares it with the hashes
of the files outside the Trash to find content the vault already holds, and asks whether to
skip those files (`src/importer.rs:495-525`).

A file node's `id` is also the name of its blob (`src/vault.rs:351-353`, `src/vault.rs:727-731`).
A folder has no blob. For a file, `modified` is the original file's last change, or the import
time when unknown (`src/vault.rs:132-137`); a new folder gets the time it was made
(`src/index.rs:376-381`). Names are unique per folder, compared case-insensitively
(`src/index.rs:137-140`); names may not be `.` or `..`, hold `/`, `\` or control characters,
or start or end with whitespace (`src/index.rs:121-135`).

### Trash

`trashed` is `{"at": <seconds>, "fromParent": <id or null>}` (`src/index.rs:64-71`). Moving an
item to the Trash sets `trashed` on that item only, moves its `fromParent` out of `parent`,
and sets `parent` to `null` (`src/index.rs:496-516`). Items inside a trashed folder keep their
`parent` and have no `trashed` field; an item is in the Trash when it or any ancestor has
`trashed` (`src/index.rs:317-329`). Putting back clears `trashed` and restores `parent`
(`src/index.rs:539-552`).

### Tombstones

`purged` lists ids of files deleted for good whose blob may still be on disk
(`src/index.rs:227-228`). Deleting for good removes the nodes (a folder with everything under
it) and adds their **file** ids to `purged` (`src/index.rs:556-563`, `src/index.rs:622-647`);
the vault then overwrites the blob, sidecar and thumbnail with zeros and removes them
(`src/vault.rs:562-567`, `src/vault.rs:472-480`, `src/repair.rs:156-161`). Unlock drops a
tombstone once neither `blobs/<id>` nor `blobs/<id>.meta` exists (`src/vault/repair.rs:60`).

### How it is saved: `index.tmp`, `index.bin.bak`

Every save (`src/vault.rs:205-213`, `src/vault.rs:230-234`):

1. writes the new container to `index.tmp` and flushes it to disk (`src/vault.rs:185-189`);
2. copies the current `index.bin` to `index.bin.bak` (skipped when there is none);
3. renames `index.tmp` to `index.bin`.

So `index.bin.bak` is the save before the last one. The index is saved after every change
(`src/vault.rs:503-516`), and again when unlock repairs it (`src/vault/repair.rs:61-70`).

### How it is read

At unlock, Fortress tries `index.bin`, then `index.tmp`, then `index.bin.bak`, and takes the
first that is present and decrypts and parses. A missing or damaged file is skipped
(`src/vault.rs:276-288`, `src/vault.rs:412-428`). One whose `version` is newer than the build
knows stops the unlock instead: an older copy would lose its latest changes. When a fallback is used, its bytes are
written back to `index.bin` (`src/vault.rs:380-381`).

## 7. File blobs: `blobs/<id>`

A file's content is one FTB1 container at `blobs/<id>`, where `<id>` is the file node's id
(`src/vault.rs:349-351`). Its plain size is the node's `size` (`src/vault.rs:742-746`). It is
written chunk by chunk with no compression or padding (`src/vault.rs:287-315`).

While it is being written and until the index lists it, the blob is named `blobs/<id>.part`
(`src/vault.rs:37-38`, `src/vault.rs:357-359`, `src/vault.rs:599-629`). The order of an
import commit is (`src/vault.rs:634-666`, `src/vault.rs:709-740`):

1. the sidecar `blobs/<id>.meta` is written;
2. the index is saved with the new node;
3. `blobs/<id>.part` is renamed to `blobs/<id>` (`src/vault.rs:467-469`).

If step 3 fails, the node is taken out of the index again (`src/vault.rs:696-706`); if that
save fails too, the next unlock finishes the rename (`src/vault/repair.rs:73-88`).

A decryptor that finds a listed id with only `blobs/<id>.part` can decrypt the `.part` file the
same way: it is the same format, renamed only.

## 8. Sidecars: `blobs/<id>.meta`

An FTB1 container (`src/blob_meta.rs:30-38`) holding compact JSON
(`src/blob_meta.rs:14-28`):

```json
{
  "kind": "fortress-blob-meta",
  "version": 1,
  "meta": { "name": "Été.jpg", "mime": "image/jpeg", "modified": 1700000000, "size": 42 }
}
```

| Field           | Meaning                                 | Source                                          |
| --------------- | --------------------------------------- | ----------------------------------------------- |
| `kind`          | must be `fortress-blob-meta`            | `src/blob_meta.rs:11`, `src/blob_meta.rs:43-45` |
| `version`       | must be `1`                             | `src/blob_meta.rs:12`, `src/blob_meta.rs:43-45` |
| `meta.name`     | the file's name at import               | `src/vault.rs:712-713`                          |
| `meta.mime`     | media type guessed from that name       | `src/vault.rs:714`                              |
| `meta.modified` | seconds since the epoch, as in the node | `src/vault.rs:715`                              |
| `meta.size`     | plaintext size                          | `src/vault.rs:716`                              |

It is written once, before the index save that lists the file (`src/vault.rs:708-724`). Only
unlock repair reads it, to name a blob the index lost (`src/blob_meta.rs:1-3`,
`src/vault/repair.rs:180-219`). The sidecar is not updated when a file is renamed or moved:
no code writes it outside `write_sidecars` (`src/vault.rs:709`). The index is authoritative.

## 9. Thumbnails: `thumbs/<id>`

An FTB1 container whose plaintext is a JPEG (`src/vault.rs:769`, `src/vault.rs:784-787`,
`src/vault.rs:753`). The JPEG fits in 480 x 480 pixels, quality 82, RGB, with the EXIF
rotation already applied (`src/thumbnail.rs:14-15`, `src/thumbnail.rs:17-42`). `<id>` is the
file node's id (`src/vault.rs:353-355`). It is made on first request from images of type
JPEG, PNG, GIF, WebP or BMP up to 96 MiB (`src/vault.rs:45-52`, `src/vault.rs:757-762`), or
from a frame the page sends (`src/vault.rs:779-788`). A thumbnail is optional: a decryptor can
ignore `thumbs/`.

## 10. Exports in progress: `exports.bin`

Optional. An FTB1 container (`src/export_list.rs:65-73`) holding compact JSON
(`src/export_list.rs:22-26`, `src/export_list.rs:58-63`):

```json
{
  "kind": "fortress-exports",
  "version": 1,
  "entries": [{ "part": "D:\\Out\\.<32 hex>.part", "placeholder": "D:\\Out\\notes.txt" }]
}
```

| Field                   | Meaning                                                                             | Source                                                 |
| ----------------------- | ----------------------------------------------------------------------------------- | ------------------------------------------------------ |
| `kind`                  | must be `fortress-exports`                                                          | `src/export_list.rs:16`, `src/export_list.rs:79-81`    |
| `version`               | must be `1`                                                                         | `src/export_list.rs:17`, `src/export_list.rs:79-81`    |
| `entries[].part`        | absolute path of a partial plaintext copy outside the vault, named `.<32 hex>.part` | `src/export_list.rs:30-36`                             |
| `entries[].placeholder` | absolute path of the empty file that reserves the final name, in the same folder    | `src/export_list.rs:20-21`, `src/export_list.rs:30-36` |

Entries that do not match that pattern are ignored when read (`src/export_list.rs:44-55`,
`src/export_list.rs:82-92`). The list is rewritten with every change
(`src/vault/pending_exports.rs:47-54`, `src/vault/pending_exports.rs:92-124`). At unlock,
listed leftovers are wiped and the list is saved again; a list that does not decrypt is renamed
`exports.bin.bad` (`src/vault/pending_exports.rs:56-89`). It holds no file content; a
decryptor does not need it.

## 11. The writer lock: `vault.lock`

An empty file in the vault folder. It is created if missing and never truncated, written to
or deleted (`src/vault.rs:216-221`). A window that unlocks or creates the vault takes an
exclusive lock on it with Rust's `File::try_lock` and holds it until it locks the vault
(`src/vault.rs:164-165`, `src/vault.rs:411`, `src/vault.rs:434`, `src/vault.rs:450-454`). If
the lock is held elsewhere, the open is refused (`src/vault.rs:222-226`). A backup run locks
the backup folder's `vault.lock` the same way (`src/vault/backup.rs:33-38`,
`src/vault/backup.rs:164`). The file's content means nothing. A read-only decryptor does not
need the lock, but should not run while Fortress has the vault open, because files may be
mid-rename.

## 12. Temporary and backup files

| File              | Written by                                                                              | Meaning                                                                                                                                                                                                                                                                                                              |
| ----------------- | --------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `<stem>.tmp`      | `write_atomic`: written, flushed, then renamed over the target (`src/vault.rs:191-195`) | an interrupted write. The name replaces the last extension: `vault.json` uses `vault.tmp`, `vault.json.bak` uses `vault.json.tmp`, `index.bin` uses `index.tmp`, `exports.bin` uses `exports.tmp`, `blobs/<id>.meta` uses `blobs/<id>.tmp`, `thumbs/<id>` uses `thumbs/<id>.tmp` (`std::path::Path::with_extension`) |
| `blobs/<id>.part` | `stage_file` (`src/vault.rs:599-629`)                                                   | a blob not yet committed, or committed but not yet renamed (section 7)                                                                                                                                                                                                                                               |
| `index.bin.bak`   | every index save (`src/vault.rs:205-213`)                                               | the previous index                                                                                                                                                                                                                                                                                                   |
| `vault.json.bak`  | every header write (`src/vault/header.rs:101-110`)                                      | a byte copy of the header                                                                                                                                                                                                                                                                                            |
| `exports.bin.bad` | unlock (`src/vault/pending_exports.rs:58-75`)                                           | a damaged export list set aside                                                                                                                                                                                                                                                                                      |

An `index.tmp` left by a crash may be complete or cut short. Unlock still tries it before
`index.bin.bak`, and skips it when it does not decrypt (`src/vault.rs:243-255`,
`src/vault.rs:375`).

## 13. What unlock repairs

Unlock opens the password slot, takes the lock, heals `vault.json.bak`, reads the index, then
repairs (`src/vault.rs:429-448`, `src/vault/repair.rs:52-71`). The repair never blocks
unlocking (`src/vault/repair.rs:49`). In order:

1. **Committed staging blobs.** A `blobs/<id>.part` whose id the index lists is renamed to
   `blobs/<id>` (`src/vault/repair.rs:73-88`).
2. **Interrupted writes.** Every other `*.part` and `*.tmp` file in the vault folder, `blobs/`
   and `thumbs/` is removed (`src/vault/repair.rs:126-145`, `src/repair.rs:12`,
   `src/repair.rs:24-42`).
3. **Unlisted blobs.** For each `blobs/<id>` the index does not list
   (`src/vault.rs:456-463`, `src/repair.rs:44-62`):
   - if `purged` holds the id, its blob, sidecar and thumbnail are overwritten with zeros and
     removed (`src/vault/repair.rs:91-104`);
   - otherwise, if its first chunk decrypts (size derived from its length), it is listed again
     in a root folder named `Recovered`, under the sidecar's name, type and date, or under its
     id when the sidecar is missing or damaged (`src/vault/repair.rs:21`,
     `src/vault/repair.rs:30-46`, `src/vault/repair.rs:147-201`). A blob is never deleted here,
     because the index may be older than the blobs (`src/vault/repair.rs:50-51`).
4. **Orphan sidecars.** A `blobs/<id>.meta` with no listed node and no `blobs/<id>` is wiped
   (`src/vault/repair.rs:114-124`).
5. **Tombstones.** Ids whose blob and sidecar are both gone leave `purged`
   (`src/vault/repair.rs:60`).
6. The index is saved if any of this changed it (`src/vault/repair.rs:61-70`).

Then interrupted exports are cleaned (section 10, `src/vault.rs:440`).

## 14. Backup folders

"Back up vault" writes a mirror that has **the same format** and opens with the same password
and recovery key (`src/vault/backup.rs:1-5`). It goes into the chosen folder if that already
holds this vault's backup, else into a `Fortress Vault` folder inside it
(`src/vault/backup.rs:150-156`). For each listed file, the blob is copied byte for byte unless
the backup already holds one that decrypts; sidecars and thumbnails are copied when missing
(`src/vault/backup.rs:54-70`, `src/vault/backup.rs:233-250`). Then the index is saved there
(re-encrypted, so its bytes differ from the vault's), `vault.json` and `vault.json.bak` are
written as byte copies of the vault's header, and files the index does not list are wiped
(`src/vault/backup.rs:208-231`, `src/vault/backup.rs:134-147`). `exports.bin` is not copied
(`src/vault/backup.rs:208-231`).

## 15. Versioning

| Item              | Version marker                                             | Source                                           |
| ----------------- | ---------------------------------------------------------- | ------------------------------------------------ |
| Vault             | `vault.json` `version`, must equal 1                       | `src/vault.rs:44`, `src/vault/header.rs:160-165` |
| FTB1 container    | the magic `FTB1`                                           | `src/crypto.rs:22`                               |
| Key wrap          | the AAD string `fortress/master-key/v1`                    | `src/crypto.rs:24`                               |
| Sidecar           | `kind` + `version` 1                                       | `src/blob_meta.rs:11-12`                         |
| Export list       | `kind` + `version` 1                                       | `src/export_list.rs:16-17`                       |
| Share package     | the magic `FTSP` + `version` 1                             | `src/share.rs` (`MAGIC`, `VERSION`)              |
| Index             | `version`, at most 2; missing means 1 (and the bare array) | `src/index.rs:13-15`, `src/index.rs:294-305`     |
| Recovery slot     | optional; older vaults lack it                             | `src/vault/header.rs:29-31`                      |
| Trash, tombstones | optional fields; older indexes lack them                   | `src/index.rs:59-61`, `src/index.rs:237`         |

## 16. Decrypting a file, step by step

1. Read `vault.json` as UTF-8 JSON. Check `version == 1`.
2. Take the password slot (top-level `kdf`, `salt`, `wrappedKey`), or `recovery` with the
   canonical recovery key text (section 4).
3. `wrap_key = Argon2id(v=0x13, m=kdf.memoryKib, t=kdf.iterations, p=kdf.parallelism,
len=32, salt=salt, password=UTF-8 bytes)`.
4. `master = XChaCha20Poly1305.decrypt(key=wrap_key, nonce=wrappedKey.nonce,
aad="fortress/master-key/v1", data=wrappedKey.ciphertext)`. It must be 32 bytes.
5. Decrypt `index.bin` as an FTB1 container with the size derived from its length (section 5).
   If it fails, try `index.tmp`, then `index.bin.bak`.
6. Parse the plaintext as JSON. If it is an array, it is the node list; otherwise take
   `nodes`.
7. Pick a node with `"kind":"file"`. Build its path by following `parent` up to `null`. For a
   trashed item, `parent` is `null` and `trashed.fromParent` is where it came from.
8. Open `blobs/<id>` (or `blobs/<id>.part`, section 7). Check that its length is
   `20 + size + max(1, ceil(size / 2^20)) * 16` and that it starts with `FTB1`.
9. Read the 16-byte prefix at offset 4. For `i` from 0 to `chunk_count - 1`: read
   `min(2^20, size - i * 2^20) + 16` bytes at `20 + i * (2^20 + 16)`, build the nonce and the
   AAD (with `last` = 1 only for the final `i`), and decrypt. Write out each chunk only after
   its tag checks.
10. Optionally set the output file's modification time to the node's `modified`.

For a file the index lost, derive its size from the blob length (section 5) and read its name
from `blobs/<id>.meta` (section 8).

## 17. Pseudo-code decryptor

Python-like pseudo-code. It names the libsodium and argon2 primitives it needs; it has not been
run against a real vault.

```python
import json, os, math

CHUNK = 1 << 20
TAG = 16
HEADER = 20
WRAP_AAD = b"fortress/master-key/v1"

def argon2id(secret: bytes, salt: bytes, kdf) -> bytes:
    # Argon2id, version 0x13, 32-byte output, no secret key, no associated data.
    return argon2_hash_raw(secret, salt, t=kdf["iterations"], m_kib=kdf["memoryKib"],
                           p=kdf["parallelism"], out_len=32, type="id", version=0x13)

def xchacha_open(key, nonce, aad, sealed) -> bytes:
    # crypto_aead_xchacha20poly1305_ietf_decrypt; sealed = ciphertext || 16-byte tag.
    return xchacha20poly1305_decrypt(key, nonce, aad, sealed)  # raises on a bad tag

def master_key(vault_dir, secret: str, use_recovery=False) -> bytes:
    header = json.load(open(os.path.join(vault_dir, "vault.json"), encoding="utf-8"))
    assert header["version"] == 1
    slot = header["recovery"] if use_recovery else header
    if use_recovery:
        secret = canonical_recovery_key(secret)   # section 4
    wrap = argon2id(secret.encode("utf-8"), bytes(slot["salt"]), slot["kdf"])
    w = slot["wrappedKey"]
    key = xchacha_open(wrap, bytes(w["nonce"]), WRAP_AAD, bytes(w["ciphertext"]))
    assert len(key) == 32
    return key

def chunk_count(plain_size):
    return max(1, math.ceil(plain_size / CHUNK))

def plain_size_from_length(file_size):
    body = file_size - HEADER
    assert body >= 0
    n = max(1, math.ceil(body / (CHUNK + TAG)))
    size = body - n * TAG
    assert size >= 0
    return size

def decrypt_ftb1(key, f, plain_size=None):
    """Yields authenticated plaintext chunks of an FTB1 container."""
    f.seek(0, os.SEEK_END)
    length = f.tell()
    if plain_size is None:
        plain_size = plain_size_from_length(length)
    n = chunk_count(plain_size)
    assert length == HEADER + plain_size + n * TAG
    f.seek(0)
    assert f.read(4) == b"FTB1"
    prefix = f.read(16)
    for i in range(n):
        last = (i == n - 1)
        plain_len = plain_size - i * CHUNK if last else CHUNK
        f.seek(HEADER + i * (CHUNK + TAG))
        sealed = f.read(plain_len + TAG)
        nonce = prefix + i.to_bytes(8, "big")
        aad = i.to_bytes(8, "big") + (b"\x01" if last else b"\x00")
        yield xchacha_open(key, nonce, aad, sealed)

def read_index(vault_dir, key):
    for name in ("index.bin", "index.tmp", "index.bin.bak"):
        path = os.path.join(vault_dir, name)
        try:
            with open(path, "rb") as f:
                data = json.loads(b"".join(decrypt_ftb1(key, f)))
            return data if isinstance(data, list) else data["nodes"]
        except Exception:
            continue
    raise ValueError("no readable index")

def export_all(vault_dir, password, out_dir):
    key = master_key(vault_dir, password)
    nodes = {n["id"]: n for n in read_index(vault_dir, key)}
    def path_of(n):
        parts = [n["name"]]
        while n["parent"] is not None:
            n = nodes[n["parent"]]          # see section 18: dangling parents
            parts.append(n["name"])
        return os.path.join(*reversed(parts))
    for n in nodes.values():
        if n["kind"] != "file":
            continue
        blob = os.path.join(vault_dir, "blobs", n["id"])
        if not os.path.exists(blob):
            blob += ".part"
        target = os.path.join(out_dir, path_of(n))
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with open(blob, "rb") as f, open(target, "wb") as out:
            for chunk in decrypt_ftb1(key, f, n["size"]):
                out.write(chunk)
        os.utime(target, (n["modified"], n["modified"]))
```

## 18. Details the code does not settle

- **AEAD tag position.** The repository relies on the `chacha20poly1305` crate (0.11) to append
  the 16-byte tag after the ciphertext; no repository line spells this out. The size formulas
  (`src/crypto.rs:160-162`, `src/crypto.rs:286`) only fix the tag's length.
- **Lock semantics.** `vault.lock` uses Rust's `File::try_lock`; what kind of OS lock that is
  (on Windows, a byte-range lock) is the standard library's choice, not the code's.
- **Index consistency.** Loading the index checks only the JSON shape and the id format
  (`src/index.rs:30-41`, `src/index.rs:271-287`). Nothing checks that every `parent` exists,
  that there is no cycle, or that ids are unique; with a repeated id the later node wins in
  the map (`src/index.rs:273-276`). How Fortress shows such an index is not defined. A
  decryptor should guard against a missing parent and against cycles.
- **Large integers.** `size`, `modified` and `at` are unsigned 64-bit integers
  (`src/index.rs:56`, `src/index.rs:68`, `src/index.rs:77`). JSON readers that use doubles
  lose precision above 2^53.
- **Paths in `exports.bin`.** The paths are serialized as JSON strings by `serde`'s `PathBuf`
  support; how a path that is not valid Unicode would be handled is up to `serde`, not this
  code.
- **Header backup selection.** No code chooses between `vault.json` and `vault.json.bak`
  automatically. If `vault.json` is damaged, the `.bak` is the only other copy. It normally
  holds the same bytes. It differs only when the last header write could neither update nor
  remove it, and it then opens with the earlier secrets (`src/vault/header.rs:77-84`,
  `src/vault/header.rs:135-142`).
- **Sidecar freshness.** The sidecar keeps the name at import; whether it should follow
  renames is not handled (section 8).

## 19. Share packages: `.fortress-share`

A share package is not part of a vault. It is one file holding a selection of a vault, sealed
with a passphrase Fortress generates and shows once (`SealJob` and `new_passphrase` in
`src/share.rs`). The passphrase has the shape of a recovery key: 32 random bytes in Crockford
base32, 13 groups of 4 (section 4). Fortress reads it back the same way, ignoring case, spaces
and dashes, and derives the key from its **canonical text** (`canonical` in `src/share.rs`).

### Layout

| Offset             | Size           | Content                                                      |
| ------------------ | -------------- | ------------------------------------------------------------ |
| 0                  | 4              | ASCII `FTSP`                                                 |
| 4                  | 4              | version, little-endian `u32`, must be 1                      |
| 8                  | 4              | header length `h`, little-endian `u32`, at most 4096         |
| 12                 | `h`            | header, UTF-8 JSON (below)                                   |
| 12 + `h`           | `manifestSize` | the manifest: one FTB1 container (section 5), at most 64 MiB |
| after the manifest | one per file   | each file's content: one FTB1 container, in manifest order   |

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

Unknown fields are refused. `salt` must be 16 bytes. The passphrase key is Argon2id over the
canonical passphrase text with `kdf` and `salt`, as for the password (section 4). Each `kdf`
value may not exceed the cost Fortress seals with (64 MiB, 3 passes, 1 lane): a package asking
for more is refused before Argon2 runs (`affordable` in `src/share.rs`). `key` is the **manifest key**, wrapped with the passphrase key exactly like the master
key (same AAD `fortress/master-key/v1`). A tag failure there means a wrong passphrase.

### Manifest

The manifest container, decrypted with the manifest key, holds UTF-8 JSON: an array of
entries, parents before their children.

```json
[
  { "path": ["Trip"], "modified": 1766000000, "file": null },
  { "path": ["Trip", "photo.jpg"], "modified": 1766000000,
    "file": { "size": 123456, "key": { "nonce": [...], "ciphertext": [...] } } }
]
```

- `path`: the names from the top of the package, 1 to 64 of them. Each must be a name the vault
  accepts (`validate_name` in `src/index.rs`): not empty, at most 255 bytes, not `.` or `..`, no
  leading or trailing spaces, no `/`, `\` or control character. So no entry can point outside
  the folder it is opened into.
- `modified`: seconds since the Unix epoch.
- `file`: `null` for a folder. For a file, its plain `size` and its own random **file key**,
  wrapped with the passphrase key like the manifest key. Each file has its own key, so the
  containers cannot be swapped between entries without failing authentication.
- At most 100,000 entries, 200,000 names across all paths and 100,000 distinct folders
  (`within_limits` in `src/share.rs`).

### Opening a package

Fortress checks the magic, the version, the header, the passphrase, the manifest and every
entry before it reads any file (`open` in `src/share.rs`). It then decrypts each file
container, authenticating every chunk, into the vault's staging names (section 12). Only when
every file decrypted does it create a new folder at the top of the vault, named by the page
`Shared – <date>`, and list the content there in one index save (`Package::add_to`). If one
file fails, every staged file is removed and nothing is listed. The package file is only read,
never changed or deleted.

While Fortress seals a package it writes `<name>.fortress-share.part` next to an empty
`<name>.fortress-share` that holds the name, and renames the first over the second once
complete. A failed seal removes both (`SealJob::run`).
