pub mod provider;

use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_util_api::error::{Errc, Result};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const DEFAULT_TOOLS: &[&str] = &["read", "edit", "ast_grep", "ast_edit", "lsp", "debug"];
pub const SERVER_NAME: &str = "omp";

#[derive(Debug, Clone)]
pub struct OmpBridgeConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub tools: Vec<String>,
    pub config_overlays: Vec<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
}

impl OmpBridgeConfig {
    pub fn new(cwd: impl Into<PathBuf>, state_dir: impl Into<PathBuf>) -> Self {
        let tools = DEFAULT_TOOLS.iter().map(|tool| (*tool).to_owned()).collect();
        Self { program: "omp".into(), cwd: cwd.into(), state_dir: state_dir.into(), tools, config_overlays: Vec::new(), env: Vec::new() }
    }

    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let invalid = |msg: String| omgui_util_api::error::err(Errc::InvalidArgument, msg);
        let (mut state, mut cwd, mut program, mut tools, mut overlays): (Option<PathBuf>, Option<PathBuf>, Option<PathBuf>, _, _) = (None, None, None, None, Vec::new());
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| invalid(format!("{flag} needs a value")))?;
            match flag.as_str() {
                "--state-dir" => state = Some(value.into()),
                "--cwd" => cwd = Some(value.into()),
                "--omp" => program = Some(value.into()),
                "--tools" => tools = Some(value.split(',').map(str::to_owned).collect()),
                "--config" => overlays.push(value.into()),
                other => return Err(invalid(format!("unknown argument `{other}`"))),
            }
        }
        let cwd = match cwd {
            Some(cwd) => cwd,
            None => std::env::current_dir()?,
        };
        let mut config = Self::new(cwd, state.ok_or_else(|| invalid("--state-dir is required".into()))?);
        config.program = program.unwrap_or(config.program);
        config.tools = tools.unwrap_or(config.tools);
        config.config_overlays = overlays;
        Ok(config)
    }

    fn args(&self) -> Vec<String> {
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut out = vec!["--state-dir".into(), path(&self.state_dir), "--cwd".into(), path(&self.cwd)];
        out.extend(["--omp".into(), path(&self.program), "--tools".into(), self.tools.join(",")]);
        for overlay in &self.config_overlays {
            out.extend(["--config".into(), path(overlay)]);
        }
        out
    }

    pub fn session_spec(&self, program: &Path, prefix: &[&str]) -> McpServerSpec {
        let args = prefix.iter().map(|arg| (*arg).to_owned()).chain(self.args()).collect();
        let env: BTreeMap<_, _> = self.env.iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
        McpServerSpec { name: SERVER_NAME.into(), transport: McpTransport::Stdio { command: program.to_string_lossy().into_owned(), args, env } }
    }
}
