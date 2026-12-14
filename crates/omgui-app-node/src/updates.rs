use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::{Application, launch_session};
use omgui_contracts_harness::SessionConfig;
use omgui_core::attr;
use omgui_settings::app::{ConfigStore, UpdateChannel, UpdaterSettings};
use omgui_updater::model::{GateReport, InstalledStatus, ProductKind, ProductStatus, SignatureStatus, Verdict};
use omgui_updater::{APP, ELECTRON_RELEASE_SUPPORTED, Installed, TurnGate, Updater, UpdaterConfig, default_products};
use semver::Version;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::operation_error;
use crate::runtime::{Lease, blocking, exclusive};

// Keep authenticated desktop updates separate from older launchers' pending swaps and staged payloads.
const STORE: &str = "electron-updates";
const BUILD: &str = env!("CARGO_PKG_VERSION");

const MANAGED: &[(&str, &str)] = &[("omp", "omp"), ("claude", "claude-code"), ("codex", "codex"), ("agy", "antigravity")];

fn managed_harness(product: &str) -> Option<&'static str> {
    MANAGED.iter().find_map(|&(id, harness)| (id == product && omgui_harness::registry::find(harness).is_some()).then_some(harness))
}

#[derive(Default)]
pub(crate) struct Slot {
    cached: Mutex<Option<Cached>>,
    operation: Mutex<()>,
}

#[derive(PartialEq, Eq)]
struct Settings {
    updater: UpdaterSettings,
    executables: BTreeMap<String, PathBuf>,
}

struct Cached {
    settings: Settings,
    updater: Updater,
    warnings: Vec<String>,
}

impl Slot {
    async fn updater(&self, data: &Path) -> Result<(Updater, UpdateChannel, u64, Vec<String>)> {
        let mut cached = self.cached.lock().await;
        let store = ConfigStore::in_dir(data);
        let settings = blocking(move || {
            let saved = store.load().map_err(|e| operation_error("Load update settings", e))?;
            Ok(Settings { updater: saved.updater, executables: saved.harness.executables })
        }).await?;
        if cached.as_ref().is_none_or(|c| c.settings != settings) {
            let data = data.to_owned();
            *cached = Some(blocking(move || open(&data, settings)).await?);
        }
        let current = cached.as_ref().expect("updater configured");
        Ok((current.updater.clone(), current.settings.updater.channel, current.settings.updater.check_interval_secs, current.warnings.clone()))
    }
}

fn open(data: &Path, settings: Settings) -> Result<Cached> {
    let mut products = default_products(Version::parse(BUILD).expect("workspace version is semver"));
    for product in &mut products {
        if let Some(path) = product.harness_id().and_then(|id| settings.executables.get(id)) {
            product.installed = Installed::Executable(path.clone());
        }
        if product.kind == ProductKind::App {
            product.prereleases = settings.updater.channel == UpdateChannel::Nightly;
            if !ELECTRON_RELEASE_SUPPORTED {
                product.asset = None;
            }
        }
    }
    let mut config = UpdaterConfig::new(data.join(STORE), products);
    config.github_token = settings.updater.github_token.as_ref().filter(|token| !token.is_empty()).cloned();
    config.adapters = Some(omgui_updater::omp::adapters());
    config.probe_timeout = Duration::from_secs(5);
    let mut warnings = Vec::new();
    for key in &settings.updater.trusted_keys {
        match omgui_updater::parse_public_key(key) {
            Ok(key) => config.trusted_keys.push(key),
            Err(error) => warnings.push(format!("A configured updater trusted key is invalid: {error}")),
        }
    }
    let updater = Updater::open(config).map_err(|e| operation_error("Open updater", e))?;
    Ok(Cached { settings, updater, warnings })
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action { Download, Install }

fn blocked(product: &ProductStatus) -> Option<&'static str> {
    if product.kind == ProductKind::App {
        if !ELECTRON_RELEASE_SUPPORTED {
            Some("Desktop updates are available only for Linux and Windows x64.")
        } else if product.offer.as_ref().is_some_and(|release| release.artifact.as_ref().is_none_or(|artifact| {
            artifact.checksum.is_none() || (artifact.attestation_url.is_none() && artifact.signature_url.is_none())
        })) {
            Some("This release has no authenticated desktop download for this platform.")
        } else {
            None
        }
    } else if product.id == "opencode" {
        Some("The OpenCode adapter connects to a server. Update the OpenCode server separately.")
    } else if managed_harness(&product.id).is_none() {
        Some("This harness is not managed by this desktop build.")
    } else if product.offer.as_ref().is_some_and(|release| release.artifact.as_ref().is_none_or(|artifact| artifact.checksum.is_none())) {
        Some("This release has no verifiable download for this platform.")
    } else {
        None
    }
}

