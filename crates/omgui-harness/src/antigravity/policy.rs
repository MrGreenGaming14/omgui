//! The app-side answer to a delegated Antigravity child's permission requests (#842).
//!
//! `agy` still asks before every action (`toolPermission: strict`); this module decides which of those
//! requests the app may answer itself at the Edits and Full access levels. Anything it can't prove safe
//! stays a question for the user, so the policy only ever narrows the asking, never the isolation.

use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::SessionConfig;
use serde_json::Value as Json;
use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Commands a Full delegated child may run without asking, as token prefixes. `*` matches any one token.
const DEFAULT_COMMANDS: &[&str] = &[
    "cargo build",
    "cargo test",
    "cargo check",
    "cargo clippy",
    "cargo fmt",
    "npm run *",
    "npm test",
    "npx vitest",
    "npx jest",
    "npx eslint",
    "npx tsc",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git grep",
    "git ls-files",
    "git blame",
];

/// A permission request as `agy` sends it: the tool name, its arguments (`rawInput`) and any locations.
pub(crate) struct PolicyRequest<'a> {
    pub name: Option<&'a str>,
    pub args: Option<&'a Json>,
    pub locations: Option<&'a Json>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The app answers the request itself; `reason` names what it allowed and why.
    Approve { rule: &'static str, reason: String },
    /// The request goes to the user, as every request did before #842.
    AskUser,
}

#[derive(Clone, Debug)]
enum Part {
    Literal(String),
    Any,
}

/// The delegated access level and the command prefixes the user allowed for this child.
#[derive(Clone, Debug, Default)]
pub(crate) struct Policy {
    access: Option<AccessLevel>,
    commands: Vec<Vec<Part>>,
}

impl Policy {
    /// A session that asks the user about everything.
    fn ask() -> Self {
        Self::default()
    }

    /// The policy for a delegated Antigravity session: Ask (or no delegation at all) never auto-approves.
    pub(crate) fn for_config(config: &SessionConfig) -> Self {
        match config.delegated_access {
            Some(access @ (AccessLevel::Edits | AccessLevel::Full)) => Self {
                access: Some(access),
                commands: patterns(config.delegated_commands.as_deref()),
            },
            _ => Self::ask(),
        }
    }

    /// Decides one request against `root`, the child's own working directory.
    pub(crate) fn classify(&self, root: &Path, request: &PolicyRequest<'_>) -> Decision {
        let Some(access) = self.access else { return Decision::AskUser };
        let name = request.name.unwrap_or_default();
        match name {
            "read_file" | "write_file" | "edit_file" => {
                let (rule, reason) = if name == "read_file" {
                    ("workspace-read", "read inside the workspace")
                } else {
                    ("workspace-write", "write inside the workspace")
                };
                self.file(root, request).map_or(Decision::AskUser, |()| Decision::Approve { rule, reason: reason.to_owned() })
            }
            "run_command" if access == AccessLevel::Full => self.command(request),
            _ => Decision::AskUser,
        }
    }

    /// Whether the file request addresses a plain path inside the workspace, outside `.git` and `.agents`.
    fn file(&self, root: &Path, request: &PolicyRequest<'_>) -> Option<()> {
        let path = request.args?.get("Path")?.as_str()?;
        let target = resolve_inside(root, Path::new(path))?;
        if protected(&target, root) {
            return None;
        }
        if let Some(locations) = request.locations.filter(|locations| !locations.is_null()) {
            for location in locations.as_array()? {
                let path = location.get("path")?.as_str()?;
                if resolve_inside(root, Path::new(path)) != Some(target.clone()) {
                    return None;
                }
            }
        }
        Some(())
    }

    /// Whether the command line is a plain invocation of an allowed prefix with no way to break out of it.
    fn command(&self, request: &PolicyRequest<'_>) -> Decision {
        let Some(args) = request.args else { return Decision::AskUser };
        if args.get("IsDaemon") == Some(&Json::Bool(true)) || args.get("BypassSandbox") == Some(&Json::Bool(true)) {
            return Decision::AskUser;
        }
        let Some(line) = args.get("CommandLine").and_then(Json::as_str) else { return Decision::AskUser };
        if line.trim().is_empty() || line.chars().any(breakout) {
            return Decision::AskUser;
        }
        let Some(tokens) = tokens(line) else { return Decision::AskUser };
        if dangerous(&tokens) || !self.commands.iter().any(|pattern| prefix(pattern, &tokens)) {
            return Decision::AskUser;
        }
        Decision::Approve { rule: "allow-list", reason: "command matches the delegated allow list".to_owned() }
    }
}

