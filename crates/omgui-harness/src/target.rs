//! Delegation qualification is stricter than ordinary CLI availability. The
//! cached result is for advertising targets only; recheck the selected binary
//! before every delegated launch, including native resumes and forks.
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Availability, AvailabilityStatus, SessionConfig};
use omgui_util::{error::{Errc, Error, Result, fail}, exec, workload};
use std::{fs, path::Path, sync::{Arc, atomic::{AtomicBool, Ordering}}};
use tokio::process::Command;

#[derive(Clone, Debug, Default)]
pub(crate) struct Probe(Arc<AtomicBool>);

impl Probe {
    pub(crate) fn levels(&self, qualified: &'static [AccessLevel]) -> &'static [AccessLevel] {
        if self.0.load(Ordering::Relaxed) { qualified } else { &[] }
    }

    pub(crate) async fn availability(&self, executable: &Path, harness: &str) -> Availability {
        let Some(exe) = exec::which(executable) else {
            self.0.store(false, Ordering::Relaxed);
            return Availability::unavailable(AvailabilityStatus::NotInstalled, format!("`{}` not found", executable.display()));
        };
        let version = exec::probe_cli(&exe, &["--version"], Availability::PROBE_TIMEOUT).await;
        self.0.store(version.as_ref().is_ok_and(|line| qualified(harness, line)), Ordering::Relaxed);
        match version {
            Ok(line) => Availability::ready(Some(exe), exec::parse_version(&line)),
            Err(error) => Availability { executable: Some(exe), ..Availability::unavailable(AvailabilityStatus::Failed, error.to_string()) },
        }
    }
}

fn qualified(harness: &str, line: &str) -> bool {
    matches!((harness, line.trim_end_matches(['\r', '\n'])),
        ("claude-code", "2.1.346 (Claude Code)") | ("codex", "codex-cli 0.177.3"))
}

async fn version_line(exe: &Path) -> Result<String> {
    let mut cmd = Command::new(exe);
    base_environment(&mut cmd);
    cmd.arg("--version");
    let mut cmd = workload::track_tokio(cmd, workload::Owner::Job("CLI version probe".into()))?;
    let output = tokio::time::timeout(Availability::PROBE_TIMEOUT, exec::output(&mut cmd)).await
        .map_err(|_| Error::new(Errc::Io, format!("`{}` didn't answer --version", exe.display())))??;
    if !output.status.success() { return fail(Errc::Io, format!("`{} --version` failed ({})", exe.display(), output.status)); }
    String::from_utf8(output.stdout).map_err(|_| Error::new(Errc::Parse, "Invalid CLI version output"))
}

pub(crate) async fn prepare(config: &mut SessionConfig, default: &Path, harness: &str, levels: &[AccessLevel]) -> Result<()> {
    let Some(grant) = config.delegated_access else { return Ok(()) };
    if !levels.contains(&grant) { return fail(Errc::Unsupported, "target_access_unsupported"); }
    let exe = exec::which(config.executable.as_deref().unwrap_or(default))
        .ok_or_else(|| Error::new(Errc::NotFound, format!("{harness} executable not found")))?;
    let exe = std::path::absolute(exe)?;
    if !qualified(harness, &version_line(&exe).await?) {
        return fail(Errc::Unsupported, format!("This {harness} version has not been verified for delegated access"));
    }
    let dir = config.private_dir.as_deref().filter(|dir| dir.is_absolute())
        .ok_or_else(|| Error::new(Errc::InvalidArgument, "Delegated launch requires a private directory"))?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    if !fs::symlink_metadata(dir)?.is_dir() { return fail(Errc::InvalidArgument, "Unsafe delegated session directory"); }
    config.executable = Some(exe);
    config.env.clear();
    if grant != AccessLevel::Full {
        config.allowed_tools.clear();
        config.host_tools.clear();
        config.mcp_servers.clear();
    }
    Ok(())
}

// Only inherit basic process settings. The native CLI owns its sign-in;
// provider secrets, shell initialization and caller policy are not forwarded.
fn base_environment(cmd: &mut Command) {
    cmd.env_clear();
    for key in ["HOME", "USER", "PATH", "LANG", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR", "SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PATHEXT", "COMSPEC"] {
        if let Some(value) = std::env::var_os(key) { cmd.env(key, value); }
    }
}

pub(crate) fn isolate(cmd: &mut Command, config: &SessionConfig) {
    if config.delegated_access.is_none() { return; }
    base_environment(cmd);
    let dir = config.private_dir.as_deref().expect("prepared delegated session");
    cmd.env("TMPDIR", dir).env("TMP", dir).env("TEMP", dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_native_version_lines_qualify() {
        for (harness, line) in [("codex", "codex-cli 0.177.3"), ("claude-code", "2.1.346 (Claude Code)")] {
            assert!(qualified(harness, &format!("{line}\r\n")));
            for malformed in ["".to_owned(), format!("{line}-beta"), format!("warning\n{line}"), format!("v{line}"), format!("{line}1")] {
                assert!(!qualified(harness, &malformed));
            }
        }
        assert!(!qualified("codex", "codex-cli 0.178.0"));
        assert!(!qualified("claude-code", "2.2.0 (Claude Code)"));
        assert!(!qualified("codex", "2.1.346 (Claude Code)"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_replaced_cli_loses_its_grant_even_after_a_successful_probe() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("codex");
        let private = dir.path().join("child");
        let mut config = SessionConfig { delegated_access: Some(AccessLevel::Full), private_dir: Some(private.clone()), ..Default::default() };
        let probe = Probe::default();
        exec::write_executable(&exe, "#!/bin/sh\necho 'codex-cli 0.177.3'\n").unwrap();
        assert!(probe.availability(&exe, "codex").await.is_ready());
        let levels = probe.levels(&[AccessLevel::Full]);
        prepare(&mut config, &exe, "codex", levels).await.unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.env("ANTHROPIC_API_KEY", "fixture").env("OPENAI_API_KEY", "fixture").env("BASH_ENV", "fixture");
        isolate(&mut cmd, &config);
        let output = cmd.args(["-c", "test -z \"${ANTHROPIC_API_KEY+x}${OPENAI_API_KEY+x}${BASH_ENV+x}\" && printf %s \"$TMPDIR\""]).output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, private.as_os_str().as_encoded_bytes());
        exec::write_executable(&exe, "#!/bin/sh\necho 'codex-cli 0.178.0'\n").unwrap();
        assert_eq!(prepare(&mut config, &exe, "codex", levels).await.unwrap_err().code, Errc::Unsupported);
        assert!(probe.availability(&exe, "codex").await.is_ready(), "ordinary sessions still work");
        assert!(probe.levels(levels).is_empty());
    }
}
