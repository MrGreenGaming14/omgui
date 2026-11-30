//! Installs a release beside the active version under `<root>/versions/<product>/<version>/`
//! (`payload/`, `artifact/`, `staged.json`), and checks Ed25519 signatures over the artifact's SHA-256.
//! Staging happens in a temporary directory renamed into place with `staged.json` written last.

use crate::feeds::http;
use crate::{read_json, unpack, write_json};
use ed25519_dalek::{Signature, VerifyingKey};
use loa_settings::updates::{Artifact, Checksum, Release};
use loa_util::error::{Context, Errc, Error, Result, fail};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use tokio::io::AsyncWriteExt;

pub(crate) const MANIFEST_FILE: &str = "staged.json";
/// Largest detached signature accepted.
const SIGNATURE_LIMIT: u64 = 64 * 1024;
/// Ceiling even when a registry reports no artifact size.
const MAX_ARTIFACT_SIZE: u64 = 1024 * 1024 * 1024;

/// Directory holding every version of `product`.
pub(crate) fn product_dir(root: &Path, product: &str) -> PathBuf {
    root.join("versions").join(product)
}

/// Written to `staged.json` once a version is fully staged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StagedManifest {
    pub product: String,
    pub version: Version,
    /// File name inside `artifact/`.
    pub artifact_name: String,
    pub sha256: String,
    pub size: u64,
    pub signature_name: Option<String>,
}

/// A fully staged version.
#[derive(Clone, Debug)]
pub(crate) struct Staged {
    pub dir: PathBuf,
    pub manifest: StagedManifest,
}

impl Staged {
    pub fn payload(&self) -> PathBuf {
        self.dir.join("payload")
    }

    fn artifact_file(&self, name: &str) -> PathBuf {
        self.dir.join("artifact").join(name)
    }
}

/// The fully staged `product` at `version`, when its manifest names that version.
pub(crate) fn staged(root: &Path, product: &str, version: &Version) -> Result<Option<Staged>> {
    let dir = product_dir(root, product).join(version.to_string());
    let manifest: Option<StagedManifest> = read_json(&dir.join(MANIFEST_FILE))?;
    Ok(manifest.filter(|m| m.product == product && m.version == *version).map(|manifest| Staged { dir, manifest }))
}

/// Downloads, verifies and unpacks `release`; returns the existing staging when that version is already staged.
pub(crate) async fn stage(client: &reqwest::Client, root: &Path, release: &Release) -> Result<Staged> {
    let unverifiable = |what: &str| Error::new(Errc::PermissionDenied, format!("{} {} has no {what}; refusing to install it", release.product, release.version));
    let artifact = release.artifact.as_ref().ok_or_else(|| unverifiable("artifact for this platform"))?;
    let checksum = artifact.checksum.as_ref().ok_or_else(|| unverifiable("checksum"))?;
    single_name(&release.product)?;
    single_name(&artifact.name)?;
    if artifact.size.is_some_and(|size| size > MAX_ARTIFACT_SIZE) {
        return fail(Errc::InvalidArgument, format!("{} is larger than {MAX_ARTIFACT_SIZE} bytes", artifact.url));
    }
    if let Some(staged) = staged(root, &release.product, &release.version)? {
        return Ok(staged);
    }
    let product_dir = product_dir(root, &release.product);
    let final_dir = product_dir.join(release.version.to_string());
    if final_dir.exists() {
        return fail(Errc::Corrupt, format!("{} exists without a staged manifest", final_dir.display()));
    }
    fs::create_dir_all(&product_dir).context(product_dir.display())?;
    let tmp = tempfile::Builder::new().prefix(".staging-").tempdir_in(&product_dir).context(product_dir.display())?;
    let artifact_dir = tmp.path().join("artifact");
    fs::create_dir(&artifact_dir).context(artifact_dir.display())?;
    let artifact_path = artifact_dir.join(&artifact.name);
    let sha512 = matches!(checksum, Checksum::Sha512(_));
    let got = download(client, &artifact.url, &artifact_path, artifact.size.unwrap_or(MAX_ARTIFACT_SIZE), sha512).await?;
    verify(artifact, checksum, &got)?;
    let signature_name = match &artifact.signature_url {
        Some(url) => {
            let name = format!("{}.sig", artifact.name);
            download(client, url, &artifact_dir.join(&name), SIGNATURE_LIMIT, false).await?;
            Some(name)
        }
        None => None,
    };
    let (format, payload) = (artifact.format, tmp.path().join("payload"));
    tokio::task::spawn_blocking(move || unpack::unpack(format, &artifact_path, &payload)).await.context("unpacking")??;
    let manifest = StagedManifest {
        product: release.product.clone(),
        version: release.version.clone(),
        artifact_name: artifact.name.clone(),
        sha256: got.sha256,
        size: got.size,
        signature_name,
    };
    write_json(&tmp.path().join(MANIFEST_FILE), &manifest)?;
    if let Err(e) = fs::rename(tmp.path(), &final_dir) {
        // Another stager may have finished the same version first.
        return staged(root, &release.product, &release.version)?.map_or_else(|| Err(e).context(final_dir.display()), Ok);
    }
    // The directory now lives at `final_dir`; the guard must not delete it.
    let _ = tmp.keep();
    loa_util::fs::sync_dir(&product_dir).context(product_dir.display())?;
    Ok(Staged { dir: final_dir, manifest })
}

