//! GitHub releases and npm packages, read with conditional requests so an unchanged feed costs nothing.

use crate::{Feed, Product, UpdaterConfig};
use base64::Engine as _;
use loa_settings::updates::{ArchiveFormat, Artifact, Checksum, RateLimit, Release};
use loa_util::error::{Errc, Error, Result};
use loa_util::time::now_secs;
use reqwest::header::{ACCEPT, ETAG, HeaderMap, IF_NONE_MATCH};
use reqwest::{RequestBuilder, StatusCode};
use semver::Version;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// A feed's last response, kept for conditional requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedFeed {
    pub etag: Option<String>,
    pub releases: Vec<Release>,
}

/// A fresh listing and its rate limit; `None` when the feed is unchanged since the cached response.
pub(crate) type Fetched = Option<(CachedFeed, Option<RateLimit>)>;

/// An HTTP client on rustls with the Mozilla roots; it follows redirects to release CDNs.
pub(crate) fn client() -> Result<reqwest::Client> {
    let failed = |e: &dyn std::fmt::Display| Error::new(Errc::Internal, format!("building the HTTP client: {e}"));
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| failed(&e))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent(concat!("loa-updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| failed(&e))
}

pub(crate) fn http(url: &str) -> impl Fn(reqwest::Error) -> Error + '_ {
    move |e| Error::new(Errc::Io, format!("request to {url} failed: {e}"))
}

/// The release to offer: the highest allowed version above `current`, or only the pin when one is set.
pub(crate) fn newest<'a>(releases: &'a [Release], current: &Version, prereleases: bool, pin: Option<&Version>) -> Option<&'a Release> {
    if let Some(pin) = pin {
        return releases.iter().find(|r| &r.version == pin && pin != current);
    }
    releases.iter().filter(|r| &r.version > current && (prereleases || r.version.pre.is_empty())).max_by(|a, b| a.version.cmp(&b.version))
}

/// Releases in `(from, to]`, ascending.
pub(crate) fn between<'a>(releases: &'a [Release], from: &Version, to: &Version) -> Vec<&'a Release> {
    let mut out: Vec<&Release> = releases.iter().filter(|r| &r.version > from && &r.version <= to).collect();
    out.sort_by(|a, b| a.version.cmp(&b.version));
    out
}

/// Feed cache key covering every setting that changes what a feed returns.
pub(crate) fn cache_key(product: &Product) -> String {
    let policy = if product.prereleases { "include" } else { "stable" };
    let source = match &product.feed {
        Feed::GitHub { owner, repo } => format!("github:{owner}/{repo}"),
        Feed::Npm { package } => format!("npm:{package}"),
    };
    format!("{}|{source}|{policy}|{}", product.id, product.asset.as_deref().unwrap_or(""))
}

/// Reads `product`'s feed, sending the cached ETag.
pub(crate) async fn fetch(client: &reqwest::Client, config: &UpdaterConfig, product: &Product, cached: Option<&CachedFeed>) -> Result<Fetched> {
    match &product.feed {
        Feed::GitHub { owner, repo } => github(client, config, product, owner, repo, cached).await,
        Feed::Npm { package } => npm(client, config, product, package, cached).await,
    }
}

/// A listing with its ETag and rate limit, or `None` when the feed answered 304.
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
    let value = serde_json::from_slice(&body).map_err(|e| Error::new(Errc::Protocol, format!("{url} returned malformed JSON: {e}")))?;
    let etag = headers.get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let rate_limit = header(&headers, "x-ratelimit-remaining").zip(header(&headers, "x-ratelimit-reset"));
    Ok(Some((value, etag, rate_limit.map(|(remaining, reset_unix)| RateLimit { remaining, reset_unix }))))
}

/// A 403 or 429 with an exhausted limit or a `retry-after` is a rate limit; anything else a status error.
pub(crate) fn reject(url: &str, status: StatusCode, headers: &HeaderMap) -> Error {
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS) {
        let retry_at = match (header(headers, "x-ratelimit-remaining"), header(headers, "x-ratelimit-reset"), header(headers, "retry-after")) {
            (Some(0), Some(reset), _) => Some(reset),
            (_, _, Some(secs)) => Some(now_secs().saturating_add(secs)),
            // Exhausted without a reset time: GitHub asks clients to wait at least a minute.
            (Some(0), None, None) => Some(now_secs().saturating_add(60)),
            _ => None,
        };
        if let Some(at) = retry_at {
            return Error::new(Errc::Rejected, format!("rate limited until unix time {at}"));
        }
    }
    Error::new(Errc::Rejected, format!("{url} answered HTTP {}", status.as_u16()))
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