fn action(product: &ProductStatus) -> Option<Action> {
    let release = product.offer.as_ref()?;
    if product.current.is_none() || matches!(product.installed, InstalledStatus::Unknown | InstalledStatus::Missing(_)) || blocked(product).is_some() {
        return None;
    }
    Some(if product.staged.contains(&release.version) { Action::Install } else { Action::Download })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    id: String,
    label: String,
    source: String,
    current: Option<Version>,
    installed: String,
    offered: Option<Version>,
    newest: Option<Version>,
    changelog: String,
    last_check_unix: Option<u64>,
    staged: Vec<Version>,
    held: Option<Version>,
    action: Option<Action>,
    blocked: Option<&'static str>,
    gate_report: Option<Report>,
    error: Option<String>,
}

#[derive(Serialize)]
struct Report {
    from: Version,
    to: Version,
    checks: Vec<Check>,
}

#[derive(Serialize)]
struct Check {
    label: &'static str,
    verdict: Verdict,
    details: Vec<String>,
}

impl From<GateReport> for Report {
    fn from(report: GateReport) -> Self {
        Self { from: report.from, to: report.to, checks: report.checks.into_iter().map(|check| Check {
            label: check.check.label(), verdict: check.verdict, details: check.details,
        }).collect() }
    }
}

