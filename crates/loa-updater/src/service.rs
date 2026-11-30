//! The updater service the Updates screen drives: detect, check, stage, gate, choose, swap between turns, roll back.
//! `<root>/versions/<product>/active.json` names the active and previous version and is replaced atomically.

use crate::feeds::{self, CachedFeed};
use crate::gates::{self, Adapters};
use crate::stage::{self, MANIFEST_FILE, Staged};
use crate::{Feed, Gates, Installed, Product, SwapOutcome, UpdaterState, read_json, write_json};
use ed25519_dalek::VerifyingKey;
use loa_settings::updates::{
    Active, CheckResult, GateCheck, GateReport, HoldChoice, InstalledStatus, Overview, ProductKind, ProductStatus, RateLimit, Release,
    SignatureStatus,
};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::time::now_secs;
use semver::Version;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Settings of the updater service.
#[derive(Clone)]
pub struct UpdaterConfig {
    /// Directory holding versions, state and feed cache.
    pub root: PathBuf,
    pub products: Vec<Product>,
    pub github_api: String,
    pub npm_registry: String,
    /// Raises GitHub's rate limit when set.
    pub github_token: Option<String>,
    /// Keys app updates must be signed with; when set, every product's.
    pub trusted_keys: Vec<VerifyingKey>,
    /// The omp probes and changelog reviewer; without them only signature-free checks run.
    pub adapters: Option<Adapters>,
    /// Product whose executable reviews changelogs.
    pub reviewer: String,
    /// Limit of one `--version` probe.
    pub probe_timeout: Duration,
}

impl UpdaterConfig {
    /// Production feeds, `omp` as reviewer, no trusted keys, no adapters.
    pub fn new(root: impl Into<PathBuf>, products: Vec<Product>) -> Self {
        Self {
            root: root.into(),
            products,
            github_api: "https://api.github.com".to_owned(),
            npm_registry: "https://registry.npmjs.org".to_owned(),
            github_token: None,
            trusted_keys: Vec::new(),
            adapters: None,
            reviewer: "omp".to_owned(),
            probe_timeout: Duration::from_secs(60),
        }
    }
}

