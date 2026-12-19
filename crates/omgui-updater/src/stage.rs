use crate::attest::{self, Attester};
use crate::feeds::http;
use crate::unpack::{self, Entry};
use omgui_util::fs::{read_json, write_json_atomic};
use ed25519_dalek::{Signature, VerifyingKey};
use crate::model::{ArchiveFormat, Artifact, Checksum, Release};
use omgui_util::error::{Context, fail};
use omgui_util_api::error::{Errc, Error, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use tokio::io::AsyncWriteExt;

pub(crate) const MANIFEST_FILE: &str = "staged.json";
const SIGNATURE_LIMIT: u64 = 64 * 1024;
const ATTESTATION_LIMIT: u64 = 1024 * 1024;
pub(crate) const ATTESTATION_SUFFIX: &str = ".sigstore.json";
const MAX_ARTIFACT_SIZE: u64 = 1024 * 1024 * 1024;

pub(crate) fn product_dir(root: &Path, product: &str) -> PathBuf {
    root.join("versions").join(product)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StagedManifest {
    pub product: String,
    pub version: Version,
    pub artifact_name: String,
    pub sha256: String,
    pub size: u64,
    pub signature_name: Option<String>,
    #[serde(default)]
    pub attestation_name: Option<String>,
    #[serde(default)]
    pub format: Option<ArchiveFormat>,
}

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

    pub(crate) fn artifact(&self) -> PathBuf {
        self.artifact_file(&self.manifest.artifact_name)
    }

    fn format(&self) -> Result<ArchiveFormat> {
        if let Some(format) = self.manifest.format {
            return Ok(format);
        }
        let name = &self.manifest.artifact_name;
        if name.ends_with(".tar.gz") {
            Ok(ArchiveFormat::TarGz)
        } else if name.ends_with(".tgz") {
            Ok(ArchiveFormat::NpmTarball)
        } else if name.ends_with(".zip") {
            Ok(ArchiveFormat::Zip)
        } else {
            Ok(ArchiveFormat::Raw)
        }
    }
}

pub(crate) fn staged(root: &Path, product: &str, version: &Version) -> Result<Option<Staged>> {
    let dir = product_dir(root, product).join(version.to_string());
    let manifest: Option<StagedManifest> = read_json(&dir.join(MANIFEST_FILE))?;
    Ok(manifest.filter(|m| m.product == product && m.version == *version).map(|manifest| Staged { dir, manifest }))
}

pub(crate) async fn stage(
    client: &reqwest::Client, root: &Path, release: &Release,
    electron_trust: Option<(&[VerifyingKey], &[Attester])>,
) -> Result<Staged> {
    let unverifiable = |what: &str| omgui_util::error::err(Errc::PermissionDenied, format!("{} {} has no {what}; refusing to install it", release.product, release.version));
    let artifact = release.artifact.as_ref().ok_or_else(|| unverifiable("artifact for this platform"))?;
    let checksum = artifact.checksum.as_ref().ok_or_else(|| unverifiable("checksum"))?;
    single_name(&release.product)?;
    single_name(&artifact.name)?;
    if artifact.size.is_some_and(|size| size > MAX_ARTIFACT_SIZE) {
        return fail(Errc::InvalidArgument, format!("{} is larger than {MAX_ARTIFACT_SIZE} bytes", artifact.url));
    }
    if let Some(existing) = staged(root, &release.product, &release.version)? {
        return reuse(existing, electron_trust).await;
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
    let attestation_name = match &artifact.attestation_url {
        Some(url) => {
            let name = format!("{}{ATTESTATION_SUFFIX}", artifact.name);
            download(client, url, &artifact_dir.join(&name), ATTESTATION_LIMIT, false).await?;
            Some(name)
        }
        None => None,
    };
    let format = artifact.format;
    let manifest = StagedManifest {
        product: release.product.clone(),
        version: release.version.clone(),
        artifact_name: artifact.name.clone(),
        sha256: got.sha256,
        size: got.size,
        signature_name,
        attestation_name,
        format: Some(artifact.format),
    };
    let pending = Staged { dir: tmp.path().to_owned(), manifest };
    let trust = electron_trust.map(|(keys, attesters)| (keys.to_vec(), attesters.to_vec()));
    let prepared = tokio::task::spawn_blocking(move || -> Result<Staged> {
        let staged = pending;
        if let Some((keys, attesters)) = &trust {
            verify_proof(&staged, keys, attesters)?;
        }
        let payload = staged.payload();
        unpack::unpack(format, &artifact_path, &payload)?;
        if trust.is_some() || staged.manifest.product == crate::APP {
            verify_payload(&staged)?;
        }
        if trust.is_some() {
            crate::electron::executable(&payload, &staged.manifest.version)?;
        }
        Ok(staged)
    }).await.map_err(omgui_util::error::join_error).context("unpacking")??;
    write_json_atomic(&tmp.path().join(MANIFEST_FILE), &prepared.manifest)?;
    if let Err(e) = fs::rename(tmp.path(), &final_dir) {
        return match staged(root, &release.product, &release.version)? {
            Some(existing) => reuse(existing, electron_trust).await,
            None => Err(e).context(final_dir.display()),
        };
    }
    let _ = tmp.keep();
    omgui_util::fs::sync_dir(&product_dir).context(product_dir.display())?;
    Ok(Staged { dir: final_dir, manifest: prepared.manifest })
}

async fn reuse(staged: Staged, electron_trust: Option<(&[VerifyingKey], &[Attester])>) -> Result<Staged> {
    let Some((keys, attesters)) = electron_trust else {
        return tokio::task::spawn_blocking(move || {
            verify_payload(&staged)?;
            Ok(staged)
        }).await.map_err(omgui_util::error::join_error).context("verifying staged update")?;
    };
    let (keys, attesters) = (keys.to_vec(), attesters.to_vec());
    tokio::task::spawn_blocking(move || {
        verify_proof(&staged, &keys, &attesters)?;
        verify_payload(&staged)?;
        crate::electron::executable(&staged.payload(), &staged.manifest.version)?;
        Ok(staged)
    }).await.map_err(omgui_util::error::join_error).context("verifying staged update")?
}

struct Downloaded {
    size: u64,
    sha256: String,
    sha512: Option<String>,
}

async fn download(client: &reqwest::Client, url: &str, dest: &Path, limit: u64, sha512: bool) -> Result<Downloaded> {
    let too_large = || omgui_util::error::err(Errc::InvalidArgument, format!("{url} sent more than {limit} bytes"));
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
    omgui_util::error::err(Errc::Corrupt, format!("artifact {what} mismatch: expected {expected}, got {actual}"))
}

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

fn single_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => fail(Errc::InvalidArgument, format!("{name:?} is not a single file name")),
    }
}

