use super::UnknownKey;
use omgui_contracts_account::McpTransport;
use omgui_core::DecisionKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::Table;

pub const CURRENT_VERSION: u32 = 1;
pub const DEFAULT_PORT: u16 = 31415;
pub const CHAT_LINE_LENGTH_MIN: u16 = 20;
pub const CHAT_LINE_LENGTH_MAX: u16 = 240;

pub const JAM_MAX_DEPTH: usize = 8;

const JAM_PROJECT_DIR: &str = ".omp/jams";
const JAM_PERMISSIONS: &str = "ask";
const JAM_DIGEST_ITEMS: usize = 10;
const JAM_FIRST_PROMPT_TITLES: usize = 20;

macro_rules! serde_default {
    ($($ty:ty),*) => {$(
        impl Default for $ty {
            fn default() -> Self { Table::new().try_into().expect("serde defaults deserialize") }
        }
    )*};
}
serde_default!(SurfaceSettings, HarnessSettings, NetworkSettings, Discovery, UpdaterSettings, ProjectTools, SandboxSettings);

pub(super) fn yes() -> bool { true }
fn omp() -> String { "omp".to_owned() }
fn port() -> u16 { DEFAULT_PORT }
fn default_profile() -> String { "default".to_owned() }
fn six_hours() -> u64 { 6 * 60 * 60 }
fn docker_image() -> String { "debian:stable-slim".to_owned() }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
// There is intentionally no `#[serde(default)]` on the struct: it would fill
// missing fields from `Config::default()`, which deserializes an empty table
// and would recurse forever. Every field carries its own default instead.
pub struct Config {
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(rename = "theme", skip_serializing)]
    pub legacy_theme: Option<Appearance>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub approved_scripts: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned_projects: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_project: Option<ActiveProject>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub project_tabs: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub layout_locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_to_tray: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tray_hint_seen: bool,
    /// The **Reduce motion** setting: `None` follows the system, `Some(true)` always reduces, `Some(false)` never does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce_motion: Option<bool>,
    /// Maximum chat transcript line length in characters; `None` uses the theme default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_line_length: Option<u16>,

    /// Expand activity groups and their nested thoughts/tool calls in the chat transcript by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expand_chat_activity: bool,
    /// After a finished turn, a small model guesses the user's next prompt and the empty composer offers it.
    #[serde(default = "yes", skip_serializing_if = "yes_value")]
    pub prompt_predictions: bool,
    /// Predictions offer up to four alternatives, most likely first, instead of one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prediction_alternatives: bool,
    #[serde(default)]
    pub harness: HarnessSettings,
    #[serde(default)]
    pub network: NetworkSettings,
    #[serde(default)]
    pub updater: UpdaterSettings,
    #[serde(default)]
    pub unattended: UnattendedSettings,
    #[serde(default)]
    pub surfaces: SurfaceSettings,
    #[serde(default)]
    pub mcp_servers: BTreeMap<String, McpServer>,
    #[serde(default)]
    pub remote_hosts: BTreeMap<String, RemoteHost>,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectTools>,
    #[serde(default, skip_serializing_if = "SandboxSettings::is_default")]
    pub sandbox: SandboxSettings,
    #[serde(default, skip_serializing_if = "InteropSettings::is_default")]
    pub interop: InteropSettings,
    #[serde(default, skip_serializing_if = "JamSettings::is_default")]
    pub jam: JamSettings,
    #[serde(skip)]
    pub(crate) unknown: Vec<UnknownKey>,
}

impl Default for Config {
    fn default() -> Self { Table::new().try_into().expect("serde defaults deserialize") }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamSettings {
    pub permissions: String,
    pub project_dir: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub graph_dirs: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub program_timeout_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    pub max_depth: usize,
    pub digest_items: usize,
    pub first_prompt_titles: usize,
}

impl Default for JamSettings {
    fn default() -> Self {
        Self {
            permissions: JAM_PERMISSIONS.into(),
            project_dir: JAM_PROJECT_DIR.into(),
            graph_dirs: Vec::new(),
            model: None,
            effort: None,
            program_timeout_secs: Self::DEFAULT_PROGRAM_TIMEOUT_SECS,
            concurrency: None,
            max_live: None,
            max_depth: Self::DEFAULT_MAX_DEPTH,
            digest_items: JAM_DIGEST_ITEMS,
            first_prompt_titles: JAM_FIRST_PROMPT_TITLES,
        }
    }
}

impl JamSettings {
    pub const DEFAULT_MAX_DEPTH: usize = 4;
    pub const DEFAULT_PROGRAM_TIMEOUT_SECS: u64 = 600;

