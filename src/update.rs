//! Updates from the GitHub releases of Fortress. The latest release is offered when it is newer
//! than this build. Its manifest names the version, size and SHA-256 of `fortress.exe` and must be
//! signed by one of `SIGNING_KEYS`; the downloaded executable must match it before it replaces
//! this one. The release text, shown as the patch notes, is not signed: the page renders it as
//! inert Markdown.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
#[cfg(windows)]
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use fortress_core::crypto::to_hex;

const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Neotoxic-off/Fortress/releases/latest";
/// Generic, so the request tells GitHub nothing about this PC.
#[cfg(windows)]
const USER_AGENT: &str = "Fortress-updater";
const PRODUCT: &str = "fortress";
const MANIFEST_ASSET: &str = "fortress.manifest.json";
const SIGNATURE_ASSET: &str = "fortress.manifest.sig";
const EXECUTABLE_ASSET: &str = "fortress.exe";
const MAX_METADATA_BYTES: u64 = 1 << 20;
const MAX_EXECUTABLE_BYTES: u64 = 256 << 20;
#[cfg(windows)]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(windows)]
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest one request may take, the executable included.
#[cfg(windows)]
const REQUEST_TIMEOUT: Duration = Duration::from_mins(10);
const NEW_SUFFIX: &str = "new";
const OLD_SUFFIX: &str = "old";

/// The release signing key, held by the release workflow, then an offline backup key that can
/// sign an update that drops the first one if it ever leaks.
pub const SIGNING_KEYS: [[u8; 32]; 2] = [
    [
        0x51, 0x72, 0x0d, 0x34, 0xcc, 0x6d, 0xf4, 0xc1, 0x0a, 0xc8, 0x20, 0x87, 0x68, 0x49, 0x98,
        0xaa, 0x3c, 0x8a, 0x15, 0x2f, 0x7e, 0x19, 0x4d, 0x7c, 0xb2, 0x94, 0x87, 0xa6, 0x29, 0x5d,
        0xf0, 0x8c,
    ],
    [
        0x23, 0xb8, 0x55, 0x4a, 0x53, 0xc8, 0x4b, 0xc4, 0x79, 0x65, 0xcc, 0x22, 0x73, 0x1c, 0x60,
        0x31, 0x22, 0x63, 0xfd, 0xba, 0x9c, 0xee, 0x56, 0x2d, 0x58, 0x14, 0x50, 0x65, 0x4d, 0x1e,
        0xfe, 0xc8,
    ],
];

/// A release version, `1.2.3` or `v1.2.3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let bare: &str = text.strip_prefix('v').unwrap_or(text);
        let parts: Vec<u64> = bare
            .split('.')
            .map(str::parse)
            .collect::<Result<Vec<u64>, _>>()
            .with_context(|| format!("{text} is not a version"))?;
        let [major, minor, patch] = parts[..] else {
            bail!("{text} is not a version");
        };
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The version of this build.
pub fn current_version() -> Result<Version> {
    env!("CARGO_PKG_VERSION").parse()
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// The latest published release, as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub notes: String,
    manifest_url: String,
    signature_url: String,
    executable_url: String,
}

pub fn parse_release(json: &[u8]) -> Result<Release> {
    let release: GitHubRelease =
        serde_json::from_slice(json).context("the release description is not valid")?;
    let url = |name: &str| {
        release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .map(|asset| asset.browser_download_url.clone())
            .ok_or_else(|| anyhow!("the release has no {name}"))
    };
    Ok(Release {
        version: release.tag_name.parse()?,
        manifest_url: url(MANIFEST_ASSET)?,
        signature_url: url(SIGNATURE_ASSET)?,
        executable_url: url(EXECUTABLE_ASSET)?,
        notes: release.body.unwrap_or_default(),
    })
}

/// What the release workflow signs: the executable a release offers.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    product: String,
    version: String,
    size: u64,
    sha256: String,
}

