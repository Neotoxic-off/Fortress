//! The encrypted sidecar `blobs/<id>.meta` written next to each imported blob: the file's name,
//! type, date and size. Only the unlock repair reads it, to give a file the index lost its name
//! back under "Recovered".

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::crypto::{MasterKey, decrypt_bytes, encrypt_bytes};

const KIND: &str = "fortress-blob-meta";
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMeta {
    pub name: String,
    pub mime: String,
    pub modified: u64,
    pub size: u64,
}

/// The purpose tag keeps another encrypted file of the vault from passing as a sidecar.
#[derive(Serialize, Deserialize)]
struct Sealed {
    kind: String,
    version: u32,
    meta: BlobMeta,
}

pub fn encode(key: &MasterKey, meta: &BlobMeta) -> Result<Vec<u8>> {
    let sealed: Sealed = Sealed {
        kind: KIND.to_owned(),
        version: VERSION,
        meta: meta.clone(),
    };
    let plain: Zeroizing<Vec<u8>> = Zeroizing::new(serde_json::to_vec(&sealed)?);
    encrypt_bytes(key, &plain)
}

pub fn decode(key: &MasterKey, bytes: &[u8]) -> Result<BlobMeta> {
    let plain: Zeroizing<Vec<u8>> = Zeroizing::new(decrypt_bytes(key, bytes)?);
    let sealed: Sealed = serde_json::from_slice(&plain)?;
    if sealed.kind != KIND || sealed.version != VERSION {
        bail!("not a Fortress blob sidecar");
    }
    Ok(sealed.meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestResult;

    fn meta() -> BlobMeta {
        BlobMeta {
            name: "Été.jpg".to_owned(),
            mime: "image/jpeg".to_owned(),
            modified: 1_700_000_000,
            size: 42,
        }
    }

    #[test]
    fn decode_of_an_encoded_sidecar_returns_it() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        assert_eq!(decode(&key, &encode(&key, &meta())?)?, meta());
        Ok(())
    }

    #[test]
    fn decode_with_another_key_fails() -> TestResult {
        let sealed: Vec<u8> = encode(&MasterKey::generate()?, &meta())?;
        assert!(decode(&MasterKey::generate()?, &sealed).is_err());
        Ok(())
    }

    #[test]
    fn decode_of_another_encrypted_file_of_the_vault_fails() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let index: Vec<u8> = encrypt_bytes(&key, br#"{"nodes":[],"purged":[]}"#)?;
        assert!(decode(&key, &index).is_err());
        Ok(())
    }
}