    fn is_default(&self) -> bool {
        self.permissions == JAM_PERMISSIONS && self.project_dir == Path::new(JAM_PROJECT_DIR)
            && self.graph_dirs.is_empty() && self.model.is_none() && self.effort.is_none()
            && self.program_timeout_secs == Self::DEFAULT_PROGRAM_TIMEOUT_SECS && self.concurrency.is_none() && self.max_live.is_none()
            && self.max_depth == Self::DEFAULT_MAX_DEPTH && self.digest_items == JAM_DIGEST_ITEMS && self.first_prompt_titles == JAM_FIRST_PROMPT_TITLES
    }

    pub fn with(&self, overrides: &JamOverrides) -> Self {
        Self {
            permissions: self.permissions.clone(),
            project_dir: overrides.project_dir.as_ref().unwrap_or(&self.project_dir).clone(),
            graph_dirs: overrides.graph_dirs.as_ref().unwrap_or(&self.graph_dirs).clone(),
            model: overrides.model.as_ref().or(self.model.as_ref()).cloned(),
            effort: overrides.effort.as_ref().or(self.effort.as_ref()).cloned(),
            program_timeout_secs: overrides.program_timeout_secs.unwrap_or(self.program_timeout_secs),
            concurrency: overrides.concurrency.or(self.concurrency),
            max_live: overrides.max_live.or(self.max_live),
            max_depth: overrides.max_depth.unwrap_or(self.max_depth),
            digest_items: overrides.digest_items.unwrap_or(self.digest_items),
            first_prompt_titles: overrides.first_prompt_titles.unwrap_or(self.first_prompt_titles),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_dirs: Option<Vec<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_live: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_prompt_titles: Option<usize>,
}

impl JamOverrides {
    pub fn is_empty(&self) -> bool { *self == Self::default() }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteropSettings {
    #[serde(default = "yes", skip_serializing_if = "yes_value")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness: BTreeMap<String, InteropHarness>,
    #[serde(default = "delegation_depth")]
    pub max_depth: usize,
    #[serde(default = "delegation_fanout")]
    pub max_children: usize,
    #[serde(default = "delegation_total")]
    pub max_live: usize,
}

fn delegation_depth() -> usize { 3 }
fn delegation_fanout() -> usize { 8 }
fn delegation_total() -> usize { 32 }

fn yes_value(value: &bool) -> bool { *value }

impl Default for InteropSettings {
    fn default() -> Self { Self {
        enabled: true, harness: BTreeMap::new(), max_depth: delegation_depth(),
        max_children: delegation_fanout(), max_live: delegation_total(),
    } }
}

/// Harnesses that stay out of interop until the user turns them on: delegating to
/// Antigravity runs the official `agy` on the user's own Antigravity plan.
const OPT_IN: &[&str] = &["antigravity"];

impl InteropSettings {
    fn is_default(&self) -> bool { self == &Self::default() }

    pub fn inject(&self, harness: &str) -> bool { self.enabled && self.allows(harness, true) }

    pub fn target(&self, harness: &str) -> bool { self.enabled && self.allows(harness, false) }

    pub fn hook(&self, harness: &str, hook: SessionHook) -> bool {
        self.harness.get(harness).and_then(|policy| match hook {
            SessionHook::Rules => policy.app_rules,
            SessionHook::Advisor => policy.advisor,
        }).unwrap_or(harness != "antigravity")
    }

    fn set_hook(&mut self, harness: &str, hook: SessionHook, enabled: bool) {
        let policy = self.harness.entry(harness.to_owned()).or_default();
        let slot = match hook {
            SessionHook::Rules => &mut policy.app_rules,
            SessionHook::Advisor => &mut policy.advisor,
        };
        *slot = (enabled != (harness != "antigravity")).then_some(enabled);
        if *policy == InteropHarness::default() { self.harness.remove(harness); }
    }

    pub fn follows_caller_mode(&self, harness: &str) -> bool {
        self.harness.get(harness).and_then(|policy| policy.caller_access) == Some(CallerAccess::Mode)
    }

    pub fn follow_caller_mode(&mut self, harness: &str, enabled: bool) {
        let policy = self.harness.entry(harness.to_owned()).or_default();
        policy.caller_access = enabled.then_some(CallerAccess::Mode);
        if *policy == InteropHarness::default() { self.harness.remove(harness); }
    }

    /// Command prefixes a delegated target may run without asking; `None` keeps the harness defaults.
    pub fn commands(&self, harness: &str) -> Option<Vec<String>> {
        self.harness.get(harness).and_then(|policy| policy.commands.clone())
    }

    /// The per-harness setting for injection or targeting, ignoring the global switch.
    pub fn allows(&self, harness: &str, injection: bool) -> bool {
        let set = self.harness.get(harness).and_then(|policy| if injection { policy.inject } else { policy.target });
        set.unwrap_or(!OPT_IN.contains(&harness))
    }

    /// Stores a per-harness choice, keeping only values that differ from the harness default.
    pub fn allow(&mut self, harness: &str, injection: bool, enabled: bool) {
        let policy = self.harness.entry(harness.to_owned()).or_default();
        let slot = if injection { &mut policy.inject } else { &mut policy.target };
        *slot = (enabled == OPT_IN.contains(&harness)).then_some(enabled);
        if *policy == InteropHarness::default() { self.harness.remove(harness); }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerAccess { Mode }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionHook { Rules, Advisor }

/// Per-harness overrides; an unset field uses the harness default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteropHarness {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inject: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_access: Option<CallerAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_rules: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor: Option<bool>,
    /// Command prefixes a delegated child may run without asking (for example `"npm run *"`).
    /// `None` uses the harness defaults and an empty list allows none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<String>>,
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
pub struct ApprovalPreference {
    pub mode: String,
    /// Identifies an explicit picker change, including reselecting a mode after a native override.
    #[serde(default, skip_serializing_if = "String::is_empty")] pub selection: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessSettings {
    #[serde(default = "omp")] pub default: String,
    #[serde(default)] pub executables: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub(crate) approval_mode: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")] pub approval_modes: BTreeMap<String, ApprovalPreference>,
}

impl HarnessSettings {
    pub fn executable(&self, harness: &str) -> Option<&Path> { self.executables.get(harness).map(PathBuf::as_path) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSettings {
    #[serde(default = "port")] pub port: u16,
    #[serde(default)] pub relay: Relay,
    #[serde(default)] pub discovery: Discovery,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub tailscale: Option<TailscaleSettings>,
}

impl NetworkSettings {
    pub fn effective_tailscale(&self) -> TailscaleSettings {
        self.tailscale.clone().unwrap_or_else(|| TailscaleSettings {
            mode: if self.discovery.tailscale { TailscaleMode::System } else { TailscaleMode::Off },
            ..TailscaleSettings::default()
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TailscaleMode {
    #[default]
    Off,
    System,
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleSettings {
    #[serde(default)] pub mode: TailscaleMode,
    #[serde(default, skip_serializing_if = "String::is_empty")] pub hostname: String,
    #[serde(default = "yes")] pub ssh_routing: bool,
}

impl Default for TailscaleSettings {
    fn default() -> Self {
        Self { mode: TailscaleMode::Off, hostname: String::new(), ssh_routing: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Relay {
    #[default]
    /// Uses direct connections. Set a relay URL to enable relaying.
    Default,
    /// Explicitly disables relaying.
    Off,
    /// URL of a self-hosted relay.
    #[serde(untagged)]
    Url(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    #[serde(default = "yes")] pub mdns: bool,
    #[serde(default)] pub tailscale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdaterSettings {
    #[serde(default = "six_hours")] pub check_interval_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub github_token: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub trusted_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "UpdateChannel::is_stable")] pub channel: UpdateChannel,
}

impl UpdaterSettings {
    pub fn check_interval(&self) -> Duration { Duration::from_secs(self.check_interval_secs) }
}

/// Which app builds the updater offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    /// Tagged releases.
    #[default]
    Stable,
    /// The newest build of the main branch, published by CI on every merge.
    Nightly,
}

impl UpdateChannel {
    pub fn is_stable(&self) -> bool { *self == Self::Stable }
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

    pub fn set_session_hook(&mut self, harness: &str, hook: SessionHook, enabled: bool) {
        self.interop.set_hook(harness, hook, enabled);
        if !self.interop.harness.contains_key(harness) && self.unknown.iter().any(|key|
            matches!(key.path.as_slice(), [section, rows, id, ..] if section == "interop" && rows == "harness" && id == harness))
        {
            self.interop.harness.entry(harness.to_owned()).or_default();
        }
    }
}

#[cfg(test)]
mod interop_tests {
    use super::*;

    #[test]
    fn interop_controls_injection_and_targeting_independently() {
        let defaults = Config::default().interop;
        assert!(defaults.inject("omp") && defaults.target("omp"));
        assert!(!defaults.inject("antigravity") && !defaults.target("antigravity"), "Antigravity is opt-in");
        let config: Config = toml::from_str("[interop.harness.omp]\ninject = false\n[interop.harness.antigravity]\ntarget = true").unwrap();
        assert!(!config.interop.inject("omp") && config.interop.target("omp"));
        assert!(!config.interop.inject("antigravity") && config.interop.target("antigravity"), "an opt-in field stays off unless set");
        let disabled = InteropSettings { enabled: false, ..config.interop.clone() };
        assert!(!disabled.inject("codex") && !disabled.target("antigravity") && disabled.allows("antigravity", false));
    }

    #[test]
    fn interop_choices_store_only_departures_from_each_harness_default() {
        let mut interop = InteropSettings::default();
        interop.allow("antigravity", false, true);
        interop.allow("omp", true, false);
        assert!(interop.target("antigravity") && !interop.inject("omp"));
        let saved = toml::to_string(&Config { interop: interop.clone(), ..Config::default() }).unwrap();
        let reloaded: Config = toml::from_str(&saved).unwrap();
        assert_eq!(reloaded.interop, interop, "{saved}");
        interop.allow("antigravity", false, false);
        interop.allow("omp", true, true);
        assert!(interop.is_default(), "returning to the defaults leaves no overrides: {interop:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Config { text.parse::<Table>().unwrap().try_into().unwrap() }

    #[test]
    fn jam_permissions_save_only_a_nondefault_mode() {
        let defaults = Config::default();
        assert_eq!(defaults.jam.permissions, "ask");
        assert!(!toml::to_string(&defaults).unwrap().contains("[jam]"));
        let loaded = config("[jam]\npermissions = 'tools'");
        let saved = toml::to_string(&loaded).unwrap();
        assert_eq!(config(&saved).jam.permissions, "tools");
    }

    #[test]
    fn jam_project_overrides_replace_app_values_without_overriding_permissions() {
        let app = config("[jam]\npermissions = 'tools'\nproject_dir = 'workflows'\ngraph_dirs = ['/graphs']\nmodel = '@default'\neffort = 'low'\nmax_depth = 5");
        let overrides = JamOverrides {
            project_dir: Some(".local/workflows".into()),
            graph_dirs: Some(Vec::new()),
            model: Some("provider/model:high".into()),
            effort: Some("high".into()),
            ..JamOverrides::default()
        };
        let effective = app.jam.with(&overrides);
        assert_eq!(effective.project_dir, Path::new(".local/workflows"));
        assert!(effective.graph_dirs.is_empty());
        assert_eq!(effective.model.as_deref(), Some("provider/model:high"));
        assert_eq!(effective.effort.as_deref(), Some("high"));
        assert_eq!(effective.permissions, "tools");
        assert_eq!(effective.max_depth, 5);
        assert_eq!(app.jam.with(&JamOverrides::default()), app.jam);
    }

    #[test]
    fn jam_defaults_keep_existing_execution_policy() {
        let defaults = Config::default().jam;
        assert_eq!(defaults.project_dir, Path::new(".omp/jams"));
        assert!(defaults.graph_dirs.is_empty());
        assert_eq!((defaults.model, defaults.effort, defaults.concurrency, defaults.max_live), (None, None, None, None));
        assert_eq!((defaults.program_timeout_secs, defaults.max_depth, defaults.digest_items, defaults.first_prompt_titles), (600, 4, 10, 20));
    }

    #[test]
    fn reduce_motion_is_system_unless_set_and_only_saved_when_set() {
        assert_eq!(Config::default().reduce_motion, None);
        assert!(!toml::to_string(&Config::default()).unwrap().contains("reduce_motion"));
        for (text, expected) in [("reduce_motion = true", Some(true)), ("reduce_motion = false", Some(false))] {
            let loaded = config(text);
            assert_eq!(loaded.reduce_motion, expected);
            assert!(toml::to_string(&loaded).unwrap().contains(text), "{text} survives a save");
        }
    }
}
