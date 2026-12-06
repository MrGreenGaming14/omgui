use omgui_contracts::harness::CommandSpec;
use omgui_util::error::{Context, Result};
use omgui_util::workload::{Owner, track_tokio};
use tokio::process::Child;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub async fn output(spec: &CommandSpec) -> Result<ProcessOutput> {
    let mut command = spec.command();
    let context = || format!("running {}", spec.program_name());
    track_tokio(&mut command, Owner::Job(format!("{} account command", spec.program_name()))).with_context(context)?;
    let out = omgui_util::exec::output(&mut command).await.with_context(context)?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ok(ProcessOutput { code: out.status.code(), stdout: text(out.stdout), stderr: text(out.stderr) })
}

pub fn spawn(spec: &CommandSpec) -> Result<Child> {
    let mut command = spec.command();
    let context = || format!("starting {}", spec.program_name());
    track_tokio(&mut command, Owner::Job(format!("{} sign-in", spec.program_name()))).with_context(context)?;
    crate::kit::proc::spawn(&mut command).with_context(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_captures_streams_exit_code_env_and_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "tool", "printf 'out:%s:%s' \"$1\" \"$OMGUI_TEST_VAR\"\nprintf 'err' >&2\nexit 3");
        let mut spec = CommandSpec::new(&program, ["first arg"]);
        spec.env.push(("OMGUI_TEST_VAR".into(), "v1".into()));
        spec.current_dir = Some(dir.path().into());
        let out = output(&spec).await.unwrap();
        assert_eq!((out.code, out.stdout.as_str(), out.stderr.as_str()), (Some(3), "out:first arg:v1", "err"));
        let missing = CommandSpec::new(dir.path().join("absent"), ["x"]);
        assert_eq!(output(&missing).await.unwrap_err().code, omgui_util::error::Errc::NotFound);
    }
}
