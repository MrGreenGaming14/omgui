//! The omp harness: its RPC client, the session adapter on it, accounts, native session files, project history and
//! one-shot model calls.

pub mod account;
pub mod history;
pub mod mapper;
pub mod native;
pub mod rpc;
mod session;

pub use native::OmpNative;
pub use session::{MemoryMode, OmpAdapter, OmpAdapterConfig};

use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// Harness id written to `<session harness>` and `<ext harness>`.
pub const HARNESS: &str = "omp";

/// `--config` overlay that switches omp's memory off; `"off"` is quoted because YAML 1.1 reads a bare `off` as `false`.
pub const MEMORY_OFF: &str = "memory:\n  backend: \"off\"\n";

/// One model call through `omp -p`, prompt on stdin, answer on stdout, on a model role (`@smol` unless set), with no
/// session, tools, context files, rules, skills, extensions, language servers or memory, so it never reaches omp's history.
#[derive(Clone, Debug)]
pub struct OneShot {
    executable: PathBuf,
    cwd: PathBuf,
    model: String,
    timeout: Duration,
}

impl OneShot {
    pub fn new(executable: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self { executable: executable.into(), cwd: cwd.into(), model: "@smol".to_owned(), timeout: Duration::from_secs(180) }
    }

    /// Model or role passed to `--model`, e.g. `@smol` or `provider/id`.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `model` when it is set, else the configured model.
    pub fn pick<'a>(&'a self, model: Option<&'a str>) -> &'a str {
        model.map(str::trim).filter(|m| !m.is_empty()).unwrap_or(&self.model)
    }

    /// The configured model as a summarizer: `instructions` followed by `input` is the prompt.
    pub fn summarize(&self) -> loa_contracts::Summarize {
        let this = self.clone();
        Arc::new(move |instructions: String, input: String| -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
            let this = this.clone();
            Box::pin(async move { this.ask(&this.model, &format!("{instructions}{input}")).await })
        })
    }

    /// Runs `prompt` on `model` and returns the printed answer.
    pub async fn ask(&self, model: &str, prompt: &str) -> Result<String> {
        let mut overlay = tempfile::Builder::new().prefix("loa-oneshot-").suffix(".yml").tempfile().context("creating the memory overlay")?;
        std::io::Write::write_all(&mut overlay, MEMORY_OFF.as_bytes()).context("writing the memory overlay")?;
        let mut cmd = tokio::process::Command::new(loa_util::exec::resolve(&self.executable));
        cmd.no_window();
        cmd.args(["-p", "--mode", "text", "--no-session", "--no-tools", "--no-title", "--no-context-files", "--no-rules", "--no-skills", "--no-extensions", "--no-lsp"]);
        cmd.arg("--model").arg(model).arg("--config").arg(overlay.path()).arg("--cwd").arg(&self.cwd);
        cmd.current_dir(&self.cwd).kill_on_drop(true).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let shown = self.executable.display();
        let mut child = loa_util::exec::retry_busy(|| cmd.spawn()).with_context(|| format!("can't run {shown}"))?;
        let mut stdin = child.stdin.take().ok_or_else(|| Error::new(Errc::Io, "no stdin pipe"))?;
        let feed = async move {
            stdin.write_all(prompt.as_bytes()).await?;
            stdin.shutdown().await
        };
        // On timeout the future is dropped, which kills the child.
        let run = tokio::time::timeout(self.timeout, async { tokio::join!(feed, child.wait_with_output()) });
        let (fed, output) = run.await.map_err(|_| Error::new(Errc::Timeout, format!("omp gave no answer within {:?}", self.timeout)))?;
        let output = output.with_context(|| format!("running {shown}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return fail(Errc::Io, format!("omp exited with {}: {}", output.status, loa_util::text::clip(stderr.trim(), 2000)));
        }
        fed.context("writing the prompt to omp")?;
        String::from_utf8(output.stdout).map_err(|_| Error::new(Errc::Parse, "omp printed invalid UTF-8"))
    }
}
