use crate::feeds::{self, CachedFeed};
use crate::gates::{self, Adapters};
use crate::attest::Attester;
use crate::stage::{self, MANIFEST_FILE, Proof, Staged};
use crate::{Feed, Gates, Installed, Product, SwapOutcome, UpdaterState};
use omgui_util::fs::{read_json, write_json_atomic};
use ed25519_dalek::VerifyingKey;
use crate::model::{
    Active, CheckResult, GateCheck, GateReport, HoldChoice, InstalledStatus, Overview, ProductKind, ProductStatus, RateLimit, Release,
    SignatureStatus,
};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::now_secs;
use semver::Version;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{RwLock, RwLockReadGuard};

#[derive(Clone)]
pub struct UpdaterConfig {
    pub root: PathBuf,
    pub products: Vec<Product>,
    pub github_api: String,
    pub npm_registry: String,
    pub github_token: Option<String>,
    pub trusted_keys: Vec<VerifyingKey>,
    pub adapters: Option<Adapters>,
    pub reviewer: String,
    pub probe_timeout: Duration,
}

impl UpdaterConfig {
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

pub fn default_products(app_version: Version) -> Vec<Product> {
    use ProductKind::{App, Harness, Omp};
    let catalog = [
        (crate::APP, "Oh My GUI", App, "gh:MrGreenGaming14/omgui", Some("omgui-{platform}.tar.gz"), Some("omgui{exe}")),
        ("omp", "omp", Omp, "gh:can1357/oh-my-pi", Some("omp-{platform}{exe}"), None),
        ("claude", "Claude Code", Harness("claude-code".into()), "npm:@anthropic-ai/claude-code", None, None),
        ("codex", "Codex", Harness("codex".into()), "npm:@openai/codex", None, None),
        ("agy", "Antigravity", Harness("antigravity".into()), "manifest:https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{platform}.json", None, (!cfg!(windows)).then_some("antigravity")),
        ("opencode", "OpenCode", Harness("opencode".into()), "npm:opencode-ai", None, None),
    ];
    let os = if std::env::consts::OS == "macos" { "darwin" } else { std::env::consts::OS };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let platform = format!("{os}-{arch}");
    catalog.into_iter().map(|(id, label, kind, feed, asset, executable)| {
        let feed = match feed.split_once(':') {
            Some(("gh", repo)) => {
                let (owner, repo) = repo.split_once('/').unwrap_or_default();
                Feed::GitHub { owner: owner.into(), repo: repo.into() }
            }
            Some(("manifest", url)) => {
                let arch = if arch == "x64" { "amd64" } else { arch };
                Feed::Manifest { url: url.replace("{platform}", &format!("{os}_{arch}")) }
            }
            _ => Feed::Npm { package: feed.trim_start_matches("npm:").into() },
        };
        let (installed, gates) = match kind {
            App => (Installed::Running(app_version.clone()), Gates::None),
            Omp => (Installed::Executable(id.into()), Gates::Omp),
            Harness(_) => (Installed::Executable(id.into()), Gates::Changelog),
        };
        let platformed = |s: &str| s.replace("{platform}", &platform).replace("{exe}", std::env::consts::EXE_SUFFIX);
        let attesters = match kind {
            App => vec![
                Attester::github_workflow("MrGreenGaming14/omgui", "nightly.yml", "refs/heads/main"),
                Attester::github_workflow("MrGreenGaming14/omp-gui", "nightly.yml", "refs/heads/main"),
            ],
            _ => Vec::new(),
        };
        let (asset, executable) = (asset.map(platformed), executable.map(platformed));
        Product { id: id.into(), label: label.into(), kind, feed, prereleases: false, asset, installed, executable, gates, attesters }
    }).collect()
}

#[derive(Debug, Default)]
pub struct TurnGate(AtomicUsize);

impl TurnGate {
    pub fn set(&self, running: usize) -> usize {
        self.0.swap(running, Ordering::Relaxed)
    }

    pub fn busy(&self) -> bool {
        self.0.load(Ordering::Relaxed) > 0
    }
}

struct Current {
    version: Version,
    executable: Option<PathBuf>,
}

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
    installations: BTreeMap<String, RwLock<()>>,
}

/// Keeps an installation stable through startup, including adapter retries.
#[must_use = "keep the lease alive until the launch completes"]
pub struct LaunchLease<'a> {
    _guard: RwLockReadGuard<'a, ()>,
    executable: Option<PathBuf>,
}

impl LaunchLease<'_> {
    pub fn executable(&self) -> Option<&Path> {
        self.executable.as_deref()
    }
}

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

