//! HMAC by Windows, for one-time codes.

use std::io;

use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HMAC_SHA1_ALG_HANDLE, BCRYPT_HMAC_SHA256_ALG_HANDLE,
    BCRYPT_HMAC_SHA512_ALG_HANDLE, BCryptHash,
};

#[derive(Clone, Copy, Debug)]
pub enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

pub fn hmac(algorithm: Algorithm, key: &[u8], message: &[u8]) -> io::Result<Vec<u8>> {
    let (handle, length): (BCRYPT_ALG_HANDLE, usize) = match algorithm {
        Algorithm::Sha1 => (BCRYPT_HMAC_SHA1_ALG_HANDLE, 20),
        Algorithm::Sha256 => (BCRYPT_HMAC_SHA256_ALG_HANDLE, 32),
        Algorithm::Sha512 => (BCRYPT_HMAC_SHA512_ALG_HANDLE, 64),
    };
    let mut hash: Vec<u8> = vec![0; length];
    // SAFETY: the handle is one Windows always has; the slices live for the whole call, which
    // only writes the hash, of the length its algorithm gives.
    unsafe { BCryptHash(handle, Some(key), message, &mut hash) }.ok()?;
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 2202 and RFC 4231, second test case.
    #[test]
    fn hmac_gives_the_published_values() -> io::Result<()> {
        let starts: [(Algorithm, [u8; 4]); 3] = [
            (Algorithm::Sha1, [0xef, 0xfc, 0xdf, 0x6a]),
            (Algorithm::Sha256, [0x5b, 0xdc, 0xc1, 0x46]),
            (Algorithm::Sha512, [0x16, 0x4b, 0x7a, 0x7b]),
        ];
        for (algorithm, start) in starts {
            let hash: Vec<u8> = hmac(algorithm, b"Jefe", b"what do ya want for nothing?")?;
            assert_eq!(hash[..4], start);
        }
        Ok(())
    }
}
