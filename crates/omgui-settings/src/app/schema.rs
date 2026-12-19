use super::UnknownKey;
use omgui_settings_api::jam::JamSettings;
use omgui_settings_api::mcp::McpServer;
use omgui_settings_api::theme::ColorScheme;
use omgui_core_api::DecisionKind;
use omgui_settings_api::{DEFAULT_PORT, DEFAULT_TAILSCALE, ProjectTools, RemoteHost, SandboxSettings, TailscaleMode, TailscaleSettings};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::Table;

pub const CURRENT_VERSION: u32 = 1;
pub const CHAT_LINE_LENGTH_MIN: u16 = 20;
pub const CHAT_LINE_LENGTH_MAX: u16 = 480;
pub const CHAT_TEXT_SIZE_MIN: u16 = 80;
pub const CHAT_TEXT_SIZE_MAX: u16 = 200;
pub const CHAT_TEXT_SIZE_STEP: u16 = 10;
pub const CHAT_TEXT_SIZE_DEFAULT: u16 = 100;

pub fn valid_chat_text_size(size: u16) -> bool {
    (CHAT_TEXT_SIZE_MIN..=CHAT_TEXT_SIZE_MAX).contains(&size) && size.is_multiple_of(CHAT_TEXT_SIZE_STEP)
}

macro_rules! serde_default {
    ($($ty:ty),*) => {$(
        impl Default for $ty {
            fn default() -> Self { Table::new().try_into().expect("serde defaults deserialize") }
        }
    )*};
}
serde_default!(SurfaceSettings, HarnessSettings, NetworkSettings, Discovery, UpdaterSettings);

pub(super) fn yes() -> bool { true }
fn omp() -> String { "omp".to_owned() }
fn port() -> u16 { DEFAULT_PORT }
fn default_profile() -> String { omgui_settings_api::theme::DEFAULT_PROFILE.to_owned() }
fn six_hours() -> u64 { 6 * 60 * 60 }
fn chat_text_size() -> u16 { CHAT_TEXT_SIZE_DEFAULT }
fn is_default_chat_text_size(size: &u16) -> bool { *size == CHAT_TEXT_SIZE_DEFAULT }

pub fn default_sandbox() -> SandboxSettings {
    SandboxSettings {
        docker_image: "debian:stable-slim".to_owned(),
        docker_network: false,
        firecracker_kernel: None,
        firecracker_rootfs: None,
        vm_disk: None,
        vm_kernel: None,
        ssh_hosts: Vec::new(),
    }
}

fn is_default_sandbox(value: &SandboxSettings) -> bool { *value == default_sandbox() }

#[derive(Deserialize)]
#[serde(remote = "SandboxSettings", default = "default_sandbox")]
struct SandboxConfig {
    docker_image: String,
    docker_network: bool,
    firecracker_kernel: Option<PathBuf>,
    firecracker_rootfs: Option<PathBuf>,
    vm_disk: Option<PathBuf>,
    vm_kernel: Option<PathBuf>,
    ssh_hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(remote = "TailscaleSettings")]
struct TailscaleConfig {
    #[serde(default)] mode: TailscaleMode,
    #[serde(default)] hostname: String,
    #[serde(default = "yes")] ssh_routing: bool,
}

fn tailscale<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<TailscaleSettings>, D::Error> {
    TailscaleConfig::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(remote = "RemoteHost")]
struct HostConfig {
    host: String,
    user: Option<String>,
    port: Option<u16>,
    proxy_jump: Option<String>,
    #[serde(default)] allowed_paths: Vec<String>,
    #[serde(default = "yes")] read_only: bool,
    #[serde(default)] commands: bool,
    #[serde(default)] auto_approve: bool,
}

fn remote_hosts<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, RemoteHost>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Host(#[serde(deserialize_with = "HostConfig::deserialize")] RemoteHost);

    struct Hosts;
    impl<'de> serde::de::Visitor<'de> for Hosts {
        type Value = BTreeMap<String, RemoteHost>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("a map") }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut hosts = BTreeMap::new();
            while let Some((alias, Host(host))) = map.next_entry()? {
                hosts.insert(alias, host);
            }
            Ok(hosts)
        }
    }
    d.deserialize_map(Hosts)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComposerGlowPalette { Lime, Sunset, White, Custom }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComposerGlowSource { Microphone, Speech, Both }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposerGlowSettings {
    pub enabled: bool,
    pub working: bool,
    pub voice: bool,
    pub waiting: bool,
    pub palette: ComposerGlowPalette,
    pub colors: [String; 3],
    pub source: ComposerGlowSource,
}

