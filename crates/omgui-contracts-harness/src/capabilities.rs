use omgui_core::DecisionKind;
use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Feature {
    Fork,
    Rewind,
    Compaction,
    ClearContext,
    CancelSubagent,
    SessionOptions,
    Shell,
    Subagents,
    SubagentMessages,
    PlanMode,
    OmpTools,
    AdvisorRules,
    RewindInPlace,
    SessionExtras,
    LiveVoice,
    McpAuth,
    McpPluginDirs,
    SubagentTranscripts,
    FastMode,
    NativeTitles,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ModelSwitch {
    #[default]
    Never,
    PerTurn,
    PerCall,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum ContextDelivery {
    SystemPrompt,
    ContextFile,
    McpResource,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub schema_version: u32,
    pub features: Vec<Feature>,
    pub model_switch: ModelSwitch,
    pub decisions: Vec<DecisionKind>,
    pub context_delivery: Vec<ContextDelivery>,
    pub host_tools: bool,
    pub mcp_servers: bool,
    /// The adapter can launch a sandbox-only session: no native tools, extensions, MCP servers,
    /// skills, rules or tool configuration, only the host tools the app registers explicitly.
    /// False by default, because an adapter that doesn't enforce the policy must never run a worker.
    pub sandbox_only: bool,
    pub queue_mid_turn: bool,
    pub effort: bool,
    pub import: bool,
    pub export: bool,
}

impl Capabilities {
    pub const fn builder() -> CapsBuilder {
        CapsBuilder(Capabilities {
            schema_version: 0, features: Vec::new(), model_switch: ModelSwitch::Never, decisions: Vec::new(),
            context_delivery: Vec::new(), host_tools: false, mcp_servers: false, sandbox_only: false,
            queue_mid_turn: false, effort: false, import: false, export: false,
        })
    }

    pub fn has(&self, feature: Feature) -> bool { self.features.contains(&feature) }
}

#[derive(Clone, Debug)]
pub struct CapsBuilder(Capabilities);

macro_rules! setters {
    ($($flag:ident),* ; $($set:ident: $field:ident: $ty:ty),* ; $($add:ident: $list:ident: $item:ty),*) => {
        $(pub fn $flag(mut self) -> Self { self.0.$flag = true; self })*
        $(pub fn $set(mut self, v: $ty) -> Self { self.0.$field = v; self })*
        $(pub fn $add(mut self, v: &[$item]) -> Self { self.0.$list.extend_from_slice(v); self })*
    };
}

impl CapsBuilder {
    setters!(host_tools, mcp_servers, sandbox_only, queue_mid_turn, effort, import, export;
        schema: schema_version: u32, model_switch: model_switch: ModelSwitch;
        features: features: Feature, decisions: decisions: DecisionKind, context: context_delivery: ContextDelivery);

    pub fn build(self) -> Capabilities { self.0 }
}
