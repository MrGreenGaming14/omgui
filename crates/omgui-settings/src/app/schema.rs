use super::UnknownKey;
use omgui_contracts::harness::McpTransport;
use omgui_core::DecisionKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::Table;

pub const CURRENT_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 31415;

macro_rules! serde_default {
    ($($ty:ty),*) => {$(
        impl Default for $ty {
            fn default() -> Self { Table::new().try_into().expect("serde defaults deserialize") }
        }
    )*};
}
serde_default!(SurfaceSettings, HarnessSettings, NetworkSettings, Discovery, UpdaterSettings, ProjectTools, SandboxSettings);

fn yes() -> bool { true }
fn omp() -> String { "omp".to_owned() }
fn port() -> u16 { DEFAULT_PORT }
fn six_hours() -> u64 { 6 * 60 * 60 }
fn docker_image() -> String { "debian:stable-slim".to_owned() }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(rename = "theme")]
    pub appearance: Appearance,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned_projects: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_project: Option<ActiveProject>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub project_tabs: bool,
    pub harness: HarnessSettings,
    pub network: NetworkSettings,
    pub updater: UpdaterSettings,
    pub unattended: UnattendedSettings,
    pub surfaces: SurfaceSettings,
    pub mcp_servers: BTreeMap<String, McpServer>,
    pub remote_hosts: BTreeMap<String, RemoteHost>,
    pub projects: BTreeMap<String, ProjectTools>,
    #[serde(skip_serializing_if = "SandboxSettings::is_default")]
    pub sandbox: SandboxSettings,
    #[serde(skip)]
    pub(crate) unknown: Vec<UnknownKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxSettings {
    #[serde(default = "docker_image")]
    pub docker_image: String,
    #[serde(default)]
    pub docker_network: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firecracker_kernel: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firecracker_rootfs: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm_disk: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm_kernel: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_hosts: Vec<String>,
}

impl SandboxSettings {
    fn is_default(&self) -> bool { *self == Self::default() }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveProject {
    pub name: String,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ThemeRef(pub String);

impl ThemeRef {
    pub const SYSTEM: &str = "system";
    pub fn as_str(&self) -> &str { &self.0 }
}

impl Default for ThemeRef {
    fn default() -> Self { Self(Self::SYSTEM.to_owned()) }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "AppearanceRepr", into = "AppearanceRepr")]
pub struct Appearance {
    pub theme: ThemeRef,
    pub overrides: Table,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum AppearanceRepr {
    Name(ThemeRef),
    Table {
        #[serde(default)]
        name: ThemeRef,
        #[serde(flatten)]
        overrides: Table,
    },
}

impl From<AppearanceRepr> for Appearance {
    fn from(repr: AppearanceRepr) -> Self {
        match repr {
            AppearanceRepr::Name(theme) => Self { theme, overrides: Table::new() },
            AppearanceRepr::Table { name, overrides } => Self { theme: name, overrides },
        }
    }
}

impl From<Appearance> for AppearanceRepr {
    fn from(a: Appearance) -> Self {
        if a.overrides.is_empty() { Self::Name(a.theme) } else { Self::Table { name: a.theme, overrides: a.overrides } }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceSettings {
    #[serde(default = "yes")] pub video: bool,
    #[serde(default)] pub browser_capture: BrowserCapture,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserCapture {
    #[default]
    Screencast,
    VirtualDisplay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessSettings {
    #[serde(default = "omp")] pub default: String,
    #[serde(default)] pub executables: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub approval_mode: Option<String>,
}

impl HarnessSettings {
    pub fn executable(&self, harness: &str) -> Option<&Path> { self.executables.get(harness).map(PathBuf::as_path) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSettings {
    #[serde(default = "port")] pub port: u16,
    #[serde(default)] pub relay: Relay,
    #[serde(default)] pub discovery: Discovery,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relay {
    #[default]
    Default,
    Off,
    #[serde(untagged)]
    Url(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    #[serde(default = "yes")] pub mdns: bool,
    #[serde(default = "yes")] pub tailscale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdaterSettings {
    #[serde(default = "six_hours")] pub check_interval_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub github_token: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub trusted_keys: Vec<String>,
}

impl UpdaterSettings {
    pub fn check_interval(&self) -> Duration { Duration::from_secs(self.check_interval_secs) }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnattendedSettings {
    #[serde(skip_serializing_if = "Option::is_none")] pub approval: Option<DecisionDefault>,
    #[serde(skip_serializing_if = "Option::is_none")] pub question: Option<DecisionDefault>,
    #[serde(skip_serializing_if = "Option::is_none")] pub plan: Option<DecisionDefault>,
    #[serde(skip_serializing_if = "Option::is_none")] pub form: Option<DecisionDefault>,
}

impl UnattendedSettings {
    pub fn for_kind(&self, kind: DecisionKind) -> Option<&DecisionDefault> {
        match kind {
            DecisionKind::Approval => self.approval.as_ref(),
            DecisionKind::Question => self.question.as_ref(),
            DecisionKind::Plan => self.plan.as_ref(),
            DecisionKind::Form => self.form.as_ref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionDefault {
    pub timeout_secs: u64,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "McpServerRepr", into = "McpServerRepr")]
pub struct McpServer {
    pub transport: McpTransport,
    pub enabled: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct McpServerRepr {
    #[serde(default = "yes")] enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")] command: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")] args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")] env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")] url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")] headers: BTreeMap<String, String>,
}

impl TryFrom<McpServerRepr> for McpServer {
    type Error = &'static str;

    fn try_from(r: McpServerRepr) -> Result<Self, Self::Error> {
        let transport = match (r.command, r.url) {
            (Some(command), None) if r.headers.is_empty() => McpTransport::Stdio { command, args: r.args, env: r.env },
            (None, Some(url)) if r.args.is_empty() && r.env.is_empty() => McpTransport::Http { url, headers: r.headers },
            (Some(_), Some(_)) => return Err("set `command` or `url`, not both"),
            (None, None) => return Err("set `command` (stdio) or `url` (HTTP)"),
            _ => return Err("`args` and `env` only apply to `command` servers, `headers` only to `url` ones"),
        };
        Ok(Self { transport, enabled: r.enabled })
    }
}

impl From<McpServer> for McpServerRepr {
    fn from(s: McpServer) -> Self {
        let enabled = s.enabled;
        match s.transport {
            McpTransport::Stdio { command, args, env } => Self { enabled, command: Some(command), args, env, ..Self::default() },
            McpTransport::Http { url, headers } => Self { enabled, url: Some(url), headers, ..Self::default() },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHost {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub proxy_jump: Option<String>,
    #[serde(default)] pub allowed_paths: Vec<String>,
    #[serde(default = "yes")] pub read_only: bool,
    #[serde(default)] pub commands: bool,
    #[serde(default)] pub auto_approve: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTools {
    #[serde(default)] pub disabled_tools: BTreeSet<String>,
    #[serde(default)] pub disabled_mcp_tools: BTreeMap<String, BTreeSet<String>>,
}

impl ProjectTools {
    pub fn mcp_tool_enabled(&self, server: &str, tool: &str) -> bool { self.disabled_mcp_tools.get(server).is_none_or(|tools| !tools.contains(tool)) }
}

impl Config {
    pub fn project_tools(&self, id: &str) -> ProjectTools { self.projects.get(id).cloned().unwrap_or_default() }
}
