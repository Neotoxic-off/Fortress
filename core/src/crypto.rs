//! Key derivation, key wrapping and the chunked blob format.
//!
//! A blob is `MAGIC | nonce prefix (16 bytes) | chunk*`. Each chunk holds up to
//! `CHUNK_SIZE` plaintext bytes sealed with XChaCha20-Poly1305. Its nonce is the
//! file's random prefix followed by the chunk index, and its associated data
//! binds the index and a "last chunk" flag, so chunks cannot be reordered,
//! swapped between files or truncated without failing authentication.

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::iter::Peekable;
use std::slice::Chunks;

use anyhow::{Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const CHUNK_SIZE: usize = 1 << 20;
const CHUNK_SIZE_U64: u64 = CHUNK_SIZE as u64;
const TAG_SIZE: u64 = 16;
pub const NONCE_PREFIX_SIZE: usize = 16;
const BLOB_MAGIC: &[u8; 4] = b"FTB1";
const BLOB_HEADER_SIZE: u64 = (BLOB_MAGIC.len() + NONCE_PREFIX_SIZE) as u64;
const KEY_WRAP_AAD: &[u8] = b"fortress/master-key/v1";

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    <[u8; N]>::try_generate().map_err(|error| anyhow!("system random generator failed: {error}"))
}

/// The bytes `to_hex` wrote; `None` unless `text` is exactly `2 * N` lowercase hex digits.
#[must_use]
pub fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits: &[u8] = text.as_bytes();
    if digits.len() != 2 * N {
        return None;
    }
    let mut bytes: [u8; N] = [0_u8; N];
    for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = hex_digit(pair[0])? << 4 | hex_digit(pair[1])?;
    }
    Some(bytes)
}

/// The bytes `to_hex` wrote, of any length; `None` unless `text` is pairs of lowercase hex digits.
#[must_use]
pub fn from_hex_bytes(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest): (&[[u8; 2]], &[u8]) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| Some(hex_digit(pair[0])? << 4 | hex_digit(pair[1])?))
        .collect()
}

fn hex_digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                DIGITS[usize::from(byte >> 4)],
                DIGITS[usize::from(byte & 0x0f)],
            ]
        })
        .map(char::from)
        .collect()
}

/// The random key that encrypts every blob; only stored wrapped by the password key. While a
/// re-key runs it also holds the previous key, which reads what is not re-encrypted yet.
#[derive(Clone)]
pub struct MasterKey {
    bytes: Zeroizing<[u8; 32]>,
    previous: Option<Zeroizing<[u8; 32]>>,
}

impl MasterKey {
    pub fn generate() -> Result<Self> {
        Ok(Self::from_bytes(Zeroizing::new(random_bytes()?)))
    }

    fn from_bytes(bytes: Zeroizing<[u8; 32]>) -> Self {
        Self {
            bytes,
            previous: None,
        }
    }

    /// This key, with `previous` to read what it does not open; writes use this key only.
    #[must_use]
    pub fn with_previous(&self, previous: &Self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            previous: Some(previous.bytes.clone()),
        }
    }

    /// True when both write with one key, whatever previous key they still read.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }

    /// This key alone, without a previous one.
    #[must_use]
    pub fn current(&self) -> Self {
        Self::from_bytes(self.bytes.clone())
    }

    pub fn previous(&self) -> Option<Self> {
        self.previous.clone().map(Self::from_bytes)
    }

    /// A name for this key, derived from it for `context` alone, which tells nothing of the key
    /// or of any key derived for another context.
    #[must_use]
    pub fn public_name(&self, context: &str) -> String {
        to_hex(&blake3::derive_key(context, self.bytes.as_slice()))
    }

    /// A key for one use only, derived from this one, so the two never encrypt the same data.
    #[must_use]
    pub fn derive(&self, context: &str) -> Self {
        Self::from_bytes(Zeroizing::new(blake3::derive_key(
            context,
            self.bytes.as_slice(),
        )))
    }

    /// Encrypts a small message whole, authenticating `aad` with it.
    pub fn seal(&self, nonce: &[u8; 24], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        self.cipher()
            .encrypt(&XNonce::from(*nonce), Payload { msg: plain, aad })
            .map_err(|_| anyhow!("message encryption failed"))
    }

    /// Fails when the key, the nonce or `aad` differ from the sealing ones, or the bytes changed.
    pub fn open(&self, nonce: &[u8; 24], aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.cipher()
            .decrypt(&XNonce::from(*nonce), Payload { msg: sealed, aad })
            .map(Zeroizing::new)
            .map_err(|_| anyhow!("message authentication failed"))
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        cipher_for(&self.bytes)
    }
}

