//! What a password needs of the system: a clipboard that keeps no trace of it, and the keyed hash
//! one-time codes are made with.

use anyhow::Result;

use fortress_core::otp::HashKind;
#[cfg(windows)]
use fortress_win::clipboard;
#[cfg(windows)]
use fortress_win::keyed_hash::{Algorithm, hmac};

/// Where a password is copied to, so tests copy nowhere.
pub trait SecretClipboard: Send + Sync {
    /// Copies `text` and returns the number of this copy.
    fn copy(&self, text: &str) -> Result<u32>;
    /// Takes that copy back, unless something else was copied since.
    fn clear(&self, copied: u32) -> Result<()>;
}

#[cfg(windows)]
pub struct WindowsClipboard;

#[cfg(windows)]
impl SecretClipboard for WindowsClipboard {
    fn copy(&self, text: &str) -> Result<u32> {
        Ok(clipboard::copy_secret(text)?)
    }

    fn clear(&self, copied: u32) -> Result<()> {
        Ok(clipboard::clear_secret(copied)?)
    }
}

#[cfg(not(windows))]
pub fn keyed_hash(kind: HashKind, key: &[u8], message: &[u8]) -> Result<Vec<u8>> {
    let algorithm: ring::hmac::Algorithm = match kind {
        HashKind::Sha1 => ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        HashKind::Sha256 => ring::hmac::HMAC_SHA256,
        HashKind::Sha512 => ring::hmac::HMAC_SHA512,
    };
    let key: ring::hmac::Key = ring::hmac::Key::new(algorithm, key);
    Ok(ring::hmac::sign(&key, message).as_ref().to_vec())
}

#[cfg(windows)]
pub fn keyed_hash(kind: HashKind, key: &[u8], message: &[u8]) -> Result<Vec<u8>> {
    let algorithm: Algorithm = match kind {
        HashKind::Sha1 => Algorithm::Sha1,
        HashKind::Sha256 => Algorithm::Sha256,
        HashKind::Sha512 => Algorithm::Sha512,
    };
    Ok(hmac(algorithm, key, message)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fortress_core::otp::Otp;
    use fortress_core::testing::TestResult;

    /// RFC 6238, appendix B: the secrets are the digits 1 to 0, as long as each hash.
    #[test]
    fn one_time_codes_are_those_of_the_standard() -> TestResult {
        const SHA1: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        const SHA256: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA";
        for (hash, secret, time, code) in [
            ("SHA1", SHA1, 59, "94287082"),
            ("SHA1", SHA1, 1_111_111_109, "07081804"),
            ("SHA1", SHA1, 20_000_000_000, "65353130"),
            ("SHA256", SHA256, 59, "46119246"),
            ("SHA256", SHA256, 1_234_567_890, "91819424"),
        ] {
            let otp: Otp = Otp::parse(&format!(
                "otpauth://totp/x?secret={secret}&algorithm={hash}&digits=8"
            ))?;
            assert_eq!(otp.code(time, &keyed_hash)?, code);
        }
        Ok(())
    }
}
