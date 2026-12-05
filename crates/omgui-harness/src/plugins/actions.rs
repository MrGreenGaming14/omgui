//! Native plugin actions: what OMGUI can run, how it is planned, and how it is verified afterwards.

use super::{Action, ActionKind, Capability, Installed, Outcome, Plugin, Preview};
use std::path::{Component, Path};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(120);
const OUTPUT_LIMIT: u64 = 1024 * 1024;

pub fn capabilities(harness: &str, plugin: Option<&Plugin>) -> Vec<Capability> {
    let Some(plugin) = plugin else {
        return match harness {
            "omp" => vec![Capability::Native(ActionKind::AddMarketplace)],
            "claude" => vec![Capability::Handoff(ActionKind::AddMarketplace, "Run `claude plugin marketplace add <source>` in a terminal, then Refresh.".into())],
            "codex" => vec![Capability::Unavailable(ActionKind::AddMarketplace, "Codex marketplace plugins are configured with the Codex CLI, not OMGUI.".into())],
            _ => Vec::new(),
        };
    };
    let (installed, enabled) = match plugin.installed {
        Installed::Yes { enabled } => (true, enabled),
        Installed::No => (false, None),
    };
    let id = &plugin.id;
    if installed {
        let mut actions = Vec::new();
        match harness {
            "omp" => {
                let scoped = |command: &str| match plugin.scope.as_deref() {
                    Some(scope) => format!("{command} {id} --scope {scope}"),
                    None => format!("{command} {id}"),
                };
                actions.push(handoff(ActionKind::Update, scoped("omp plugin upgrade")));
                actions.push(handoff(ActionKind::Remove, scoped("omp plugin uninstall")));
                match enabled {
                    Some(true) => actions.push(handoff(ActionKind::Disable, scoped("omp plugin disable"))),
                    Some(false) => actions.push(handoff(ActionKind::Enable, scoped("omp plugin enable"))),
                    None => {}
                }
            }
            "claude" => {
                actions.push(handoff(ActionKind::Update, format!("claude plugin update {id}")));
                actions.push(handoff(ActionKind::Remove, format!("claude plugin uninstall {id}")));
                match enabled {
                    Some(true) => actions.push(handoff(ActionKind::Disable, format!("claude plugin disable {id}"))),
                    Some(false) => actions.push(handoff(ActionKind::Enable, format!("claude plugin enable {id}"))),
                    None => {}
                }
            }
            "codex" => {
                actions.push(handoff(ActionKind::Remove, format!("codex plugin remove {id}")));
                actions.push(Capability::Unavailable(ActionKind::Update, "Codex has no documented plugin update command.".into()));
            }
            _ => actions.push(Capability::Unavailable(ActionKind::Remove, format!("OMGUI cannot manage {harness} plugins."))),
        }
        actions
    } else {
        match harness {
            "omp" => vec![handoff(ActionKind::Install, match plugin.scope.as_deref() {
                Some(scope) => format!("omp plugin install {id} --scope {scope}"),
                None => format!("omp plugin install {id}"),
            })],
            "claude" => vec![handoff(ActionKind::Install, format!("claude plugin install {id}"))],
            "codex" => vec![handoff(ActionKind::Install, format!("codex plugin add {id}"))],
            _ => vec![Capability::Unavailable(ActionKind::Install, format!("OMGUI cannot manage {harness} plugins."))],
        }
    }
}

fn handoff(kind: ActionKind, command: String) -> Capability {
    Capability::Handoff(kind, format!("Run `{command}` in a terminal, then Refresh."))
}

pub fn preview(action: Action, program: &Path, cwd: &Path) -> Result<Preview, String> {
    let (harness, kind) = (action.harness.clone(), action.kind);
    match (harness.as_str(), kind) {
        ("omp", ActionKind::AddMarketplace) => {
            let source = marketplace_source(&action.target, cwd)?;
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), "marketplace".into(), "add".into(), source.clone()],
                cwd: cwd.to_owned(),
                effects: vec![
                    format!("Registers marketplace {source} for omp (user profile {}).", profile()),
                    "Fetches its catalog. Installs nothing.".into(),
                    "Claude Code and other harnesses are not changed.".into(),
                ],
                warnings: vec!["Catalogs you add can point at third-party code; install only from publishers you trust.".into()],
                reload: None,
            })
        }
        _ => Err(format!(
            "{} is not available natively for {harness} in OMGUI. Run the {harness} command in a terminal instead.",
            kind.label()
        )),
    }
}

fn profile() -> String {
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" { "default".into() } else { profile.into() }
}