impl From<ProductStatus> for Product {
    fn from(p: ProductStatus) -> Self {
        let action = action(&p);
        let blocked = blocked(&p);
        let installed = match p.installed {
            InstalledStatus::Unknown => "Version not detected yet".to_owned(),
            InstalledStatus::Running => "This desktop build".to_owned(),
            InstalledStatus::Managed(path) => format!("{} (managed)", path.display()),
            InstalledStatus::System(path) => path.display().to_string(),
            InstalledStatus::Missing(reason) => reason,
        };
        Self {
            id: p.id, label: p.label, source: p.source, installed, current: p.current,
            offered: p.offer.map(|r| r.version), newest: p.newest, changelog: p.changelog,
            last_check_unix: p.last_check_unix, staged: p.staged, held: p.held.map(|h| h.version),
            action, blocked, gate_report: p.report.map(Report::from), error: p.error,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    products: Vec<Product>,
    previous_app_version: Option<Version>,
    restored_app_version: Option<Version>,
    channel: UpdateChannel,
    check_interval_secs: u64,
    github_requests_left: Option<u64>,
    warnings: Vec<String>,
}

async fn snapshot(updater: Updater, channel: UpdateChannel, interval: u64, warnings: Vec<String>) -> Result<String> {
    blocking(move || {
        let overview = updater.overview();
        let mut warnings = warnings;
        let (previous_app_version, restored_app_version) = if ELECTRON_RELEASE_SUPPORTED {
            let mut read = |version: omgui_util::error::Result<Option<Version>>| version.unwrap_or_else(|error| {
                warnings.push(format!("Cannot read the previous desktop version: {error}"));
                None
            });
            (read(updater.electron_previous()), read(updater.electron_pending_restore()))
        } else { (None, None) };
        serde_json::to_string(&Snapshot {
            previous_app_version,
            restored_app_version,
            products: overview.products.into_iter().map(Product::from).collect(),
            channel, check_interval_secs: interval.min(2_147_483),
            github_requests_left: overview.github_rate_limit.map(|limit| limit.remaining), warnings,
        }).map_err(|e| operation_error("Read updates", e))
    }).await
}

async fn discover(updater: &Updater) {
    // Checking feeds and probing installed versions must never stage or apply an update.
    updater.detect().await;
    updater.check_all().await;
}

#[napi]
pub(crate) async fn updates_overview(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (updater, channel, interval, warnings) = lease.updates().updater(lease.data_dir()).await?;
    snapshot(updater, channel, interval, warnings).await
}

#[napi]
pub(crate) async fn updates_check(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.updates();
    let data = lease.data_dir().to_owned();
    // Do not make normal app shutdown wait for external feeds to respond.
    drop(lease);
    let _operation = slot.operation.lock().await;
    let (updater, channel, interval, warnings) = slot.updater(&data).await?;
    discover(&updater).await;
    snapshot(updater, channel, interval, warnings).await
}

#[napi]
pub(crate) async fn updates_set_channel(data_dir: String, channel: String) -> Result<String> {
    let channel = match channel.as_str() {
        "stable" => UpdateChannel::Stable,
        "nightly" => UpdateChannel::Nightly,
        _ => return Err(Error::new(Status::InvalidArg, "Unknown update channel")),
    };
    exclusive(data_dir.clone(), move |data, _, _| {
        blocking(move || ConfigStore::in_dir(&data).edit(|config| config.updater.channel = channel)
            .map_err(|e| operation_error("Save app update channel", e)))
    }).await?;
    updates_check(data_dir).await
}

fn require_action(updater: &Updater, id: &str, expected: &str, next: Action) -> Result<()> {
    let product = updater.overview().products.into_iter().find(|p| p.id == id)
        .ok_or_else(|| Error::new(Status::InvalidArg, "Unknown update product"))?;
    if action(&product) != Some(next) || product.offer.as_ref().is_none_or(|r| r.version.to_string() != expected) {
        return Err(Error::from_reason(blocked(&product).unwrap_or("This update is no longer available for that action. Check for updates again.")));
    }
    Ok(())
}

#[napi]
pub(crate) async fn updates_download(data_dir: String, id: String, expected: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.updates();
    let _operation = slot.operation.lock().await;
    let (updater, channel, interval, warnings) = slot.updater(lease.data_dir()).await?;
    require_action(&updater, &id, &expected, Action::Download)?;
    if id == APP {
        let version = expected_version(&expected)?;
        updater.stage_electron_app(&version).await.map_err(|e| operation_error("Download desktop update", e))?;
    } else {
        updater.stage(&id).await.map_err(|e| operation_error("Download update", e))?;
    }
    snapshot(updater, channel, interval, warnings).await
}

fn expected_version(expected: &str) -> Result<Version> {
    Version::parse(expected).map_err(|e| Error::new(Status::InvalidArg, format!("Invalid update version: {e}")))
}

#[napi]
pub(crate) async fn updates_install_app(data_dir: String, expected: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.updates();
    let _operation = slot.operation.lock().await;
    let (updater, _, _, warnings) = slot.updater(lease.data_dir()).await?;
    require_action(&updater, APP, &expected, Action::Install)?;
    if !warnings.is_empty() {
        return Err(Error::from_reason("Correct the invalid updater trusted keys before installing updates."));
    }
    let exe = updater.install_electron_app(&expected_version(&expected)?).await
        .map_err(|e| operation_error("Install desktop update", e))?;
    executable_path(exe)
}

#[napi]
pub(crate) async fn updates_restore_app(data_dir: String, expected: String) -> Result<String> {
    if !ELECTRON_RELEASE_SUPPORTED {
        return Err(Error::from_reason("Desktop restore is available only on Windows and Linux x64."));
    }
    let expected = expected_version(&expected)?;
    // Exclude new starts and resumes throughout verification and activation, not just
    // while taking the initial snapshot. An idle binding can still accept a turn.
    exclusive(data_dir, move |data, app, slot| async move {
        if app.as_ref().is_some_and(|app| !app.bindings().is_empty()) {
            return Err(Error::from_reason("Close active sessions or restart the desktop before restoring a previous version."));
        }
        let _operation = slot.operation.lock().await;
        let (updater, _, _, warnings) = slot.updater(&data).await?;
        if !warnings.is_empty() {
            return Err(Error::from_reason("Correct the invalid updater trusted keys before restoring the desktop."));
        }
        let exe = updater.restore_electron_app(&expected, &TurnGate::default()).await
            .map_err(|e| operation_error("Restore previous desktop version", e))?;
        executable_path(exe)
    }).await
}

#[napi]
pub(crate) async fn updates_app_handoff(data_dir: String) -> Result<Option<String>> {
    if !ELECTRON_RELEASE_SUPPORTED {
        return Ok(None);
    }
    let lease = Lease::acquire(data_dir).await?;
    let (updater, ..) = lease.updates().updater(lease.data_dir()).await?;
    blocking(move || {
        updater.electron_handoff().map_err(|e| operation_error("Start installed desktop update", e))?
            .map(executable_path).transpose()
    }).await
}

fn executable_path(exe: PathBuf) -> Result<String> {
    // On Windows canonicalize returns a verbatim path, which Electron can launch.
    exe.into_os_string().into_string().map_err(|_| Error::from_reason("The update executable path is not valid Unicode."))
}

#[napi]
pub(crate) async fn updates_install(data_dir: String, id: String, expected: String) -> Result<String> {
    if id == APP {
        return Err(Error::new(Status::InvalidArg, "Desktop updates require the desktop restart flow."));
    }
    exclusive(data_dir, move |data, app, slot| async move {
        // An existing binding may still need its executable or launch delegated work. The
        // workspace write lease also excludes concurrent foreground starts and resumes.
        if app.as_ref().is_some_and(|app| !app.bindings().is_empty()) {
            return Err(Error::from_reason("Close active sessions or restart the desktop before installing a harness update."));
        }
        let _operation = slot.operation.lock().await;
        let (updater, channel, interval, warnings) = slot.updater(&data).await?;
        require_action(&updater, &id, &expected, Action::Install)?;
        if !warnings.is_empty() {
            return Err(Error::from_reason("Correct the invalid updater trusted keys before installing updates."));
        }
        if !updater.config().trusted_keys.is_empty() {
            let proof = updater.verify(&id).await.map_err(|e| operation_error("Verify update", e))?;
            if !matches!(proof, SignatureStatus::Signed | SignatureStatus::Attested) {
                return Err(Error::from_reason(match proof {
                    SignatureStatus::Rejected(reason) => reason,
                    _ => "This update has no signature from a trusted key.".to_owned(),
                }));
            }
        }
        let report = updater.gate(&id).await.map_err(|e| operation_error("Check update compatibility", e))?;
        if report.is_clean() {
            updater.swap(&id, &TurnGate::default()).await.map_err(|e| operation_error("Install update", e))?;
        }
        snapshot(updater, channel, interval, warnings).await
    }).await
}

async fn installation(lease: &Lease, harness: &str) -> Result<Option<(Updater, String)>> {
    let Some(product) = MANAGED.iter().find_map(|&(id, registered)| (harness == registered).then_some(id)) else { return Ok(None) };
    let active = lease.data_dir().join(STORE).join("versions").join(product).join("active.json");
    if !blocking(move || active.try_exists().map_err(|e| operation_error("Check for managed harness", e))).await? {
        return Ok(None);
    }
    let (updater, _, _, _) = lease.updates().updater(lease.data_dir()).await?;
    Ok(Some((updater, product.to_owned())))
}

async fn launch<T, F: Future<Output = omgui_util::error::Result<T>>>(
    managed: Option<(Updater, String)>,
    mut config: SessionConfig,
    run: impl FnOnce(SessionConfig) -> F,
) -> omgui_util::error::Result<T> {
    let require_managed = managed.is_some();
    if require_managed {
        // No fallback to either a caller override or the system program once an
        // active managed installation was identified for this launch.
        config.executable = None;
    }
    launch_session(managed, config, |config| async move {
        if require_managed && config.executable.as_ref().is_none_or(|path| {
            !path.is_absolute() || !omgui_util::exec::is_executable(path) || omgui_util::exec::resolve(path) != *path
        }) {
            return Err(omgui_util::error::Error::new(
                omgui_util::error::Errc::Rejected, "The active update does not resolve to its exact managed executable",
            ));
        }
        run(config).await
    }).await
}

async fn contribute_tools(lease: &Lease, app: &Application, harness: &str, config: &mut SessionConfig) -> Option<crate::tools::SessionToolsLaunch> {
    if config.delegated_access.is_some() || app.binding(&config.session_id).is_some() { return None; }
    // Surfaces contribute first so the project filter covers their host tools too.
    let session = config.session_id.clone();
    let manager = lease.tools().mcp_manager(lease.data_dir()).await.ok();
    crate::surfaces::contribute_config(app, lease.data_dir(), harness, &session, config, manager).await;
    crate::session_tools::contribute(lease, app, harness, config).await
}

pub(crate) async fn start(lease: &Lease, harness: &str, config: SessionConfig) -> Result<()> {
    let app = lease.load().await?;
    launch(installation(lease, harness).await?, config, |mut config| async move {
        let tools = contribute_tools(lease, app, harness, &mut config).await;
        crate::sandbox::contribute(app, harness, None, &mut config).await;
        let result = app.start(harness, config).await;
        if let (Ok(_), Some(tools)) = (&result, tools) { tools.commit(); }
        result
    }).await
        .map(drop).map_err(|e| operation_error("Start session", e))
}

pub(crate) async fn resume(lease: &Lease, id: &str, config: SessionConfig) -> Result<()> {
    let app = lease.load().await?;
    let target = blocking({
        let id = id.to_owned();
        let app = app.clone();
        move || Ok(app.snapshot(&id).ok().and_then(|dom| {
            let root = dom.root()?;
            Some((
                root.str_attr(attr::HARNESS).map(str::to_owned)?,
                root.str_attr(attr::PROJECT).map(str::to_owned),
                root.attr(attr::DELEGATED_ACCESS).is_some(),
            ))
        }))
    }).await?;
    let managed = match target.as_ref() {
        Some((harness, _, _)) => installation(lease, harness).await?,
        // Resume reports the actual missing/invalid journal error.
        None => None,
    };
    launch(managed, config, |mut config| async move {
        let tools = if let Some((harness, project, false)) = target {
            config.session_id = id.to_owned();
            config.project = project;
            let tools = contribute_tools(lease, app, &harness, &mut config).await;
            crate::sandbox::contribute(app, &harness, Some(id), &mut config).await;
            tools
        } else {
            None
        };
        let result = app.resume(id, config).await;
        if let (Ok(_), Some(tools)) = (&result, tools) { tools.commit(); }
        result
    }).await
        .map(drop).map_err(|e| operation_error("Resume session", e))
}

#[cfg(test)]
mod tests;
