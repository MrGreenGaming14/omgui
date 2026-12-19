use crate::{Feed, Product, UpdaterConfig};
use base64::Engine as _;
use crate::model::{ArchiveFormat, Artifact, Checksum, RateLimit, Release};
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util_api::time::now_secs;
use reqwest::header::{ACCEPT, ETAG, HeaderMap, IF_NONE_MATCH};
use reqwest::{RequestBuilder, StatusCode};
use semver::Version;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedFeed {
    pub etag: Option<String>,
    pub releases: Vec<Release>,
}

pub(crate) type Fetched = Option<(CachedFeed, Option<RateLimit>)>;

pub(crate) fn client() -> Result<reqwest::Client> {
    let failed = |e: &dyn std::fmt::Display| omgui_util_api::error::err(Errc::Internal, format!("building the HTTP client: {e}"));
    let tls = omgui_tls::client_config()?;
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent(concat!("omgui-updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| failed(&e))
}

pub(crate) fn http(url: &str) -> impl Fn(reqwest::Error) -> Error + '_ {
    move |e| omgui_util_api::error::err(Errc::Io, format!("request to {url} failed: {e}"))
}

pub(crate) fn newest<'a>(releases: &'a [Release], current: &Version, prereleases: bool, pin: Option<&Version>) -> Option<&'a Release> {
    if let Some(pin) = pin {
        return releases.iter().find(|r| &r.version == pin && pin != current);
    }
    releases.iter().filter(|r| &r.version > current && (prereleases || r.version.pre.is_empty())).max_by(|a, b| a.version.cmp(&b.version))
}

pub(crate) fn between<'a>(releases: &'a [Release], from: &Version, to: &Version) -> Vec<&'a Release> {
    let mut out: Vec<&Release> = releases.iter().filter(|r| &r.version > from && &r.version <= to).collect();
    out.sort_by(|a, b| a.version.cmp(&b.version));
    out
}

pub(crate) fn cache_key(product: &Product) -> String {
    let policy = if product.prereleases { "include" } else { "stable" };
    let source = match &product.feed {
        Feed::GitHub { owner, repo } => format!("github:{owner}/{repo}"),
        Feed::Npm { package } => format!("npm:{package}"),
        Feed::Manifest { url } => format!("manifest:{url}"),
    };
    format!("{}|{source}|{policy}|{}", product.id, product.asset.as_deref().unwrap_or(""))
}

pub(crate) async fn fetch(client: &reqwest::Client, config: &UpdaterConfig, product: &Product, cached: Option<&CachedFeed>) -> Result<Fetched> {
    match &product.feed {
        Feed::GitHub { owner, repo } => github(client, config, product, owner, repo, cached).await,
        Feed::Npm { package } => npm(client, config, product, package, cached).await,
        Feed::Manifest { url } => manifest(client, product, url, cached).await,
    }
}

type Listing<T> = Option<(T, Option<String>, Option<RateLimit>)>;

async fn conditional<T: DeserializeOwned>(request: RequestBuilder, url: &str, cached: Option<&CachedFeed>) -> Result<Listing<T>> {
    let request = match cached.and_then(|c| c.etag.as_deref()) {
        Some(tag) => request.header(IF_NONE_MATCH, tag),
        None => request,
    };
    let response = request.send().await.map_err(http(url))?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    let headers = response.headers().clone();
    if !response.status().is_success() {
        return Err(reject(url, response.status(), &headers));
    }
    let body = response.bytes().await.map_err(http(url))?;
    let value = serde_json::from_slice(&body).map_err(|e| omgui_util_api::error::err(Errc::Protocol, format!("{url} returned malformed JSON: {e}")))?;
    let etag = headers.get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let rate_limit = header(&headers, "x-ratelimit-remaining").zip(header(&headers, "x-ratelimit-reset"));
    Ok(Some((value, etag, rate_limit.map(|(remaining, reset_unix)| RateLimit { remaining, reset_unix }))))
}

pub(crate) fn reject(url: &str, status: StatusCode, headers: &HeaderMap) -> Error {
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS) {
        let retry_at = match (header(headers, "x-ratelimit-remaining"), header(headers, "x-ratelimit-reset"), header(headers, "retry-after")) {
            (Some(0), Some(reset), _) => Some(reset),
            (_, _, Some(secs)) => Some(now_secs().saturating_add(secs)),
            (Some(0), None, None) => Some(now_secs().saturating_add(60)),
            _ => None,
        };
        if let Some(at) = retry_at {
            return omgui_util_api::error::err(Errc::Rejected, format!("rate limited until unix time {at}"));
        }
    }
    omgui_util_api::error::err(Errc::Rejected, format!("{url} answered HTTP {}", status.as_u16()))
}

fn header(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
}

async fn github(client: &reqwest::Client, config: &UpdaterConfig, product: &Product, owner: &str, repo: &str, cached: Option<&CachedFeed>) -> Result<Fetched> {
    let url = format!("{}/repos/{owner}/{repo}/releases?per_page=100", config.github_api.trim_end_matches('/'));
    let mut request = client.get(&url).header(ACCEPT, "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = &config.github_token {
        request = request.bearer_auth(token);
    }
    let Some((listed, etag, rate_limit)) = conditional::<Vec<GhRelease>>(request, &url, cached).await? else { return Ok(None) };
    let mut releases = Vec::new();
    for release in listed {
        let tag = release.tag_name.strip_prefix('v').unwrap_or(&release.tag_name);
        let Some(version) = Version::parse(tag).ok().filter(|_| !release.draft && (product.prereleases || !release.prerelease)) else { continue };
        let artifact = match &product.asset {
            Some(pattern) => gh_artifact(client, &pattern.replace("{version}", &version.to_string()), &release.assets).await?,
            None => None,
        };
        let notes = release.body.unwrap_or_default();
        releases.push(Release { product: product.id.clone(), version, notes, published_at: release.published_at, artifact });
    }
    Ok(Some((CachedFeed { etag, releases }, rate_limit)))
}