struct Downloaded {
    size: u64,
    sha256: String,
    sha512: Option<String>,
}

/// Streams `url` into `dest`, hashing as it writes; fails once more than `limit` bytes arrive.
async fn download(client: &reqwest::Client, url: &str, dest: &Path, limit: u64, sha512: bool) -> Result<Downloaded> {
    let too_large = || Error::new(Errc::InvalidArgument, format!("{url} sent more than {limit} bytes"));
    let mut response = client.get(url).send().await.map_err(http(url))?;
    if !response.status().is_success() {
        return fail(Errc::Rejected, format!("{url} answered HTTP {}", response.status().as_u16()));
    }
    if response.content_length().is_some_and(|length| length > limit) {
        return Err(too_large());
    }
    let mut file = tokio::fs::File::create(dest).await.context(dest.display())?;
    let (mut sha256, mut sha512, mut size) = (Sha256::new(), sha512.then(Sha512::new), 0u64);
    while let Some(chunk) = response.chunk().await.map_err(http(url))? {
        size = size.saturating_add(chunk.len() as u64);
        if size > limit {
            return Err(too_large());
        }
        sha256.update(&chunk);
        if let Some(h) = sha512.as_mut() {
            h.update(&chunk);
        }
        file.write_all(&chunk).await.context(dest.display())?;
    }
    file.flush().await.context(dest.display())?;
    file.sync_all().await.context(dest.display())?;
    Ok(Downloaded { size, sha256: hex::encode(sha256.finalize()), sha512: sha512.map(|h| hex::encode(h.finalize())) })
}

fn mismatch(what: &str, expected: &str, actual: &str) -> Error {
    Error::new(Errc::Corrupt, format!("artifact {what} mismatch: expected {expected}, got {actual}"))
}

/// Checks a download against the feed's size and checksum.
fn verify(artifact: &Artifact, checksum: &Checksum, got: &Downloaded) -> Result<()> {
    if let Some(expected) = artifact.size.filter(|expected| *expected != got.size) {
        return Err(mismatch("size", &expected.to_string(), &got.size.to_string()));
    }
    let (what, expected, actual) = match checksum {
        Checksum::Sha256(expected) => ("sha256", expected, Some(&got.sha256)),
        Checksum::Sha512(expected) => ("sha512", expected, got.sha512.as_ref()),
    };
    let actual = actual.map_or("", String::as_str);
    if !expected.eq_ignore_ascii_case(actual) {
        return Err(mismatch(what, expected, actual));
    }
    Ok(())
}

/// Fails unless `name` is one normal path component.
fn single_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => fail(Errc::InvalidArgument, format!("{name:?} is not a single file name")),
    }
}

/// Re-hashes the staged artifact against its manifest and checks its `<artifact>.sig` (hex) by one of `trusted`.
/// A missing signature is `Errc::NotFound`; any other refusal `Errc::PermissionDenied`.
pub(crate) fn verify_signature(staged: &Staged, trusted: &[VerifyingKey]) -> Result<()> {
    let artifact = staged.artifact_file(&staged.manifest.artifact_name);
    let unsigned = || Error::new(Errc::NotFound, format!("signature check failed: {} has no signature", artifact.display()));
    let signature = staged.manifest.signature_name.as_deref().map(|name| staged.artifact_file(name)).ok_or_else(unsigned)?;
    let digest = artifact_digest(&artifact).map_err(|e| Error::new(Errc::Corrupt, format!("{}: {e}", artifact.display())))?;
    let (actual, expected) = (hex::encode(digest), staged.manifest.sha256.to_ascii_lowercase());
    if actual != expected {
        return Err(mismatch("sha256", &expected, &actual));
    }
    let text = match fs::read_to_string(&signature) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(unsigned()),
        other => other.context(signature.display())?,
    };
    let refused = |why: String| Error::new(Errc::PermissionDenied, format!("signature check failed: {why}"));
    let bytes = hex::decode(text.trim_end_matches(['\n', '\r'])).map_err(|e| refused(format!("malformed signature: {e}")))?;
    let bytes: [u8; 64] = bytes.try_into().map_err(|b: Vec<u8>| refused(format!("signature has {} bytes, expected 64", b.len())))?;
    let signature = Signature::from_bytes(&bytes);
    if trusted.iter().any(|key| key.verify_strict(&digest, &signature).is_ok()) {
        Ok(())
    } else {
        Err(refused(format!("{} is not signed by a trusted key", artifact.display())))
    }
}

fn artifact_digest(path: &Path) -> io::Result<[u8; 32]> {
    let (mut file, mut hasher, mut buf) = (fs::File::open(path)?, Sha256::new(), vec![0u8; 64 * 1024]);
    loop {
        match io::Read::read(&mut file, &mut buf)? {
            0 => return Ok(hasher.finalize().into()),
            n => hasher.update(&buf[..n]),
        }
    }
}

/// A 32-byte Ed25519 public key from hex.
pub fn parse_public_key(key_hex: &str) -> Result<VerifyingKey> {
    let invalid = |e: String| Error::new(Errc::InvalidArgument, format!("invalid public key: {e}"));
    let bytes: [u8; 32] = hex::decode(key_hex.trim())
        .map_err(|e| invalid(e.to_string()))?
        .try_into()
        .map_err(|b: Vec<u8>| invalid(format!("{} bytes, expected 32", b.len())))?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| invalid(e.to_string()))
}