/// `(id, label, feed, asset, executable)`; `gh:` feeds are `owner/repo`, `npm:` a package. Asset patterns take
/// `{platform}` (omp's `linux-x64`, `darwin-arm64`) and `{exe}` (`.exe` on Windows, else empty).
/// `app` is the running app, `omp` gets every gate, the rest are harnesses with a changelog gate.
type CatalogRow = (&'static str, &'static str, &'static str, Option<&'static str>, Option<&'static str>);

const CATALOG: &[CatalogRow] = &[
    ("app", "loa", "gh:MrGreenGaming14/omp-gui", Some("loa-app-{platform}.tar.gz"), Some("loa-app")),
    ("omp", "omp", "gh:can1357/oh-my-pi", Some("omp-{platform}{exe}"), None),
    ("claude", "Claude Code", "npm:@anthropic-ai/claude-code", None, None),
    ("codex", "Codex", "npm:@openai/codex", None, None),
    ("opencode", "OpenCode", "npm:opencode-ai", None, None),
];

/// The products the app watches: itself, omp and the harnesses its adapters drive.
pub fn default_products(app_version: Version) -> Vec<Product> {
    let os = if std::env::consts::OS == "macos" { "darwin" } else { std::env::consts::OS };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let platform = format!("{os}-{arch}");
    let product = |&(id, label, feed, asset, executable): &CatalogRow| {
        let feed = match feed.split_once(':') {
            Some(("gh", repo)) => {
                let (owner, repo) = repo.split_once('/').unwrap_or_default();
                Feed::GitHub { owner: owner.into(), repo: repo.into() }
            }
            _ => Feed::Npm { package: feed.trim_start_matches("npm:").into() },
        };
        let (kind, installed, gates) = match id {
            "app" => (ProductKind::App, Installed::Running(app_version.clone()), Gates::None),
            "omp" => (ProductKind::Omp, Installed::Executable(id.into()), Gates::Omp),
            _ => (ProductKind::Harness(id.into()), Installed::Executable(id.into()), Gates::Changelog),
        };
        let asset = asset.map(|a| a.replace("{platform}", &platform).replace("{exe}", std::env::consts::EXE_SUFFIX));
        Product { id: id.into(), label: label.into(), kind, feed, prereleases: false, asset, installed, executable: executable.map(Into::into), gates }
    };
    CATALOG.iter().map(product).collect()
}

/// Counts running turns; swaps wait until none runs.
#[derive(Debug, Default)]
pub struct TurnGate(AtomicUsize);

impl TurnGate {
    /// Sets the number of running turns, e.g. recounted from the sessions.
    pub fn set(&self, running: usize) {
        self.0.store(running, Ordering::Relaxed);
    }

    fn busy(&self) -> bool {
        self.0.load(Ordering::Relaxed) > 0
    }
}

/// The version a product uses now and its executable.
struct Current {
    version: Version,
    executable: Option<PathBuf>,
}

/// What looking for a product's executable found.
type Detected = std::result::Result<(Version, PathBuf), String>;

struct Inner {
    config: UpdaterConfig,
    client: reqwest::Client,
    state: Mutex<UpdaterState>,
    cache: Mutex<BTreeMap<String, CachedFeed>>,
    installed: Mutex<BTreeMap<String, Detected>>,
    signatures: Mutex<BTreeMap<(String, Version), SignatureStatus>>,
    errors: Mutex<BTreeMap<String, String>>,
    rate_limit: Mutex<Option<RateLimit>>,
}

/// The updater service. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Updater(Arc<Inner>);

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater").field("root", &self.0.config.root).finish_non_exhaustive()
    }
}

fn nothing_offered(id: &str) -> Error {
    Error::new(Errc::NotFound, format!("no update is offered for {id}"))
}

fn not_installed(id: &str, reason: &str) -> Error {
    Error::new(Errc::NotFound, format!("{id} is not installed: {reason}"))
}

impl Updater {
    /// Opens the updater under `config.root`, loading state and feed cache. Nothing is fetched.
    pub fn open(config: UpdaterConfig) -> Result<Self> {
        // The cache only saves requests; a damaged one is dropped.
        let cache = match read_json(&config.root.join("feeds.json")) {
            Err(e) if e.code == Errc::Parse => None,
            other => other?,
        };
        Ok(Self(Arc::new(Inner {
            client: feeds::client()?,
            state: Mutex::new(UpdaterState::load(&config.root)?),
            cache: Mutex::new(cache.unwrap_or_default()),
            installed: Mutex::default(),
            signatures: Mutex::default(),
            errors: Mutex::default(),
            rate_limit: Mutex::default(),
            config,
        })))
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.0.config
    }

    fn product(&self, id: &str) -> Result<&Product> {
        self.0.config.products.iter().find(|p| p.id == id).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown product {id}")))
    }

    /// Keeps a step's error for the screen; a success clears it.
    fn note<T>(&self, id: &str, result: Result<T>) -> Result<T> {
        let mut errors = self.0.errors.locked();
        match &result {
            Ok(_) => errors.remove(id),
            Err(e) => errors.insert(id.to_owned(), e.to_string()),
        };
        result
    }

    /// Changes the persisted state and saves it.
    fn edit<T>(&self, change: impl FnOnce(&mut UpdaterState) -> T) -> Result<T> {
        let mut state = self.0.state.locked();
        let out = change(&mut state);
        state.save(&self.0.config.root)?;
        Ok(out)
    }

