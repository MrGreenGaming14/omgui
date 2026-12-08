//! Native plugin actions: what OMGUI can run, how it is planned, and how it is verified afterwards.

use super::{Action, ActionKind, Capability, Installed, Outcome, Plugin, Preview};
use std::path::{Component, Path};
use std::time::Duration;

#[cfg(feature = "acp")]
pub(super) mod agy;

const TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(any(feature = "omp", feature = "claude", feature = "codex", feature = "acp"))]
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_LIMIT: u64 = 1024 * 1024;
const TRUSTED: &str = "Plugins are trusted code: they can run commands, read files and use the network with your permissions.";
const RELOAD_ACTIVE: &str = "Run /reload-plugins in open omp sessions. Restart omp if the plugin adds hooks, tools or extensions.";
const RELOAD_RESTART: &str = "Running omp sessions keep the plugin until they restart.";
const RELOAD_CLAUDE: &str = "Restart Claude Code sessions to load the change.";
const RELOAD_CODEX: &str = "Start a new Codex session to load the change.";
const CODEX_SCOPE: &str = "Codex plugins are installed for your user only.";
const CODEX_UPDATE: &str = "Codex has no plugin update command. Remove and reinstall the plugin to get a newer version.";
const CODEX_TOGGLE: &str = "Codex has no command to turn a plugin on or off. Remove it, or use the Codex app.";
const CODEX_SIGN_IN: &str = "Codex may ask you to sign in to this plugin's service the first time it is used.";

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
    #[cfg(feature = "acp")]
    if harness == agy::ID { return agy::capabilities(plugin) }
    // Codex has no scopes, no update command and no way to turn a plugin on or off.
    if harness == "codex" {
        return codex_capabilities(plugin, installed, enabled);
    }
    let id = &plugin.id;
    if plugin.catalog.is_some() && !id.ends_with("@builtin") && matches!(harness, "omp" | "claude") {
        return if installed {
            let mut actions = vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove)];
            match (harness, enabled) {
                ("claude", Some(true)) => actions.push(Capability::Native(ActionKind::Disable)),
                ("claude", Some(false)) => actions.push(Capability::Native(ActionKind::Enable)),
                ("claude", None) => {}
                _ => actions.push(Capability::Native(if enabled == Some(false) { ActionKind::Enable } else { ActionKind::Disable })),
            }
            actions
        } else {
            vec![Capability::Native(ActionKind::Install)]
        };
    }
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
            _ => vec![Capability::Unavailable(ActionKind::Install, format!("OMGUI cannot manage {harness} plugins."))],
        }
    }
}

fn handoff(kind: ActionKind, command: String) -> Capability {
    Capability::Handoff(kind, format!("Run `{command}` in a terminal, then Refresh."))
}

/// Codex installs into `$CODEX_HOME` only, cannot update a plugin, and cannot turn one on or off.
fn codex_capabilities(plugin: &Plugin, installed: bool, enabled: Option<bool>) -> Vec<Capability> {
    if installed {
        return vec![
            Capability::Native(ActionKind::Remove),
            Capability::Unavailable(ActionKind::Update, CODEX_UPDATE.into()),
            Capability::Unavailable(codex_toggle(enabled), CODEX_TOGGLE.into()),
        ];
    }
    if let Some(policy) = plugin.install_policy.as_deref().filter(|policy| *policy != "AVAILABLE") {
        return vec![Capability::Unavailable(ActionKind::Install, format!("Codex reports this plugin as {policy}."))];
    }
    if plugin.catalog.is_some() && !plugin.id.ends_with("@builtin") {
        return vec![Capability::Native(ActionKind::Install)];
    }
    vec![handoff(ActionKind::Install, format!("codex plugin add {}", plugin.id))]
}

/// The on/off action a user would reach for, so its refusal is the relevant one.
fn codex_toggle(enabled: Option<bool>) -> ActionKind {
    if enabled == Some(false) { ActionKind::Enable } else { ActionKind::Disable }
}

/// `name@marketplace`, the id omp's plugin commands take.
fn plugin_id(raw: &str) -> Result<String, String> {
    let valid = |part: &str| !part.is_empty() && !part.starts_with('-')
        && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    match raw.split_once('@') {
        Some((name, marketplace)) if valid(name) && valid(marketplace) => Ok(raw.to_owned()),
        _ => Err(format!("`{raw}` is not a plugin id. Use name@marketplace.")),
    }
}

/// The omp command word for a lifecycle action.
fn verb(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Install => "install",
        ActionKind::Update => "upgrade",
        ActionKind::Remove => "uninstall",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
        ActionKind::AddMarketplace => "marketplace add",
    }
}

/// How a plugin entry reads in omp's own list, for a failure summary.
#[cfg(feature = "omp")]
fn observed(entry: Option<&serde_json::Value>) -> &'static str {
    match entry {
        None => "not installed",
        Some(entry) if enabled(entry) == Some(false) => "disabled",
        Some(_) => "enabled",
    }
}

/// The Claude Code command word for a lifecycle action.
fn claude_verb(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Install => "install",
        ActionKind::Update => "update",
        ActionKind::Remove => "uninstall",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
        ActionKind::AddMarketplace => "marketplace add",
    }
}

/// The settings file Claude Code writes `enabledPlugins` into for a scope.
fn claude_settings(scope: &str, cwd: &Path) -> String {
    match scope {
        "project" => format!(
            "Writes enabledPlugins to {}, which is usually committed and shared with your team.",
            cwd.join(".claude").join("settings.json").display()
        ),
        "local" => format!("Writes enabledPlugins to {} (not committed).", cwd.join(".claude").join("settings.local.json").display()),
        _ => "Writes enabledPlugins to Claude Code's user settings.json.".into(),
    }
}

pub fn preview(action: Action, program: &Path, cwd: &Path) -> Result<Preview, String> {
    let (harness, kind) = (action.harness.clone(), action.kind);
    match (harness.as_str(), kind) {
        #[cfg(feature = "acp")]
        (agy::ID, _) => agy::preview(action, program, cwd),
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
                expected: None,
            })
        }
        ("omp", kind @ (ActionKind::Install | ActionKind::Update | ActionKind::Remove | ActionKind::Enable | ActionKind::Disable)) => {
            let id = plugin_id(&action.target)?;
            let scope = match action.scope.as_deref() {
                Some(scope @ ("user" | "project")) => scope.to_owned(),
                _ => return Err("Choose user or project scope.".into()),
            };
            let mut effects = Vec::new();
            match kind {
                ActionKind::Install => {
                    let at = if scope == "project" {
                        format!("project scope (this workspace: {}).", cwd.display())
                    } else {
                        "user scope (every project).".to_owned()
                    };
                    effects.push(format!("Installs {id} for omp at {at}"));
                    effects.push("Claude Code and other harnesses are not changed.".into());
                    effects.push(format!("A copy of {id} at the other scope is not changed."));
                }
                ActionKind::Update => effects.push(format!("Reinstalls {id} at {scope} scope from its catalog.")),
                ActionKind::Remove => effects.push(format!("Removes {id} from omp at {scope} scope.")),
                ActionKind::Enable => effects.push(format!("Turns {id} on at {scope} scope without removing it.")),
                ActionKind::Disable => effects.push(format!("Turns {id} off at {scope} scope without removing it.")),
                ActionKind::AddMarketplace => unreachable!(),
            }
            let mut warnings = Vec::new();
            if matches!(kind, ActionKind::Install | ActionKind::Update) {
                warnings.push(TRUSTED.into());
                if scope == "project" {
                    warnings.push("Project scope controls where the plugin loads, not what it can do.".into());
                }
            }
            let reload = match kind {
                ActionKind::Install | ActionKind::Update | ActionKind::Enable => RELOAD_ACTIVE,
                ActionKind::Remove | ActionKind::Disable => RELOAD_RESTART,
                ActionKind::AddMarketplace => unreachable!(),
            };
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), verb(kind).into(), id, "--scope".into(), scope],
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(reload.into()),
                expected: None,
            })
        }
        ("claude", kind @ (ActionKind::Install | ActionKind::Update | ActionKind::Remove | ActionKind::Enable | ActionKind::Disable)) => {
            let id = plugin_id(&action.target)?;
            if id.ends_with("@builtin") {
                return Err(format!("{id} is a builtin Claude Code plugin; there is no marketplace copy to act on."));
            }
            let scope = match action.scope.as_deref() {
                Some(scope @ ("user" | "project" | "local")) => scope.to_owned(),
                _ => return Err("Choose user, project or local scope.".into()),
            };
            let mut effects = Vec::new();
            match kind {
                ActionKind::Install => {
                    let at = match scope.as_str() {
                        "project" => format!("project scope (this workspace: {}).", cwd.display()),
                        "local" => format!("local scope (this workspace only: {}).", cwd.display()),
                        _ => "user scope (every project).".to_owned(),
                    };
                    effects.push(format!("Installs {id} for Claude Code at {at}"));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::Update => effects.push(format!("Reinstalls {id} at {scope} scope from its catalog.")),
                ActionKind::Remove => effects.push(format!("Removes {id} from Claude Code at {scope} scope.")),
                ActionKind::Enable => {
                    effects.push(format!("Turns {id} on at {scope} scope without removing it."));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::Disable => {
                    effects.push(format!("Turns {id} off at {scope} scope without removing it."));
                    effects.push(claude_settings(&scope, cwd));
                }
                ActionKind::AddMarketplace => unreachable!(),
            }
            effects.push("omp and other harnesses are not changed.".into());
            effects.push(format!("A copy of {id} at another scope is not changed."));
            let mut warnings = Vec::new();
            if matches!(kind, ActionKind::Install | ActionKind::Update) {
                warnings.push(TRUSTED.into());
                if scope == "project" {
                    warnings.push("Project scope controls where the plugin loads, not what it can do.".into());
                }
            }
            let mut args: Vec<String> = vec!["plugin".into(), claude_verb(kind).into(), id, "-s".into(), scope];
            if kind == ActionKind::Remove {
                args.push("-y".into());
            }
            args.push("--json".into());
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args,
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(RELOAD_CLAUDE.into()),
                expected: None,
            })
        }
        ("codex", kind @ (ActionKind::Install | ActionKind::Remove)) => {
            let id = plugin_id(&action.target)?;
            if action.scope.as_deref() != Some("user") {
                return Err(CODEX_SCOPE.into());
            }
            let (verb, effects, warnings) = match kind {
                ActionKind::Install => (
                    "add",
                    vec![
                        format!("Installs {id} for Codex for your user (every project)."),
                        format!("Adds `[plugins.\"{id}\"] enabled = true` to Codex's config.toml through the Codex CLI."),
                        "omp, Claude Code and other harnesses are not changed.".into(),
                    ],
                    // The row's authPolicy is not part of an Action, so the sign-in hint stays a possibility.
                    vec![TRUSTED.into(), CODEX_SIGN_IN.into()],
                ),
                _ => ("remove", vec![format!("Uninstalls {id} from Codex and removes its local cache.")], Vec::new()),
            };
            Ok(Preview {
                action,
                program: omgui_util::exec::resolve(program),
                args: vec!["plugin".into(), verb.into(), id, "--json".into()],
                cwd: cwd.to_owned(),
                effects,
                warnings,
                reload: Some(RELOAD_CODEX.into()),
                expected: None,
            })
        }
        _ => Err(format!(
            "{} is not available natively for {harness} in OMGUI. Run the {harness} command in a terminal instead.",
            kind.label()
        )),
    }
}