/// Borrows the key instead of copying it to the stack; the cipher wipes its own copy on drop.
fn cipher_for(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(key.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

impl KdfParams {
    /// For new key slots: well above the OWASP Argon2id minimum (19 MiB, 2 passes), since a copy
    /// of `vault.json` can be attacked offline. Earlier releases wrote 64 MiB, 3 passes, 1 lane.
    pub const RECOMMENDED: Self = Self {
        memory_kib: 256 * 1024,
        iterations: 3,
        parallelism: 1,
    };

    /// The most a slot may ask for. No release wrote more, so a header asking for more was
    /// altered, and would only make each unlock take memory and minutes.
    pub const MOST: Self = Self {
        memory_kib: 256 * 1024,
        iterations: 12,
        parallelism: 4,
    };

    /// False when deriving a key with these parameters would cost more than any vault needs.
    #[must_use]
    pub fn is_within_limits(self) -> bool {
        self.memory_kib <= Self::MOST.memory_kib
            && self.iterations <= Self::MOST.iterations
            && self.parallelism <= Self::MOST.parallelism
    }
}

pub fn derive_key(password: &str, salt: &[u8], params: KdfParams) -> Result<Zeroizing<[u8; 32]>> {
    if !params.is_within_limits() {
        bail!("key derivation parameters {params:?} exceed the allowed maximum");
    }
    let argon_params: Params = Params::new(
        params.memory_kib,
        params.iterations,
        params.parallelism,
        Some(32),
    )
    .map_err(|error| anyhow!("invalid key derivation parameters: {error}"))?;
    let mut output: Zeroizing<[u8; 32]> = Zeroizing::new([0_u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, argon_params)
        .hash_password_into(password.as_bytes(), salt, output.as_mut_slice())
        .map_err(|error| anyhow!("key derivation failed: {error}"))?;
    Ok(output)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WrappedKey {
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

pub fn wrap_key(key: &MasterKey, password_key: &[u8; 32]) -> Result<WrappedKey> {
    let nonce: [u8; 24] = random_bytes::<24>()?;
    let ciphertext: Vec<u8> = cipher_for(password_key)
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: key.bytes.as_slice(),
                aad: KEY_WRAP_AAD,
            },
        )
        .map_err(|_| anyhow!("master key encryption failed"))?;
    Ok(WrappedKey {
        nonce: nonce.to_vec(),
        ciphertext,
    })
}

/// Fails when the password key is wrong or the wrapped key was altered.
pub fn unwrap_key(wrapped: &WrappedKey, password_key: &[u8; 32]) -> Result<MasterKey> {
    let nonce: [u8; 24] = wrapped
        .nonce
        .as_slice()
        .try_into()
        .map_err(|_| anyhow!("wrapped key nonce has the wrong length"))?;
    let plain: Zeroizing<Vec<u8>> = Zeroizing::new(
        cipher_for(password_key)
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &wrapped.ciphertext,
                    aad: KEY_WRAP_AAD,
                },
            )
            .map_err(|_| anyhow!("master key authentication failed"))?,
    );
    if plain.len() != 32 {
        bail!("master key has the wrong length");
    }
    let mut bytes: Zeroizing<[u8; 32]> = Zeroizing::new([0_u8; 32]);
    bytes.copy_from_slice(&plain);
    Ok(MasterKey::from_bytes(bytes))
}

/// Wraps `key` with another vault key: a re-key keeps the new key wrapped by the old one.
pub fn wrap_key_with(key: &MasterKey, wrapping: &MasterKey) -> Result<WrappedKey> {
    wrap_key(key, &wrapping.bytes)
}

pub fn unwrap_key_with(wrapped: &WrappedKey, wrapping: &MasterKey) -> Result<MasterKey> {
    unwrap_key(wrapped, &wrapping.bytes)
}

#[must_use]
pub fn chunk_count(plain_size: u64) -> u64 {
    plain_size.div_ceil(CHUNK_SIZE_U64).max(1)
}

#[must_use]
pub fn encrypted_size(plain_size: u64) -> u64 {
    BLOB_HEADER_SIZE + plain_size + chunk_count(plain_size) * TAG_SIZE
}

fn chunk_nonce(prefix: &[u8; NONCE_PREFIX_SIZE], index: u64) -> XNonce {
    let mut nonce: [u8; 24] = [0_u8; 24];
    nonce[..NONCE_PREFIX_SIZE].copy_from_slice(prefix);
    nonce[NONCE_PREFIX_SIZE..].copy_from_slice(&index.to_be_bytes());
    XNonce::from(nonce)
}

fn chunk_aad(index: u64, last: bool) -> [u8; 9] {
    let mut aad: [u8; 9] = [0_u8; 9];
    aad[..8].copy_from_slice(&index.to_be_bytes());
    aad[8] = u8::from(last);
    aad
}

pub struct BlobWriter<W: Write> {
    output: W,
    cipher: XChaCha20Poly1305,
    prefix: [u8; NONCE_PREFIX_SIZE],
    next_index: u64,
    written: u64,
    finished: bool,
}

impl<W: Write> BlobWriter<W> {
    pub fn new(mut output: W, key: &MasterKey) -> Result<Self> {
        let prefix: [u8; 16] = random_bytes::<NONCE_PREFIX_SIZE>()?;
        output.write_all(BLOB_MAGIC)?;
        output.write_all(&prefix)?;
        Ok(Self {
            output,
            cipher: key.cipher(),
            prefix,
            next_index: 0,
            written: 0,
            finished: false,
        })
    }

    /// Every chunk but the last must hold exactly `CHUNK_SIZE` bytes.
    pub fn write_chunk(&mut self, plain: &[u8], last: bool) -> Result<()> {
        if self.finished {
            bail!("cannot write past the last chunk");
        }
        if plain.len() > CHUNK_SIZE || (!last && plain.len() != CHUNK_SIZE) {
            bail!("a {} byte chunk is not valid here", plain.len());
        }
        let ciphertext: Vec<u8> = self
            .cipher
            .encrypt(
                &chunk_nonce(&self.prefix, self.next_index),
                Payload {
                    msg: plain,
                    aad: &chunk_aad(self.next_index, last),
                },
            )
            .map_err(|_| anyhow!("chunk encryption failed"))?;
        self.output.write_all(&ciphertext)?;
        self.next_index += 1;
        self.written += plain.len() as u64;
        self.finished = last;
        Ok(())
    }

    /// Returns the output and the plaintext size.
    pub fn finish(mut self) -> Result<(W, u64)> {
        if !self.finished {
            bail!("blob was closed before its last chunk");
        }
        self.output.flush()?;
        Ok((self.output, self.written))
    }
}

/// The blob authenticates, but its content is not what the index lists under its id.
#[derive(Debug)]
pub struct OtherContent;

impl fmt::Display for OtherContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "Its encrypted file holds the content of another file: the vault folder was changed outside Fortress. Run Check Vault.",
        )
    }
}