/// The manifest, once one of `keys` is shown to have signed exactly these bytes and they offer
/// the `release` version.
pub fn verify_manifest(
    manifest: &[u8],
    signature: &[u8],
    keys: &[[u8; 32]],
    release: Version,
) -> Result<Manifest> {
    let signature: Signature =
        Signature::from_slice(signature).context("the update signature is malformed")?;
    let signed: bool = keys.iter().any(|key| {
        VerifyingKey::from_bytes(key)
            .is_ok_and(|key| key.verify_strict(manifest, &signature).is_ok())
    });
    ensure!(signed, "the update is not signed by Fortress");
    let parsed: Manifest =
        serde_json::from_slice(manifest).context("the update manifest is not valid")?;
    ensure!(
        parsed.product == PRODUCT,
        "the update is for another program"
    );
    ensure!(
        parsed.version.parse::<Version>()? == release,
        "the update manifest names another version"
    );
    ensure!(
        parsed.size <= MAX_EXECUTABLE_BYTES,
        "the update is too large"
    );
    Ok(parsed)
}

pub fn check_executable(executable: &[u8], manifest: &Manifest) -> Result<()> {
    ensure!(
        u64::try_from(executable.len())? == manifest.size,
        "the downloaded update has the wrong size"
    );
    ensure!(
        to_hex(&Sha256::digest(executable)) == manifest.sha256.to_ascii_lowercase(),
        "the downloaded update is damaged or altered"
    );
    Ok(())
}

/// Where update files come from: GitHub, or a fake in tests.
pub trait Source: Send + Sync {
    /// The body at `url`, refused past `limit` bytes. `received` is told how many bytes arrived
    /// so far.
    fn get<'a>(
        &'a self,
        url: &'a str,
        limit: u64,
        received: &'a (dyn Fn(u64) + Send + Sync),
    ) -> BoxFuture<'a, Result<Vec<u8>>>;
}

/// Fetches over HTTPS. Android has its own source: `reqwest` cannot check certificates there
/// without a Java library. The client is made at each request, so a failure to set it up only fails
/// that check and never the app start.
#[cfg(windows)]
pub struct GitHub;

#[cfg(windows)]
impl GitHub {
    fn client() -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .https_only(true)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()?)
    }
}

#[cfg(windows)]
impl Source for GitHub {
    fn get<'a>(
        &'a self,
        url: &'a str,
        limit: u64,
        received: &'a (dyn Fn(u64) + Send + Sync),
    ) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            let mut response: reqwest::Response =
                Self::client()?.get(url).send().await?.error_for_status()?;
            check_announced_length(response.content_length(), limit)?;
            let mut body: Vec<u8> = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                append_within(&mut body, &chunk, limit)?;
                received(u64::try_from(body.len())?);
            }
            Ok(body)
        })
    }
}

#[cfg(windows)]
fn check_announced_length(length: Option<u64>, limit: u64) -> Result<()> {
    ensure!(
        length.is_none_or(|length| length <= limit),
        "the download is larger than expected"
    );
    Ok(())
}

#[cfg(any(windows, test))]
fn append_within(body: &mut Vec<u8>, chunk: &[u8], limit: u64) -> Result<()> {
    ensure!(
        u64::try_from(body.len() + chunk.len())? <= limit,
        "the download is larger than expected"
    );
    body.extend_from_slice(chunk);
    Ok(())
}

pub async fn latest_release(source: &dyn Source) -> Result<Release> {
    parse_release(
        &source
            .get(LATEST_RELEASE_URL, MAX_METADATA_BYTES, &|_| {})
            .await?,
    )
}