/// Name-based native commands must still refer to the installation shown at preview.
pub fn preview_with_row(action: Action, program: &Path, cwd: &Path, row: Option<Plugin>) -> Result<Preview, String> {
    let mut plan = preview(action, program, cwd)?;
    if plan.action.harness == "antigravity" && plan.action.kind != ActionKind::Install {
        let row = row.filter(|row| row.id == plan.action.target && row.local.is_some() && matches!(row.installed, Installed::Yes { .. }))
            .ok_or("Refresh the Antigravity inventory and select an installed plugin first.")?;
        if plan.action.kind == ActionKind::Enable && let Some(details) = &row.native_details {
            plan.warnings.extend(details.warnings.iter().cloned());
        }
        plan.expected = Some(Box::new(row));
    }
    Ok(plan)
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
    #[cfg(feature = "acp")]
    if preview.action().harness == agy::ID { return agy::run(preview).await }
    #[cfg(feature = "omp")]
    {
        if preview.action().harness == "omp" {
            return run_with(preview, None).await;
        }
    }
    #[cfg(feature = "codex")]
    {
        if preview.action().harness == "codex" {
            return run_codex(preview).await;
        }
    }
    #[cfg(feature = "claude")]
    {
        if preview.action().harness == "claude" {
            let config = omgui_util::fs::home().map(|home| crate::kit::native::tool_home("CLAUDE_CONFIG_DIR", &home, ".claude"));
            return run_claude(preview, config.as_deref()).await;
        }
    }
    let action = preview.action().clone();
    Outcome { action, ok: false, summary: "Native plugin actions are unavailable in this build.".into(), code: None, stdout: String::new(), stderr: String::new(), reload: None }
}

#[cfg(feature = "omp")]
async fn run_with(preview: Preview, paths: Option<super::omp::MarketplacePaths>) -> Outcome {
    let kind = preview.action().kind;
    match kind {
        ActionKind::AddMarketplace => run_marketplace(preview, paths).await,
        _ => run_scoped(preview).await,
    }
}

#[cfg(any(feature = "omp", feature = "claude", feature = "codex", feature = "acp"))]
fn outcome_of(preview: &Preview) -> Outcome {
    Outcome {
        action: preview.action().clone(),
        ok: false,
        summary: String::new(),
        code: None,
        stdout: String::new(),
        stderr: String::new(),
        reload: preview.reload_value().map(str::to_owned),
    }
}

/// Runs one Codex lifecycle command and accepts it only when `codex plugin list --json` shows the change.
#[cfg(feature = "codex")]
async fn run_codex(preview: Preview) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let action = preview.action().clone();
    if action.scope.as_deref() != Some("user") {
        outcome.summary = CODEX_SCOPE.into();
        return outcome;
    }
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = match codex_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let before_target = match codex_row(&before, id) {
        Ok(row) => row,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let precondition = match kind {
        ActionKind::Install if before_target.is_some() => Some(format!("{id} is already installed in Codex.")),
        ActionKind::Remove if before_target.is_none() => Some(format!("{id} is not installed in Codex.")),
        _ => None,
    };
    if let Some(message) = precondition {
        outcome.summary = message;
        return outcome;
    }
    let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
    let truncated = executed.truncated();
    outcome.code = executed.code;
    outcome.stdout = executed.stdout;
    outcome.stderr = executed.stderr;
    if let Some(error) = executed.error {
        outcome.summary = format!("Could not run Codex: {error}");
        return outcome;
    }
    if executed.timed_out {
        outcome.summary = "Codex did not finish within 120 s; its process tree was stopped.".into();
        return outcome;
    }
    if executed.stdout_truncated {
        outcome.summary = "Codex's output exceeded 1 MiB and was truncated; its result cannot be trusted.".into();
        return outcome;
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        let verb = if kind == ActionKind::Install { "add" } else { "remove" };
        outcome.summary = format!("Codex could not {verb} {id} (exit {code}).{}", first_line(&outcome.stderr));
        return outcome;
    }
    let after = match codex_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("Codex reported success but {message}");
            return outcome;
        }
    };
    let target = match codex_row(&after, id) {
        Ok(row) => row,
        Err(message) => {
            outcome.summary = format!("Codex reported success but {message}");
            return outcome;
        }
    };
    let verified = match kind {
        ActionKind::Install => before_target.is_none() && target.is_some(),
        ActionKind::Remove => before_target.is_some() && target.is_none(),
        _ => false,
    };
    let note = codex_note(truncated);
    if !verified {
        outcome.summary = match kind {
            ActionKind::Remove => format!("Codex reported success but {id} was still installed.{note}"),
            _ => format!("Codex reported success but {id} was not installed.{note}"),
        };
        return outcome;
    }
    outcome.ok = true;
    outcome.summary = match kind {
        ActionKind::Install => {
            let version = target.and_then(|row| row.get("version")).and_then(serde_json::Value::as_str);
            match version {
                Some(version) => format!("Installed {id} for Codex ({version}).{note}"),
                None => format!("Installed {id} for Codex.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from Codex.{note}"),
        _ => unreachable!(),
    };
    outcome
}

#[cfg(feature = "codex")]
fn codex_note(truncated: bool) -> &'static str {
    if truncated { " Codex's output exceeded 1 MiB and was truncated." } else { "" }
}

/// Codex's plugin list run with the action's program, cwd and environment.
#[cfg(feature = "codex")]
async fn codex_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
    let executed = execute(preview.program(), &args, preview.cwd(), LIST_TIMEOUT).await;
    if let Some(error) = executed.error {
        return Err(format!("could not run Codex: {error}"));
    }
    if executed.timed_out {
        return Err("`codex plugin list --json` did not finish within 30 s.".into());
    }
    if executed.stdout_truncated {
        return Err("`codex plugin list --json` printed more than 1 MiB of output.".into());
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        return Err(format!("`codex plugin list --json` exited {code}.{}", first_line(&executed.stderr)));
    }
    let list = match super::codex_json(executed.stdout.as_bytes()) {
        Ok(list) => list,
        Err(err) if err == "no JSON document" => return Err("`codex plugin list --json` printed no JSON.".into()),
        Err(err) => return Err(format!("`codex plugin list --json` printed unreadable JSON: {err}")),
    };
    super::codex_installed_rows(&list)?;
    Ok(list)
}

/// The installed row for `id` in Codex's list; a row Codex reports as not installed is absent.
#[cfg(feature = "codex")]
fn codex_row<'a>(list: &'a serde_json::Value, id: &str) -> Result<Option<&'a serde_json::Value>, String> {
    let mut matches = super::codex_installed_rows(list)?.iter()
        .filter(|row| codex_row_installed(row) && row.get("pluginId").and_then(serde_json::Value::as_str) == Some(id));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`codex plugin list --json` lists {id} more than once."));
    }
    Ok(Some(first))
}

/// Only a row Codex marks `installed: true` counts as installed.
#[cfg(feature = "codex")]
fn codex_row_installed(row: &serde_json::Value) -> bool {
    row.get("installed").and_then(serde_json::Value::as_bool) == Some(true)
}