impl std::error::Error for OtherContent {}

pub struct BlobReader<R: Read + Seek> {
    input: R,
    cipher: XChaCha20Poly1305,
    prefix: [u8; NONCE_PREFIX_SIZE],
    plain_size: u64,
    chunk_count: u64,
}

impl<R: Read + Seek> BlobReader<R> {
    pub fn open(mut input: R, key: &MasterKey, plain_size: u64) -> Result<Self> {
        let actual: u64 = input.seek(SeekFrom::End(0))?;
        let expected: u64 = encrypted_size(plain_size);
        if actual != expected {
            bail!("encrypted blob is {actual} bytes, expected {expected}");
        }
        input.seek(SeekFrom::Start(0))?;
        let mut magic: [u8; 4] = [0_u8; 4];
        input.read_exact(&mut magic)?;
        if &magic != BLOB_MAGIC {
            bail!("not a Fortress blob");
        }
        let mut prefix: [u8; 16] = [0_u8; NONCE_PREFIX_SIZE];
        input.read_exact(&mut prefix)?;
        let mut reader: BlobReader<R> = Self {
            input,
            cipher: key.cipher(),
            prefix,
            plain_size,
            chunk_count: chunk_count(plain_size),
        };
        // During a re-key, a blob whose first chunk the new key does not open is not re-encrypted yet.
        if let Some(previous) = &key.previous
            && let Err(error) = reader.read_chunk(0)
        {
            // A failed read tells nothing about the key.
            if error.is::<io::Error>() {
                return Err(error);
            }
            reader.cipher = cipher_for(previous);
        }
        Ok(reader)
    }

