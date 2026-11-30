//! The compiled-in harnesses as one table of rows: picker metadata, behaviour flags, adapter and account.

use loa_contracts::harness::{Adapter, HarnessAccount, HarnessTraits};
use std::path::PathBuf;
use std::sync::Arc;

/// What building an adapter needs from the app.
#[derive(Clone, Debug, Default)]
pub struct HarnessEnv {
    /// This node's key, written to `<session node>`.
    pub node: String,
    /// Where omp keeps its state for the app.
    pub omp_dir: PathBuf,
}

/// One harness: its picker row, what the app asks about it, and how to build its adapter and account.
pub struct Harness {
    pub id: &'static str,
    pub label: &'static str,
    /// Icon token, e.g. `harness.claude`.
    pub icon: &'static str,
    pub program: &'static str,
    pub traits: HarnessTraits,
    /// The adapter, running `exe` instead of the default program when given.
    pub build: fn(&HarnessEnv, Option<PathBuf>) -> Arc<dyn Adapter>,
    pub account: fn(Option<PathBuf>) -> Option<Arc<dyn HarnessAccount>>,
}

/// omp's `--approval-mode` values; the first is what app sessions start on.
pub const OMP_APPROVAL_MODES: &[&str] = &["always-ask", "always-ask-cached", "write", "yolo"];

const PLAIN: HarnessTraits = HarnessTraits { approval_modes: &[], has_roles: false, server_url: false };

/// The compiled-in harnesses, in display order.
pub static HARNESSES: &[Harness] = &[
    #[cfg(feature = "omp")]
    Harness {
        id: crate::omp::HARNESS,
        label: "omp",
        icon: "harness.omp",
        program: "omp (from PATH)",
        traits: HarnessTraits { approval_modes: OMP_APPROVAL_MODES, has_roles: true, server_url: false },
        build: |env, exe| {
            let mut config = crate::omp::OmpAdapterConfig::new(&env.node, &env.omp_dir);
            config.approval_mode = Some(OMP_APPROVAL_MODES[0].to_owned());
            if let Some(exe) = exe {
                config.executable = exe;
            }
            Arc::new(crate::omp::OmpAdapter::new(config))
        },
        account: |exe| {
            use crate::omp::account::{OmpAccount, OmpLaunch, OmpService};
            let launch = OmpLaunch { executable: exe.unwrap_or_else(|| "omp".into()), ..OmpLaunch::default() };
            let rpc = Arc::new(OmpService::new(launch.clone()));
            Some(Arc::new(OmpAccount { rpc, opener: Arc::new(crate::account_support::SystemUrlOpener), launch }))
        },
    },
    #[cfg(feature = "claude")]
    Harness {
        id: crate::claude::HARNESS,
        label: "Claude Code",
        icon: "harness.claude",
        program: "claude (from PATH)",
        traits: PLAIN,
        build: |_, exe| Arc::new(crate::claude::ClaudeAdapter::with_executable(exe.unwrap_or_else(|| "claude".into()))),
        account: |exe| {
            let settings = config_dir("CLAUDE_CONFIG_DIR", ".claude").join("settings.json");
            Some(Arc::new(crate::claude::account::ClaudeCode::new(exe.unwrap_or_else(|| "claude".into()), settings)))
        },
    },
    #[cfg(feature = "codex")]
    Harness {
        id: crate::codex::HARNESS,
        label: "Codex",
        icon: "harness.codex",
        program: "codex (from PATH)",
        traits: PLAIN,
        build: |env, exe| Arc::new(crate::codex::CodexAdapter::new(env.node.as_str()).with_executable(exe.unwrap_or_else(|| "codex".into()))),
        account: |exe| {
            let config = config_dir("CODEX_HOME", ".codex").join("config.toml");
            Some(Arc::new(crate::codex::account::Codex::new(exe.unwrap_or_else(|| "codex".into()), config)))
        },
    },
    #[cfg(feature = "opencode")]
    Harness {
        id: crate::opencode::HARNESS,
        label: "OpenCode",
        icon: "harness.opencode",
        program: crate::opencode::DEFAULT_URL,
        traits: HarnessTraits { server_url: true, ..PLAIN },
        build: |_, _| Arc::new(crate::opencode::OpenCodeAdapter::new(crate::opencode::DEFAULT_URL)),
        account: |_| None,
    },
    #[cfg(feature = "acp")]
    Harness {
        id: crate::acp::HARNESS,
        label: "ACP",
        icon: "harness.acp",
        program: "ACP agent (opencode or gemini from PATH)",
        traits: PLAIN,
        build: acp,
        account: |_| None,
    },
    #[cfg(feature = "omp2")]
    Harness {
        id: crate::omp2::HARNESS,
        label: "omp2",
        icon: "harness.omp",
        program: "omp (from PATH)",
        traits: PLAIN,
        build: |_, exe| Arc::new(crate::kit::EngineAdapter::new(&crate::omp2::DIALECT, exe.unwrap_or_else(|| crate::omp2::EXECUTABLE.into()))),
        account: |_| None,
    },
];

/// The harness `id`, when compiled in.
pub fn find(id: &str) -> Option<&'static Harness> {
    HARNESSES.iter().find(|harness| harness.id == id)
}

#[cfg(any(feature = "claude", feature = "codex"))]
fn config_dir(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| loa_util::fs::home().map(|home| home.join(default)))
        .unwrap_or_else(|| PathBuf::from(default))
}

/// ACP agents known by command line, tried in order.
#[cfg(feature = "acp")]
const ACP_AGENTS: [(&str, &[&str]); 2] = [("opencode", &["acp"]), ("gemini", &["--experimental-acp"])];

/// The ACP agent `exe` (with a known agent's arguments when its name matches), else the first known agent on
/// `PATH`, else the first known one, which then reports what to install.
#[cfg(feature = "acp")]
fn acp(_: &HarnessEnv, exe: Option<PathBuf>) -> Arc<dyn Adapter> {
    let names: Vec<_> = ACP_AGENTS.iter().map(|(name, _)| *name).collect();
    let (program, args, missing) = match exe {
        Some(program) => {
            let name = program.file_stem().and_then(|name| name.to_str()).map(str::to_owned);
            let args = ACP_AGENTS.iter().find(|(agent, _)| Some(*agent) == name.as_deref()).map_or(&[][..], |(_, args)| *args);
            (program, args, None)
        }
        None => {
            let installed = ACP_AGENTS.iter().find_map(|(name, args)| loa_util::exec::which(std::path::Path::new(name)).map(|path| (path, *args)));
            let (program, args) = installed.unwrap_or_else(|| (PathBuf::from(ACP_AGENTS[0].0), ACP_AGENTS[0].1));
            (program, args, Some(format!("no ACP agent on PATH (looked for {})", names.join(", "))))
        }
    };
    let mut adapter = crate::kit::EngineAdapter::new(&crate::acp::DIALECT, program);
    adapter.args = args.iter().map(|arg| (*arg).to_owned()).collect();
    adapter.missing = missing;
    Arc::new(adapter)
}
