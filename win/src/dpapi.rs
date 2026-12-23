//! DPAPI in the current user's scope: what `protect` returns only opens again for this Windows
//! account on this PC, so a copied file is useless elsewhere.

use std::io;
use std::slice;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;
use zeroize::{Zeroize, Zeroizing};

/// Encrypts `secret` for this Windows account. `purpose` is mixed in: `unprotect` needs it again.
pub fn protect(secret: &[u8], purpose: &[u8]) -> io::Result<Vec<u8>> {
    let (input, entropy): (CRYPT_INTEGER_BLOB, CRYPT_INTEGER_BLOB) =
        (blob(secret)?, blob(purpose)?);
    let mut output: CRYPT_INTEGER_BLOB = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both input blobs point at live slices of their stated length for the whole call,
    // which only reads them, and `output` is a valid place for the result.
    unsafe {
        CryptProtectData(
            &raw const input,
            PCWSTR::null(),
            Some(&raw const entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output,
        )
    }?;
    Ok(take(output)?.to_vec())
}

/// Decrypts what `protect` returned for this account and `purpose`; anything else is an error.
pub fn unprotect(sealed: &[u8], purpose: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    let (input, entropy): (CRYPT_INTEGER_BLOB, CRYPT_INTEGER_BLOB) =
        (blob(sealed)?, blob(purpose)?);
    let mut output: CRYPT_INTEGER_BLOB = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`: the inputs are live slices only read, `output` a valid place.
    unsafe {
        CryptUnprotectData(
            &raw const input,
            None,
            Some(&raw const entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &raw mut output,
        )
    }?;
    take(output)
}

/// A blob DPAPI only reads: the pointer is `*mut` in the binding, but never written through.
fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(io::Error::other)?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Copies DPAPI's output, wipes it and frees it.
fn take(output: CRYPT_INTEGER_BLOB) -> io::Result<Zeroizing<Vec<u8>>> {
    if output.pbData.is_null() {
        return Ok(Zeroizing::new(Vec::new()));
    }
    let length: usize = usize::try_from(output.cbData).map_err(io::Error::other)?;
    // SAFETY: on success DPAPI set `pbData` to a buffer of `cbData` bytes it allocated with
    // LocalAlloc for the caller alone; it stays valid until the LocalFree below.
    let returned: &mut [u8] = unsafe { slice::from_raw_parts_mut(output.pbData, length) };
    let copy: Zeroizing<Vec<u8>> = Zeroizing::new(returned.to_vec());
    returned.zeroize();
    // SAFETY: the buffer came from LocalAlloc in DPAPI and is freed once, here; `returned` is
    // not used past this point.
    unsafe { LocalFree(Some(HLOCAL(output.pbData.cast()))) };
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PURPOSE: &[u8] = b"fortress test";

    #[test]
    fn unprotect_gives_back_what_protect_sealed() -> io::Result<()> {
        let sealed: Vec<u8> = protect(b"device secret", PURPOSE)?;
        assert_ne!(sealed.as_slice(), b"device secret");
        assert_eq!(unprotect(&sealed, PURPOSE)?.as_slice(), b"device secret");
        Ok(())
    }

    #[test]
    fn unprotect_with_another_purpose_fails() -> io::Result<()> {
        let sealed: Vec<u8> = protect(b"device secret", PURPOSE)?;
        assert!(unprotect(&sealed, b"another purpose").is_err());
        Ok(())
    }

    #[test]
    fn unprotect_of_altered_bytes_fails() -> io::Result<()> {
        let mut sealed: Vec<u8> = protect(b"device secret", PURPOSE)?;
        let last: usize = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(unprotect(&sealed, PURPOSE).is_err());
        assert!(unprotect(b"", PURPOSE).is_err());
        Ok(())
    }
}