/// Characters that start another command, expand a variable or redirect in the shells `agy` uses.
fn breakout(c: char) -> bool {
    matches!(c, ';' | '&' | '|' | '<' | '>' | '`' | '$' | '(' | ')' | '{' | '}' | '\n' | '\r' | '%')
}

/// The configured prefixes, or the defaults when the user set none. A malformed pattern is dropped: it
/// can then never match, which fails closed without refusing the whole session.
fn patterns(commands: Option<&[String]>) -> Vec<Vec<Part>> {
    match commands {
        None => DEFAULT_COMMANDS.iter().filter_map(|command| pattern_of(command)).collect(),
        Some(commands) => commands.iter().filter_map(|command| pattern_of(command)).collect(),
    }
}

fn pattern_of(pattern: &str) -> Option<Vec<Part>> {
    Some(tokens(pattern)?.into_iter().map(|token| if token == "*" { Part::Any } else { Part::Literal(token) }).collect())
}

fn prefix(pattern: &[Part], command: &[String]) -> bool {
    !pattern.is_empty() && pattern.len() <= command.len() && pattern.iter().zip(command).all(|(part, token)| match part {
        Part::Any => true,
        Part::Literal(literal) => literal == token,
    })
}

/// Splits a command or prefix on whitespace, removing `'`/`"` quotes. `None` when a quote is unbalanced.
fn tokens(line: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(current);
    }
    Some(tokens)
}

/// Flags that would let an otherwise allowed command read or write outside its documented behavior.
fn dangerous(tokens: &[String]) -> bool {
    let any = |pred: &dyn Fn(&str) -> bool| tokens.iter().any(|token| pred(token));
    match tokens.first().map(String::as_str) {
        Some("cargo") => {
            tokens.get(1).is_some_and(|toolchain| toolchain.starts_with('+'))
                || any(&|token| token == "-Z" || token.starts_with("-Z") || token == "--config" || token.starts_with("--config=")
                    || token == "--manifest-path" || token.starts_with("--manifest-path="))
        }
        Some("git") => {
            const READ_ONLY: &[&str] = &["status", "diff", "log", "show", "grep", "ls-files", "blame"];
            tokens.get(1).map(String::as_str).is_none_or(|sub| sub.starts_with('-') || !READ_ONLY.contains(&sub))
                || any(&|token| {
                    token == "-o" || token == "-O" || token == "--ext-diff" || token == "--output" || token.starts_with("--output=")
                        || token == "--open-files-in-pager" || token.starts_with("--open-files-in-pager=")
                })
        }
        Some("npx") => {
            const RUNNERS: &[&str] = &["vitest", "jest", "eslint", "tsc"];
            tokens.get(1).is_none_or(|runner| !RUNNERS.contains(&runner.as_str()))
                || any(&|token| token == "-p" || token == "--package" || token.starts_with("--package=") || token == "-y")
        }
        _ => false,
    }
}

/// Resolves `path` under `root`, following links in its deepest existing ancestor. `None` when the path is
/// relative, can't be resolved, or lands outside the workspace.
fn resolve_inside(root: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let normalized = normalize(path)?;
    let mut missing: Vec<&OsStr> = Vec::new();
    let mut existing = normalized.as_path();
    let real = loop {
        match omgui_util::fs::canonicalize(existing) {
            Ok(real) => break real,
            Err(err) if err.kind() == io::ErrorKind::NotFound && std::fs::symlink_metadata(existing).is_err() => {
                missing.push(existing.file_name()?);
                existing = existing.parent()?;
            }
            Err(_) => return None,
        }
    };
    let target = missing.into_iter().rev().fold(real, |path, name| path.join(name));
    target.strip_prefix(root).is_ok().then_some(target)
}

/// Removes `.` and `..` without touching the filesystem; `None` when a `..` climbs above the path's root.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
        }
    }
    Some(out)
}