    pub fn chunk_count(&self) -> u64 {
        self.chunk_count
    }

    /// The container's random nonce prefix: no other container shares it, and none can be made
    /// to without the key, since every chunk is sealed under it.
    pub fn prefix(&self) -> &[u8; NONCE_PREFIX_SIZE] {
        &self.prefix
    }

    pub fn read_chunk(&mut self, index: u64) -> Result<Vec<u8>> {
        if index >= self.chunk_count {
            bail!("chunk {index} is past the end of the blob");
        }
        let last: bool = index + 1 == self.chunk_count;
        let plain_len: u64 = if last {
            self.plain_size - index * CHUNK_SIZE_U64
        } else {
            CHUNK_SIZE_U64
        };
        self.input.seek(SeekFrom::Start(
            BLOB_HEADER_SIZE + index * (CHUNK_SIZE_U64 + TAG_SIZE),
        ))?;
        let mut sealed: Vec<u8> = vec![0_u8; usize::try_from(plain_len + TAG_SIZE)?];
        self.input.read_exact(&mut sealed)?;
        self.cipher
            .decrypt(
                &chunk_nonce(&self.prefix, index),
                Payload {
                    msg: &sealed,
                    aad: &chunk_aad(index, last),
                },
            )
            .map_err(|_| anyhow!("chunk {index} failed authentication"))
    }

    /// Reads plaintext bytes `start..=end`, which must lie inside the blob.
    pub fn read_range(&mut self, start: u64, end: u64) -> Result<Vec<u8>> {
        if start > end || end >= self.plain_size {
            bail!(
                "range {start}-{end} is outside a {} byte blob",
                self.plain_size
            );
        }
        let mut output: Vec<u8> = Vec::with_capacity(usize::try_from(end - start + 1)?);
        for index in start / CHUNK_SIZE_U64..=end / CHUNK_SIZE_U64 {
            let chunk: Zeroizing<Vec<u8>> = Zeroizing::new(self.read_chunk(index)?);
            let chunk_start: u64 = index * CHUNK_SIZE_U64;
            let from: usize = usize::try_from(start.saturating_sub(chunk_start))?;
            let to: usize = usize::try_from((end - chunk_start + 1).min(chunk.len() as u64))?;
            output.extend_from_slice(&chunk[from..to]);
        }
        Ok(output)
    }

    /// Authenticates every chunk; used before an original file is deleted.
    pub fn verify_all(&mut self) -> Result<()> {
        for index in 0..self.chunk_count {
            self.read_chunk(index)?;
        }
        Ok(())
    }

