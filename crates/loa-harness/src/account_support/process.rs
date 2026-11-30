//! Harness CLI processes.

use loa_contracts::harness::CommandSpec;
use loa_util::error::{Context, Result};
use std::process::Stdio;
use tokio::process::{Child, Command};

/// What a finished process printed (lossy UTF-8) and its exit code (`None` when ended by a signal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

fn command(spec: &CommandSpec) -> Command {
    loa_util::exec::command(&spec.program, &spec.args, &spec.env, spec.current_dir.as_deref())
}

/// Runs `spec` to completion with stdin closed.
pub async fn output(spec: &CommandSpec) -> Result<ProcessOutput> {
    let out = loa_util::exec::output(&mut command(spec)).await.with_context(|| format!("running {}", spec.program_name()))?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ok(ProcessOutput { code: out.status.code(), stdout: text(out.stdout), stderr: text(out.stderr) })
}

/// Starts `spec` with stdin, stdout and stderr piped; killed when the child is dropped.
pub fn spawn(spec: &CommandSpec) -> Result<Child> {
    let mut cmd = command(spec);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    loa_util::exec::retry_busy(|| cmd.spawn()).with_context(|| format!("starting {}", spec.program_name()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_captures_streams_exit_code_env_and_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "tool", "printf 'out:%s:%s' \"$1\" \"$LOA_TEST_VAR\"\nprintf 'err' >&2\nexit 3");
        let mut spec = CommandSpec::new(&program, ["first arg"]);
        spec.env.push(("LOA_TEST_VAR".into(), "v1".into()));
        spec.current_dir = Some(dir.path().into());
        let out = output(&spec).await.unwrap();
        assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (Some(3), "out:first arg:v1", "err"));
        let missing = CommandSpec::new(dir.path().join("absent"), ["x"]);
        assert_eq!(output(&missing).await.unwrap_err().code, loa_util::error::Errc::NotFound);
    }
}