fn app_version(products: &[Product]) -> Option<&Version> {
    products.iter().find_map(|p| match (&p.kind, &p.installed) {
        (ProductKind::App, Installed::Running(version)) => Some(version),
        _ => None,
    })
}

impl Updater {
    pub fn open(config: UpdaterConfig) -> Result<Self> {
        let cache = match read_json(&config.root.join("feeds.json")) {
            Err(e) if e.code == Errc::Parse => None,
            other => other?,
        };
        Ok(Self(Arc::new(Inner {
            client: feeds::client()?,
            state: Mutex::new(UpdaterState::load(&config.root, app_version(&config.products))?),
            cache: Mutex::new(cache.unwrap_or_default()),
            installed: Mutex::default(),
            signatures: Mutex::default(),
            errors: Mutex::default(),
            rate_limit: Mutex::default(),
            installations: config.products.iter().map(|p| (p.id.clone(), RwLock::new(()))).collect(),
            config,
        })))
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.0.config
    }

    fn product(&self, id: &str) -> Result<&Product> {
        self.0.config.products.iter().find(|p| p.id == id).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown product {id}")))
    }

    /// The running app build, which also identifies the gate code in use.
    fn app_version(&self) -> Option<&Version> {
        app_version(&self.0.config.products)
    }

    fn note<T>(&self, id: &str, result: Result<T>) -> Result<T> {
        let mut errors = self.0.errors.locked();
        match &result {
            Ok(_) => errors.remove(id),
            Err(e) => errors.insert(id.to_owned(), e.to_string()),
        };
        result
    }

    fn edit<T>(&self, change: impl FnOnce(&mut UpdaterState) -> T) -> Result<T> {
        let mut state = self.0.state.locked();
        let out = change(&mut state);
        state.save(&self.0.config.root)?;
        Ok(out)
    }

