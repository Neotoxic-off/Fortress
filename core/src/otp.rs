//! One-time codes (RFC 6238), made from the secret a site shows as a QR code or as text. The
//! keyed hash comes from the caller: on Windows it is the system's own.

use anyhow::Result;
use zeroize::Zeroizing;

use crate::vault::VaultError;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const NOT_A_SECRET: &str =
    "That is not a one-time code secret. Copy the text the site shows next to its QR code.";
const ADDRESS: &str = "otpauth://totp/";
const LONGEST_PERIOD: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashKind {
    Sha1,
    Sha256,
    Sha512,
}

/// The keyed hash of a message: `(kind, key, message)`.
pub type KeyedHash<'a> = &'a dyn Fn(HashKind, &[u8], &[u8]) -> Result<Vec<u8>>;

pub struct Otp {
    key: Zeroizing<Vec<u8>>,
    hash: HashKind,
    digits: u32,
    period: u64,
}

fn refused() -> VaultError {
    VaultError::Rejected(NOT_A_SECRET.to_owned())
}

fn decode_base32(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut bytes: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(text.len()));
    let (mut bits, mut count): (u32, u32) = (0, 0);
    for character in text.bytes().filter(|byte| !b" -=".contains(byte)) {
        let value: usize = BASE32
            .iter()
            .position(|symbol| *symbol == character.to_ascii_uppercase())?;
        bits = (bits << 5) | u32::try_from(value).ok()?;
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push(u8::try_from((bits >> count) & 0xff).ok()?);
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}

impl Otp {
    /// Reads the bare secret, or the `otpauth://totp/` address a QR code holds.
    pub fn parse(text: &str) -> Result<Self, VaultError> {
        let text: &str = text.trim();
        let mut otp: Self = Self {
            key: Zeroizing::default(),
            hash: HashKind::Sha1,
            digits: 6,
            period: 30,
        };
        let is_address: bool = text
            .get(..ADDRESS.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(ADDRESS));
        if !is_address {
            otp.key = decode_base32(text).ok_or_else(refused)?;
            return Ok(otp);
        }
        let (_, query): (&str, &str) = text.split_once('?').ok_or_else(refused)?;
        for (name, value) in query.split('&').filter_map(|part| part.split_once('=')) {
            otp.read(name, value).ok_or_else(refused)?;
        }
        if otp.key.is_empty() {
            return Err(refused());
        }
        Ok(otp)
    }

    fn read(&mut self, name: &str, value: &str) -> Option<()> {
        match name {
            // The padding is the only part of a secret an address may escape.
            "secret" => self.key = decode_base32(&Zeroizing::new(value.replace("%3D", "")))?,
            "digits" => {
                self.digits = value
                    .parse()
                    .ok()
                    .filter(|digits| (6..=8).contains(digits))?;
            }
            "period" => {
                self.period = value
                    .parse()
                    .ok()
                    .filter(|period| (1..=LONGEST_PERIOD).contains(period))?;
            }
            "algorithm" => {
                self.hash = match value.to_ascii_uppercase().as_str() {
                    "SHA1" => HashKind::Sha1,
                    "SHA256" => HashKind::Sha256,
                    "SHA512" => HashKind::Sha512,
                    _ => return None,
                };
            }
            _ => {}
        }
        Some(())
    }

    /// Seconds the code of `now` still holds.
    #[must_use]
    pub fn remaining(&self, now: u64) -> u64 {
        self.period - now % self.period
    }

    #[must_use]
    pub fn period(&self) -> u64 {
        self.period
    }

    /// The code at `now`, in seconds since the Unix epoch.
    pub fn code(&self, now: u64, keyed_hash: KeyedHash<'_>) -> Result<String> {
        let counter: [u8; 8] = (now / self.period).to_be_bytes();
        let hash: Vec<u8> = keyed_hash(self.hash, &self.key, &counter)?;
        let start: usize = usize::from(hash.last().copied().unwrap_or(0) & 0x0f);
        let part: [u8; 4] = hash
            .get(start..start + 4)
            .and_then(|part| part.try_into().ok())
            .ok_or_else(|| anyhow::anyhow!("a hash of {} bytes", hash.len()))?;
        let number: u32 = (u32::from_be_bytes(part) & 0x7fff_ffff) % 10_u32.pow(self.digits);
        let width: usize = usize::try_from(self.digits)?;
        Ok(format!("{number:0width$}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestResult;

    #[test]
    fn base32_is_read_in_any_case_with_spaces_and_padding() {
        for text in [
            "JBSWY3DPEHPK3PXP",
            "jbsw y3dp ehpk 3pxp",
            "JBSW-Y3DP-EHPK-3PXP====",
        ] {
            let bytes: Option<Zeroizing<Vec<u8>>> = decode_base32(text);
            assert_eq!(
                bytes.as_deref().map(Vec::as_slice),
                Some(&b"Hello!\xde\xad\xbe\xef"[..])
            );
        }
    }

    #[test]
    fn an_address_sets_the_digits_the_period_and_the_hash() -> TestResult {
        let otp: Otp = Otp::parse(
            "otpauth://totp/Site:me?secret=JBSWY3DPEHPK3PXP&issuer=Site&algorithm=SHA256&digits=8&period=60",
        )?;
        assert_eq!(
            (otp.hash, otp.digits, otp.period),
            (HashKind::Sha256, 8, 60)
        );
        assert_eq!(otp.remaining(61), 59);
        Ok(())
    }

    #[test]
    fn what_is_no_secret_is_refused() {
        for text in [
            "",
            "   ",
            "not a secret!",
            "otpauth://totp/x",
            "otpauth://totp/x?issuer=a",
            "otpauth://hotp/x?secret=JBSWY3DPEHPK3PXP",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&digits=99",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&period=0",
            "otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&algorithm=MD5",
        ] {
            assert!(Otp::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_hash_too_short_is_an_error_and_no_panic() -> TestResult {
        let otp: Otp = Otp::parse("JBSWY3DPEHPK3PXP")?;
        assert!(otp.code(0, &|_, _, _| Ok(vec![0xff; 4])).is_err());
        assert!(otp.code(0, &|_, _, _| Ok(Vec::new())).is_err());
        Ok(())
    }
}