    /// Finds every product's executable and asks it for its version.
    pub async fn detect(&self) {
        let timeout = self.0.config.probe_timeout;
        let probes = self.0.config.products.iter().filter_map(|p| {
            let Installed::Executable(name) = &p.installed else { return None };
            Some(async move {
                let found = match loa_util::exec::which(name) {
                    Some(path) => executable_version(&path, timeout).await.map(|v| (v, path)),
                    None => Err(format!("{} not found", name.display())),
                };
                (p.id.clone(), found)
            })
        });
        let results = futures::future::join_all(probes).await;
        self.0.installed.locked().extend(results);
    }

    fn active(&self, id: &str) -> Result<Option<Active>> {
        read_json(&self.active_path(id))
    }

    fn active_path(&self, id: &str) -> PathBuf {
        stage::product_dir(&self.0.config.root, id).join("active.json")
    }

    fn current(&self, p: &Product) -> Result<Option<Current>> {
        if let Installed::Running(version) = &p.installed {
            return Ok(Some(Current { version: version.clone(), executable: None }));
        }
        if let Some(active) = self.active(&p.id)? {
            let executable = staged_executable(p, &self.staged(&p.id, &active.current)?).ok();
            return Ok(Some(Current { version: active.current, executable }));
        }
        let installed = self.0.installed.locked();
        Ok(installed.get(&p.id).and_then(|found| found.as_ref().ok()).map(|(v, path)| Current { version: v.clone(), executable: Some(path.clone()) }))
    }

    /// The executable new sessions of `id` start: the active staged version, else the system one.
    pub fn executable(&self, id: &str) -> Option<PathBuf> {
        self.current(self.product(id).ok()?).ok().flatten()?.executable
    }

    fn staged(&self, id: &str, version: &Version) -> Result<Staged> {
        stage::staged(&self.0.config.root, id, version)?.ok_or_else(|| Error::new(Errc::NotFound, format!("{id} {version} is not staged")))
    }

    /// The current version, detecting executables first when needed.
    async fn current_or_detect(&self, p: &Product) -> Result<Option<Current>> {
        if !self.0.installed.locked().contains_key(&p.id) && matches!(p.installed, Installed::Executable(_)) {
            if let Some(current) = self.current(p)? {
                return Ok(Some(current));
            }
            self.detect().await;
        }
        self.current(p)
    }

    /// The release to offer over `current`, from the cache, after pins and waits.
    fn offer(&self, p: &Product, current: &Version) -> Option<Release> {
        let cache = self.0.cache.locked();
        let state = self.0.state.locked();
        let allowed: Vec<Release> = cache.get(&feeds::cache_key(p))?.releases.iter().filter(|r| state.offer_allowed(&p.id, &r.version)).cloned().collect();
        feeds::newest(&allowed, current, p.prereleases, state.pins.get(&p.id)).cloned()
    }

    /// The offer over the version in use (0.0.0 when nothing is installed).
    async fn offered(&self, p: &Product) -> Result<Option<Release>> {
        let current = self.current_or_detect(p).await?.map_or_else(|| Version::new(0, 0, 0), |c| c.version);
        Ok(self.offer(p, &current))
    }

    /// Reads `id`'s feed conditionally and returns the release to offer, if any.
    pub async fn check(&self, id: &str) -> Result<Option<Release>> {
        let result = async {
            let p = self.product(id)?;
            let key = feeds::cache_key(p);
            let cached = self.0.cache.locked().get(&key).cloned();
            match feeds::fetch(&self.0.client, &self.0.config, p, cached.as_ref()).await? {
                None if cached.is_none() => return fail(Errc::Protocol, format!("{key} answered 304 without a cached response")),
                None => {}
                Some((feed, rate_limit)) => {
                    if rate_limit.is_some() {
                        *self.0.rate_limit.locked() = rate_limit;
                    }
                    let mut cache = self.0.cache.locked();
                    cache.insert(key, feed);
                    write_json(&self.0.config.root.join("feeds.json"), &*cache)?;
                }
            }
            self.edit(|state| state.last_check_unix.insert(id.to_owned(), now_secs()))?;
            self.offered(p).await
        }
        .await;
        self.note(id, result)
    }