pub(crate) enum Proof {
    Attested,
    Signed,
}

pub(crate) fn verify_archive(staged: &Staged) -> Result<()> {
    let artifact = staged.artifact();
    let digest = digest_file(&artifact).map_err(|e| omgui_util::error::err(Errc::Corrupt, format!("{}: {e}", artifact.display())))?;
    let (actual, expected) = (hex::encode(digest), staged.manifest.sha256.to_ascii_lowercase());
    if actual != expected {
        return Err(mismatch("sha256", &expected, &actual));
    }
    Ok(())
}

pub(crate) fn verify_proof(staged: &Staged, trusted: &[VerifyingKey], attesters: &[Attester]) -> Result<Proof> {
    let artifact = staged.artifact_file(&staged.manifest.artifact_name);
    let unsigned = || omgui_util::error::err(Errc::NotFound, format!("signature check failed: {} has no signature or build attestation", artifact.display()));
    let digest = digest_file(&artifact).map_err(|e| omgui_util::error::err(Errc::Corrupt, format!("{}: {e}", artifact.display())))?;
    let (actual, expected) = (hex::encode(digest), staged.manifest.sha256.to_ascii_lowercase());
    if actual != expected {
        return Err(mismatch("sha256", &expected, &actual));
    }
    let proof = |name: &Option<String>| -> Result<Option<Vec<u8>>> {
        let Some(path) = name.as_deref().map(|name| staged.artifact_file(name)) else { return Ok(None) };
        match fs::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            other => other.context(path.display()).map(Some),
        }
    };
    let attestation = match proof(&staged.manifest.attestation_name)? {
        Some(bundle) => match attest::verify(&bundle, &actual, attesters) {
            Ok(()) => return Ok(Proof::Attested),
            Err(e) => Some(e),
        },
        None => None,
    };
    match proof(&staged.manifest.signature_name)? {
        Some(text) => verify_signature(&text, &digest, trusted, &artifact).map(|()| Proof::Signed).map_err(|e| attestation.unwrap_or(e)),
        None => Err(attestation.unwrap_or_else(unsigned)),
    }
}