    /// Like `verify_all`, and compares the plain content with `hash` (BLAKE3, as hex): two blobs
    /// of one size swapped on disk both authenticate. A file imported before hashes has none.
    pub fn verify_content(&mut self, hash: Option<&str>) -> Result<()> {
        if hash.is_none() {
            return self.verify_all();
        }
        let mut check: ContentCheck = ContentCheck::new(hash);
        for index in 0..self.chunk_count {
            check.update(&Zeroizing::new(self.read_chunk(index)?));
        }
        check.finish()
    }
}

/// Reads a blob chunk after chunk, from the first, comparing its content with the hash the
/// index holds once the last is read: what was read must not be let out before `finish` passes.
pub struct CheckedReader<R: Read + Seek> {
    reader: BlobReader<R>,
    check: ContentCheck,
}

impl<R: Read + Seek> CheckedReader<R> {
    pub fn new(reader: BlobReader<R>, hash: Option<&str>) -> Self {
        Self {
            reader,
            check: ContentCheck::new(hash),
        }
    }

    pub fn chunk_count(&self) -> u64 {
        self.reader.chunk_count()
    }

    /// Chunk `index`; read each in turn from 0, or `finish` fails.
    pub fn read_chunk(&mut self, index: u64) -> Result<Vec<u8>> {
        let chunk: Vec<u8> = self.reader.read_chunk(index)?;
        self.check.update(&chunk);
        Ok(chunk)
    }

    /// Fails with `OtherContent` unless the chunks read are the content the hash names.
    pub fn finish(&self) -> Result<()> {
        self.check.finish()
    }
}

/// Compares a file's plain content, fed in order as it is read, with the hash the index holds
/// (BLAKE3, as hex), so a copy can be checked while it is written. Without a hash (a file
/// imported before hashes) there is nothing to compare and it always passes.
pub struct ContentCheck {
    expected: Option<String>,
    hasher: blake3::Hasher,
}

impl ContentCheck {
    #[must_use]
    pub fn new(expected: Option<&str>) -> Self {
        Self {
            expected: expected.map(str::to_owned),
            hasher: blake3::Hasher::new(),
        }
    }

    pub fn update(&mut self, plain: &[u8]) {
        if self.expected.is_some() {
            self.hasher.update(plain);
        }
    }

    /// Fails with `OtherContent` when what was fed is not the content the hash names.
    pub fn finish(&self) -> Result<()> {
        match &self.expected {
            Some(expected) if self.hasher.finalize().to_hex().as_str() != expected => {
                Err(OtherContent.into())
            }
            _ => Ok(()),
        }
    }
}

pub fn encrypt_bytes(key: &MasterKey, plain: &[u8]) -> Result<Vec<u8>> {
    let mut writer: BlobWriter<Vec<u8>> = BlobWriter::new(Vec::new(), key)?;
    let mut chunks: Peekable<Chunks<'_, u8>> = plain.chunks(CHUNK_SIZE).peekable();
    if chunks.peek().is_none() {
        writer.write_chunk(&[], true)?;
    }
    while let Some(chunk) = chunks.next() {
        writer.write_chunk(chunk, chunks.peek().is_none())?;
    }
    Ok(writer.finish()?.0)
}