    pub async fn detect(&self) {
        let timeout = self.0.config.probe_timeout;
        let probes = self.0.config.products.iter().filter_map(|p| {
            let Installed::Executable(name) = &p.installed else { return None };
            Some(async move {
                let found = match omgui_util::exec::which(name) {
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

    pub fn executable(&self, id: &str) -> Option<PathBuf> {
        self.current(self.product(id).ok()?).ok().flatten()?.executable
    }

    /// Keep this lease until startup has finished so activation cannot race with the launch.
    pub async fn launch(&self, id: &str) -> Result<LaunchLease<'_>> {
        let lease = self.installation(id)?.read().await;
        let executable = match self.active(id)? {
            Some(active) => Some(staged_executable(self.product(id)?, &self.staged(id, &active.current)?)?),
            None => None,
        };
        Ok(LaunchLease { _guard: lease, executable })
    }

    fn installation(&self, id: &str) -> Result<&RwLock<()>> {
        self.0.installations.get(id).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown product {id}")))
    }

    fn staged(&self, id: &str, version: &Version) -> Result<Staged> {
        stage::staged(&self.0.config.root, id, version)?.ok_or_else(|| Error::new(Errc::NotFound, format!("{id} {version} is not staged")))
    }

    async fn current_or_detect(&self, p: &Product) -> Result<Option<Current>> {
        if !self.0.installed.locked().contains_key(&p.id) && matches!(p.installed, Installed::Executable(_)) {
            if let Some(current) = self.current(p)? {
                return Ok(Some(current));
            }
            self.detect().await;
        }
        self.current(p)
    }

    fn offer(&self, p: &Product, current: &Version) -> Option<Release> {
        let cache = self.0.cache.locked();
        let state = self.0.state.locked();
        let allowed: Vec<Release> = cache.get(&feeds::cache_key(p))?.releases.iter().filter(|r| state.offer_allowed(&p.id, &r.version)).cloned().collect();
        feeds::newest(&allowed, current, p.prereleases, state.pins.get(&p.id)).cloned()
    }

    async fn offered(&self, p: &Product) -> Result<Option<Release>> {
        let current = self.current_or_detect(p).await?.map_or_else(|| Version::new(0, 0, 0), |c| c.version);
        Ok(self.offer(p, &current))
    }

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
                    write_json_atomic(&self.0.config.root.join("feeds.json"), &*cache)?;
                }
            }
            self.edit(|state| state.last_check_unix.insert(id.to_owned(), now_secs()))?;
            let offered = self.offered(p).await?;
            if let Some(release) = &offered
                && self.0.state.locked().held.get(id).is_some_and(|h| h.version < release.version)
            {
                self.edit(|state| state.supersede_hold(id, &release.version))?;
            }
            Ok(offered)
        }
        .await;
        self.note(id, result)
    }

    pub async fn check_all(&self) -> Vec<(String, Result<Option<Release>>)> {
        let checks = self.0.config.products.iter().map(|p| async move { (p.id.clone(), self.check(&p.id).await) });
        futures::future::join_all(checks).await
    }

    pub async fn stage(&self, id: &str) -> Result<Version> {
        self.stage_product(id, None).await
    }

    /// Authenticate and validate an Electron archive before publishing a staged payload.
    pub async fn stage_electron_app(&self, expected: &Version) -> Result<Version> {
        self.stage_product(crate::APP, Some(expected)).await
    }

    async fn stage_product(&self, id: &str, electron: Option<&Version>) -> Result<Version> {
        let _installation = self.installation(id)?.write().await;
        let result = async {
            let p = self.product(id)?;
            let release = self.offered(p).await?.ok_or_else(|| nothing_offered(id))?;
            let trust = if let Some(expected) = electron {
                if release.version != *expected {
                    return Err(nothing_offered(id));
                }
                Some((self.0.config.trusted_keys.as_slice(), p.attesters.as_slice()))
            } else {
                None
            };
            let staged = stage::stage(&self.0.client, &self.0.config.root, &release, trust).await?;
            if p.kind == ProductKind::App && electron.is_none() {
                self.verify_staged(id, staged).await;
            }
            Ok(release.version)
        }
        .await;
        self.note(id, result)
    }

    pub async fn verify(&self, id: &str) -> Result<SignatureStatus> {
        let release = self.offered(self.product(id)?).await?.ok_or_else(|| nothing_offered(id))?;
        Ok(self.verify_staged(id, self.staged(id, &release.version)?).await)
    }

    async fn verify_staged(&self, id: &str, staged: Staged) -> SignatureStatus {
        let version = staged.manifest.version.clone();
        let keys = self.0.config.trusted_keys.clone();
        let attesters = self.product(id).map(|p| p.attesters.clone()).unwrap_or_default();
        let status = if keys.is_empty() && attesters.is_empty() {
            SignatureStatus::NothingTrusted
        } else {
            match tokio::task::spawn_blocking(move || stage::verify_proof(&staged, &keys, &attesters)).await.unwrap_or_else(|e| Err(e.into())) {
                Ok(Proof::Attested) => SignatureStatus::Attested,
                Ok(Proof::Signed) => SignatureStatus::Signed,
                Err(e) if e.code == Errc::NotFound => SignatureStatus::Unsigned,
                Err(e) => SignatureStatus::Rejected(e.to_string()),
            }
        };
        self.0.signatures.locked().insert((id.to_owned(), version), status.clone());
        status
    }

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
            let report = GateReport { product: id.to_owned(), from: current.version, to: release.version, checks, gated_by: self.app_version().cloned() };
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

    fn changelog(&self, p: &Product, from: &Version, to: &Version) -> String {
        let cache = self.0.cache.locked();
        let Some(feed) = cache.get(&feeds::cache_key(p)) else { return String::new() };
        let notes: Vec<(Version, &str)> =
            feeds::between(&feed.releases, from, to).into_iter().filter(|r| !r.notes.trim().is_empty()).map(|r| (r.version.clone(), r.notes.as_str())).collect();
        if notes.is_empty() { String::new() } else { gates::changelog_text(&notes) }
    }

    pub fn choose(&self, id: &str, choice: HoldChoice) -> Result<Option<Version>> {
        let result = self.product(id).and_then(|p| self.current(p)).and_then(|current| {
            let current = current.ok_or_else(|| not_installed(id, "no version in use"))?;
            self.edit(|state| state.apply_choice(id, &current.version, choice))
        });
        self.note(id, result)
    }

    pub fn unpin(&self, id: &str) -> Result<()> {
        let result = self.product(id).and_then(|_| {
            self.edit(|state| {
                state.pins.remove(id);
                state.waits.remove(id);
            })
        });
        self.note(id, result)
    }

    pub async fn apply_pending(&self, turns: &TurnGate) -> Vec<(String, Result<SwapOutcome>)> {
        let pending: Vec<String> = self.0.state.locked().pending_swap.keys().cloned().collect();
        futures::future::join_all(pending.into_iter().map(|id| async move {
            let lock = match self.installation(&id) {
                Ok(lock) => lock,
                Err(error) => return Some((id, Err(error))),
            };
            let _installation = lock.write().await;
            if !self.0.state.locked().pending_swap.contains_key(&id) {
                return None;
            }
            let outcome = self.swap_locked(&id, turns);
            Some((id, outcome))
        })).await.into_iter().flatten().collect()
    }

    pub async fn swap(&self, id: &str, turns: &TurnGate) -> Result<SwapOutcome> {
        let _installation = self.installation(id)?.write().await;
        self.swap_locked(id, turns)
    }

    /// Activate a complete, authenticated Electron install without overwriting the running
    /// installation (including DLLs open on Windows). Old launchers follow the active pointer.
    pub async fn install_electron_app(&self, expected: &Version) -> Result<PathBuf> {
        let id = crate::APP;
        let _installation = self.installation(id)?.write().await;
        let product = self.product(id)?;
        let offer = self.offered(product).await?.ok_or_else(|| nothing_offered(id))?;
        if offer.version != *expected {
            return Err(nothing_offered(id));
        }
        let updater = self.clone();
        let version = offer.version;
        tokio::task::spawn_blocking(move || {
            let result = (|| {
                let old = updater.active(id)?;
                if old.as_ref().is_some_and(|active| active.current > version) {
                    return fail(Errc::Rejected, "a newer desktop update is already installed");
                }
                let exe = updater.verified_electron(&version)?;
                if old.as_ref().is_none_or(|active| active.current != version) {
                    updater.activate(id, &version, old.map(|active| active.current))?;
                }
                Ok(exe)
            })();
            updater.note(id, result)
        }).await?
    }

    /// The managed Electron build this app can restore: the active pointer's predecessor,
    /// only while the running app is that active build and the predecessor is strictly older.
    /// Reads the pointer alone; the payload is checked when the restore is requested.
    pub fn electron_previous(&self) -> Result<Option<Version>> {
        let Some(running) = self.app_version() else { return Ok(None) };
        let Some(active) = self.active(crate::APP)? else { return Ok(None) };
        if active.current != *running {
            return Ok(None);
        }
        Ok(active.previous.filter(|previous| previous < running))
    }

    /// The build a restore selected while this displaced build is still running, so the desktop
    /// can say a restart is needed instead of offering another restore.
    pub fn electron_pending_restore(&self) -> Result<Option<Version>> {
        let Some(running) = self.app_version() else { return Ok(None) };
        let Some(active) = self.active(crate::APP)? else { return Ok(None) };
        Ok((active.restored_from.as_ref() == Some(running) && active.current < *running).then_some(active.current))
    }

    /// Restore the verified managed predecessor of the running Electron build and return its
    /// executable. Refuses while turns are active, when the pointer moved on, and when the
    /// predecessor's proof, layout or unpacked payload no longer holds. The displaced build
    /// stays installed and is recorded as restored from, so a launcher running it follows the
    /// restore, while any other newer build installed here by hand does not downgrade.
    pub async fn restore_electron_app(&self, expected: &Version, turns: &TurnGate) -> Result<PathBuf> {
        let id = crate::APP;
        let _installation = self.installation(id)?.write().await;
        if turns.busy() {
            return Err(Error::new(Errc::Busy, "active work must finish before the desktop can be restored"));
        }
        let updater = self.clone();
        let expected = expected.clone();
        tokio::task::spawn_blocking(move || {
            let result = (|| {
                let no_previous = || Error::new(Errc::NotFound, format!("{id} has no previous version to restore"));
                let running = updater.app_version().cloned().ok_or_else(|| not_installed(id, "the running version is unknown"))?;
                let active = updater.active(id)?.ok_or_else(no_previous)?;
                if active.current != running {
                    return fail(Errc::Conflict, format!("the running desktop build {running} is not the active build {}", active.current));
                }
                let target = active.previous.filter(|previous| previous < &running).ok_or_else(no_previous)?;
                if target != expected {
                    return fail(Errc::Conflict, format!("{expected} is no longer the previous desktop build; {target} is"));
                }
                let exe = updater.verified_restored(&target)?;
                let restored = Active { current: target, previous: None, restored_from: Some(running) };
                write_json_atomic(&updater.active_path(id), &restored)?;
                // A swap queued for the displaced build would move the pointer forward again.
                // Clear it only once the restore is committed, so a refusal keeps the queue.
                updater.edit(|state| state.pending_swap.remove(id))?;
                Ok(exe)
            })();
            updater.note(id, result)
        }).await?
    }

    /// Follow a newer Electron build on startup. Unlike the legacy launcher, this never
    /// follows a staged payload whose layout or authenticated proof is missing. A restore the
    /// running build displaced is followed even though it is older; anything else newer
    /// than the running build keeps running.
    pub fn electron_handoff(&self) -> Result<Option<PathBuf>> {
        let Some(running) = self.app_version() else { return Ok(None) };
        let Some(active) = self.active(crate::APP)? else { return Ok(None) };
        if active.current > *running {
            return self.verified_electron(&active.current).map(Some);
        }
        // The restore already compared the payload with its archive. Like a forward handoff,
        // a launch re-checks proof and layout only, so a pinned displaced build starts promptly.
        if active.current < *running && active.restored_from.as_ref() == Some(running) {
            return self.verified_electron(&active.current).map(Some);
        }
        Ok(None)
    }

    fn verified_electron(&self, version: &Version) -> Result<PathBuf> {
        let product = self.product(crate::APP)?;
        self.verified(product, version)?;
        crate::electron::executable(&self.staged(crate::APP, version)?.payload(), version)
    }

    /// A build is restorable only while its archive proof holds and the unpacked payload is
    /// still byte-for-byte what that authenticated archive holds. Checked once, at restore.
    fn verified_restored(&self, version: &Version) -> Result<PathBuf> {
        let product = self.product(crate::APP)?;
        let staged = self.staged(crate::APP, version)?;
        self.verified(product, version)?;
        stage::verify_payload(&staged)?;
        crate::electron::executable(&staged.payload(), version)
    }

    fn swap_locked(&self, id: &str, turns: &TurnGate) -> Result<SwapOutcome> {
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

    fn switch(&self, p: &Product, to: &Version, turns: &TurnGate) -> Result<SwapOutcome> {
        if turns.busy() {
            return Ok(SwapOutcome::Deferred);
        }
        let old = self.active(&p.id)?;
        if old.as_ref().is_some_and(|a| a.current == *to) {
            return Ok(SwapOutcome::AlreadyActive);
        }
        self.verified(p, to)?;
        self.activate(&p.id, to, old.map(|a| a.current))
    }

    fn activate(&self, id: &str, to: &Version, from: Option<Version>) -> Result<SwapOutcome> {
        let active = Active { current: to.clone(), previous: from.clone(), restored_from: None };
        write_json_atomic(&self.active_path(id), &active)?;
        self.prune(id, &active);
        Ok(SwapOutcome::Swapped { from, to: to.clone() })
    }

    pub async fn rollback(&self, id: &str, turns: &TurnGate) -> Result<SwapOutcome> {
        let _installation = self.installation(id)?.write().await;
        let result = (|| {
            let p = self.product(id)?;
            if turns.busy() {
                return Ok(SwapOutcome::Deferred);
            }
            let no_previous = || Error::new(Errc::NotFound, format!("{id} has no previous version"));
            let active = self.active(id)?.ok_or_else(no_previous)?;
            let previous = active.previous.ok_or_else(no_previous)?;
            self.verified(p, &previous)?;
            write_json_atomic(
                &self.active_path(id),
                &Active { current: previous.clone(), previous: Some(active.current.clone()), restored_from: None },
            )?;
            self.edit(|state| state.pending_swap.remove(id))?;
            Ok(SwapOutcome::Swapped { from: Some(active.current), to: previous })
        })();
        self.note(id, result)
    }

    fn verified(&self, p: &Product, version: &Version) -> Result<()> {
        let staged = self.staged(&p.id, version)?;
        let keys = &self.0.config.trusted_keys;
        if !keys.is_empty() || !p.attesters.is_empty() || p.kind == ProductKind::App {
            stage::verify_proof(&staged, keys, &p.attesters)?;
        }
        Ok(())
    }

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
        let restart_required = matches!(&p.installed, Installed::Running(running) if active.as_ref().is_some_and(|a| a.current > *running));
        let source = match &p.feed {
            Feed::GitHub { owner, repo } => format!("GitHub {owner}/{repo}"),
            Feed::Npm { package } => format!("npm {package}"),
            Feed::Manifest { .. } => format!("{} manifest", p.label),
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

async fn executable_version(executable: &Path, timeout: Duration) -> std::result::Result<Version, String> {
    let text = omgui_util::exec::probe_cli(&omgui_util::exec::resolve(executable), &["--version"], timeout).await.map_err(|e| e.to_string())?;
    omgui_util::exec::parse_version(&text).and_then(|v| Version::parse(&v).ok()).ok_or_else(|| format!("no version in {:?}", text.trim()))
}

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
    if path.strip_prefix(&payload).ok().and_then(|rel| omgui_util::fs::confine(&payload, rel).ok()).is_none_or(|resolved| !resolved.is_file()) {
        return Err(none(format!("{} is not a file in the payload", path.display())));
    }
    Ok(path)
}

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