fn verify_signature(text: &[u8], digest: &[u8; 32], trusted: &[VerifyingKey], artifact: &Path) -> Result<()> {
    let refused = |why: String| omgui_util::error::err(Errc::PermissionDenied, format!("signature check failed: {why}"));
    let text = std::str::from_utf8(text).map_err(|e| refused(format!("malformed signature: {e}")))?;
    let bytes = hex::decode(text.trim_end_matches(['\n', '\r'])).map_err(|e| refused(format!("malformed signature: {e}")))?;
    let bytes: [u8; 64] = bytes.try_into().map_err(|b: Vec<u8>| refused(format!("signature has {} bytes, expected 64", b.len())))?;
    let signature = Signature::from_bytes(&bytes);
    if trusted.iter().any(|key| key.verify_strict(digest, &signature).is_ok()) {
        Ok(())
    } else {
        Err(refused(format!("{} is not signed by a trusted key", artifact.display())))
    }
}

pub(crate) fn verify_payload(staged: &Staged) -> Result<()> {
    let format = staged.format()?;
    let payload = staged.payload();
    let actual = tree(&payload).map_err(|e| omgui_util::error::err(Errc::Corrupt, format!("staged payload {} cannot be checked: {e}", payload.display())))?;
    let expected = unpack::expected_tree(format, &staged.artifact())?;
    let differs = |rel: &Path, why: &str| omgui_util::error::err(Errc::Corrupt, format!("staged payload {} {why}", rel.display()));
    for (rel, want) in &expected {
        match actual.get(rel) {
            Some(have) if have == want => {}
            Some(_) => return Err(differs(rel, "differs from the archive it was installed from")),
            None => return Err(differs(rel, "is missing from the archive it was installed from")),
        }
    }
    if let Some(rel) = actual.keys().find(|rel| !expected.contains_key(*rel)) {
        return Err(differs(rel.as_path(), "is not in the archive it was installed from"));
    }
    Ok(())
}

fn tree(root: &Path) -> Result<BTreeMap<PathBuf, Entry>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    let mut buf = vec![0u8; 64 * 1024];
    while let Some(dir) = pending.pop() {
        let path = root.join(&dir);
        for entry in fs::read_dir(&path).context(path.display())? {
            let entry = entry.context(path.display())?;
            let shown = entry.path();
            let rel = dir.join(entry.file_name());
            let meta = fs::symlink_metadata(&shown).context(shown.display())?;
            let kind = meta.file_type();
            let leaf = if kind.is_dir() {
                pending.push(rel.clone());
                Entry::Dir
            } else if kind.is_symlink() {
                Entry::Symlink(fs::read_link(&shown).context(shown.display())?)
            } else if kind.is_file() {
                Entry::File { len: meta.len(), sha256: digest_into(&shown, &mut buf).context(shown.display())?, executable: is_executable(&meta) }
            } else {
                return fail(Errc::Corrupt, format!("{} is not a file, link or directory", shown.display()));
            };
            found.insert(rel, leaf);
        }
    }
    Ok(found)
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

fn digest_file(path: &Path) -> io::Result<[u8; 32]> {
    digest_into(path, &mut vec![0u8; 64 * 1024])
}

fn digest_into(path: &Path, buf: &mut [u8]) -> io::Result<[u8; 32]> {
    let (mut file, mut hasher) = (fs::File::open(path)?, Sha256::new());
    loop {
        match io::Read::read(&mut file, buf)? {
            0 => return Ok(hasher.finalize().into()),
            n => hasher.update(&buf[..n]),
        }
    }
}

pub fn parse_public_key(key_hex: &str) -> Result<VerifyingKey> {
    let invalid = |e: String| omgui_util::error::err(Errc::InvalidArgument, format!("invalid public key: {e}"));
    let bytes: [u8; 32] = hex::decode(key_hex.trim())
        .map_err(|e| invalid(e.to_string()))?
        .try_into()
        .map_err(|b: Vec<u8>| invalid(format!("{} bytes, expected 32", b.len())))?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| invalid(e.to_string()))
}