#[cfg(feature = "omp")]
async fn run_marketplace(preview: Preview, paths: Option<super::omp::MarketplacePaths>) -> Outcome {
    let mut outcome = outcome_of(&preview);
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
    let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
    let truncated = executed.truncated();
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
                outcome.summary = format!("Added marketplace {name}.{}", truncated_note(truncated));
            }
            [] => outcome.summary = "omp reported success but no new marketplace was registered.".into(),
            names => outcome.summary = format!("omp reported success but registered several marketplaces: {}.", names.join(", ")),
        },
        Err(message) => outcome.summary = format!("omp reported success but its marketplace registry could not be read: {message}"),
    }
    outcome
}

/// Runs one lifecycle command and accepts it only when `omp plugin list --json` shows the change.
#[cfg(feature = "omp")]
async fn run_scoped(preview: Preview) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let action = preview.action().clone();
    let Some(scope) = action.scope.as_deref().filter(|scope| matches!(*scope, "user" | "project")) else {
        outcome.summary = "Choose user or project scope.".into();
        return outcome;
    };
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = match plugin_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let before_target = match entry(&before, id, scope) {
        Ok(entry) => entry,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
    let truncated = executed.truncated();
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
        outcome.summary = format!("omp could not {} {id} (exit {code}).{}", verb(kind), first_line(&outcome.stderr));
        return outcome;
    }
    let after = match plugin_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("omp reported success but {message}");
            return outcome;
        }
    };
    let target = match entry(&after, id, scope) {
        Ok(entry) => entry,
        Err(message) => {
            outcome.summary = format!("omp reported success but {message}");
            return outcome;
        }
    };
    if other_scopes(&before, id, scope) != other_scopes(&after, id, scope) {
        outcome.summary = format!("omp reported success but {id} at the other scope changed unexpectedly.");
        return outcome;
    }
    let verified = match kind {
        ActionKind::Install => before_target.is_none() && target.is_some(),
        ActionKind::Remove => before_target.is_some() && target.is_none(),
        ActionKind::Enable => {
            before_target.is_some_and(|entry| enabled(entry) == Some(false))
                && target.is_some_and(|entry| enabled(entry) != Some(false))
        }
        ActionKind::Disable => {
            before_target.is_some_and(|entry| enabled(entry) != Some(false))
                && target.is_some_and(|entry| enabled(entry) == Some(false))
        }
        ActionKind::Update => target.is_some_and(|after| {
            before_target.is_some_and(|before| {
                before.get("version") != after.get("version") || before.get("lastUpdated") != after.get("lastUpdated")
            })
        }),
        ActionKind::AddMarketplace => false,
    };
    if !verified {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Update if before_target.is_none() => "not installed",
            ActionKind::Update => "unchanged",
            _ => observed(target),
        };
        outcome.summary = format!(
            "omp reported success but {id} is still {state} at {scope} scope.{}{}",
            first_output(&outcome.stdout, &outcome.stderr),
            truncated_note(truncated)
        );
        return outcome;
    }
    outcome.ok = true;
    let version = target.and_then(|entry| entry.get("version")).and_then(serde_json::Value::as_str);
    let note = truncated_note(truncated);
    outcome.summary = match kind {
        ActionKind::Install | ActionKind::Update => {
            let done = if kind == ActionKind::Install { "Installed" } else { "Updated" };
            match version {
                Some(version) => format!("{done} {id} at {scope} scope ({version}).{note}"),
                None => format!("{done} {id} at {scope} scope.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from omp at {scope} scope.{note}"),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    };
    outcome
}

/// omp's own view of its plugins, run with the action's program, cwd and environment.
#[cfg(feature = "omp")]
async fn plugin_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
    let executed = execute(preview.program(), &args, preview.cwd(), LIST_TIMEOUT).await;
    if let Some(error) = executed.error {
        return Err(format!("could not run omp: {error}"));
    }
    if executed.timed_out {
        return Err("`omp plugin list --json` did not finish within 30 s.".into());
    }
    if executed.stdout_truncated {
        return Err("`omp plugin list --json` printed more than 1 MiB of output.".into());
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        return Err(format!("`omp plugin list --json` exited {code}.{}", first_line(&executed.stderr)));
    }
    let list: serde_json::Value = serde_json::from_str(executed.stdout.trim())
        .map_err(|err| format!("`omp plugin list --json` printed unreadable JSON: {err}"))?;
    if !recognized_list(&list) {
        return Err("Unrecognized omp plugin list output.".into());
    }
    Ok(list)
}

/// The shape omp prints: `{npm: [...], marketplace: [{id, scope, entries: [...]}]}`.
#[cfg(feature = "omp")]
fn recognized_list(list: &serde_json::Value) -> bool {
    list.get("marketplace").and_then(serde_json::Value::as_array).is_some_and(|items| {
        items.iter().all(|item| item.get("entries").and_then(serde_json::Value::as_array).is_some())
    })
}

#[cfg(feature = "omp")]
fn marketplace_items(list: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    list.get("marketplace").and_then(serde_json::Value::as_array).into_iter().flatten()
}

#[cfg(feature = "omp")]
fn item_scope(item: &serde_json::Value) -> Option<&str> {
    item.get("scope").and_then(serde_json::Value::as_str)
}

#[cfg(feature = "omp")]
fn entries(item: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    item.get("entries").and_then(serde_json::Value::as_array).into_iter().flatten()
}

#[cfg(feature = "omp")]
fn entry_scope<'a>(item: &'a serde_json::Value, entry: &'a serde_json::Value) -> Option<&'a str> {
    entry.get("scope").and_then(serde_json::Value::as_str).or_else(|| item_scope(item))
}

/// The installed entry for `id` at exactly `scope`; more than one is ambiguous, not a lookup.
#[cfg(feature = "omp")]
fn entry<'a>(list: &'a serde_json::Value, id: &str, scope: &str) -> Result<Option<&'a serde_json::Value>, String> {
    let mut matches = marketplace_items(list)
        .filter(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(id))
        .flat_map(|item| entries(item).filter(|entry| entry_scope(item, entry) == Some(scope)));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`omp plugin list --json` lists {id} more than once at {scope} scope."));
    }
    Ok(Some(first))
}

/// Every entry for `id` at any other scope, compared before and after the action.
#[cfg(feature = "omp")]
fn other_scopes<'a>(list: &'a serde_json::Value, id: &str, scope: &str) -> Vec<&'a serde_json::Value> {
    let mut result = Vec::new();
    for item in marketplace_items(list).filter(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(id)) {
        result.extend(entries(item).filter(|entry| entry_scope(item, entry) != Some(scope)));
    }
    result
}

#[cfg(feature = "omp")]
fn enabled(entry: &serde_json::Value) -> Option<bool> {
    entry.get("enabled").and_then(serde_json::Value::as_bool)
}

