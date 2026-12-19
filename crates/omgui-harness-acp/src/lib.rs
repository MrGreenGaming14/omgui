use omgui_contracts_harness::{Adapter, registry::HarnessEnv};
use std::{path::PathBuf, sync::Arc};

pub const BACKEND: omgui_contracts_harness::registry::Harness = omgui_contracts_harness::registry::Harness {
    id: omgui_acp::HARNESS,
    label: "ACP",
    icon: "harness.acp",
    program: "ACP agent (opencode or gemini from PATH)",
    executable: "",
    traits: omgui_contracts_harness::registry::PLAIN,
    build,
    account: |_| None,
};

const ACP_AGENTS: [(&str, &[&str]); 2] = [("opencode", &["acp"]), ("gemini", &["--experimental-acp"])];

pub fn detected_acp_executable() -> Option<PathBuf> {
    ACP_AGENTS.iter().find_map(|(name, _)| omgui_util::exec::which(name))
}

fn build(_: &HarnessEnv, exe: Option<PathBuf>) -> Arc<dyn Adapter> {
    let (program, missing) = match exe.or_else(detected_acp_executable) {
        Some(program) => (program, None),
        None => {
            let names: Vec<_> = ACP_AGENTS.iter().map(|(name, _)| *name).collect();
            (PathBuf::from(ACP_AGENTS[0].0), Some(format!("no ACP agent on PATH (looked for {})", names.join(", "))))
        }
    };
    let args = program.file_stem().and_then(|name| name.to_str())
        .and_then(|name| ACP_AGENTS.iter().find_map(|(agent, args)| (*agent == name).then_some(*args)))
        .unwrap_or_default();
    let mut adapter = omgui_harness::kit::EngineAdapter::new(&omgui_acp::DIALECT, program);
    adapter.args = args.iter().map(|arg| (*arg).to_owned()).collect();
    adapter.missing = missing;
    Arc::new(adapter)
}