async fn gh_artifact(client: &reqwest::Client, name: &str, assets: &[GhAsset]) -> Result<Option<Artifact>> {
    let find = |name: &str| assets.iter().find(|a| a.name == name);
    let Some(asset) = find(name) else { return Ok(None) };
    let checksum = match asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).and_then(|d| hex_digest(d, 64)) {
        Some(hex) => Some(hex),
        None => match find(&format!("{name}.sha256")) {
            Some(sidecar) => {
                let url = &sidecar.browser_download_url;
                let response = client.get(url).send().await.map_err(http(url))?;
                if !response.status().is_success() {
                    return Err(reject(url, response.status(), &response.headers().clone()));
                }
                response.text().await.map_err(http(url))?.split_whitespace().next().and_then(|d| hex_digest(d, 64))
            }
            None => None,
        },
    };
    Ok(Some(Artifact {
        name: name.to_owned(),
        url: asset.browser_download_url.clone(),
        size: asset.size,
        checksum: checksum.map(Checksum::Sha256),
        format: archive_format(name),
        signature_url: find(&format!("{name}.sig")).map(|a| a.browser_download_url.clone()),
        attestation_url: find(&format!("{name}{}", crate::stage::ATTESTATION_SUFFIX)).map(|a| a.browser_download_url.clone()),
    }))
}

fn archive_format(name: &str) -> ArchiveFormat {
    let lower = name.to_ascii_lowercase();
    match () {
        _ if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") => ArchiveFormat::TarGz,
        _ if lower.ends_with(".zip") => ArchiveFormat::Zip,
        _ => ArchiveFormat::Raw,
    }
}

fn hex_digest(s: &str, len: usize) -> Option<String> {
    (s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

#[derive(Deserialize)]
struct Packument {
    #[serde(default, rename = "dist-tags")]
    dist_tags: BTreeMap<String, String>,
    #[serde(default)]
    versions: BTreeMap<String, NpmVersion>,
    #[serde(default)]
    time: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct NpmVersion {
    dist: Dist,
    #[serde(default)]
    deprecated: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Dist {
    tarball: String,
    #[serde(default)]
    integrity: Option<String>,
}

async fn npm(client: &reqwest::Client, config: &UpdaterConfig, product: &Product, package: &str, cached: Option<&CachedFeed>) -> Result<Fetched> {
    let url = format!("{}/{}", config.npm_registry.trim_end_matches('/'), package.replace('/', "%2F"));
    let request = client.get(&url).header(ACCEPT, "application/json");
    let Some((packument, etag, _)) = conditional::<Packument>(request, &url, cached).await? else { return Ok(None) };
    let cap = match packument.dist_tags.get("latest") {
        Some(tag) if !product.prereleases => {
            Some(Version::parse(tag).map_err(|e| omgui_util_api::error::err(Errc::Protocol, format!("{url}: invalid version {tag:?}: {e}")))?)
        }
        _ => None,
    };
    let mut releases = Vec::new();
    for (key, entry) in packument.versions {
        let Some(version) = Version::parse(&key).ok().filter(|v| entry.deprecated.is_none() && cap.as_ref().is_none_or(|cap| v <= cap)) else { continue };
        let name = entry.dist.tarball.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("package.tgz").to_owned();
        let checksum = entry.dist.integrity.as_deref().and_then(sha512_hex).map(Checksum::Sha512);
        let published_at = packument.time.get(&key).and_then(|t| t.as_str()).map(str::to_owned);
        let artifact = Artifact { name, url: entry.dist.tarball, size: None, checksum, format: ArchiveFormat::NpmTarball, signature_url: None, attestation_url: None };
        releases.push(Release { product: product.id.clone(), version, notes: String::new(), published_at, artifact: Some(artifact) });
    }
    Ok(Some((CachedFeed { etag, releases }, None)))
}

fn sha512_hex(integrity: &str) -> Option<String> {
    integrity.split_whitespace().find_map(|part| {
        let b64 = part.strip_prefix("sha512-")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.split('?').next().unwrap_or(b64)).ok()?;
        (bytes.len() == 64).then(|| hex::encode(bytes))
    })
}

#[derive(Deserialize)]
struct Manifest {
    version: Version,
    url: String,
    sha512: String,
}

async fn manifest(client: &reqwest::Client, product: &Product, url: &str, cached: Option<&CachedFeed>) -> Result<Fetched> {
    let request = client.get(url).header(ACCEPT, "application/json");
    let Some((manifest, etag, _)) = conditional::<Manifest>(request, url, cached).await? else { return Ok(None) };
    let artifact_url = reqwest::Url::parse(&manifest.url).map_err(|e| omgui_util_api::error::err(Errc::Protocol, format!("{url}: invalid artifact URL: {e}")))?;
    let name = artifact_url.path_segments().and_then(|mut parts| parts.next_back()).filter(|name| !name.is_empty())
        .ok_or_else(|| omgui_util_api::error::err(Errc::Protocol, format!("{url}: missing artifact filename")))?;
    let checksum = hex_digest(&manifest.sha512, 128).map(Checksum::Sha512);
    let artifact = Artifact { name: name.to_owned(), url: manifest.url, size: None, checksum, format: archive_format(name), signature_url: None, attestation_url: None };
    let release = Release { product: product.id.clone(), version: manifest.version, notes: String::new(), published_at: None, artifact: Some(artifact) };
    let feed = CachedFeed { etag, releases: vec![release] };
    Ok((cached != Some(&feed)).then_some((feed, None)))
}
