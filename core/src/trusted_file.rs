//! Which file of the vault a JSON document was written as. Every file is encrypted with the same
//! key, so an imported document copied over `settings.bin` would open as well as the real one:
//! the files Fortress trusts start with a proof only it can make, bound to their role.

use anyhow::{Result, bail};
use zeroize::Zeroizing;

use crate::crypto::{MasterKey, decrypt_bytes, encrypt_bytes};

const PROOF_START: &[u8] = br#"{"proof":""#;
const PROOF_END: &[u8] = br#"","#;
const PROOF_CHARS: usize = 64;

/// A file Fortress acts on once decrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustedFile {
    Index,
    Settings,
    ExportList,
}

impl TrustedFile {
    const fn context(self) -> &'static str {
        match self {
            Self::Index => "fortress index proof v1",
            Self::Settings => "fortress settings proof v1",
            Self::ExportList => "fortress export list proof v1",
        }
    }

    /// `json`, an object with one field at least, encrypted with its proof.
    pub fn seal(self, key: &MasterKey, json: &[u8]) -> Result<Vec<u8>> {
        encrypt_bytes(key, &self.prove(key, json))
    }

    /// The JSON `seal` encrypted for this role; fails for anything else the key opens.
    pub fn open(self, key: &MasterKey, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let plain: Zeroizing<Vec<u8>> = Zeroizing::new(decrypt_bytes(key, bytes)?);
        if !self.is_proved(key, &plain) {
            bail!("it was not written as this file of the vault");
        }
        Ok(plain)
    }

    /// `bytes` sealed under the current key of `key`, their proof made again. `None` when they
    /// already are, or when they are not of this role under either key.
    pub fn resealed(self, key: &MasterKey, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        let current: MasterKey = key.current();
        let Ok(plain): Result<Zeroizing<Vec<u8>>> = self.open(key, bytes) else {
            return Ok(None);
        };
        if self.open(&current, bytes).is_ok() {
            return Ok(None);
        }
        let start: usize = PROOF_START.len() + PROOF_CHARS + PROOF_END.len();
        let json: Zeroizing<Vec<u8>> = Zeroizing::new([b"{", &plain[start..]].concat());
        self.seal(&current, &json).map(Some)
    }

    /// `bytes`, written before proofs existed, sealed with one. `None` when they have a proof
    /// already or hold no JSON object.
    pub fn adopted(self, key: &MasterKey, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        let plain: Zeroizing<Vec<u8>> = Zeroizing::new(decrypt_bytes(key, bytes)?);
        if self.is_proved(key, &plain) || !plain.starts_with(b"{") {
            return Ok(None);
        }
        self.seal(key, &plain).map(Some)
    }

    /// The proof goes first in the object: Fortress 1.1 and older skip a field they do not know.
    fn prove(self, key: &MasterKey, json: &[u8]) -> Zeroizing<Vec<u8>> {
        let fields: &[u8] = json.strip_prefix(b"{").unwrap_or(json);
        let proof: String = key.proof(self.context(), fields);
        Zeroizing::new([PROOF_START, proof.as_bytes(), PROOF_END, fields].concat())
    }

    /// True when `prove` made `json` for this role, with `key` or the one it replaces.
    pub fn is_proved(self, key: &MasterKey, json: &[u8]) -> bool {
        let Some((proof, rest)): Option<(&[u8], &[u8])> = json
            .strip_prefix(PROOF_START)
            .and_then(|rest| rest.split_at_checked(PROOF_CHARS))
        else {
            return false;
        };
        rest.strip_prefix(PROOF_END).is_some_and(|fields| {
            key.with_older()
                .iter()
                .any(|key| key.proof(self.context(), fields).as_bytes() == proof)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestResult;

    const JSON: &[u8] = br#"{"kind":"any","entries":[]}"#;

    #[test]
    fn a_proof_holds_for_its_role_its_key_and_its_content_only() -> TestResult {
        let (key, other): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let proved: Zeroizing<Vec<u8>> = TrustedFile::Settings.prove(&key, JSON);
        let mut altered: Vec<u8> = proved.to_vec();
        let last: usize = altered.len() - 2;
        altered[last] ^= 1;
        assert!(TrustedFile::Settings.is_proved(&key, &proved));
        assert!(TrustedFile::Settings.is_proved(&other.with_previous(&key), &proved));
        assert!(!TrustedFile::ExportList.is_proved(&key, &proved));
        assert!(!TrustedFile::Settings.is_proved(&other, &proved));
        assert!(!TrustedFile::Settings.is_proved(&key, &altered));
        for unproved in [JSON, b"", b"{}", br#"{"proof":"","kind":"any"}"#] {
            assert!(!TrustedFile::Settings.is_proved(&key, unproved));
        }
        Ok(())
    }

    #[test]
    fn a_file_is_sealed_again_for_a_new_key_and_an_old_one_adopted() -> TestResult {
        let (old, new): (MasterKey, MasterKey) = (MasterKey::generate()?, MasterKey::generate()?);
        let both: MasterKey = new.with_previous(&old);
        let sealed: Vec<u8> = TrustedFile::Index.seal(&old, JSON)?;
        let renewed: Vec<u8> = TrustedFile::Index
            .resealed(&both, &sealed)?
            .ok_or("not sealed again")?;
        assert!(TrustedFile::Index.open(&new, &renewed).is_ok());
        assert_eq!(TrustedFile::Index.resealed(&both, &renewed)?, None);
        assert_eq!(TrustedFile::Settings.resealed(&both, &sealed)?, None);
        let unproved: Vec<u8> = encrypt_bytes(&new, JSON)?;
        let adopted: Vec<u8> = TrustedFile::Index
            .adopted(&new, &unproved)?
            .ok_or("not adopted")?;
        assert!(TrustedFile::Index.open(&new, &unproved).is_err());
        assert!(TrustedFile::Index.open(&new, &adopted).is_ok());
        assert_eq!(TrustedFile::Index.adopted(&new, &adopted)?, None);
        Ok(())
    }

    #[test]
    fn a_proved_document_is_still_json_with_its_own_fields() -> TestResult {
        let proved: Zeroizing<Vec<u8>> = TrustedFile::Index.prove(&MasterKey::generate()?, JSON);
        let read: serde_json::Value = serde_json::from_slice(&proved)?;
        assert_eq!(read["kind"], "any");
        Ok(())
    }
}
