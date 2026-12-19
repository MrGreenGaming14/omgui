mod platform;
pub mod account;
mod audio;
pub mod form;
pub mod history;
pub mod mapper;
mod lsp_broker;
pub mod native;
pub mod rpc;
mod session;
mod todo;

pub use lsp_broker::configure_lsp_broker;
pub use native::OmpNative;
pub use session::{MemoryMode, OmpAdapter, OmpAdapterConfig};

use omgui_util::LockExt;
use omgui_util::error::{Context, fail};
use omgui_util_api::error::{Errc, Result};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track_tokio};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub const HARNESS: &str = "omp";

const MENTION_GUARD: &str = "@\u{200B}";

pub const MEMORY_OFF: &str = "memory:\n  backend: \"off\"\n";

pub const GOAL_CONTINUATION: &str = "goal:\n  continuationModes: [\"interactive\", \"rpc\"]\n";

#[derive(Clone, Debug)]
pub struct OmpProgram {
    fallback: Arc<Path>,
    managed: Arc<Mutex<Option<Arc<Path>>>>,
}

impl From<PathBuf> for OmpProgram {
    fn from(path: PathBuf) -> Self {
        Self { fallback: path.into(), managed: Arc::default() }
    }
}

impl OmpProgram {
    pub fn set_managed(&self, path: Option<PathBuf>) -> bool {
        let mut managed = self.managed.locked();
        let changed = managed.as_deref().unwrap_or(&self.fallback) != path.as_deref().unwrap_or(&self.fallback);
        if managed.as_deref() != path.as_deref() {
            *managed = path.map(Arc::from);
        }
        changed
    }

    pub fn path(&self) -> Arc<Path> {
        self.managed.locked().as_ref().unwrap_or(&self.fallback).clone()
    }
}

#[derive(Clone, Debug)]
pub struct OneShot {
    program: OmpProgram,
    cwd: PathBuf,
    model: String,
    thinking: Option<String>,
    timeout: Duration,
}

impl OneShot {
    pub fn new(executable: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self::with_program(executable.into().into(), cwd)
    }

    pub fn with_program(program: OmpProgram, cwd: impl Into<PathBuf>) -> Self {
        Self { program, cwd: cwd.into(), model: "@smol".to_owned(), thinking: None, timeout: Duration::from_secs(180) }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_thinking(mut self, level: impl Into<String>) -> Self {
        self.thinking = Some(level.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn pick<'a>(&'a self, model: Option<&'a str>) -> &'a str {
        model.map(str::trim).filter(|m| !m.is_empty()).unwrap_or(&self.model)
    }

    pub fn summarize(&self) -> omgui_contracts_base::Summarize {
        let this = self.clone();
        Arc::new(move |instructions: String, input: String| -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
            let this = this.clone();
            Box::pin(async move {
                let reply = this.ask(&this.model, &format!("{instructions}{}", input.replace('@', MENTION_GUARD))).await?;
                Ok(reply.replace(MENTION_GUARD, "@"))
            })
        })
    }

    pub async fn ask(&self, model: &str, prompt: &str) -> Result<String> {
        let mut overlay = tempfile::Builder::new().prefix("omgui-oneshot-").suffix(".yml").tempfile().context("creating the memory overlay")?;
        std::io::Write::write_all(&mut overlay, MEMORY_OFF.as_bytes()).context("writing the memory overlay")?;
        let executable = self.program.path();
        let mut cmd = tokio::process::Command::new(omgui_util::exec::resolve(&executable));
        cmd.no_window();
        cmd.args(["-p", "--mode", "text", "--no-session", "--no-tools", "--no-title", "--no-context-files", "--no-rules", "--no-skills", "--no-extensions", "--no-lsp"]);
        cmd.arg("--model").arg(model).arg("--config").arg(overlay.path()).arg("--cwd").arg(&self.cwd);
        if let Some(level) = &self.thinking {
            cmd.arg("--thinking").arg(level);
        }
        cmd.current_dir(&self.cwd);
        let shown = executable.display();
        let mut cmd = track_tokio(cmd, Owner::Job("OMP one-shot".into())).with_context(|| format!("can't run {shown}"))?;
        let mut child = omgui_harness::kit::proc::spawn(&mut cmd).with_context(|| format!("can't run {shown}"))?;
        let mut stdin = child.stdin.take().ok_or_else(|| omgui_util::error::err(Errc::Io, "no stdin pipe"))?;
        let feed = async move {
            stdin.write_all(prompt.as_bytes()).await?;
            stdin.shutdown().await
        };
        let run = tokio::time::timeout(self.timeout, async { tokio::join!(feed, child.wait_with_output()) });
        let (fed, output) = run.await.map_err(|_| omgui_util::error::err(Errc::Timeout, format!("omp gave no answer within {:?}", self.timeout)))?;
        let output = output.with_context(|| format!("running {shown}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return fail(Errc::Io, format!("omp exited with {}: {}", output.status, omgui_util::text::clip(stderr.trim(), 2000)));
        }
        fed.context("writing the prompt to omp")?;
        String::from_utf8(output.stdout).map_err(|_| omgui_util::error::err(Errc::Parse, "omp printed invalid UTF-8"))
    }
}

pub const OMP_APPROVAL_MODES: &[&str] = &["always-ask", "always-ask-cached", "write", "yolo"];

pub const BACKEND: omgui_contracts_harness::registry::Harness = omgui_contracts_harness::registry::Harness {
    id: HARNESS,
    label: "omp",
    icon: "harness.omp",
    program: "omp (from PATH)",
    executable: "omp",
    traits: omgui_contracts_account::HarnessTraits { approval_modes: OMP_APPROVAL_MODES, has_roles: true, server_url: false },
    build: |env, exe| {
        let mut config = OmpAdapterConfig::new(&env.node, &env.omp_dir);
        config.approval_mode = Some(OMP_APPROVAL_MODES[0].to_owned());
        if let Some(exe) = exe {
            config.executable = exe;
        }
        Arc::new(OmpAdapter::new(config))
    },
    account: |_| None,
};