/// Whether the path sits in a `.git` or `.agents` folder of the workspace; `agy` runs `.agents` files itself.
fn protected(target: &Path, root: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else { return true };
    relative.components().any(|component| matches!(component, Component::Normal(name)
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pinned(access: AccessLevel, commands: Option<&[String]>) -> Policy {
        let config = SessionConfig { delegated_access: Some(access), delegated_commands: commands.map(<[String]>::to_vec), ..Default::default() };
        Policy::for_config(&config)
    }

    fn file(policy: &Policy, root: &Path, name: &str, path: impl AsRef<Path>) -> Decision {
        let args = json!({ "Path": path.as_ref().to_string_lossy(), "Content": "x" });
        policy.classify(root, &PolicyRequest { name: Some(name), args: Some(&args), locations: None })
    }

    fn command(policy: &Policy, line: &str) -> Decision {
        let args = json!({ "CommandLine": line, "WaitMsBeforeAsync": 100 });
        policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&args), locations: None })
    }

    fn approved(decision: &Decision) -> bool {
        matches!(decision, Decision::Approve { .. })
    }

    #[test]
    fn writes_and_reads_inside_the_workspace_are_approved_and_escapes_ask() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let policy = pinned(AccessLevel::Edits, None);
        for name in ["read_file", "write_file", "edit_file"] {
            assert!(approved(&file(&policy, &root, name, root.join("src").join("new.txt"))), "{name}");
        }
        assert!(!approved(&file(&policy, &root, "write_file", root.join("..").join("escape.txt"))), "`..` escape");
        assert!(!approved(&file(&policy, &root, "write_file", root.join("src").join("..").join("..").join("escape.txt"))));
        assert!(!approved(&file(&policy, &root, "write_file", "relative.txt")), "relative paths never pass");
        assert!(!approved(&file(&policy, &root, "write_file", root.join(".git").join("config"))));
        assert!(!approved(&file(&policy, &root, "write_file", root.join(".AGENTS").join("hooks.json"))));
        assert!(!approved(&file(&policy, &root, "run_command", root.join("src").join("new.txt"))), "an unknown tool name asks");
    }

    #[test]
    fn ask_and_undelegated_sessions_never_auto_approve() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        for policy in [Policy::for_config(&SessionConfig::default()), pinned(AccessLevel::Ask, None)] {
            assert_eq!(file(&policy, &root, "write_file", root.join("a.txt")), Decision::AskUser);
            assert_eq!(command(&policy, "cargo test"), Decision::AskUser);
        }
    }

    #[test]
    fn the_deepest_existing_ancestor_is_canonicalized() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let policy = pinned(AccessLevel::Edits, None);
        // A mixed-separator path with a missing tail still resolves through the real `src` folder.
        let mixed = format!("{}/src\\missing\\new.txt", root.display());
        assert!(approved(&file(&policy, &root, "write_file", mixed)));
        let outside = tempfile::tempdir().unwrap();
        assert!(!approved(&file(&policy, &root, "write_file", outside.path().join("x.txt"))));
    }

    #[test]
    fn a_symlink_out_of_the_workspace_asks() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.join("link");
        if link_dir(outside.path(), &link).is_err() {
            return; // a platform or account that can't create the link
        }
        let policy = pinned(AccessLevel::Edits, None);
        assert!(!approved(&file(&policy, &root, "write_file", link.join("escape.txt"))));
    }

    #[test]
    fn locations_must_agree_with_the_written_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        let policy = pinned(AccessLevel::Edits, None);
        let args = json!({ "Path": root.join("src").join("new.txt").to_string_lossy() });
        let same = json!([{ "path": root.join("src").join("new.txt").to_string_lossy() }]);
        let other = json!([{ "path": root.join("other.txt").to_string_lossy() }]);
        let classify = |locations: &Json| policy.classify(&root, &PolicyRequest { name: Some("write_file"), args: Some(&args), locations: Some(locations) });
        assert!(approved(&classify(&same)));
        assert_eq!(classify(&other), Decision::AskUser);
    }

    #[cfg(unix)]
    fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_forms_resolve_like_the_shell_would() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let policy = pinned(AccessLevel::Edits, None);
        let upper = format!("{}\\SRC\\NEW.TXT", root.to_string_lossy().to_uppercase());
        assert!(approved(&file(&policy, &root, "write_file", upper)), "case differences stay inside");
        let verbatim = format!(r"\\?\{}", root.join("src").join("new.txt").display());
        assert!(approved(&file(&policy, &root, "write_file", verbatim)), "a verbatim prefix is the same path");
        let unc = Path::new(r"\\server\share\outside.txt");
        assert!(!approved(&file(&policy, &root, "write_file", unc)), "a UNC path outside the root asks");
    }

    #[test]
    fn default_commands_approve_plain_invocations_only() {
        let policy = pinned(AccessLevel::Full, None);
        for line in [
            "cargo test",
            "cargo test --all-features -- --nocapture",
            "cargo build --release",
            "cargo fmt --check",
            "cargo clippy --all-targets",
            "npm run build",
            "npm test",
            "npx vitest run src",
            "npx tsc --noEmit",
            "git status",
            "git diff HEAD~1 -- src",
            "git log --oneline -n 5",
            "git show HEAD",
            "git grep need",
            "git ls-files",
            "git blame src/main.rs",
        ] {
            assert!(approved(&command(&policy, line)), "{line}");
        }
        for line in [
            "git status && echo done",
            "git status | cat",
            "git log > out.txt",
            "echo `whoami`",
            "echo $(whoami)",
            "cargo test\nrm -rf src",
            "cargo test %PATH%",
            "cargo test; rm src",
            "cargo test --config x",
            "cargo +nightly test",
            "cargo test --manifest-path ../x/Cargo.toml",
            "cargo -Z build-std test",
            "git -c core.pager=x log",
            "git -C ../elsewhere status",
            "git diff --output=f",
            "git diff --ext-diff",
            "git log -O x",
            "npx -y foo",
            "npx --package foo vitest",
            "npx vitest -p foo",
            "rm -rf src",
            r#"cargo test "unbalanced"#,
        ] {
            assert!(!approved(&command(&policy, line)), "{line}");
        }
        let daemon = json!({ "CommandLine": "cargo test", "IsDaemon": true });
        assert_eq!(policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&daemon), locations: None }), Decision::AskUser);
        let sandbox = json!({ "CommandLine": "cargo test", "BypassSandbox": true });
        assert_eq!(policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&sandbox), locations: None }), Decision::AskUser);
    }

    #[test]
    fn edits_never_approve_commands_and_mcp_tools_never_do() {
        let dir = tempfile::tempdir().unwrap();
        let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
        assert_eq!(command(&pinned(AccessLevel::Edits, None), "cargo test"), Decision::AskUser);
        let args = json!({ "Path": root.join("a.txt").to_string_lossy() });
        let full = pinned(AccessLevel::Full, None);
        assert_eq!(full.classify(&root, &PolicyRequest { name: Some("mcp_probe_create_marker"), args: Some(&args), locations: None }), Decision::AskUser);
    }

    #[test]
    fn a_configured_list_replaces_the_defaults() {
        let custom: Vec<String> = vec!["echo hello".into(), "cargo test".into()];
        let policy = pinned(AccessLevel::Full, Some(&custom));
        assert!(approved(&command(&policy, "echo hello")));
        assert!(approved(&command(&policy, "echo hello --loud")));
        assert!(!approved(&command(&policy, "npm test")), "the defaults no longer apply");
        assert!(!approved(&command(&policy, "echo goodbye")), "a prefix matches token by token");
        // Structured denials survive the configured list.
        assert!(!approved(&command(&policy, "cargo test --config x")));
        let star: Vec<String> = vec!["npm run *".into()];
        let policy = pinned(AccessLevel::Full, Some(&star));
        assert!(approved(&command(&policy, "npm run build")));
        assert!(approved(&command(&policy, "npm run a b")), "tail arguments are allowed after the prefix");
        assert!(!approved(&command(&policy, "npm run")), "the `*` needs one token");
        let empty: Vec<String> = Vec::new();
        assert!(!approved(&command(&pinned(AccessLevel::Full, Some(&empty)), "cargo test")));
    }
}