/// GitHub releases through the REST API, leaving out drafts, non-semver tags and, for stable products, prereleases.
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

/// The asset `name` with its checksum (asset digest or `.sha256` sidecar) and `.sig` URL.
async fn gh_artifact(client: &reqwest::Client, name: &str, assets: &[GhAsset]) -> Result<Option<Artifact>> {
    let find = |name: &str| assets.iter().find(|a| a.name == name);
    let Some(asset) = find(name) else { return Ok(None) };
    let checksum = match asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).and_then(sha256_hex) {
        Some(hex) => Some(hex),
        None => match find(&format!("{name}.sha256")) {
            // `<hex>` or `<hex>  <file>`; none leaves the artifact unverifiable.
            Some(sidecar) => {
                let url = &sidecar.browser_download_url;
                let response = client.get(url).send().await.map_err(http(url))?;
                if !response.status().is_success() {
                    return Err(reject(url, response.status(), &response.headers().clone()));
                }
                response.text().await.map_err(http(url))?.split_whitespace().next().and_then(sha256_hex)
            }
            None => None,
        },
    };
    let lower = name.to_ascii_lowercase();
    let format = match () {
        _ if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") => ArchiveFormat::TarGz,
        _ if lower.ends_with(".zip") => ArchiveFormat::Zip,
        _ => ArchiveFormat::Raw,
    };
    Ok(Some(Artifact {
        name: name.to_owned(),
        url: asset.browser_download_url.clone(),
        size: asset.size,
        checksum: checksum.map(Checksum::Sha256),
        format,
        signature_url: find(&format!("{name}.sig")).map(|a| a.browser_download_url.clone()),
    }))
}

fn sha256_hex(s: &str) -> Option<String> {
    (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

/// The full packument; the abbreviated install document lacks `time`.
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

/// Package versions from an npm registry, leaving out deprecated ones and, for stable products, those above `latest`.
async fn npm(client: &reqwest::Client, config: &UpdaterConfig, product: &Product, package: &str, cached: Option<&CachedFeed>) -> Result<Fetched> {
    let url = format!("{}/{}", config.npm_registry.trim_end_matches('/'), package.replace('/', "%2F"));
    let request = client.get(&url).header(ACCEPT, "application/json");
    let Some((packument, etag, _)) = conditional::<Packument>(request, &url, cached).await? else { return Ok(None) };
    let cap = match packument.dist_tags.get("latest") {
        Some(tag) if !product.prereleases => {
            Some(Version::parse(tag).map_err(|e| Error::new(Errc::Protocol, format!("{url}: invalid version {tag:?}: {e}")))?)
        }
        _ => None,
    };
    let mut releases = Vec::new();
    for (key, entry) in packument.versions {
        let Some(version) = Version::parse(&key).ok().filter(|v| entry.deprecated.is_none() && cap.as_ref().is_none_or(|cap| v <= cap)) else { continue };
        let name = entry.dist.tarball.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("package.tgz").to_owned();
        let checksum = entry.dist.integrity.as_deref().and_then(sha512_hex).map(Checksum::Sha512);
        let published_at = packument.time.get(&key).and_then(|t| t.as_str()).map(str::to_owned);
        let artifact = Artifact { name, url: entry.dist.tarball, size: None, checksum, format: ArchiveFormat::NpmTarball, signature_url: None };
        releases.push(Release { product: product.id.clone(), version, notes: String::new(), published_at, artifact: Some(artifact) });
    }
    Ok(Some((CachedFeed { etag, releases }, None)))
}

/// The SHA-512 of an SRI `integrity` string (`sha512-<base64>`), as hex.
fn sha512_hex(integrity: &str) -> Option<String> {
    integrity.split_whitespace().find_map(|part| {
        let b64 = part.strip_prefix("sha512-")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.split('?').next().unwrap_or(b64)).ok()?;
        (bytes.len() == 64).then(|| hex::encode(bytes))
    })
}