    /// Checks every product's feed.
    pub async fn check_all(&self) -> Vec<(String, Result<Option<Release>>)> {
        let checks = self.0.config.products.iter().map(|p| async move { (p.id.clone(), self.check(&p.id).await) });
        futures::future::join_all(checks).await
    }

    /// Downloads, verifies and unpacks the offer; app releases have their signature checked now.
    pub async fn stage(&self, id: &str) -> Result<Version> {
        let result = async {
            let p = self.product(id)?;
            let release = self.offered(p).await?.ok_or_else(|| nothing_offered(id))?;
            let staged = stage::stage(&self.0.client, &self.0.config.root, &release).await?;
            if p.kind == ProductKind::App {
                self.verify_staged(id, staged).await;
            }
            Ok(release.version)
        }
        .await;
        self.note(id, result)
    }

    /// Checks the signature of the staged offer of `id`.
    pub async fn verify(&self, id: &str) -> Result<SignatureStatus> {
        let release = self.offered(self.product(id)?).await?.ok_or_else(|| nothing_offered(id))?;
        Ok(self.verify_staged(id, self.staged(id, &release.version)?).await)
    }

    async fn verify_staged(&self, id: &str, staged: Staged) -> SignatureStatus {
        let version = staged.manifest.version.clone();
        let keys = self.0.config.trusted_keys.clone();
        let status = if keys.is_empty() {
            SignatureStatus::NoTrustedKeys
        } else {
            // Hashing a large artifact blocks.
            match tokio::task::spawn_blocking(move || stage::verify_signature(&staged, &keys)).await.unwrap_or_else(|e| Err(e.into())) {
                Ok(()) => SignatureStatus::Verified,
                Err(e) if e.code == Errc::NotFound => SignatureStatus::Unsigned,
                Err(e) => SignatureStatus::Rejected(e.to_string()),
            }
        };
        self.0.signatures.locked().insert((id.to_owned(), version), status.clone());
        status
    }

    /// Gates the staged offer against the version in use and records swap or hold.
    pub async fn gate(&self, id: &str) -> Result<GateReport> {
        let result = async {
            let p = self.product(id)?;
            let current = self.current_or_detect(p).await?.ok_or_else(|| not_installed(id, &self.missing_reason(id)))?;
            let release = self.offer(p, &current.version).ok_or_else(|| nothing_offered(id))?;
            let staged = self.staged(id, &release.version)?;
            let checks = match p.gates {
                Gates::None => Vec::new(),
                _ => self.run_checks(p, &current, &staged_executable(p, &staged)?, &release.version).await,
            };
            let report = GateReport { product: id.to_owned(), from: current.version, to: release.version, checks };
            self.edit(|state| {
                state.record(&report, now_secs());
                state.reports.insert(id.to_owned(), report.clone());
            })?;
            Ok(report)
        }
        .await;
        self.note(id, result)
    }

    fn missing_reason(&self, id: &str) -> String {
        match self.0.installed.locked().get(id) {
            Some(Err(reason)) => reason.clone(),
            _ => "no version found".to_owned(),
        }
    }

    async fn run_checks(&self, p: &Product, current: &Current, new: &Path, to: &Version) -> Vec<CheckResult> {
        let config = &self.0.config;
        let notes = self.changelog(p, &current.version, to);
        // Reviews run on the omp in use, never on an unchecked staged one.
        let reviewer_exe = if p.id == config.reviewer { current.executable.clone() } else { self.executable(&config.reviewer) };
        let adapters = config.adapters.as_ref();
        let reviewer = adapters.zip(reviewer_exe).map(|(a, exe)| (a.reviewer)(&exe));
        let note = match (notes.trim().is_empty(), &reviewer) {
            (true, _) => Some(CheckResult::pass(GateCheck::Changelog, vec![format!("no release notes published after {}", current.version)])),
            (false, None) => Some(CheckResult::failed_to_run(GateCheck::Changelog, format!("{} is not installed to review it", config.reviewer))),
            (false, Some(_)) => None,
        };
        let review = reviewer.filter(|_| note.is_none()).map(|r| (r, notes.as_str()));
        let omp = match (p.gates, adapters, &current.executable) {
            (Gates::Omp, _, None) => return vec![CheckResult::failed_to_run(GateCheck::ToolSchemas, "the version in use has no executable to compare with")],
            (Gates::Omp, None, _) => return vec![CheckResult::failed_to_run(GateCheck::ToolSchemas, "no gate adapters are configured")],
            (Gates::Omp, Some(a), Some(old)) => Some((a, old.as_path())),
            _ => None,
        };
        let mut checks = gates::run(omp, new, review).await;
        checks.extend(note);
        checks
    }