/// Runs one Claude Code lifecycle command and accepts it only when the JSON result, settings and `claude plugin list --json` agree.
#[cfg(feature = "claude")]
async fn run_claude(preview: Preview, config: Option<&Path>) -> Outcome {
    let mut outcome = outcome_of(&preview);
    let action = preview.action().clone();
    let Some(scope) = action.scope.as_deref().filter(|scope| matches!(*scope, "user" | "project" | "local")) else {
        outcome.summary = "Choose user, project or local scope.".into();
        return outcome;
    };
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = match claude_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let before_target = match claude_entry(&before, id, scope, preview.cwd()) {
        Ok(entry) => entry,
        Err(message) => {
            outcome.summary = format!("Not run: {message}");
            return outcome;
        }
    };
    let before_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    let precondition = match kind {
        ActionKind::Install if before_target.is_some() => Some(format!("{id} is already installed at {scope} scope.")),
        ActionKind::Update | ActionKind::Remove if before_target.is_none() => Some(format!("{id} is not installed at {scope} scope.")),
        ActionKind::Enable if before_target.is_none() => Some(format!("{id} is not installed at {scope} scope.")),
        ActionKind::Disable if before_target.is_none() => Some(format!("{id} is not installed at {scope} scope.")),
        ActionKind::Enable => match before_enabled {
            Some(false) => None,
            Some(true) => Some(format!("{id} is already enabled at {scope} scope.")),
            None => Some(format!("Claude Code does not report whether {id} is enabled at {scope} scope.")),
        },
        ActionKind::Disable => match before_enabled {
            Some(false) => Some(format!("{id} is already disabled at {scope} scope.")),
            _ => None,
        },
        _ => None,
    };
    if let Some(message) = precondition {
        outcome.summary = message;
        return outcome;
    }
    let before_other_settings = claude_other_settings(scope, preview.cwd(), config, id);
    let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
    let truncated = executed.truncated();
    outcome.code = executed.code;
    outcome.stdout = executed.stdout;
    outcome.stderr = executed.stderr;
    if let Some(error) = executed.error {
        outcome.summary = format!("Could not run Claude Code: {error}");
        return outcome;
    }
    if executed.timed_out {
        outcome.summary = "Claude Code did not finish within 120 s; its process tree was stopped.".into();
        return outcome;
    }
    if executed.stdout_truncated {
        outcome.summary = "Claude Code's output exceeded 1 MiB and was truncated; its result cannot be trusted.".into();
        return outcome;
    }
    let result = match last_result(&outcome.stdout) {
        Ok(result) => result,
        Err(message) => {
            outcome.summary = message;
            return outcome;
        }
    };
    if let Some(result) = &result {
        if result.get("outcome").and_then(serde_json::Value::as_str) != Some("ok") {
            let message = result.get("message").and_then(serde_json::Value::as_str).unwrap_or("no message");
            let code = result.get("failureCode").and_then(serde_json::Value::as_str).map_or_else(String::new, |code| format!(" ({code})"));
            outcome.summary = format!("Claude Code could not {} {id}: {message}{code}", claude_verb(kind));
            return outcome;
        }
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        outcome.summary = format!("Claude Code could not {} {id} (exit {code}).{}", claude_verb(kind), first_line(&outcome.stderr));
        return outcome;
    }
    let Some(result) = result else {
        outcome.summary = "Claude Code reported no result.".into();
        return outcome;
    };
    let after = match claude_list(&preview).await {
        Ok(list) => list,
        Err(message) => {
            outcome.summary = format!("Claude Code reported success but {message}");
            return outcome;
        }
    };
    if claude_other_scopes(&before, id, scope, preview.cwd()) != claude_other_scopes(&after, id, scope, preview.cwd())
        || before_other_settings != claude_other_settings(scope, preview.cwd(), config, id)
    {
        outcome.summary = format!("Claude Code reported success but {id} at another scope changed unexpectedly.");
        return outcome;
    }
    let target = match claude_entry(&after, id, scope, preview.cwd()) {
        Ok(entry) => entry,
        Err(message) => {
            outcome.summary = format!("Claude Code reported success but {message}");
            return outcome;
        }
    };
    let after_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    let changed = match (before_target, target) {
        (Some(before), Some(after)) => before.get("version") != after.get("version") || before.get("lastUpdated") != after.get("lastUpdated"),
        _ => false,
    };
    let up_to_date = kind == ActionKind::Update
        && before_target.is_some()
        && target.is_some()
        && result.get("updateOutcome").and_then(serde_json::Value::as_str) == Some("up_to_date");
    let verified = match kind {
        ActionKind::Install => before_target.is_none() && target.is_some(),
        ActionKind::Remove => before_target.is_some() && target.is_none(),
        ActionKind::Enable => before_target.is_some() && target.is_some() && after_enabled == Some(true),
        ActionKind::Disable => before_target.is_some() && target.is_some() && after_enabled == Some(false),
        ActionKind::Update => target.is_some() && (changed || up_to_date),
        ActionKind::AddMarketplace => false,
    };
    let note = claude_note(truncated);
    if !verified {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Enable => "disabled",
            ActionKind::Disable => "enabled",
            ActionKind::Update if target.is_some() => "unchanged",
            ActionKind::Update => "not installed",
            _ => "not installed",
        };
        outcome.summary = format!("Claude Code reported success but {id} is still {state} at {scope} scope.{note}");
        return outcome;
    }
    outcome.ok = true;
    let version = target.and_then(|entry| entry.get("version")).and_then(serde_json::Value::as_str);
    if up_to_date {
        let version = version.or_else(|| result.get("newVersion").and_then(serde_json::Value::as_str));
        outcome.summary = match version {
            Some(version) => format!("Already at the latest version ({version}).{note}"),
            None => format!("Already at the latest version.{note}"),
        };
        return outcome;
    }
    outcome.summary = match kind {
        ActionKind::Install | ActionKind::Update => {
            let done = if kind == ActionKind::Install { "Installed" } else { "Updated" };
            match version {
                Some(version) => format!("{done} {id} for Claude Code at {scope} scope ({version}).{note}"),
                None => format!("{done} {id} for Claude Code at {scope} scope.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from Claude Code at {scope} scope.{note}"),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    };
    outcome
}

#[cfg(feature = "claude")]
fn claude_note(truncated: bool) -> &'static str {
    if truncated { " Claude Code's output exceeded 1 MiB and was truncated." } else { "" }
}

/// Claude Code's plugin list run with the action's program, cwd and environment.
#[cfg(feature = "claude")]
async fn claude_list(preview: &Preview) -> Result<serde_json::Value, String> {
    let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
    let executed = execute(preview.program(), &args, preview.cwd(), LIST_TIMEOUT).await;
    if let Some(error) = executed.error {
        return Err(format!("could not run Claude Code: {error}"));
    }
    if executed.timed_out {
        return Err("`claude plugin list --json` did not finish within 30 s.".into());
    }
    if executed.stdout_truncated {
        return Err("`claude plugin list --json` printed more than 1 MiB of output.".into());
    }
    if executed.code != Some(0) {
        let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
        return Err(format!("`claude plugin list --json` exited {code}.{}", first_line(&executed.stderr)));
    }
    let list: serde_json::Value = serde_json::from_str(executed.stdout.trim())
        .map_err(|err| format!("`claude plugin list --json` printed unreadable JSON: {err}"))?;
    let Some(rows) = list.as_array() else {
        return Err("Unrecognized Claude Code plugin list output.".into());
    };
    if !rows.iter().all(claude_list_row) {
        return Err("Unrecognized Claude Code plugin list output.".into());
    }
    Ok(list)
}

/// A list row OMGUI can trust: builtins aside, a known scope, a boolean enabled flag and a project path where required.
#[cfg(feature = "claude")]
fn claude_list_row(entry: &serde_json::Value) -> bool {
    let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else { return false };
    if id.ends_with("@builtin") {
        return true;
    }
    let scope = entry.get("scope").and_then(serde_json::Value::as_str);
    if !matches!(scope, Some("user" | "project" | "local" | "managed")) {
        return false;
    }
    if !entry.get("enabled").is_some_and(serde_json::Value::is_boolean) {
        return false;
    }
    if matches!(scope, Some("project" | "local")) && entry.get("projectPath").and_then(serde_json::Value::as_str).is_none() {
        return false;
    }
    true
}

/// The last line Claude Code printed that starts a JSON result; a malformed one is a failure, not an absence.
#[cfg(feature = "claude")]
fn last_result(stdout: &str) -> Result<Option<serde_json::Value>, String> {
    let Some(line) = stdout.lines().rev().map(str::trim).find(|line| line.starts_with('{')) else {
        return Ok(None);
    };
    serde_json::from_str(line).map(Some).map_err(|err| format!("Claude Code's result line is unreadable JSON: {err}"))
}

/// Whether an entry is the `id` at `scope` for the (already canonical) workspace.
#[cfg(feature = "claude")]
fn claude_is_match(entry: &serde_json::Value, id: &str, scope: &str, cwd: &Path) -> bool {
    entry.get("id").and_then(serde_json::Value::as_str) == Some(id)
        && entry.get("scope").and_then(serde_json::Value::as_str) == Some(scope)
        && (!matches!(scope, "project" | "local") || claude_project(entry, cwd))
}

#[cfg(feature = "claude")]
fn claude_project(entry: &serde_json::Value, cwd: &Path) -> bool {
    let Some(project) = entry.get("projectPath").and_then(serde_json::Value::as_str) else { return false };
    let project = Path::new(project);
    omgui_util::fs::canonicalize(project).unwrap_or_else(|_| project.to_owned()) == cwd
}

/// The installed entry for `id` at exactly `scope`; more than one is ambiguous, not a lookup.
#[cfg(feature = "claude")]
fn claude_entry<'a>(list: &'a serde_json::Value, id: &str, scope: &str, cwd: &Path) -> Result<Option<&'a serde_json::Value>, String> {
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut matches = list.as_array().into_iter().flatten().filter(|entry| claude_is_match(entry, id, scope, &cwd));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`claude plugin list --json` lists {id} more than once at {scope} scope."));
    }
    Ok(Some(first))
}

/// The install-owned fields of a list row; `enabled`/`projectEnabled` merge scopes and are not per-copy state.
#[cfg(feature = "claude")]
fn install_owned(entry: &serde_json::Value) -> String {
    const FIELDS: [&str; 7] = ["id", "scope", "version", "installPath", "installedAt", "lastUpdated", "projectPath"];
    let mut fields: Vec<String> = FIELDS
        .iter()
        .map(|key| format!("{key}={}", entry.get(*key).map_or_else(|| "null".into(), |value| value.to_string())))
        .collect();
    fields.sort();
    fields.join("\u{1f}")
}

/// Every entry for `id` outside the verified scope, compared before and after as an order-independent multiset.
#[cfg(feature = "claude")]
fn claude_other_scopes(list: &serde_json::Value, id: &str, scope: &str, cwd: &Path) -> Vec<String> {
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut rows: Vec<String> = list.as_array().into_iter().flatten().filter(|entry| {
        entry.get("id").and_then(serde_json::Value::as_str) == Some(id) && !claude_is_match(entry, id, scope, &cwd)
    }).map(install_owned).collect();
    rows.sort();
    rows
}

/// The other scopes' `enabledPlugins[id]` values, compared before and after the action.
#[cfg(feature = "claude")]
fn claude_other_settings(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Vec<(&'static str, Option<bool>)> {
    ["user", "project", "local"]
        .into_iter()
        .filter(|other| *other != scope)
        .map(|other| (other, super::claude::scope_enabled(other, cwd, config, id)))
        .collect()
}

fn first_line(stderr: &str) -> String {
    stderr.lines().map(str::trim).find(|line| !line.is_empty()).map_or_else(String::new, |line| format!(" {line}"))
}

/// omp prints its refusals on stdout, so a failed verification quotes whichever stream spoke.
#[cfg(feature = "omp")]
fn first_output(stdout: &str, stderr: &str) -> String {
    let line = first_line(stdout);
    if line.is_empty() { first_line(stderr) } else { line }
}

struct Executed {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    timed_out: bool,
    error: Option<String>,
}

impl Executed {
    fn truncated(&self) -> bool {
        self.stdout_truncated || self.stderr_truncated
    }
}

fn truncated_note(truncated: bool) -> &'static str {
    if truncated { " omp's output exceeded 1 MiB and was truncated." } else { "" }
}