/// The one argv word omp receives: owner/repo, an https or git URL, or a relative directory.
fn marketplace_source(raw: &str, cwd: &Path) -> Result<String, String> {
    let source = raw.trim();
    if source.is_empty() {
        return Err("Enter a marketplace source: owner/repo, a https:// URL, a git address, or a local directory.".into());
    }
    if let Some(control) = source.chars().find(|character| character.is_control()) {
        return Err(format!("The marketplace source contains the control character {control:?}."));
    }
    if source.starts_with('-') {
        return Err("A marketplace source cannot start with `-`.".into());
    }
    // omp may be a `.cmd` shim, so the source passes through cmd.exe: refuse anything it would interpret.
    if let Some(bad) = source.chars().find(|character| matches!(character, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '!')) {
        return Err(format!("The marketplace source contains `{bad}`, which a Windows command shell would interpret."));
    }
    if source.starts_with('~') {
        if let Some(rest) = source.strip_prefix("~/").or_else(|| source.strip_prefix("~\\")) {
            let home = omgui_util::fs::home().ok_or_else(|| "Cannot locate the home directory for `~`.".to_owned())?;
            return local_dir(&home.join(rest), source);
        }
        return Err(format!("`{source}` is not a marketplace source. Use ~/directory, not `~` or `~user`."));
    }
    let path = Path::new(source);
    let first = path.components().next();
    let relative = matches!(first, Some(Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        || source.starts_with(".\\") || source.starts_with("..\\");
    if relative {
        let candidate = match first {
            Some(Component::CurDir | Component::ParentDir) => cwd.join(path),
            _ if source.starts_with(".\\") || source.starts_with("..\\") => cwd.join(path),
            _ => path.to_owned(),
        };
        return local_dir(&candidate, source);
    }
    if let Some((scheme, rest)) = source.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" if valid_url(rest) => Ok(source.to_owned()),
            "https" => Err(format!("`{source}` is not a valid https URL.")),
            "http" => Err("Only https:// URLs are accepted; http:// is not secure.".into()),
            other => Err(format!("{other}:// sources are not supported. Use https:// or a local directory.")),
        };
    }
    if source.starts_with("git@") {
        let valid = source.split_once(':').is_some_and(|(host, path)| valid_git_host(host.strip_prefix("git@").unwrap_or_default()) && valid_repo_path(path));
        return if valid { Ok(source.to_owned()) } else { Err(format!("`{source}` is not a valid git@host:owner/repo address.")) };
    }
    if repo_reference(source) {
        return Ok(source.to_owned());
    }
    Err(format!("`{source}` is not a marketplace source. Use owner/repo, a https:// URL, a git@host:owner/repo address, or a local directory."))
}

fn local_dir(path: &Path, shown: &str) -> Result<String, String> {
    super::proven_dir(path).map(|path| path.to_string_lossy().into_owned()).ok_or_else(|| format!("No directory at {shown}."))
}