/// The executable `release` offers, checked against its signed manifest. `progress` is told how
/// many of its bytes arrived, and of how many.
pub async fn download(
    source: &dyn Source,
    release: &Release,
    keys: &[[u8; 32]],
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<Vec<u8>> {
    let manifest: Vec<u8> = source
        .get(&release.manifest_url, MAX_METADATA_BYTES, &|_| {})
        .await?;
    let signature: Vec<u8> = source
        .get(&release.signature_url, MAX_METADATA_BYTES, &|_| {})
        .await?;
    let manifest: Manifest = verify_manifest(&manifest, &signature, keys, release.version)?;
    progress(0, manifest.size);
    let executable: Vec<u8> = source
        .get(&release.executable_url, manifest.size, &|received| {
            progress(received, manifest.size);
        })
        .await?;
    check_executable(&executable, &manifest)?;
    Ok(executable)
}

/// Puts `executable` in place of the program at `exe` and keeps the running one as `<exe>.old`
/// for the next start to remove: Windows lets a running program be renamed, not overwritten.
pub fn install(exe: &Path, executable: &[u8]) -> io::Result<()> {
    let new: PathBuf = sibling(exe, NEW_SUFFIX);
    let old: PathBuf = sibling(exe, OLD_SUFFIX);
    write_synced(&new, executable)?;
    remove_if_present(&old)?;
    fs::rename(exe, &old)?;
    if let Err(error) = fs::rename(&new, exe) {
        return Err(match fs::rename(&old, exe) {
            Ok(()) => error,
            Err(restore) => io::Error::other(format!(
                "{error}; putting the running program back also failed: {restore}"
            )),
        });
    }
    Ok(())
}

/// Removes a download that an earlier update left next to `exe` without installing it.
pub fn remove_unfinished(exe: &Path) -> io::Result<()> {
    remove_if_present(&sibling(exe, NEW_SUFFIX))
}

/// Removes the previous version an update kept next to `exe`. After Restart Now it may still be
/// closing, and Windows does not remove a running program: `pause` waits before another try, and
/// says whether to make one.
pub fn remove_previous(exe: &Path, mut pause: impl FnMut() -> bool) -> io::Result<()> {
    loop {
        match remove_if_present(&sibling(exe, OLD_SUFFIX)) {
            Err(_) if pause() => {}
            outcome => return outcome,
        }
    }
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = exe.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file: File = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use ed25519_dalek::{Signer, SigningKey};

    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    pub const RELEASE_KEY: [u8; 32] = [7; 32];
    const BACKUP_KEY: [u8; 32] = [9; 32];
    pub const EXECUTABLE: &[u8] = b"the new fortress.exe";
    const MANIFEST_URL: &str = "https://example.test/fortress.manifest.json";
    const SIGNATURE_URL: &str = "https://example.test/fortress.manifest.sig";
    const EXECUTABLE_URL: &str = "https://example.test/fortress.exe";

    pub fn public_keys() -> [[u8; 32]; 2] {
        [RELEASE_KEY, BACKUP_KEY]
            .map(|secret| SigningKey::from_bytes(&secret).verifying_key().to_bytes())
    }

    fn manifest_json(version: &str, executable: &[u8]) -> Vec<u8> {
        format!(
            r#"{{"product":"fortress","version":"{version}","size":{},"sha256":"{}"}}"#,
            executable.len(),
            to_hex(&Sha256::digest(executable))
        )
        .into_bytes()
    }

    fn sign(secret: [u8; 32], message: &[u8]) -> Vec<u8> {
        SigningKey::from_bytes(&secret)
            .sign(message)
            .to_bytes()
            .to_vec()
    }

    fn release_json(tag: &str) -> Vec<u8> {
        format!(
            r#"{{"tag_name":"{tag}","body":"- Faster import","assets":[
                {{"name":"fortress.exe","browser_download_url":"{EXECUTABLE_URL}"}},
                {{"name":"fortress.manifest.json","browser_download_url":"{MANIFEST_URL}"}},
                {{"name":"fortress.manifest.sig","browser_download_url":"{SIGNATURE_URL}"}}
            ]}}"#
        )
        .into_bytes()
    }

    /// Serves fixed bodies by URL, as GitHub would.
    pub struct FakeSource(pub HashMap<String, Vec<u8>>);

    impl FakeSource {
        /// A release `tag` whose manifest the release key signed for `executable`.
        pub fn offering(tag: &str, executable: &[u8]) -> Self {
            let manifest: Vec<u8> = manifest_json(tag.trim_start_matches('v'), executable);
            Self(HashMap::from([
                (LATEST_RELEASE_URL.to_owned(), release_json(tag)),
                (SIGNATURE_URL.to_owned(), sign(RELEASE_KEY, &manifest)),
                (MANIFEST_URL.to_owned(), manifest),
                (EXECUTABLE_URL.to_owned(), executable.to_vec()),
            ]))
        }
    }

    impl Source for FakeSource {
        fn get<'a>(
            &'a self,
            url: &'a str,
            limit: u64,
            received: &'a (dyn Fn(u64) + Send + Sync),
        ) -> BoxFuture<'a, Result<Vec<u8>>> {
            Box::pin(async move {
                let body: &Vec<u8> = self.0.get(url).ok_or_else(|| anyhow!("no {url}"))?;
                ensure!(
                    u64::try_from(body.len())? <= limit,
                    "the download is larger than expected"
                );
                received(u64::try_from(body.len())?);
                Ok(body.clone())
            })
        }
    }

    macro_rules! version_parses {
        ($($name:ident: $text:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!($text.parse::<Version>().ok(), $expected);
            }
        )*};
    }

    version_parses! {
        version_parses_three_numbers: "1.2.3" => Some(Version { major: 1, minor: 2, patch: 3 }),
        version_parses_a_tag: "v0.1.6" => Some(Version { major: 0, minor: 1, patch: 6 }),
        version_refuses_two_numbers: "1.2" => None,
        version_refuses_four_numbers: "1.2.3.4" => None,
        version_refuses_a_suffix: "1.2.3-beta" => None,
        version_refuses_empty_text: "" => None,
    }

    #[test]
    fn versions_order_by_number_not_by_text() -> TestResult {
        assert!("0.1.10".parse::<Version>()? > "0.1.9".parse::<Version>()?);
        assert!("1.0.0".parse::<Version>()? > "0.99.99".parse::<Version>()?);
        Ok(())
    }

    #[test]
    fn current_version_is_the_package_version() -> TestResult {
        assert_eq!(current_version()?.to_string(), env!("CARGO_PKG_VERSION"));
        Ok(())
    }

    #[test]
    fn parse_release_reads_the_version_notes_and_assets() -> TestResult {
        let release: Release = parse_release(&release_json("v0.2.0"))?;
        assert_eq!(release.version, "0.2.0".parse()?);
        assert_eq!(release.notes, "- Faster import");
        assert_eq!(release.executable_url, EXECUTABLE_URL);
        Ok(())
    }

    #[test]
    fn parse_release_without_a_signature_is_refused() {
        let json: &[u8; 212] = br#"{"tag_name":"v0.2.0","assets":[
            {"name":"fortress.exe","browser_download_url":"https://example.test/a"},
            {"name":"fortress.manifest.json","browser_download_url":"https://example.test/b"}]}"#;
        assert!(parse_release(json).is_err());
    }

    #[test]
    fn verify_manifest_accepts_the_release_key_and_the_backup_key() -> TestResult {
        let manifest: Vec<u8> = manifest_json("0.2.0", EXECUTABLE);
        for secret in [RELEASE_KEY, BACKUP_KEY] {
            let signature: Vec<u8> = sign(secret, &manifest);
            verify_manifest(&manifest, &signature, &public_keys(), "0.2.0".parse()?)?;
        }
        Ok(())
    }

    /// Made by the release workflow's `openssl pkeyutl -sign -rawin` with a throwaway key.
    const OPENSSL_MANIFEST: &[u8] = br#"{"product":"fortress","version":"0.2.0","size":20,"sha256":"ce7f9e3c44bb790f4001850a8cfb264b40b6ba12b143d5548cf8c99afd6461ed"}"#;
    const OPENSSL_SIGNATURE: &str = "dd44e4808bd4624512f53ada6b84c0164147f89ada009aec1ef94e92706e695b2cd9737aad7d11a6fbbccad9d5431cec7809b173218d7bae9394285d4adde201";
    const OPENSSL_PUBLIC_KEY: &str =
        "28413d2025e4e5a1b7a8f3ef29f77e29791916dcaa1162b168f44e1996943b88";

    fn bytes_of_hex(hex: &str) -> Result<Vec<u8>, std::num::ParseIntError> {
        (0..hex.len())
            .step_by(2)
            .map(|start| u8::from_str_radix(&hex[start..start + 2], 16))
            .collect()
    }

    #[test]
    fn verify_manifest_accepts_what_the_release_workflow_signs() -> TestResult {
        let key: [u8; 32] = bytes_of_hex(OPENSSL_PUBLIC_KEY)?
            .try_into()
            .map_err(|_| "not 32 bytes")?;
        let signature: Vec<u8> = bytes_of_hex(OPENSSL_SIGNATURE)?;
        let manifest: Manifest =
            verify_manifest(OPENSSL_MANIFEST, &signature, &[key], "0.2.0".parse()?)?;
        check_executable(EXECUTABLE, &manifest)?;
        Ok(())
    }

    #[test]
    fn signing_keys_are_two_distinct_strong_public_keys() -> TestResult {
        for key in &SIGNING_KEYS {
            assert!(!VerifyingKey::from_bytes(key)?.is_weak());
        }
        assert_ne!(SIGNING_KEYS[0], SIGNING_KEYS[1]);
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_another_key() -> TestResult {
        let manifest: Vec<u8> = manifest_json("0.2.0", EXECUTABLE);
        let signature: Vec<u8> = sign([1; 32], &manifest);
        assert!(verify_manifest(&manifest, &signature, &public_keys(), "0.2.0".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_a_changed_manifest() -> TestResult {
        let signature: Vec<u8> = sign(RELEASE_KEY, &manifest_json("0.2.0", EXECUTABLE));
        let changed: Vec<u8> = manifest_json("0.2.0", b"another program");
        assert!(verify_manifest(&changed, &signature, &public_keys(), "0.2.0".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_an_older_signed_manifest_under_a_newer_tag() -> TestResult {
        let manifest: Vec<u8> = manifest_json("0.1.0", EXECUTABLE);
        let signature: Vec<u8> = sign(RELEASE_KEY, &manifest);
        assert!(verify_manifest(&manifest, &signature, &public_keys(), "0.2.0".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_another_product() -> TestResult {
        let manifest: &[u8; 60] =
            br#"{"product":"other","version":"0.2.0","size":1,"sha256":"00"}"#;
        let signature: Vec<u8> = sign(RELEASE_KEY, manifest);
        assert!(verify_manifest(manifest, &signature, &public_keys(), "0.2.0".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_a_size_past_the_limit() -> TestResult {
        let manifest: String = format!(
            r#"{{"product":"fortress","version":"0.2.0","size":{},"sha256":"00"}}"#,
            MAX_EXECUTABLE_BYTES + 1
        );
        let signature: Vec<u8> = sign(RELEASE_KEY, manifest.as_bytes());
        let result: Result<Manifest> = verify_manifest(
            manifest.as_bytes(),
            &signature,
            &public_keys(),
            "0.2.0".parse()?,
        );
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn verify_manifest_refuses_a_malformed_signature() -> TestResult {
        let manifest: Vec<u8> = manifest_json("0.2.0", EXECUTABLE);
        assert!(verify_manifest(&manifest, &[0; 10], &public_keys(), "0.2.0".parse()?).is_err());
        Ok(())
    }

    #[test]
    fn check_executable_refuses_other_bytes_of_the_same_size() -> TestResult {
        let manifest: Manifest = serde_json::from_slice(&manifest_json("0.2.0", EXECUTABLE))?;
        check_executable(EXECUTABLE, &manifest)?;
        let altered: Vec<u8> = EXECUTABLE.iter().map(|byte| byte ^ 1).collect::<Vec<u8>>();
        assert!(check_executable(&altered, &manifest).is_err());
        assert!(check_executable(&EXECUTABLE[1..], &manifest).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn download_returns_the_signed_executable() -> TestResult {
        let source: FakeSource = FakeSource::offering("v0.2.0", EXECUTABLE);
        let release: Release = latest_release(&source).await?;
        let told: Mutex<Vec<(u64, u64)>> = Mutex::default();
        let downloaded: Vec<u8> = download(&source, &release, &public_keys(), &|done, total| {
            if let Ok(mut told) = told.lock() {
                told.push((done, total));
            }
        })
        .await?;
        let size: u64 = u64::try_from(EXECUTABLE.len())?;
        assert_eq!(downloaded, EXECUTABLE);
        assert_eq!(
            told.into_inner().map_err(|_| "poisoned")?,
            [(0, size), (size, size)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn download_of_a_swapped_executable_fails() -> TestResult {
        let mut source: FakeSource = FakeSource::offering("v0.2.0", EXECUTABLE);
        source
            .0
            .insert(EXECUTABLE_URL.to_owned(), b"a swapped fortress.ex".to_vec());
        let release: Release = latest_release(&source).await?;
        assert!(
            download(&source, &release, &public_keys(), &|_, _| {})
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn check_announced_length_refuses_only_a_length_past_the_limit() {
        let checks: [bool; 4] = [None, Some(9), Some(10), Some(11)]
            .map(|length| check_announced_length(length, 10).is_ok());
        assert_eq!(checks, [true, true, true, false]);
    }

    #[test]
    fn append_within_takes_chunks_up_to_the_limit_and_refuses_the_one_past_it() -> TestResult {
        let mut body: Vec<u8> = Vec::new();
        append_within(&mut body, b"12345", 10)?;
        append_within(&mut body, b"67890", 10)?;
        assert!(append_within(&mut body, b"x", 10).is_err());
        assert_eq!(body, b"1234567890");
        Ok(())
    }

    #[test]
    fn install_replaces_the_program_and_keeps_the_old_one() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let exe: PathBuf = scratch.0.join("fortress.exe");
        fs::write(&exe, b"old")?;
        install(&exe, b"new")?;
        assert_eq!(fs::read(&exe)?, b"new");
        assert_eq!(fs::read(sibling(&exe, OLD_SUFFIX))?, b"old");
        assert!(!sibling(&exe, NEW_SUFFIX).exists());
        Ok(())
    }

    #[test]
    fn install_twice_replaces_the_kept_old_program() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let exe: PathBuf = scratch.0.join("fortress.exe");
        fs::write(&exe, b"first")?;
        install(&exe, b"second")?;
        install(&exe, b"third")?;
        assert_eq!(fs::read(&exe)?, b"third");
        assert_eq!(fs::read(sibling(&exe, OLD_SUFFIX))?, b"second");
        Ok(())
    }

    #[test]
    fn what_an_update_left_is_removed_and_may_be_missing() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let exe: PathBuf = scratch.0.join("fortress.exe");
        for _ in 0..2 {
            remove_unfinished(&exe)?;
            remove_previous(&exe, || false)?;
            fs::write(sibling(&exe, NEW_SUFFIX), b"new")?;
            fs::write(sibling(&exe, OLD_SUFFIX), b"old")?;
        }
        remove_unfinished(&exe)?;
        remove_previous(&exe, || false)?;
        assert!(!sibling(&exe, NEW_SUFFIX).exists() && !sibling(&exe, OLD_SUFFIX).exists());
        Ok(())
    }

    /// A folder in its place stands for a program Windows does not remove yet.
    #[test]
    fn remove_previous_tries_again_until_told_to_stop() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let exe: PathBuf = scratch.0.join("fortress.exe");
        fs::create_dir(sibling(&exe, OLD_SUFFIX))?;
        let mut pauses: u8 = 0;
        let outcome: io::Result<()> = remove_previous(&exe, || {
            pauses += 1;
            pauses < 3
        });
        assert!(outcome.is_err());
        assert_eq!(pauses, 3);
        Ok(())
    }
}