    /// Release notes in `(from, to]`, oldest first.
    fn changelog(&self, p: &Product, from: &Version, to: &Version) -> String {
        let cache = self.0.cache.locked();
        let Some(feed) = cache.get(&feeds::cache_key(p)) else { return String::new() };
        let notes: Vec<(Version, &str)> =
            feeds::between(&feed.releases, from, to).into_iter().filter(|r| !r.notes.trim().is_empty()).map(|r| (r.version.clone(), r.notes.as_str())).collect();
        if notes.is_empty() { String::new() } else { gates::changelog_text(&notes) }
    }

    /// Applies the user's answer to `id`'s hold; returns the version now pending swap.
    pub fn choose(&self, id: &str, choice: HoldChoice) -> Result<Option<Version>> {
        let result = self.product(id).and_then(|p| self.current(p)).and_then(|current| {
            let current = current.ok_or_else(|| not_installed(id, "no version in use"))?;
            self.edit(|state| state.apply_choice(id, &current.version, choice))
        });
        self.note(id, result)
    }

    /// Removes `id`'s pin and wait.
    pub fn unpin(&self, id: &str) -> Result<()> {
        self.product(id)?;
        self.edit(|state| {
            state.pins.remove(id);
            state.waits.remove(id);
        })
    }

    /// Replaces every pin, e.g. with the config file's. Unknown products are refused.
    pub fn set_pins(&self, pins: BTreeMap<String, Version>) -> Result<()> {
        pins.keys().try_for_each(|id| self.product(id).map(drop))?;
        if self.0.state.locked().pins == pins {
            return Ok(());
        }
        self.edit(|state| state.pins = pins)
    }

    /// Swaps in every cleared version unless a turn runs.
    pub fn apply_pending(&self, turns: &TurnGate) -> Vec<(String, Result<SwapOutcome>)> {
        let pending: Vec<String> = self.0.state.locked().pending_swap.keys().cloned().collect();
        pending.into_iter().map(|id| (id.clone(), self.swap(&id, turns))).collect()
    }

    /// Swaps in `id`'s pending version unless a turn runs; a failed swap is dropped from pending.
    pub fn swap(&self, id: &str, turns: &TurnGate) -> Result<SwapOutcome> {
        let result = (|| {
            let p = self.product(id)?;
            let to = self.0.state.locked().pending_swap.get(id).cloned().ok_or_else(|| nothing_offered(id))?;
            let outcome = self.switch(p, &to, turns);
            if !matches!(outcome, Ok(SwapOutcome::Deferred)) {
                self.edit(|state| state.pending_swap.remove(id))?;
            }
            outcome
        })();
        self.note(id, result)
    }

    /// Makes `to` active and prunes versions older than the previous one.
    fn switch(&self, p: &Product, to: &Version, turns: &TurnGate) -> Result<SwapOutcome> {
        if turns.busy() {
            return Ok(SwapOutcome::Deferred);
        }
        let old = self.active(&p.id)?;
        if old.as_ref().is_some_and(|a| a.current == *to) {
            return Ok(SwapOutcome::AlreadyActive);
        }
        self.verified(p, to)?;
        let from = old.map(|a| a.current);
        let active = Active { current: to.clone(), previous: from.clone() };
        write_json(&self.active_path(&p.id), &active)?;
        self.prune(&p.id, &active);
        Ok(SwapOutcome::Swapped { from, to: to.clone() })
    }

