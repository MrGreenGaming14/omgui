pub mod front_matter;
pub mod jam;
pub mod mcp;
pub mod selector;
pub mod theme;
pub mod validation;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpFiles { pub agent_dir: PathBuf }

impl OmpFiles {
    pub fn new(agent_dir: impl Into<PathBuf>) -> Self { Self { agent_dir: agent_dir.into() } }
    pub fn config(&self) -> PathBuf { self.agent_dir.join("config.yml") }
    pub fn models(&self) -> PathBuf { self.agent_dir.join("models.yml") }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTools {
    #[serde(default)] pub disabled_tools: BTreeSet<String>,
    #[serde(default)] pub disabled_mcp_tools: BTreeMap<String, BTreeSet<String>>,
}

impl ProjectTools {
    pub fn mcp_tool_enabled(&self, server: &str, tool: &str) -> bool { self.disabled_mcp_tools.get(server).is_none_or(|tools| !tools.contains(tool)) }
}

pub const DEFAULT_PORT: u16 = 31415;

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
    pub digest_interval_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_prompt_titles: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxSettings {
    pub docker_image: String,
    pub docker_network: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firecracker_kernel: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firecracker_rootfs: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vm_disk: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vm_kernel: Option<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ssh_hosts: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum TailscaleMode {
    #[default]
    Off,
    System,
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TailscaleSettings {
    pub mode: TailscaleMode,
    #[serde(skip_serializing_if = "String::is_empty")] pub hostname: String,
    pub ssh_routing: bool,
}

pub const DEFAULT_TAILSCALE: TailscaleSettings = TailscaleSettings {
    mode: TailscaleMode::Off,
    hostname: String::new(),
    ssh_routing: true,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RemoteHost {
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")] pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")] pub proxy_jump: Option<String>,
    pub allowed_paths: Vec<String>,
    pub read_only: bool,
    pub commands: bool,
    pub auto_approve: bool,
}

pub trait ButtonSource {
    fn id(&self) -> &str;
    fn steps(&self) -> &[String];
    fn script(&self) -> Option<&str>;
    fn file(&self) -> Option<&Path>;
}

pub trait TileDefinition: Serialize + std::fmt::Debug {
    fn id(&self) -> &str;
}