#[cfg(windows)]
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;
#[cfg(not(windows))]
type Child = tokio::process::Child;

fn spawn_child(program: &Path, args: &[String], cwd: &Path, agy: bool) -> std::io::Result<Child> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(cwd).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if agy { command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true"); }
    omgui_util::workload::track_tokio(&mut command, omgui_util::workload::Owner::Job("Plugin action".into()))?;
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

async fn execute(program: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Executed {
    execute_native(program, args, cwd, timeout, false).await
}

async fn execute_native(program: &Path, args: &[String], cwd: &Path, timeout: Duration, agy: bool) -> Executed {
    let mut child = match spawn_child(program, args, cwd, agy) {
        Ok(child) => child,
        Err(err) => return Executed {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            timed_out: false,
            error: Some(err.to_string()),
        },
    };
    let mut stdout = take_stdout(&mut child);
    let mut stderr = take_stderr(&mut child);
    let collected = tokio::time::timeout(timeout, async {
        let (stdout, stderr) = tokio::join!(drain(stdout.take()), drain(stderr.take()));
        (stdout, stderr, wait_child(&mut child).await)
    })
    .await;
    match collected {
        Ok((stdout, stderr, status)) => {
            let error = stdout.error.or(stderr.error).map(|error| format!("reading the native command's output failed: {error}"));
            Executed {
                code: status.ok().and_then(|status| status.code()),
                stdout: stdout.text,
                stderr: stderr.text,
                stdout_truncated: stdout.truncated,
                stderr_truncated: stderr.truncated,
                timed_out: false,
                error,
            }
        }
        Err(_) => {
            kill_tree(&mut child).await;
            Executed {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
                stdout_truncated: false,
                stderr_truncated: false,
                timed_out: true,
                error: None,
            }
        }
    }
}

/// The bytes one pipe produced, whether more followed, and any read failure.
struct Captured {
    text: String,
    truncated: bool,
    error: Option<String>,
}

/// Keeps the first [`OUTPUT_LIMIT`] bytes but keeps reading, so the child never blocks on a full pipe.
async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> Captured {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else { return Captured { text: String::new(), truncated: false, error: None } };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    let mut error = None;
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                let room = OUTPUT_LIMIT as usize - bytes.len();
                if room > 0 {
                    bytes.extend_from_slice(&chunk[..read.min(room)]);
                }
                truncated |= read > room;
            }
            Err(err) => {
                error = Some(err.to_string());
                break;
            }
        }
    }
    Captured { text: String::from_utf8_lossy(&bytes).into_owned(), truncated, error }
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

    #[test]
    fn omp_marketplace_plugins_get_native_lifecycle_actions() {
        let row = |installed: Installed| Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), installed, ..Plugin::default() };
        assert_eq!(capabilities("omp", Some(&row(Installed::No))), vec![Capability::Native(ActionKind::Install)]);
        assert_eq!(
            capabilities("omp", Some(&row(Installed::Yes { enabled: None }))),
            vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Disable)]
        );
        assert_eq!(
            capabilities("omp", Some(&row(Installed::Yes { enabled: Some(false) }))),
            vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Enable)]
        );
        let npm = Plugin { id: "dev-link".into(), name: "dev-link".into(), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
        assert!(capabilities("omp", Some(&npm)).iter().all(|capability| matches!(capability, Capability::Handoff(_, _))));
    }

    fn scoped(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
        preview(Action { harness: "omp".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/omp"), cwd)
    }

    #[test]
    fn plugin_preview_builds_the_exact_scoped_command() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, verb) in [
            (ActionKind::Install, "install"),
            (ActionKind::Update, "upgrade"),
            (ActionKind::Remove, "uninstall"),
            (ActionKind::Enable, "enable"),
            (ActionKind::Disable, "disable"),
        ] {
            let planned = scoped(kind, "code-review@team", Some("project"), dir.path()).unwrap();
            assert_eq!(planned.args(), ["plugin".to_owned(), verb.to_owned(), "code-review@team".to_owned(), "--scope".to_owned(), "project".to_owned()].as_slice());
            assert_eq!((planned.cwd(), planned.action().kind), (dir.path(), kind));
            assert!(planned.reload().is_some());
            if kind == ActionKind::Install {
                assert_eq!(planned.effects()[0], format!("Installs code-review@team for omp at project scope (this workspace: {}).", dir.path().display()));
                assert_eq!(planned.warnings().len(), 2);
                assert!(planned.effects().iter().any(|line| line.contains("other scope")));
            }
        }
        let user = scoped(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
        assert_eq!(user.effects()[0], "Installs code-review@team for omp at user scope (every project).");
        assert_eq!(user.warnings().len(), 1);
    }

    #[test]
    fn plugin_preview_rejects_bad_ids_and_scopes() {
        let dir = tempfile::tempdir().unwrap();
        for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x", "review@te am"] {
            assert!(scoped(ActionKind::Install, target, Some("project"), dir.path()).is_err(), "{target}");
        }
        for scope in [None, Some(""), Some("global"), Some("User"), Some("user ")] {
            assert_eq!(scoped(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), "Choose user or project scope.");
        }
    }

    fn claude_scoped(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
        preview(Action { harness: "claude".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/claude"), cwd)
    }

    #[test]
    fn claude_catalog_plugins_get_native_lifecycle_actions() {
        let row = |installed: Installed| Plugin { id: "review@team".into(), name: "review".into(), catalog: Some("team".into()), installed, ..Plugin::default() };
        assert_eq!(capabilities("claude", Some(&row(Installed::No))), vec![Capability::Native(ActionKind::Install)]);
        assert_eq!(
            capabilities("claude", Some(&row(Installed::Yes { enabled: Some(true) }))),
            vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Disable)]
        );
        assert_eq!(
            capabilities("claude", Some(&row(Installed::Yes { enabled: Some(false) }))),
            vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove), Capability::Native(ActionKind::Enable)]
        );
        assert_eq!(
            capabilities("claude", Some(&row(Installed::Yes { enabled: None }))),
            vec![Capability::Native(ActionKind::Update), Capability::Native(ActionKind::Remove)]
        );
        let builtin = Plugin { id: "tool@builtin".into(), name: "tool".into(), catalog: Some("builtin".into()), installed: Installed::Yes { enabled: Some(true) }, ..Plugin::default() };
        assert!(capabilities("claude", Some(&builtin)).iter().all(|capability| !matches!(capability, Capability::Native(_))));
    }

    #[test]
    fn claude_preview_builds_the_exact_scoped_command() {
        let dir = tempfile::tempdir().unwrap();
        let program = Path::new("/opt/claude");
        for (kind, verb) in [
            (ActionKind::Install, "install"),
            (ActionKind::Update, "update"),
            (ActionKind::Remove, "uninstall"),
            (ActionKind::Enable, "enable"),
            (ActionKind::Disable, "disable"),
        ] {
            let planned = claude_scoped(kind, "code-review@team", Some("project"), dir.path()).unwrap();
            let mut expected = vec!["plugin", verb, "code-review@team", "-s", "project"];
            if kind == ActionKind::Remove {
                expected.push("-y");
            }
            expected.push("--json");
            assert_eq!(planned.args(), expected.iter().map(|word| word.to_string()).collect::<Vec<_>>().as_slice());
            assert!(!planned.command().contains("--accept-command"));
            assert!(!planned.command().contains("--yes"));
            assert_eq!(planned.reload(), Some(RELOAD_CLAUDE));
            assert_eq!(planned.program(), omgui_util::exec::resolve(program));
        }
        let install = claude_scoped(ActionKind::Install, "code-review@team", Some("project"), dir.path()).unwrap();
        let settings = dir.path().join(".claude").join("settings.json");
        assert!(install.effects().contains(&format!("Writes enabledPlugins to {}, which is usually committed and shared with your team.", settings.display())));
        assert!(install.effects().iter().any(|line| line.contains("Claude Code at project scope")));
        assert!(install.effects().iter().any(|line| line == "omp and other harnesses are not changed."));
        assert!(install.effects().iter().any(|line| line.contains("another scope is not changed")));
        assert!(install.warnings().iter().any(|line| line.contains("trusted code")));
        assert!(install.warnings().iter().any(|line| line.contains("not what it can do")));
        let user = claude_scoped(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
        assert_eq!(user.warnings().len(), 1);
        let local = claude_scoped(ActionKind::Disable, "code-review@team", Some("local"), dir.path()).unwrap();
        assert!(local.effects().iter().any(|line| line.contains("settings.local.json (not committed)")));
    }

    #[test]
    fn claude_preview_rejects_bad_ids_and_scopes() {
        let dir = tempfile::tempdir().unwrap();
        for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x"] {
            assert!(claude_scoped(ActionKind::Install, target, Some("project"), dir.path()).is_err(), "{target}");
        }
        for scope in [None, Some(""), Some("global"), Some("User"), Some("project ")] {
            assert_eq!(claude_scoped(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), "Choose user, project or local scope.");
        }
        assert!(claude_scoped(ActionKind::Install, "tool@builtin", Some("project"), dir.path()).unwrap_err().contains("builtin"));
    }

    #[tokio::test]
    async fn output_capture_keeps_reading_after_the_limit() {
        let data = vec![b'x'; OUTPUT_LIMIT as usize + 4096];
        let mut reader: &[u8] = &data;
        let captured = drain(Some(&mut reader)).await;
        assert_eq!(captured.text.len(), OUTPUT_LIMIT as usize);
        assert!(captured.truncated);
        assert!(captured.error.is_none());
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

    #[cfg(feature = "omp")]
    mod omp_scoped_run {
        use super::*;

        /// A fake `omp plugin list --json` that prints one marketplace item per state line.
        const LIST: &str = r#"if [ "$2" = list ]; then
  printf '{"npm":[],"marketplace":['
  first=1
  tab=$(printf '\t')
  if [ -f "@@STATE@@" ]; then
    while IFS="$tab" read -r id scope version updated enabled; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"id":"%s","scope":"%s","entries":[{"scope":"%s","version":"%s","lastUpdated":"%s"' "$id" "$scope" "$scope" "$version" "$updated"
      [ "$enabled" = false ] && printf ',"enabled":false'
      printf '}]}'
    done < "@@STATE@@"
  fi
  printf ']}\n'
  exit 0
fi
"#;

        fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

        fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
            std::fs::write(dir.join("state"), state).unwrap();
            let list = LIST.replace("@@STATE@@", &state_path(dir));
            crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
        }

        fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
            preview(Action { harness: "omp".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
        }

        #[tokio::test]
        async fn install_is_verified_from_the_native_list() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\t\n";
            let body = format!(r"printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' >> '{}'", state_path(dir.path()));
            let program = fake(dir.path(), "fake-omp-install", state, &body);
            let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Installed code-review@team at project scope (1.0.1).");
            assert_eq!(outcome.reload.as_deref(), Some(RELOAD_ACTIVE));
        }

        #[tokio::test]
        async fn exit_zero_without_the_change_is_a_failure_even_when_omp_prints_to_stdout() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
            let program = fake(dir.path(), "fake-omp-remove", state, "printf '✘ code-review@team is not installed\\n'\nexit 0");
            let outcome = run_with(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(0));
            assert_eq!(outcome.summary, "omp reported success but code-review@team is still installed at project scope. ✘ code-review@team is not installed");
        }

        #[tokio::test]
        async fn disable_is_verified_from_the_enabled_flag() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
            let body = format!(r"printf '%s\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\n' 'code-review@team' > '{}'", state_path(dir.path()));
            let program = fake(dir.path(), "fake-omp-disable", state, &body);
            let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Disabled code-review@team at project scope.");
        }

        #[tokio::test]
        async fn a_change_at_the_other_scope_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\t\n";
            let body = format!(
                r"printf '%s\tuser\t2.0.0\t2026-01-03T00:00:00Z\t\n' 'code-review@team' > '{path}'
printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' >> '{path}'",
                path = state_path(dir.path())
            );
            let program = fake(dir.path(), "fake-omp-both", state, &body);
            let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("the other scope changed unexpectedly"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn a_nonzero_exit_names_the_failed_verb_and_stderr() {
            let dir = tempfile::tempdir().unwrap();
            let program = fake(dir.path(), "fake-omp-lifecycle-fail", "", "printf 'boom\\n' >&2\nexit 1");
            let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(1));
            assert_eq!(outcome.summary, "omp could not install code-review@team (exit 1). boom");
        }

        /// A fake omp whose `plugin list --json` prints `list` verbatim.
        fn scripted(dir: &Path, name: &str, list: &str) -> std::path::PathBuf {
            crate::account_support::fake_program(dir, name, &format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0"))
        }

        #[tokio::test]
        async fn an_unrecognized_list_shape_is_a_failure() {
            for list in [r#"{"npm":[]}"#, r#"{"npm":[],"marketplace":[{"id":"code-review@team","scope":"user"}]}"#] {
                let dir = tempfile::tempdir().unwrap();
                let program = scripted(dir.path(), "fake-omp-shape", list);
                let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
                assert!(!outcome.ok, "{list}");
                assert!(outcome.summary.contains("Unrecognized omp plugin list output"), "{}", outcome.summary);
            }
        }

        #[tokio::test]
        async fn disabling_an_already_disabled_plugin_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\n";
            let program = fake(dir.path(), "fake-omp-noop-disable", state, "exit 0");
            let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("still disabled at project scope"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn updating_a_plugin_that_was_absent_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = format!(r"printf '%s\tproject\t1.0.1\t2026-01-02T00:00:00Z\t\n' 'code-review@team' > '{}'", state_path(dir.path()));
            let program = fake(dir.path(), "fake-omp-update-absent", "", &body);
            let outcome = run_with(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("is still not installed at project scope"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn duplicate_entries_at_the_verified_scope_are_ambiguous() {
            let dir = tempfile::tempdir().unwrap();
            let state = "code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\t\n";
            let program = fake(dir.path(), "fake-omp-duplicates", state, "exit 0");
            let outcome = run_with(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("more than once at project scope"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn a_truncated_list_is_rejected() {
            let dir = tempfile::tempdir().unwrap();
            let body = "if [ \"$2\" = list ]; then\n  awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\n  exit 0\nfi\nexit 0";
            let program = crate::account_support::fake_program(dir.path(), "fake-omp-huge-list", body);
            let outcome = run_with(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("more than 1 MiB"), "{}", outcome.summary);
        }
    }

    #[cfg(feature = "claude")]
    mod claude_run {
        use super::*;

        /// A fake `claude plugin list --json` that prints one entry per state line.
        const LIST: &str = r#"if [ "$2" = list ]; then
  printf '['
  first=1
  tab=$(printf '\t')
  if [ -f "@@STATE@@" ]; then
    while IFS="$tab" read -r id scope version updated enabled project; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"id":"%s","scope":"%s","version":"%s","lastUpdated":"%s","enabled":%s' "$id" "$scope" "$version" "$updated" "$enabled"
      [ -n "$project" ] && printf ',"projectPath":"%s"' "$project"
      printf '}'
    done < "@@STATE@@"
  fi
  printf ']\n'
  exit 0
fi
"#;

        fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

        fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
            std::fs::write(dir.join("state"), state).unwrap();
            let list = LIST.replace("@@STATE@@", &state_path(dir));
            crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
        }

        fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
            preview(Action { harness: "claude".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
        }

        /// A shell line printing one Claude Code JSON result.
        fn result(json: &str) -> String { format!("printf '%s\\n' '{json}'") }

        /// A fake claude whose `plugin list --json` prints `list` verbatim.
        fn scripted(dir: &Path, name: &str, list: &str) -> std::path::PathBuf {
            crate::account_support::fake_program(dir, name, &format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0"))
        }

        fn project(dir: &Path) -> String { dir.to_string_lossy().replace('\\', "/") }

        #[tokio::test]
        async fn install_is_verified_from_the_native_list() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
            let body = format!(
                "printf '%s\\tproject\\t1.0.1\\t2026-01-02T00:00:00Z\\ttrue\\t{b}\\n' 'code-review@team' >> '{path}'\n{result}",
                path = state_path(dir.path()),
                result = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
                b = project
            );
            let program = fake(dir.path(), "fake-claude-install", state, &body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Installed code-review@team for Claude Code at project scope (1.0.1).");
            assert_eq!(outcome.reload.as_deref(), Some(RELOAD_CLAUDE));
        }

        #[tokio::test]
        async fn a_failed_json_outcome_names_the_message_and_code() {
            let dir = tempfile::tempdir().unwrap();
            let body = result(r#"{"command":"install","outcome":"failed","plugin":"code-review@team","scope":"project","message":"Plugin not found","failureCode":"not_found"}"#);
            let program = fake(dir.path(), "fake-claude-failure", "", &body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "Claude Code could not install code-review@team: Plugin not found (not_found)");
        }

        #[tokio::test]
        async fn a_successful_json_outcome_without_the_change_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#);
            let program = fake(dir.path(), "fake-claude-unverified", "", &body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "Claude Code reported success but code-review@team is still not installed at project scope.");
        }

        #[tokio::test]
        async fn disable_is_verified_from_the_scope_settings() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let settings = dir.path().join(".claude").join("settings.json");
            std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
            let state = format!("code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
            let body = format!(
                "printf '%s' '{{\"enabledPlugins\":{{\"code-review@team\":false}}}}' > '{settings}'
printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t\\ncode-review@team\\tproject\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t{b}\\n' 'code-review@team' > '{path}'
{result}",
                settings = settings.to_string_lossy().replace('\\', "/"),
                path = state_path(dir.path()),
                result = result(r#"{"command":"disable","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
                b = project
            );
            let program = fake(dir.path(), "fake-claude-disable", &state, &body);
            let outcome = run_claude(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Disabled code-review@team at project scope.");
        }

        #[tokio::test]
        async fn removing_the_project_copy_leaves_the_user_copy_alone() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let state = format!("code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\ncode-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
            let body = format!(
                "printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\ttrue\\t\\n' 'code-review@team' > '{path}'
{result}",
                path = state_path(dir.path()),
                result = result(r#"{"command":"uninstall","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#)
            );
            let program = fake(dir.path(), "fake-claude-remove", &state, &body);
            let outcome = run_claude(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Removed code-review@team from Claude Code at project scope.");
        }

        #[tokio::test]
        async fn user_scope_disable_is_verified_from_user_settings() {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("config");
            std::fs::create_dir_all(&config).unwrap();
            let settings = config.join("settings.json");
            std::fs::write(&settings, br#"{"enabledPlugins":{"code-review@team":true}}"#).unwrap();
            let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
            let body = format!(
                "printf '%s' '{{\"enabledPlugins\":{{\"code-review@team\":false}}}}' > '{settings}'
printf '%s\\tuser\\t1.0.0\\t2026-01-01T00:00:00Z\\tfalse\\t\\n' 'code-review@team' > '{path}'
{result}",
                settings = settings.to_string_lossy().replace('\\', "/"),
                path = state_path(dir.path()),
                result = result(r#"{"command":"disable","outcome":"ok","plugin":"code-review@team","scope":"user","message":"ok"}"#)
            );
            let program = fake(dir.path(), "fake-claude-user-disable", state, &body);
            let outcome = run_claude(plan(ActionKind::Disable, "user", &program, dir.path()), Some(&config)).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Disabled code-review@team at user scope.");
        }

        #[tokio::test]
        async fn a_change_at_another_scope_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let state = "code-review@team\tuser\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t\n";
            let body = format!(
                "printf '%s\\tuser\\t2.0.0\\t2026-01-03T00:00:00Z\\ttrue\\t\\n' 'code-review@team' > '{path}'
printf '%s\\tproject\\t1.0.1\\t2026-01-02T00:00:00Z\\ttrue\\t{b}\\n' 'code-review@team' >> '{path}'
{result}",
                path = state_path(dir.path()),
                result = result(r#"{"command":"install","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#),
                b = project
            );
            let program = fake(dir.path(), "fake-claude-both", state, &body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("another scope changed unexpectedly"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn an_up_to_date_update_is_a_success() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
            let body = result(r#"{"command":"update","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok","updateOutcome":"up_to_date","oldVersion":"1.0.0","newVersion":"1.0.0"}"#);
            let program = fake(dir.path(), "fake-claude-uptodate", &state, &body);
            let outcome = run_claude(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Already at the latest version (1.0.0).");
        }

        #[tokio::test]
        async fn lifecycle_preconditions_stop_before_running_claude() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let marker = dir.path().join("spawned");
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let settings = dir.path().join(".claude").join("settings.json");
            std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
            std::fs::write(&settings, br#"{"enabledPlugins":{"code-review@team":false}}"#).unwrap();
            let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\tfalse\t{project}\n");
            let program = fake(dir.path(), "fake-claude-noop-disable", &state, &body);
            let outcome = run_claude(plan(ActionKind::Disable, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is already disabled at project scope.");
            assert!(!marker.exists());

            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("spawned");
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let program = fake(dir.path(), "fake-claude-noop-remove", "", &body);
            let outcome = run_claude(plan(ActionKind::Remove, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is not installed at project scope.");
            assert!(!marker.exists());

            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("spawned");
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let program = fake(dir.path(), "fake-claude-noop-enable", "", &body);
            let outcome = run_claude(plan(ActionKind::Enable, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is not installed at project scope.");
            assert!(!marker.exists());
        }

        #[tokio::test]
        async fn a_malformed_list_is_not_read_as_an_empty_one() {
            for list in [
                r#"[{"id":"code-review@team","scope":"project"}]"#,
                r#"[{"id":"code-review@team","scope":"elsewhere","enabled":true}]"#,
                r#"[{"id":"code-review@team","scope":"project","enabled":true}]"#,
                r#"[{"id":"code-review@team","scope":"user","enabled":"yes"}]"#,
                r#"[{"scope":"user","enabled":true}]"#,
                r#"[{}]"#,
            ] {
                let dir = tempfile::tempdir().unwrap();
                let program = scripted(dir.path(), "fake-claude-shape", list);
                let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
                assert!(!outcome.ok, "{list}");
                assert!(outcome.summary.contains("Unrecognized Claude Code plugin list output"), "{list}: {}", outcome.summary);
            }
        }

        #[tokio::test]
        async fn an_update_without_a_change_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let project = project(dir.path());
            let state = format!("code-review@team\tproject\t1.0.0\t2026-01-01T00:00:00Z\ttrue\t{project}\n");
            let body = result(r#"{"command":"update","outcome":"ok","plugin":"code-review@team","scope":"project","message":"ok"}"#);
            let program = fake(dir.path(), "fake-claude-nochange", &state, &body);
            let outcome = run_claude(plan(ActionKind::Update, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "Claude Code reported success but code-review@team is still unchanged at project scope.");
        }

        #[tokio::test]
        async fn an_unreadable_result_line_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = "printf '%s\\n' '{not json'";
            let program = fake(dir.path(), "fake-claude-bad-json", "", body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("result line is unreadable JSON"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn only_the_last_result_line_is_parsed() {
            let dir = tempfile::tempdir().unwrap();
            let body = "printf '%s\\n' '{\"outcome\":\"ok\",\"updateOutcome\":\"up_to_date\"}'\nprintf '%s\\n' '{still not json'";
            let program = fake(dir.path(), "fake-claude-last-line", "", body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("result line is unreadable JSON"), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn a_truncated_action_output_is_rejected() {
            let dir = tempfile::tempdir().unwrap();
            let body = "awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\nexit 0";
            let program = fake(dir.path(), "fake-claude-huge", "", body);
            let outcome = run_claude(plan(ActionKind::Install, "project", &program, dir.path()), None).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.contains("truncated"), "{}", outcome.summary);
        }
    }

    #[cfg(feature = "codex")]
    mod codex_run {
        use super::*;

        /// A fake `codex plugin list --json`: a WARNING line, then one row per state line.
        const LIST: &str = r#"if [ "$1" = plugin ] && [ "$2" = list ]; then
  printf 'WARNING: ignoring PATH aliases\n'
  printf '{"installed":['
  first=1
  if [ -f "@@STATE@@" ]; then
    while IFS= read -r id; do
      [ -z "$id" ] && continue
      [ $first -eq 1 ] || printf ','
      first=0
      printf '{"pluginId":"%s","name":"%s","marketplaceName":"team","version":"1.0.0","installed":true,"enabled":true}' "$id" "$id"
    done < "@@STATE@@"
  fi
  printf ']}\n'
  exit 0
fi
"#;

        fn state_path(dir: &Path) -> String { dir.join("state").to_string_lossy().replace('\\', "/") }

        fn fake(dir: &Path, name: &str, state: &str, body: &str) -> std::path::PathBuf {
            std::fs::write(dir.join("state"), state).unwrap();
            let list = LIST.replace("@@STATE@@", &state_path(dir));
            crate::account_support::fake_program(dir, name, &format!("{list}\n{body}"))
        }

        fn plan(kind: ActionKind, scope: &str, program: &Path, cwd: &Path) -> Preview {
            preview(Action { harness: "codex".into(), kind, target: "code-review@team".into(), scope: Some(scope.into()) }, program, cwd).unwrap()
        }

        fn codex_planned(kind: ActionKind, target: &str, scope: Option<&str>, cwd: &Path) -> Result<Preview, String> {
            preview(Action { harness: "codex".into(), kind, target: target.into(), scope: scope.map(str::to_owned) }, Path::new("/opt/codex"), cwd)
        }

        #[test]
        fn catalog_plugins_offer_install_or_remove_and_nothing_else() {
            let row = |installed: Installed, policy: Option<&str>| Plugin {
                id: "review@team".into(),
                name: "review".into(),
                catalog: Some("team".into()),
                install_policy: policy.map(str::to_owned),
                installed,
                ..Plugin::default()
            };
            assert_eq!(capabilities("codex", Some(&row(Installed::No, None))), vec![Capability::Native(ActionKind::Install)]);
            assert_eq!(capabilities("codex", Some(&row(Installed::No, Some("AVAILABLE")))), vec![Capability::Native(ActionKind::Install)]);
            let blocked = capabilities("codex", Some(&row(Installed::No, Some("NOT_AVAILABLE"))));
            assert_eq!(blocked, vec![Capability::Unavailable(ActionKind::Install, "Codex reports this plugin as NOT_AVAILABLE.".into())]);
            for (enabled, toggle) in [(Some(true), ActionKind::Disable), (Some(false), ActionKind::Enable), (None, ActionKind::Disable)] {
                assert_eq!(
                    capabilities("codex", Some(&row(Installed::Yes { enabled }, Some("AVAILABLE")))),
                    vec![
                        Capability::Native(ActionKind::Remove),
                        Capability::Unavailable(ActionKind::Update, CODEX_UPDATE.into()),
                        Capability::Unavailable(toggle, CODEX_TOGGLE.into()),
                    ],
                    "{enabled:?}"
                );
            }
        }

        #[test]
        fn preview_builds_the_user_wide_command() {
            let dir = tempfile::tempdir().unwrap();
            let install = codex_planned(ActionKind::Install, "code-review@team", Some("user"), dir.path()).unwrap();
            let expected: Vec<String> = ["plugin", "add", "code-review@team", "--json"].iter().map(|word| word.to_string()).collect();
            assert_eq!(install.args(), expected.as_slice());
            assert_eq!(install.effects()[0], "Installs code-review@team for Codex for your user (every project).");
            assert_eq!(install.effects()[1], "Adds `[plugins.\"code-review@team\"] enabled = true` to Codex's config.toml through the Codex CLI.");
            assert_eq!(install.effects()[2], "omp, Claude Code and other harnesses are not changed.");
            assert_eq!(install.warnings(), [TRUSTED.to_owned(), CODEX_SIGN_IN.to_owned()].as_slice());
            assert_eq!(install.reload(), Some(RELOAD_CODEX));
            assert_eq!(install.program(), omgui_util::exec::resolve(Path::new("/opt/codex")));

            let remove = codex_planned(ActionKind::Remove, "code-review@team", Some("user"), dir.path()).unwrap();
            let expected: Vec<String> = ["plugin", "remove", "code-review@team", "--json"].iter().map(|word| word.to_string()).collect();
            assert_eq!(remove.args(), expected.as_slice());
            assert_eq!(remove.effects(), ["Uninstalls code-review@team from Codex and removes its local cache.".to_owned()].as_slice());
            assert!(remove.warnings().is_empty());
        }

        #[test]
        fn preview_refuses_anything_but_user_scope_and_bad_ids() {
            let dir = tempfile::tempdir().unwrap();
            for scope in [None, Some(""), Some("project"), Some("local"), Some("User")] {
                assert_eq!(codex_planned(ActionKind::Install, "review@team", scope, dir.path()).unwrap_err(), CODEX_SCOPE, "{scope:?}");
            }
            for target in ["", "review", "@team", "review@", "review@team@x", "re view@team", "-review@team", "review@-team", "review/team@x"] {
                assert!(codex_planned(ActionKind::Install, target, Some("user"), dir.path()).is_err(), "{target}");
            }
            assert!(codex_planned(ActionKind::Update, "review@team", Some("user"), dir.path()).is_err());
            assert!(codex_planned(ActionKind::Enable, "review@team", Some("user"), dir.path()).is_err());
            assert!(codex_planned(ActionKind::Disable, "review@team", Some("user"), dir.path()).is_err());
        }

        #[tokio::test]
        async fn install_is_verified_despite_a_warning_line_before_the_json() {
            let dir = tempfile::tempdir().unwrap();
            let body = format!("printf '%s\\n' 'code-review@team' >> '{}'", state_path(dir.path()));
            let program = fake(dir.path(), "fake-codex-add", "", &body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Installed code-review@team for Codex (1.0.0).");
            assert_eq!(outcome.reload.as_deref(), Some(RELOAD_CODEX));
        }

        #[tokio::test]
        async fn remove_is_verified_from_the_same_list() {
            let dir = tempfile::tempdir().unwrap();
            let body = format!(": > '{}'", state_path(dir.path()));
            let program = fake(dir.path(), "fake-codex-remove", "code-review@team\n", &body);
            let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Removed code-review@team from Codex.");
        }

        #[tokio::test]
        async fn removing_an_absent_plugin_stops_before_running_codex() {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("spawned");
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let program = fake(dir.path(), "fake-codex-noop-remove", "", &body);
            let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is not installed in Codex.");
            assert!(!marker.exists());
        }

        #[tokio::test]
        async fn installing_an_installed_plugin_stops_before_running_codex() {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("spawned");
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let program = fake(dir.path(), "fake-codex-noop-add", "code-review@team\n", &body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is already installed in Codex.");
            assert!(!marker.exists());
        }

        #[tokio::test]
        async fn success_without_the_plugin_in_the_list_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = "printf '{\"pluginId\":\"code-review@team\"}\\n'\nexit 0";
            let program = fake(dir.path(), "fake-codex-unverified", "", body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(0));
            assert_eq!(outcome.summary, "Codex reported success but code-review@team was not installed.");
        }

        #[tokio::test]
        async fn a_missing_plugin_exit_names_the_stderr() {
            let dir = tempfile::tempdir().unwrap();
            let body = "printf 'Error: plugin `nope` was not found in marketplace `omgui-test`\\n' >&2\nexit 1";
            let program = fake(dir.path(), "fake-codex-missing", "", body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.code, Some(1));
            assert_eq!(outcome.summary, "Codex could not add code-review@team (exit 1). Error: plugin `nope` was not found in marketplace `omgui-test`");
        }

        #[tokio::test]
        async fn an_unrecognized_list_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = "if [ \"$2\" = list ]; then\nprintf '%s\\n' '{\"available\":[]}'\nexit 0\nfi\nexit 0";
            let program = crate::account_support::fake_program(dir.path(), "fake-codex-shape", body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "Not run: Unrecognized Codex plugin list output.");
        }

        #[tokio::test]
        async fn a_truncated_list_is_rejected() {
            let dir = tempfile::tempdir().unwrap();
            let body = "if [ \"$2\" = list ]; then\n  awk 'BEGIN{for(i=0;i<1100000;i++)printf \" \"}'\n  exit 0\nfi\nexit 0";
            let program = crate::account_support::fake_program(dir.path(), "fake-codex-huge", body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "Not run: `codex plugin list --json` printed more than 1 MiB of output.");
        }

        #[tokio::test]
        async fn one_malformed_installed_row_rejects_the_snapshot() {
            for list in [
                r#"{"installed":[{"pluginId":5,"installed":true}]}"#,
                r#"{"installed":[{"pluginId":"code-review@team"}]}"#,
                r#"{"installed":[{"pluginId":"code-review@team","installed":"yes"}]}"#,
                r#"{"installed":[{"pluginId":"","installed":true}]}"#,
                r#"{"installed":[{"pluginId":"code-review@team","installed":true},{"name":"other","installed":true}]}"#,
            ] {
                let dir = tempfile::tempdir().unwrap();
                let script = format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\nexit 0");
                let program = crate::account_support::fake_program(dir.path(), "fake-codex-malformed", &script);
                let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
                assert!(!outcome.ok, "{list}");
                assert_eq!(outcome.summary, "Not run: Unrecognized Codex plugin list output.", "{list}");
            }
        }

        #[tokio::test]
        async fn trailing_junk_after_the_json_is_a_failure() {
            let dir = tempfile::tempdir().unwrap();
            let body = "if [ \"$2\" = list ]; then\nprintf '%s\\n' '{\"installed\":[]}'\nprintf 'WARNING: after\\n'\nexit 0\nfi\nexit 0";
            let program = crate::account_support::fake_program(dir.path(), "fake-codex-trailing", body);
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert!(outcome.summary.starts_with("Not run: `codex plugin list --json` printed unreadable JSON: "), "{}", outcome.summary);
        }

        #[tokio::test]
        async fn a_row_codex_reports_as_not_installed_counts_as_absent() {
            let dir = tempfile::tempdir().unwrap();
            let marker = dir.path().join("spawned");
            let list = r#"{"installed":[{"pluginId":"code-review@team","installed":false}]}"#;
            let body = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
            let script = format!("if [ \"$2\" = list ]; then\nprintf '%s\\n' '{list}'\nexit 0\nfi\n{body}");
            let program = crate::account_support::fake_program(dir.path(), "fake-codex-not-installed", &script);
            let outcome = run_codex(plan(ActionKind::Remove, "user", &program, dir.path())).await;
            assert!(!outcome.ok);
            assert_eq!(outcome.summary, "code-review@team is not installed in Codex.");
            assert!(!marker.exists());
        }

        #[tokio::test]
        async fn an_install_is_allowed_over_a_row_codex_reports_as_not_installed() {
            let dir = tempfile::tempdir().unwrap();
            let state = dir.path().join("state.json");
            std::fs::write(&state, r#"{"installed":[{"pluginId":"code-review@team","installed":false}]}"#).unwrap();
            let after = dir.path().join("after.json");
            std::fs::write(&after, r#"{"installed":[{"pluginId":"code-review@team","name":"code-review","marketplaceName":"team","version":"1.0.1","installed":true}]}"#).unwrap();
            let (state, after) = (state.to_string_lossy().replace('\\', "/"), after.to_string_lossy().replace('\\', "/"));
            let program = crate::account_support::fake_program(
                dir.path(),
                "fake-codex-readd",
                &format!("if [ \"$2\" = list ]; then\ncat '{state}'\nprintf '\\n'\nexit 0\nfi\ncat '{after}' > '{state}'"),
            );
            let outcome = run_codex(plan(ActionKind::Install, "user", &program, dir.path())).await;
            assert!(outcome.ok, "{}", outcome.summary);
            assert_eq!(outcome.summary, "Installed code-review@team for Codex (1.0.1).");
        }

        #[test]
        fn the_install_policy_gate_applies_before_any_handoff() {
            let blocked = |id: &str| Plugin { id: id.into(), name: "review".into(), install_policy: Some("NOT_AVAILABLE".into()), ..Plugin::default() };
            let unavailable = vec![Capability::Unavailable(ActionKind::Install, "Codex reports this plugin as NOT_AVAILABLE.".into())];
            assert_eq!(capabilities("codex", Some(&blocked("review@team"))), unavailable);
            assert_eq!(capabilities("codex", Some(&blocked("review@builtin"))), unavailable);
            let handoff = Plugin { id: "review@team".into(), name: "review".into(), ..Plugin::default() };
            assert_eq!(
                capabilities("codex", Some(&handoff)),
                vec![Capability::Handoff(ActionKind::Install, "Run `codex plugin add review@team` in a terminal, then Refresh.".into())]
            );
        }
    }
}
