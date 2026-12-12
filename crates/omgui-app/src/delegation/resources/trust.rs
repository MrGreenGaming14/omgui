//! Host-only Rust trust. The workspace list grants neither session access nor
//! permission to launch an arbitrary command supplied by an LSP client.
use super::{Resources, LanguageServers, CAPACITY, IDLE};
use crate::Application;
use omgui_util::{LockExt, error::{Errc, Error, Result, fail}, exec::{is_executable, which}, fs::{canonicalize, read_json, write_atomic}};
use omgui_mcp::lsp::OmpLspMux;
use omgui_util::workload::broker::Pool;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt::Write as _, fs::File, io::Read, path::{Path, PathBuf}, sync::Arc};

const FILE: &str = "rust-sharing.json";
const OVERRIDE: &str = "OMGUI_BROKER_RUST_ANALYZER";
const CHANGED: &str = "The reviewed rust-analyzer changed or is unavailable. Revoke its workspaces and review it again.";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    executable: PathBuf,
    sha256: String,
    pub(super) workspaces: BTreeSet<PathBuf>,
}

pub(super) enum Scope {
    Desktop(Grant),
    Environment(Option<Grant>),
    Invalid,
}

impl Scope {
    fn saved(&self) -> Option<&Grant> {
        match self {
            Self::Desktop(grant) => Some(grant),
            Self::Environment(saved) => saved.as_ref(),
            Self::Invalid => None,
        }
    }
}

fn canonical(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))) { return false; }
    path.is_absolute() && canonicalize(path).is_ok_and(|actual| actual.as_os_str() == path.as_os_str())
}