/// `https://host[:port][/path]`: a plain hostname (letters, digits, dots, hyphens) and an optional real port.
fn valid_url(rest: &str) -> bool {
    if rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let valid_port = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u32>().is_ok_and(|port| (1..=65535).contains(&port));
            if !valid_port {
                return false;
            }
            host
        }
        None => authority,
    };
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_git_host(host: &str) -> bool {
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_repo_path(path: &str) -> bool {
    let path = path.trim_end_matches(".git");
    let mut parts = path.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    valid_repo_part(owner) && valid_repo_part(repo)
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn repo_reference(source: &str) -> bool {
    match source.split_once('/') {
        Some((owner, repo)) => valid_repo_part(owner) && valid_repo_part(repo),
        None => false,
    }
}

pub async fn run(preview: Preview) -> Outcome {
    #[cfg(feature = "omp")]
    {
        run_with(preview, None).await
    }
    #[cfg(not(feature = "omp"))]
    {
        let action = preview.action().clone();
        Outcome { action, ok: false, summary: "Native plugin actions are unavailable in this build.".into(), code: None, stdout: String::new(), stderr: String::new(), reload: None }
    }
}

#[cfg(feature = "omp")]
async fn run_with(preview: Preview, paths: Option<super::omp::MarketplacePaths>) -> Outcome {
    let action = preview.action().clone();
    let mut outcome = Outcome { action, ok: false, summary: String::new(), code: None, stdout: String::new(), stderr: String::new(), reload: preview.reload_value().map(str::to_owned) };
    let paths = paths.or_else(|| omgui_util::fs::home().and_then(|home| super::omp::marketplace_paths(&home).ok()));
    let Some(paths) = paths else {
        outcome.summary = "Cannot locate omp's configuration directory.".into();
        return outcome;
    };
    let before = match super::omp::marketplace_names(&paths) {
        Ok(names) => names,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let executed = execute(&preview).await;
    outcome.code = executed.code;
    outcome.stdout = executed.stdout;
    outcome.stderr = executed.stderr;
    if let Some(error) = executed.error {
        outcome.summary = format!("Could not run omp: {error}");
        return outcome;
    }
    if executed.timed_out {
        outcome.summary = "omp did not finish within 120 s; its process tree was stopped.".into();
        return outcome;
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        outcome.summary = format!("omp could not add the marketplace (exit {code}).{}", first_line(&outcome.stderr));
        return outcome;
    }
    match super::omp::marketplace_names(&paths) {
        Ok(after) => match after.difference(&before).cloned().collect::<Vec<_>>().as_slice() {
            [name] => {
                outcome.ok = true;
                outcome.summary = format!("Added marketplace {name}.");
            }
            [] => outcome.summary = "omp reported success but no new marketplace was registered.".into(),
            names => outcome.summary = format!("omp reported success but registered several marketplaces: {}.", names.join(", ")),
        },
        Err(message) => outcome.summary = format!("omp reported success but its marketplace registry could not be read: {message}"),
    }
    outcome
}

fn first_line(stderr: &str) -> String {
    stderr.lines().map(str::trim).find(|line| !line.is_empty()).map_or_else(String::new, |line| format!(" {line}"))
}

struct Executed {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
    error: Option<String>,
}

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
type Child = tokio::process::Child;

fn spawn_child(preview: &Preview) -> std::io::Result<Child> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new(preview.program());
    command.args(preview.args()).current_dir(preview.cwd()).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        use omgui_util::exec::NoWindow as _;
        command.no_window();
        let mut command = process_wrap::tokio::CommandWrap::from(command);
        omgui_util::exec::job_tree(&mut command);
        command.spawn()
    }
    #[cfg(not(windows))]
    command.spawn()
}

fn take_stdout(child: &mut Child) -> Option<tokio::process::ChildStdout> {
    #[cfg(windows)]
    {
        child.stdout().take()
    }
    #[cfg(not(windows))]
    {
        child.stdout.take()
    }
}

fn take_stderr(child: &mut Child) -> Option<tokio::process::ChildStderr> {
    #[cfg(windows)]
    {
        child.stderr().take()
    }
    #[cfg(not(windows))]
    {
        child.stderr.take()
    }
}

async fn wait_child(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    child.wait().await
}

async fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: `spawn_child` made the child the leader of its own process group, so the group is ours to kill.
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL); }
    }
    let _ = child.start_kill();
    let _ = wait_child(child).await;
}

async fn execute(preview: &Preview) -> Executed {
    let mut child = match spawn_child(preview) {
        Ok(child) => child,
        Err(err) => return Executed { code: None, stdout: String::new(), stderr: String::new(), timed_out: false, error: Some(err.to_string()) },
    };
    let mut stdout = take_stdout(&mut child);
    let mut stderr = take_stderr(&mut child);
    let collected = tokio::time::timeout(TIMEOUT, async {
        let (stdout, stderr) = tokio::join!(drain(stdout.take()), drain(stderr.take()));
        (stdout, stderr, wait_child(&mut child).await)
    })
    .await;
    match collected {
        Ok((stdout, stderr, status)) => Executed {
            code: status.ok().and_then(|status| status.code()),
            stdout,
            stderr,
            timed_out: false,
            error: None,
        },
        Err(_) => {
            kill_tree(&mut child).await;
            Executed { code: None, stdout: String::new(), stderr: String::new(), timed_out: true, error: None }
        }
    }
}