impl Default for ComposerGlowSettings {
    fn default() -> Self {
        Self {
            enabled: true, working: true, voice: true, waiting: false,
            palette: ComposerGlowPalette::Sunset,
            colors: ["#c39aff", "#46e2d0", "#ffa15e"].map(String::from),
            source: ComposerGlowSource::Both,
        }
    }
}

impl ComposerGlowSettings {
    fn is_default(&self) -> bool { *self == Self::default() }

    pub fn valid_colors(&self) -> bool {
        self.colors.iter().all(|color| color.len() == 7 && color.starts_with('#')
            && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BusySendMode {
    #[default]
    Queue,
    Steer,
}

impl BusySendMode {
    fn is_queue(&self) -> bool { *self == Self::Queue }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtensionConfig {
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub settings: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<ColorScheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce_motion: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_line_length: Option<u16>,
    #[serde(default = "chat_text_size", skip_serializing_if = "is_default_chat_text_size")]
    pub chat_text_size: u16,
    #[serde(default, skip_serializing_if = "ComposerGlowSettings::is_default")]
    pub composer_glow: ComposerGlowSettings,
    #[serde(default, skip_serializing_if = "BusySendMode::is_queue")]
    pub busy_message_mode: BusySendMode,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expand_chat_activity: bool,
    #[serde(default = "yes", skip_serializing_if = "yes_value")]
    pub prompt_predictions: bool,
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
    #[serde(default, deserialize_with = "remote_hosts")]
    pub remote_hosts: BTreeMap<String, RemoteHost>,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectTools>,
    #[serde(default = "default_sandbox", deserialize_with = "SandboxConfig::deserialize", skip_serializing_if = "is_default_sandbox")]
    pub sandbox: SandboxSettings,
    #[serde(default, skip_serializing_if = "InteropSettings::is_default")]
    pub interop: InteropSettings,
    #[serde(default, skip_serializing_if = "JamSettings::is_default")]
    pub jam: JamSettings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, ExtensionConfig>,
    #[serde(skip)]
    pub(crate) unknown: Vec<UnknownKey>,
}

impl Default for Config {
    fn default() -> Self { Table::new().try_into().expect("serde defaults deserialize") }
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

fn interop_enabled_by_default(harness: &str, injection: bool) -> bool {
    match harness {
        "antigravity" => false,
        "claude-code" | "codex" => injection,
        _ => true,
    }
}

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

    pub fn commands(&self, harness: &str) -> Option<Vec<String>> {
        self.harness.get(harness).and_then(|policy| policy.commands.clone())
    }

    pub fn allows(&self, harness: &str, injection: bool) -> bool {
        let set = self.harness.get(harness).and_then(|policy| if injection { policy.inject } else { policy.target });
        set.unwrap_or_else(|| interop_enabled_by_default(harness, injection))
    }

    pub fn allow(&mut self, harness: &str, injection: bool, enabled: bool) {
        let policy = self.harness.entry(harness.to_owned()).or_default();
        let slot = if injection { &mut policy.inject } else { &mut policy.target };
        *slot = (enabled != interop_enabled_by_default(harness, injection)).then_some(enabled);
        if *policy == InteropHarness::default() { self.harness.remove(harness); }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerAccess { Mode }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionHook { Rules, Advisor }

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveProject {
    pub name: String,
    pub cwd: PathBuf,
}

pub type Appearance = omgui_settings_api::theme::Appearance<Table>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceSettings {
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
    #[serde(default, deserialize_with = "tailscale", skip_serializing_if = "Option::is_none")] pub tailscale: Option<TailscaleSettings>,
}

impl NetworkSettings {
    pub fn effective_tailscale(&self) -> TailscaleSettings {
        self.tailscale.clone().unwrap_or_else(|| {
            let mut settings = DEFAULT_TAILSCALE;
            if self.discovery.tailscale { settings.mode = TailscaleMode::System; }
            settings
        })
    }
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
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
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionDefault {
    pub timeout_secs: u64,
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub reason: Option<String>,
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
mod interop_tests;

#[cfg(test)]
mod tests;
