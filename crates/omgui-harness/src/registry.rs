use omgui_contracts_harness::Adapter;
use omgui_contracts_account::{HarnessAccount, HarnessTraits};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct HarnessEnv {
    pub node: String,
    pub omp_dir: PathBuf,
    /// The shared `agy-rate` folder Antigravity launches consult; empty disables the safeguards.
    pub agy_rate_dir: PathBuf,
}

pub struct Harness {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub program: &'static str,
    pub executable: &'static str,
    pub traits: HarnessTraits,
    pub build: fn(&HarnessEnv, Option<PathBuf>) -> Arc<dyn Adapter>,
    pub account: fn(Option<PathBuf>) -> Option<Arc<dyn HarnessAccount>>,
}

pub const OMP_APPROVAL_MODES: &[&str] = &["always-ask", "always-ask-cached", "write", "yolo"];

const PLAIN: HarnessTraits = HarnessTraits { approval_modes: &[], has_roles: false, server_url: false };

pub static HARNESSES: &[Harness] = &[
    #[cfg(feature = "omp")]
    Harness {
        id: crate::omp::HARNESS,
        label: "omp",
        icon: "harness.omp",
        program: "omp (from PATH)",
        executable: "omp",
        traits: HarnessTraits { approval_modes: OMP_APPROVAL_MODES, has_roles: true, server_url: false },
        build: |env, exe| {
            let mut config = crate::omp::OmpAdapterConfig::new(&env.node, &env.omp_dir);
            config.approval_mode = Some(OMP_APPROVAL_MODES[0].to_owned());
            if let Some(exe) = exe {
                config.executable = exe;
            }
            Arc::new(crate::omp::OmpAdapter::new(config))
        },
        account: |_| None,
    },
    #[cfg(feature = "claude")]
    Harness {
        id: crate::claude::HARNESS,
        label: "Claude Code",
        icon: "harness.claude",
        program: "claude (from PATH)",
        executable: crate::claude::EXECUTABLE,
        traits: HarnessTraits { approval_modes: crate::claude::PERMISSION_MODES, ..PLAIN },
        build: |_, exe| Arc::new(crate::claude::ClaudeAdapter::with_executable(exe.unwrap_or_else(|| crate::claude::EXECUTABLE.into()))),
        account: |exe| {
            let settings = crate::claude::home(&omgui_util::fs::home().unwrap_or_default()).join("settings.json");
            Some(Arc::new(crate::claude::account::ClaudeCode::new(exe.unwrap_or_else(|| crate::claude::EXECUTABLE.into()), settings)))
        },
    },
    #[cfg(feature = "codex")]
    Harness {
        id: crate::codex::HARNESS,
        label: "Codex",
        icon: "harness.codex",
        program: "codex (from PATH)",
        executable: crate::codex::EXECUTABLE,
        traits: PLAIN,
        build: |env, exe| Arc::new(crate::codex::CodexAdapter::new(env.node.as_str()).with_executable(exe.unwrap_or_else(|| crate::codex::EXECUTABLE.into()))),
        account: |exe| {
            let config = crate::codex::home(&omgui_util::fs::home().unwrap_or_default()).join("config.toml");
            Some(Arc::new(crate::codex::account::Codex::new(exe.unwrap_or_else(|| crate::codex::EXECUTABLE.into()), config)))
        },
    },
    #[cfg(feature = "opencode")]
    Harness {
        id: crate::opencode::HARNESS,
        label: "OpenCode",
        icon: "harness.opencode",
        program: crate::opencode::DEFAULT_URL,
        executable: "",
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
        executable: "",
        traits: PLAIN,
        build: acp,
        account: |_| None,
    },
    #[cfg(feature = "acp")]
    Harness {
        id: crate::antigravity::HARNESS,
        label: "Antigravity",
        icon: "harness.antigravity",
        program: "agy (from PATH)",
        executable: crate::antigravity::EXECUTABLE,
        traits: HarnessTraits { approval_modes: crate::antigravity::APPROVAL_MODES, ..PLAIN },
        build: |env, exe| {
            let adapter = crate::kit::EngineAdapter::new(&crate::antigravity::DIALECT, exe.unwrap_or_else(|| crate::antigravity::EXECUTABLE.into()));
            if env.agy_rate_dir.as_os_str().is_empty() {
                return Arc::new(adapter);
            }
            Arc::new(adapter.with_guard(Arc::new(crate::antigravity::RateGuard::new(env.agy_rate_dir.clone()))))
        },
        account: |exe| Some(Arc::new(crate::antigravity::Antigravity::new(exe.unwrap_or_else(|| crate::antigravity::EXECUTABLE.into())))),
    },
    #[cfg(feature = "omp2")]
    Harness {
        id: crate::omp2::HARNESS,
        label: "omp2",
        icon: "harness.omp",
        program: "omp (from PATH)",
        executable: crate::omp2::EXECUTABLE,
        traits: PLAIN,
        build: |_, exe| Arc::new(crate::kit::EngineAdapter::new(&crate::omp2::DIALECT, exe.unwrap_or_else(|| crate::omp2::EXECUTABLE.into()))),
        account: |_| None,
    },
];

pub fn find(id: &str) -> Option<&'static Harness> {
    HARNESSES.iter().find(|harness| harness.id == id)
}

#[cfg(feature = "acp")]
const ACP_AGENTS: [(&str, &[&str]); 2] = [("opencode", &["acp"]), ("gemini", &["--experimental-acp"])];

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
            let installed = ACP_AGENTS.iter().find_map(|(name, args)| omgui_util::exec::which(std::path::Path::new(name)).map(|path| (path, *args)));
            let (program, args) = installed.unwrap_or_else(|| (PathBuf::from(ACP_AGENTS[0].0), ACP_AGENTS[0].1));
            (program, args, Some(format!("no ACP agent on PATH (looked for {})", names.join(", "))))
        }
    };
    let mut adapter = crate::kit::EngineAdapter::new(&crate::acp::DIALECT, program);
    adapter.args = args.iter().map(|arg| (*arg).to_owned()).collect();
    adapter.missing = missing;
    Arc::new(adapter)
}