/// Keeps the first [`OUTPUT_LIMIT`] bytes but keeps reading, so the child never blocks on a full pipe.
async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else { return String::new() };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = OUTPUT_LIMIT as usize - bytes.len();
                if room > 0 {
                    bytes.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(target: &str, cwd: &Path) -> Result<Preview, String> {
        preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: target.into(), scope: None }, Path::new("/opt/omp"), cwd)
    }

    #[test]
    fn preview_accepts_every_documented_marketplace_source() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("local")).unwrap();
        for source in ["anthropics/claude-plugins-official", "https://github.com/a/b.git", "https://example.com:8443/catalog.json", "git@github.com:a/b.git"] {
            let preview = plan(source, dir.path()).unwrap_or_else(|err| panic!("{source}: {err}"));
            assert_eq!(preview.action().target, source);
            assert!(preview.command().contains("plugin marketplace add"));
        }
        let local = plan("./local", dir.path()).unwrap();
        let resolved = omgui_util::fs::canonicalize(dir.path().join("local")).unwrap();
        assert_eq!(local.args().last().unwrap(), &resolved.to_string_lossy().to_string());
        assert!(local.effects()[0].contains("user profile"));
        assert_eq!(local.warnings().len(), 1);
        assert_eq!(local.reload(), None);
    }

    #[test]
    fn preview_resolves_the_program_once_at_plan_time() {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::account_support::fake_program(dir.path(), "fake-omp-program", "exit 0");
        let planned = preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None }, &program, dir.path()).unwrap();
        assert_eq!(planned.program(), omgui_util::exec::resolve(&program));
    }

    #[test]
    fn preview_rejects_unsafe_or_unsupported_sources() {
        let dir = tempfile::tempdir().unwrap();
        for source in [
            "", " -x", "-x", "http://example.com/x", "file:///etc/passwd", "ftp://example.com/x", "not a source",
            "a&b", "a|b", "a>b", "a<b", "a^b", "a!b", "a%b", "a\"b",
            "https://", "https://:80/x", "https://example.com:0/x", "https://example.com:99999/x", "https://example.com:abc/x",
            "~", "~user",
        ] {
            assert!(plan(source, dir.path()).is_err(), "{source}");
        }
        let action = Action { harness: "claude".into(), kind: ActionKind::AddMarketplace, target: "a/b".into(), scope: None };
        assert!(preview(action, Path::new("/opt/omp"), dir.path()).is_err());
    }

    #[test]
    fn relative_directory_sources_are_classified_before_they_exist() {
        let dir = tempfile::tempdir().unwrap();
        for source in [".\\missing", "..\\missing", "~/definitely-missing", "~\\definitely-missing"] {
            let error = plan(source, dir.path()).unwrap_err();
            assert!(error.starts_with("No directory at "), "{source}: {error}");
        }
        let absolute = dir.path().join("absent").to_string_lossy().into_owned();
        assert!(plan(&absolute, dir.path()).unwrap_err().starts_with("No directory at "));
    }

    #[test]
    fn only_omp_marketplace_actions_are_native() {
        assert!(capabilities("omp", None).contains(&Capability::Native(ActionKind::AddMarketplace)));
        for harness in ["claude", "codex"] {
            assert!(!capabilities(harness, None).iter().any(|capability| matches!(capability, Capability::Native(_))), "{harness}");
        }
        let installed = Plugin { id: "a@m".into(), name: "a".into(), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
        assert!(capabilities("omp", Some(&installed)).iter().any(|capability| matches!(capability, Capability::Handoff(ActionKind::Disable, _))));
        let available = Plugin { id: "a@m".into(), name: "a".into(), ..Plugin::default() };
        assert!(matches!(capabilities("claude", Some(&available))[0], Capability::Handoff(ActionKind::Install, _)));
    }

    #[tokio::test]
    async fn output_capture_keeps_reading_after_the_limit() {
        let data = vec![b'x'; OUTPUT_LIMIT as usize + 4096];
        let mut reader: &[u8] = &data;
        let text = drain(Some(&mut reader)).await;
        assert_eq!(text.len(), OUTPUT_LIMIT as usize);
    }

    #[cfg(feature = "omp")]
    mod omp_run {
        use super::*;
        use crate::plugins::omp::MarketplacePaths;

        fn paths(dir: &Path) -> MarketplacePaths { MarketplacePaths { base: dir.to_owned(), root: dir.to_owned() } }

        fn run_plan(program: &Path, cwd: &Path) -> Preview {
            preview(Action { harness: "omp".into(), kind: ActionKind::AddMarketplace, target: "owner/repo".into(), scope: None }, program, cwd).unwrap()
        }

        fn registry(dir: &Path) -> String { dir.join("marketplaces.json").to_string_lossy().replace('\\', "/") }

        #[tokio::test]
        async fn a_registered_name_is_the_proof_of_success() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
            let body = format!("printf '%s' '{{\"version\":1,\"marketplaces\":[{{\"name\":\"team\"}}]}}' > '{}'", registry(dir.path()));
            let program = crate::account_support::fake_program(dir.path(), "fake-omp-add", &body);
            let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Added marketplace team.");
            assert_eq!(outcome.code, Some(0));
        }

        #[tokio::test]
        async fn success_without_a_new_marketplace_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
            let program = crate::account_support::fake_program(dir.path(), "fake-omp-noop", "exit 0");
            let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "omp reported success but no new marketplace was registered.");
        }

        #[tokio::test]
        async fn a_nonzero_exit_reports_the_stderr() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("marketplaces.json"), br#"{"version":1,"marketplaces":[]}"#).unwrap();
            let program = crate::account_support::fake_program(dir.path(), "fake-omp-fail", "printf 'boom\\n' >&2\nexit 1");
            let outcome = run_with(run_plan(&program, dir.path()), Some(paths(dir.path()))).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(1));
            assert!(outcome.summary.starts_with("omp could not add the marketplace (exit 1)."), "{}", outcome.summary);
            assert!(outcome.summary.contains("boom"));
        }
    }
}
