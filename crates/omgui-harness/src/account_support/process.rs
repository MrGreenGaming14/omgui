use omgui_contracts_account::CommandSpec;
use omgui_util::error::Context;
use omgui_util_api::error::Result;
use omgui_util::workload::{Owner, track_tokio};
use tokio::process::Child;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) fn command(spec: &CommandSpec) -> tokio::process::Command {
    omgui_util::exec::command(&spec.program, &spec.args, &spec.env, spec.current_dir.as_deref())
}

pub async fn output(spec: &CommandSpec) -> Result<ProcessOutput> {
    let command = command(spec);
    let context = || format!("running {}", spec.program_name());
    let mut command = track_tokio(command, Owner::Job(format!("{} account command", spec.program_name()))).with_context(context)?;
    let out = omgui_util::exec::output(&mut command).await.with_context(context)?;
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    Ok(ProcessOutput { code: out.status.code(), stdout: text(out.stdout), stderr: text(out.stderr) })
}

pub fn spawn(spec: &CommandSpec) -> Result<Child> {
    let command = command(spec);
    let context = || format!("starting {}", spec.program_name());
    let mut command = track_tokio(command, Owner::Job(format!("{} sign-in", spec.program_name()))).with_context(context)?;
    crate::kit::proc::spawn(&mut command).with_context(context)
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