    /// Makes the previous version of `id` current again, unless a turn runs.
    pub fn rollback(&self, id: &str, turns: &TurnGate) -> Result<SwapOutcome> {
        let result = (|| {
            let p = self.product(id)?;
            if turns.busy() {
                return Ok(SwapOutcome::Deferred);
            }
            let no_previous = || Error::new(Errc::NotFound, format!("{id} has no previous version"));
            let active = self.active(id)?.ok_or_else(no_previous)?;
            let previous = active.previous.ok_or_else(no_previous)?;
            self.verified(p, &previous)?;
            write_json(&self.active_path(id), &Active { current: previous.clone(), previous: Some(active.current.clone()) })?;
            self.edit(|state| state.pending_swap.remove(id))?;
            Ok(SwapOutcome::Swapped { from: Some(active.current), to: previous })
        })();
        self.note(id, result)
    }

    /// Fails unless `version` is staged and, for the app or when keys are configured, signed by a trusted key.
    fn verified(&self, p: &Product, version: &Version) -> Result<()> {
        let staged = self.staged(&p.id, version)?;
        let keys = &self.0.config.trusted_keys;
        if !keys.is_empty() || p.kind == ProductKind::App {
            stage::verify_signature(&staged, keys)?;
        }
        Ok(())
    }

    /// Deletes version directories below both the current and the previous version.
    fn prune(&self, id: &str, active: &Active) {
        let Some(previous) = &active.previous else { return };
        let Ok(entries) = std::fs::read_dir(stage::product_dir(&self.0.config.root, id)) else { return };
        for entry in entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            let Some(version) = entry.file_name().to_str().and_then(|name| Version::parse(name).ok()) else { continue };
            if version < *previous
                && version < active.current
                && let Err(e) = std::fs::remove_dir_all(entry.path())
            {
                tracing::warn!(%id, %version, error = %e, "cannot prune old version");
            }
        }
    }

    /// A snapshot of every product; runs nothing.
    pub fn overview(&self) -> Overview {
        let products = self.0.config.products.iter().map(|p| self.status(p)).collect();
        Overview { products, github_rate_limit: *self.0.rate_limit.locked() }
    }

    fn status(&self, p: &Product) -> ProductStatus {
        let id = p.id.clone();
        let mut error = self.0.errors.locked().get(&id).cloned();
        let active = self.active(&id).unwrap_or_else(|e| {
            error.get_or_insert_with(|| e.to_string());
            None
        });
        let current = self.current(p).ok().flatten();
        let installed = match (&p.installed, &active) {
            (Installed::Running(_), _) => InstalledStatus::Running,
            (_, Some(_)) => current
                .as_ref()
                .and_then(|c| c.executable.clone())
                .map_or_else(|| InstalledStatus::Missing("the active version has no executable".into()), InstalledStatus::Managed),
            (Installed::Executable(_), None) => match self.0.installed.locked().get(&id) {
                None => InstalledStatus::Unknown,
                Some(Ok((_, path))) => InstalledStatus::System(path.clone()),
                Some(Err(reason)) => InstalledStatus::Missing(reason.clone()),
            },
        };
        let version = current.as_ref().map_or_else(|| Version::new(0, 0, 0), |c| c.version.clone());
        let offer = self.offer(p, &version);
        let newest = self.0.cache.locked().get(&feeds::cache_key(p)).and_then(|feed| {
            feed.releases.iter().filter(|r| p.prereleases || r.version.pre.is_empty()).map(|r| r.version.clone()).max()
        });
        let changelog = offer.as_ref().map(|o| self.changelog(p, &version, &o.version)).unwrap_or_default();
        let signature = offer.as_ref().and_then(|o| self.0.signatures.locked().get(&(id.clone(), o.version.clone())).cloned());
        let restart_required = matches!(&p.installed, Installed::Running(running) if active.as_ref().is_some_and(|a| a.current != *running));
        let source = match &p.feed {
            Feed::GitHub { owner, repo } => format!("GitHub {owner}/{repo}"),
            Feed::Npm { package } => format!("npm {package}"),
        };
        let state = self.0.state.locked();
        ProductStatus {
            label: p.label.clone(),
            kind: p.kind.clone(),
            source,
            current: current.map(|c| c.version),
            installed,
            offer,
            newest,
            changelog,
            last_check_unix: state.last_check_unix.get(&id).copied(),
            staged: staged_versions(&self.0.config.root, &id),
            active,
            report: state.reports.get(&id).cloned(),
            held: state.held.get(&id).cloned(),
            pending_swap: state.pending_swap.get(&id).cloned(),
            pin: state.pins.get(&id).cloned(),
            waiting_past: state.waits.get(&id).cloned(),
            signature,
            restart_required,
            error,
            id,
        }
    }
}