fn digest(file: &mut File) -> Result<String> {
    let mut hash = Sha256::new();
    let mut bytes = [0; 32768];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 { break; }
        hash.update(&bytes[..count]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() { write!(hex, "{byte:02x}").unwrap(); }
    Ok(hex)
}

pub(super) fn verified_file(executable: &Path, expected: &str) -> Result<File> {
    let name = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
    if executable.file_name().is_none_or(|n| n != name) || !canonical(executable) || !is_executable(executable) {
        return fail(Errc::PermissionDenied, CHANGED);
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1); // FILE_SHARE_READ only
    let mut file = options.open(executable)?;
    if !file.metadata()?.is_file() || digest(&mut file)? != expected {
        return fail(Errc::PermissionDenied, CHANGED);
    }
    // A hard-linked rustup proxy can have the right basename, yet select an
    // entirely different binary at runtime based on the workspace toolchain.
    let rustup = executable.with_file_name(if cfg!(windows) { "rustup.exe" } else { "rustup" });
    if rustup.metadata().is_ok_and(|meta| meta.is_file() && file.metadata().is_ok_and(|f| f.len() == meta.len()))
        && digest(&mut File::open(rustup)?)? == expected {
        return fail(Errc::PermissionDenied, "Select the toolchain's rust-analyzer executable, not a rustup proxy.");
    }
    Ok(file)
}

impl Application {
    /// Desktop-only details. Never send these paths to a workload_status caller.
    pub fn rust_sharing_status(&self) -> Value {
        self.with_rust_resources(|slot| report(slot.as_ref()))
    }

    /// Inspect an unopened desktop without creating a node identity or opening sessions.
    pub fn saved_rust_sharing_status(data: &Path) -> Value {
        report(Resources::configured(data).as_ref())
    }

    pub fn trust_rust_analyzer(&self, workspace: &Path, executable: &Path, sha256: &str) -> Result<()> {
        if !canonical(workspace) || !workspace.is_dir() {
            return fail(Errc::InvalidArgument, "Select an existing canonical local workspace folder.");
        }
        // Never perform the large file read under the orchestration lock.
        verified_file(executable, sha256)?;
        self.with_rust_resources(|slot| {
            let mut workspaces = match slot.as_ref().map(|resources| &resources.scope) {
                Some(Scope::Environment(_)) => return fail(Errc::Conflict, "Unset OMGUI_BROKER_RUST_ANALYZER and restart before adding desktop trust."),
                Some(Scope::Desktop(grant)) => {
                    if grant.executable != executable || grant.sha256 != sha256 {
                        return fail(Errc::Conflict, "Revoke all workspaces before switching the reviewed rust-analyzer.");
                    }
                    grant.workspaces.clone()
                }
                _ => BTreeSet::new(),
            };
            workspaces.insert(workspace.to_owned());
            let grant = Grant { workspaces, executable: executable.to_owned(), sha256: sha256.to_owned() };
            save(self.data_dir(), &grant)?;
            if let Some(resources) = slot.as_mut().filter(|r| matches!(r.scope, Scope::Desktop(_))) {
                resources.scope = Scope::Desktop(grant);
                resources.bypass = None;
            } else {
                *slot = Some(Resources::desktop(self.data_dir(), grant));
            }
            Ok(())
        })
    }

    pub fn revoke_rust_analyzer(&self, workspace: &Path) -> Result<()> {
        self.with_rust_resources(|slot| {
            let Some(resources) = slot else { return fail(Errc::NotFound, "No saved Rust workspace"); };
            let mut grant = resources.scope.saved().cloned().ok_or_else(|| Error::new(Errc::NotFound, "No saved Rust workspace"))?;
            // Use the exact reviewed spelling, even if the directory was deleted
            // or a symlink has replaced it. Never resolve it into another grant.
            if !grant.workspaces.remove(workspace) { return fail(Errc::NotFound, "No saved Rust workspace"); }
            save(self.data_dir(), &grant)?;
            let remaining = (!grant.workspaces.is_empty()).then_some(grant);
            if let Scope::Environment(saved) = &mut resources.scope {
                *saved = remaining;
            } else if let Some(grant) = remaining {
                resources.scope = Scope::Desktop(grant);
                resources.clients.retain(|_, weak| {
                    let Some(route) = weak.upgrade() else { return false; };
                    if route.client.root != workspace { return true; }
                    route.listener.abort();
                    false
                });
                resources.service.pool.retire_where(|key| key.launch.root == workspace);
                resources.bypass = Some("Workspace trust revoked. Reopen sessions after a new review.");
            } else {
                resources.shutdown();
                *slot = None;
            }
            Ok(())
        })
    }
}

fn save(data: &Path, grant: &Grant) -> Result<()> {
    let path = data.join(FILE);
    if path.is_symlink() { return fail(Errc::PermissionDenied, "The Rust trust file must not be a link."); }
    if grant.workspaces.is_empty() {
        std::fs::remove_file(path)?;
    } else {
        write_atomic(&path, &serde_json::to_vec(grant)?, Some(0o600))?;
    }
    Ok(())
}

fn omp(data: &Path) -> PathBuf {
    let configured = omgui_settings::app::ConfigStore::in_dir(data).load().ok().and_then(|mut cfg| cfg.harness.executables.remove("omp"));
    let program = configured.unwrap_or_else(|| "omp".into());
    which(&program).unwrap_or(program)
}

impl Resources {
    pub(in crate::delegation) fn configured(data: &Path) -> Option<Self> {
        let path = data.join(FILE);
        let saved = if path.is_symlink() { fail(Errc::PermissionDenied, "Linked trust file") } else { read_json::<Grant>(&path) };
        if let Some(executable) = std::env::var_os(OVERRIDE) {
            return Some(Self::new(omp(data), executable.into(), Scope::Environment(saved.ok().flatten())));
        }
        match saved {
            Ok(None) => None,
            Ok(Some(grant)) if !grant.workspaces.is_empty() => Some(Self::desktop(data, grant)),
            _ => Some(Self::new(omp(data), PathBuf::new(), Scope::Invalid)),
        }
    }

    fn desktop(data: &Path, grant: Grant) -> Self {
        Self::new(omp(data), grant.executable.clone(), Scope::Desktop(grant))
    }

    pub(super) fn new(omp: PathBuf, executable: PathBuf, scope: Scope) -> Self {
        let bridge = std::env::var_os("OMGUI_LSP_BRIDGE").map(PathBuf::from).or_else(|| {
            std::env::current_exe().ok().map(|exe| exe.with_file_name(if cfg!(windows) { "omgui-bridge.exe" } else { "omgui-bridge" }))
        }).unwrap_or_default();
        let sha256 = match &scope { Scope::Desktop(grant) => Some(grant.sha256.clone()), _ => None };
        let mux = OmpLspMux::new(omp.clone(), executable.clone());
        let service = Arc::new(LanguageServers { mux, sha256, pool: Pool::new(CAPACITY, IDLE), starting: Default::default(), failure: Default::default() });
        Self { scope, omp, executable, service, bridge, clients: Default::default(), bypass: None }
    }

    pub(super) fn unavailable(&self) -> Option<&'static str> {
        if matches!(self.scope, Scope::Invalid) { return Some("Unreadable Rust trust settings. Review the executable and workspace again."); }
        if !self.bridge.is_absolute() || !is_executable(&self.bridge) { return Some("The omgui-bridge companion is missing or not executable."); }
        if !self.omp.is_absolute() || !is_executable(&self.omp) { return Some("OMP is missing. Configure its executable or put it on PATH, then restart."); }
        if !self.executable.is_absolute() || !is_executable(&self.executable) { return Some("The rust-analyzer executable is unavailable."); }
        if let Scope::Desktop(grant) = &self.scope {
            if !canonical(&self.executable) { return Some(CHANGED); }
            if !grant.workspaces.iter().any(|path| canonical(path) && path.is_dir()) { return Some("No reviewed workspace is available."); }
        }
        None
    }
}

fn report(resources: Option<&Resources>) -> Value {
    let Some(resources) = resources else {
        return json!({"state":"off", "reason":"No Rust workspace is trusted. OMP uses its normal language server settings.",
            "executable":null, "workspaces":[], "servers":0, "consumers":0});
    };
    let (servers, consumers) = resources.service.pool.usage(|server| server.healthy());
    let failure = resources.service.failure.locked();
    let unavailable = resources.unavailable().or(failure.as_deref());
    let state = if consumers > 0 { "active" } else if unavailable.is_some() { "unavailable" } else { "ready" };
    let mut reason = match resources.scope {
        Scope::Environment(_) => format!("{OVERRIDE} overrides desktop trust for all workspaces. "),
        _ => String::new(),
    };
    reason.push_str(unavailable.unwrap_or(if consumers > 0 { "Rust sharing is active." }
        else { "Starts on demand in new Full access OMP sessions with interop enabled." }));
    if let Some(bypass) = resources.bypass { reason.push_str(" Last bypass: "); reason.push_str(bypass); }
    let workspaces = resources.scope.saved().map(|grant| &grant.workspaces);
    json!({"state":state, "reason":reason, "servers":servers, "consumers":consumers,
        "executable":resources.executable.to_str().filter(|s| !s.is_empty()), "workspaces":workspaces.map_or_else(|| json!([]), |paths| json!(paths))})
}