pub fn decrypt_bytes(key: &MasterKey, blob: &[u8]) -> Result<Vec<u8>> {
    let body: u64 = (blob.len() as u64)
        .checked_sub(BLOB_HEADER_SIZE)
        .ok_or_else(|| anyhow!("blob is too short"))?;
    let chunks: u64 = body.div_ceil(CHUNK_SIZE_U64 + TAG_SIZE).max(1);
    let plain_size: u64 = body
        .checked_sub(chunks * TAG_SIZE)
        .ok_or_else(|| anyhow!("blob is too short"))?;
    let mut reader: BlobReader<io::Cursor<&[u8]>> =
        BlobReader::open(std::io::Cursor::new(blob), key, plain_size)?;
    let mut output: Vec<u8> = Vec::with_capacity(usize::try_from(plain_size)?);
    for index in 0..reader.chunk_count() {
        output.extend_from_slice(&Zeroizing::new(reader.read_chunk(index)?));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn from_hex_reads_what_to_hex_wrote_and_refuses_anything_else() {
        assert_eq!(from_hex::<2>(&to_hex(&[0x0f, 0xa9])), Some([0x0f, 0xa9]));
        let refused: [Option<[u8; 2]>; 5] =
            ["0fa", "0fa9aa", "0FA9", "0fg9", ""].map(from_hex::<2>);
        assert_eq!(refused, [None; 5]);
    }

    #[test]
    fn from_hex_bytes_reads_any_length_to_hex_wrote_and_refuses_anything_else() {
        let read: [Option<Vec<u8>>; 2] =
            [&[0x0f, 0xa9, 0x00][..], &[]].map(|bytes| from_hex_bytes(&to_hex(bytes)));
        assert_eq!(read, [Some(vec![0x0f, 0xa9, 0x00]), Some(Vec::new())]);
        let refused: [Option<Vec<u8>>; 3] = ["0fa", "0FA9", "0fg9"].map(from_hex_bytes);
        assert_eq!(refused, [None, None, None]);
    }

    #[test]
    fn open_reads_what_seal_wrote_only_with_the_same_key_nonce_and_aad() -> TestResult {
        let key: MasterKey = MasterKey::generate()?.derive("test");
        let nonce: [u8; 24] = [1; 24];
        let sealed: Vec<u8> = key.seal(&nonce, b"aad", b"secret")?;
        assert_eq!(key.open(&nonce, b"aad", &sealed)?.as_slice(), b"secret");
        assert!(key.open(&[2; 24], b"aad", &sealed).is_err());
        assert!(key.open(&nonce, b"other", &sealed).is_err());
        assert!(
            MasterKey::generate()?
                .open(&nonce, b"aad", &sealed)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn keys_derived_for_other_uses_differ_from_each_other_and_from_the_key() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let first: MasterKey = key.derive("one");
        assert!(first.is_same(&key.derive("one")));
        assert!(!first.is_same(&key.derive("two")));
        assert!(!first.is_same(&key));
        Ok(())
    }

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    const FAST_KDF: KdfParams = KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    };

    fn pattern(size: usize) -> Vec<u8> {
        (0..size)
            .map(|index| u8::try_from(index % 251).unwrap_or_default())
            .collect()
    }

    macro_rules! round_trip_tests {
        ($($name:ident: $size:expr,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                let key: MasterKey = MasterKey::generate()?;
                let plain: Vec<u8> = pattern($size);
                let blob: Vec<u8> = encrypt_bytes(&key, &plain)?;
                assert_eq!(decrypt_bytes(&key, &blob)?, plain);
                Ok(())
            }
        )*};
    }

    round_trip_tests! {
        encrypt_then_decrypt_with_empty_input_returns_input: 0,
        encrypt_then_decrypt_with_one_byte_returns_input: 1,
        encrypt_then_decrypt_just_under_a_chunk_returns_input: CHUNK_SIZE - 1,
        encrypt_then_decrypt_exactly_one_chunk_returns_input: CHUNK_SIZE,
        encrypt_then_decrypt_just_over_a_chunk_returns_input: CHUNK_SIZE + 1,
        encrypt_then_decrypt_several_chunks_returns_input: 2 * CHUNK_SIZE + 5,
    }

    #[test]
    fn decrypt_with_another_key_fails() -> TestResult {
        let blob: Vec<u8> = encrypt_bytes(&MasterKey::generate()?, b"secret")?;
        assert!(decrypt_bytes(&MasterKey::generate()?, &blob).is_err());
        Ok(())
    }

    #[test]
    fn decrypt_with_a_flipped_bit_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let mut blob: Vec<u8> = encrypt_bytes(&key, b"secret")?;
        let last: usize = blob.len() - 1;
        blob[last] ^= 1;
        assert!(decrypt_bytes(&key, &blob).is_err());
        Ok(())
    }

    #[test]
    fn decrypt_with_the_last_chunk_removed_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let blob: Vec<u8> = encrypt_bytes(&key, &pattern(2 * CHUNK_SIZE))?;
        let truncated: &[u8] =
            &blob[..usize::try_from(BLOB_HEADER_SIZE + CHUNK_SIZE_U64 + TAG_SIZE)?];
        assert!(decrypt_bytes(&key, truncated).is_err());
        Ok(())
    }

    #[test]
    fn read_range_across_a_chunk_boundary_returns_those_bytes() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let plain: Vec<u8> = pattern(2 * CHUNK_SIZE + 10);
        let blob: Vec<u8> = encrypt_bytes(&key, &plain)?;
        let mut reader: BlobReader<Cursor<Vec<u8>>> =
            BlobReader::open(Cursor::new(blob), &key, plain.len() as u64)?;
        let start: u64 = CHUNK_SIZE_U64 - 3;
        let end: u64 = 2 * CHUNK_SIZE_U64 + 2;
        assert_eq!(
            reader.read_range(start, end)?,
            plain[CHUNK_SIZE - 3..=2 * CHUNK_SIZE + 2]
        );
        Ok(())
    }

    /// Reads every chunk of `plain`'s blob in turn, checked against `hash`.
    fn read_checked(plain: &[u8], hash: Option<&str>) -> Result<()> {
        let key: MasterKey = MasterKey::generate()?;
        let blob: Vec<u8> = encrypt_bytes(&key, plain)?;
        let opened: BlobReader<Cursor<Vec<u8>>> =
            BlobReader::open(Cursor::new(blob), &key, plain.len() as u64)?;
        let mut reader: CheckedReader<Cursor<Vec<u8>>> = CheckedReader::new(opened, hash);
        for index in 0..reader.chunk_count() {
            reader.read_chunk(index)?;
        }
        reader.finish()
    }

    #[test]
    fn checked_reader_passes_the_content_its_hash_names_or_with_no_hash() -> TestResult {
        let plain: Vec<u8> = pattern(CHUNK_SIZE + 10);
        let hash: String = blake3::hash(&plain).to_hex().to_string();
        read_checked(&plain, Some(&hash))?;
        read_checked(&plain, None)?;
        Ok(())
    }

    #[test]
    fn checked_reader_of_another_content_fails_as_other_content() {
        let hash: String = blake3::hash(b"the file the index lists")
            .to_hex()
            .to_string();
        let checked: Result<()> = read_checked(b"another file of other size", Some(&hash));
        assert!(checked.is_err_and(|error| error.is::<OtherContent>()));
    }

    #[test]
    fn read_range_past_the_end_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let blob: Vec<u8> = encrypt_bytes(&key, b"0123456789")?;
        let mut reader: BlobReader<Cursor<Vec<u8>>> =
            BlobReader::open(Cursor::new(blob), &key, 10)?;
        assert!(reader.read_range(5, 10).is_err());
        Ok(())
    }

    #[test]
    fn writer_rejects_a_short_chunk_that_is_not_last() -> TestResult {
        let mut writer: BlobWriter<Vec<u8>> = BlobWriter::new(Vec::new(), &MasterKey::generate()?)?;
        assert!(writer.write_chunk(b"short", false).is_err());
        Ok(())
    }

    #[test]
    fn unwrap_key_with_the_right_password_returns_the_master_key() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let salt: [u8; 16] = random_bytes::<16>()?;
        let password_key: Zeroizing<[u8; 32]> =
            derive_key("correct horse battery", &salt, FAST_KDF)?;
        let wrapped: WrappedKey = wrap_key(&key, &password_key)?;
        let unwrapped: MasterKey = unwrap_key(&wrapped, &password_key)?;
        assert_eq!(*unwrapped.bytes, *key.bytes);
        Ok(())
    }

    #[test]
    fn unwrap_key_with_the_wrapping_key_returns_the_wrapped_key() -> TestResult {
        let (key, wrapping): (MasterKey, MasterKey) =
            (MasterKey::generate()?, MasterKey::generate()?);
        let unwrapped: MasterKey = unwrap_key_with(&wrap_key_with(&key, &wrapping)?, &wrapping)?;
        assert_eq!(*unwrapped.bytes, *key.bytes);
        Ok(())
    }

    #[test]
    fn decrypt_with_a_key_holding_the_previous_one_opens_blobs_of_either() -> TestResult {
        let (old, new): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let both: MasterKey = new.with_previous(&old);
        let blobs: [Vec<u8>; 2] = [
            encrypt_bytes(&old, b"before")?,
            encrypt_bytes(&new, b"after")?,
        ];
        assert_eq!(decrypt_bytes(&both, &blobs[0])?, b"before");
        assert_eq!(decrypt_bytes(&both, &blobs[1])?, b"after");
        Ok(())
    }

    /// A blob on a drive that fails once its header is read.
    struct FailingDrive(Cursor<Vec<u8>>);

    impl Read for FailingDrive {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.position() >= BLOB_HEADER_SIZE {
                return Err(io::Error::other("bad sector"));
            }
            self.0.read(buffer)
        }
    }

    impl Seek for FailingDrive {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.0.seek(to)
        }
    }

    #[test]
    fn open_during_a_rekey_reports_a_failed_read_as_such() -> TestResult {
        let (old, new): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let blob: Vec<u8> = encrypt_bytes(&new, b"after")?;
        let drive: FailingDrive = FailingDrive(Cursor::new(blob));
        let opened: Result<BlobReader<FailingDrive>> =
            BlobReader::open(drive, &new.with_previous(&old), 5);
        assert!(opened.err().is_some_and(|error| error.is::<io::Error>()));
        Ok(())
    }

    #[test]
    fn encrypt_with_a_key_holding_the_previous_one_uses_the_new_key() -> TestResult {
        let (old, new): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let blob: Vec<u8> = encrypt_bytes(&new.with_previous(&old), b"after")?;
        assert_eq!(decrypt_bytes(&new, &blob)?, b"after");
        assert!(decrypt_bytes(&old, &blob).is_err());
        Ok(())
    }

    #[test]
    fn current_drops_the_previous_key() -> TestResult {
        let (old, new): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let blob: Vec<u8> = encrypt_bytes(&old, b"before")?;
        assert!(decrypt_bytes(&new.with_previous(&old).current(), &blob).is_err());
        Ok(())
    }

    #[test]
    fn unwrap_key_with_a_wrong_password_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let salt: [u8; 16] = random_bytes::<16>()?;
        let password_key: Zeroizing<[u8; 32]> =
            derive_key("correct horse battery", &salt, FAST_KDF)?;
        let wrapped: WrappedKey = wrap_key(&key, &password_key)?;
        let wrong_key: Zeroizing<[u8; 32]> = derive_key("wrong horse battery", &salt, FAST_KDF)?;
        assert!(unwrap_key(&wrapped, &wrong_key).is_err());
        Ok(())
    }

    #[test]
    fn derive_key_with_excessive_memory_fails() {
        let params: KdfParams = KdfParams {
            memory_kib: KdfParams::MOST.memory_kib + 1,
            ..FAST_KDF
        };
        assert!(derive_key("password", b"0123456789abcdef", params).is_err());
    }

    #[test]
    fn is_within_limits_accepts_up_to_the_most_and_no_more() {
        let most: KdfParams = KdfParams {
            memory_kib: 256 * 1024,
            iterations: 12,
            parallelism: 4,
        };
        let written_before: KdfParams = KdfParams {
            memory_kib: 64 * 1024,
            ..KdfParams::RECOMMENDED
        };
        let results: [bool; 7] = [
            FAST_KDF,
            written_before,
            KdfParams::RECOMMENDED,
            most,
            KdfParams {
                memory_kib: most.memory_kib + 1,
                ..most
            },
            KdfParams {
                iterations: most.iterations + 1,
                ..most
            },
            KdfParams {
                parallelism: most.parallelism + 1,
                ..most
            },
        ]
        .map(KdfParams::is_within_limits);
        assert_eq!(results, [true, true, true, true, false, false, false]);
    }

    #[test]
    fn to_hex_encodes_each_byte_as_two_lowercase_digits() {
        assert_eq!(to_hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }
}