/// Runs `<executable> --version` and reads the first semantic version it prints.
async fn executable_version(executable: &Path, timeout: Duration) -> std::result::Result<Version, String> {
    let text = loa_util::exec::probe_cli(&loa_util::exec::resolve(executable), &["--version"], timeout).await.map_err(|e| e.to_string())?;
    loa_util::exec::parse_version(&text).and_then(|v| Version::parse(&v).ok()).ok_or_else(|| format!("no version in {:?}", text.trim()))
}

/// Fully staged versions of `product`, ascending.
fn staged_versions(root: &Path, product: &str) -> Vec<Version> {
    let Ok(entries) = std::fs::read_dir(stage::product_dir(root, product)) else { return Vec::new() };
    let mut versions: Vec<Version> = entries
        .flatten()
        .filter(|e| e.path().join(MANIFEST_FILE).is_file())
        .filter_map(|e| Version::parse(e.file_name().to_str()?).ok())
        .collect();
    versions.sort();
    versions
}

/// The executable inside a staged payload: the configured pattern, the single file, or npm's `bin`.
fn staged_executable(p: &Product, staged: &Staged) -> Result<PathBuf> {
    let version = &staged.manifest.version;
    let payload = staged.payload();
    let none = |reason: String| Error::new(Errc::NotFound, format!("{} {version} has no executable: {reason}", p.id));
    let path = match &p.executable {
        Some(pattern) => payload.join(pattern.replace("{version}", &version.to_string())),
        None if payload.join(&staged.manifest.artifact_name).is_file() => payload.join(&staged.manifest.artifact_name),
        None if payload.join("package.json").is_file() => payload.join(npm_bin(&payload.join("package.json"), &p.id).map_err(none)?),
        None => return Err(none("the payload is neither a single file nor an npm package".into())),
    };
    if path.strip_prefix(&payload).ok().and_then(|rel| loa_util::fs::confine(&payload, rel).ok()).is_none_or(|resolved| !resolved.is_file()) {
        return Err(none(format!("{} is not a file in the payload", path.display())));
    }
    Ok(path)
}

/// The `bin` of an npm `package.json`: the string form, the entry named like the product, or the only one.
fn npm_bin(package: &Path, product: &str) -> std::result::Result<String, String> {
    let text = std::fs::read_to_string(package).map_err(|e| format!("reading {}: {e}", package.display()))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", package.display()))?;
    let bin = match json.get("bin") {
        Some(serde_json::Value::String(path)) => Some(path.as_str()),
        Some(serde_json::Value::Object(map)) => map.get(product).or_else(|| map.values().next().filter(|_| map.len() == 1)).and_then(|v| v.as_str()),
        _ => None,
    };
    let bin = bin.ok_or("package.json names no executable")?;
    if bin.split(['/', '\\']).any(|part| part == "..") {
        return Err(format!("package.json bin {bin:?} leaves the package"));
    }
    Ok(bin.to_owned())
}
