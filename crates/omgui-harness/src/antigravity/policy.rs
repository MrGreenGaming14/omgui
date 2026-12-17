use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::SessionConfig;
use serde_json::Value as Json;
use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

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

const GIT_DENIED: &[&str] = &[
    "--output",
    "--ext-diff",
    "--open-files-in-pager",
    "--no-index",
    "--textconv",
    "--config-env",
    "--contents",
];

const GIT_READ_ONLY: &[&str] = &["status", "diff", "log", "show", "grep", "ls-files", "blame"];

const NPX_RUNNERS: &[&str] = &["vitest", "jest", "eslint", "tsc"];

pub(crate) struct PolicyRequest<'a> {
    pub name: Option<&'a str>,
    pub args: Option<&'a Json>,
    pub locations: Option<&'a Json>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Approve { rule: &'static str, reason: String },
    Deny { rule: &'static str, reason: &'static str },
    AskUser,
}

#[derive(Clone, Debug)]
enum Part {
    Literal(String),
    Any,
}

#[derive(Clone, Debug)]
struct Rule {
    program: String,
    rest: Vec<Part>,
}

impl Rule {
    fn new(pattern: &str) -> Option<Self> {
        let tokens = tokens(pattern)?;
        let (first, rest) = tokens.split_first()?;
        Some(Self {
            program: program(first)?,
            rest: rest.iter().map(|token| if token == "*" { Part::Any } else { Part::Literal(token.clone()) }).collect(),
        })
    }

    fn matches(&self, program: &str, tail: &[String]) -> bool {
        self.program == program && !self.rest.is_empty() && self.rest.len() <= tail.len()
            && self.rest.iter().zip(tail).all(|(part, token)| match part {
                Part::Any => true,
                Part::Literal(literal) => literal == token,
            })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Policy {
    access: Option<AccessLevel>,
    armed: bool,
    rules: Vec<Rule>,
}

impl Policy {
    pub(crate) fn before_setup(config: &SessionConfig) -> Self {
        Self { access: config.delegated_access.filter(|access| *access == AccessLevel::ReadOnly), ..Self::default() }
    }

    pub(crate) fn is_read_only(&self) -> bool { self.access == Some(AccessLevel::ReadOnly) }

    pub(crate) fn unverified_request(&self) -> Decision {
        if self.is_read_only() {
            Decision::Deny { rule: "read-only-session", reason: "read-only requests need an established session in default mode" }
        } else {
            Decision::AskUser
        }
    }

    pub(crate) fn for_config(config: &SessionConfig) -> Self {
        Self {
            access: config.delegated_access.filter(|access| *access != AccessLevel::Ask),
            armed: true,
            rules: if config.delegated_access == Some(AccessLevel::Full) {
                command_rules(config.delegated_commands.as_deref()).map(|(_, rule)| rule).collect()
            } else { Vec::new() },
        }
    }

    pub(crate) fn classify(&self, root: &Path, request: &PolicyRequest<'_>) -> Decision {
        let Some(access) = self.access else { return Decision::AskUser };
        let name = request.name.unwrap_or_default();
        if access == AccessLevel::ReadOnly {
            if !self.armed { return self.unverified_request(); }
            if name != "read_file" {
                return Decision::Deny { rule: "read-only-tool", reason: "read-only children can only request file reads" };
            }
        }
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

    fn file(&self, root: &Path, request: &PolicyRequest<'_>) -> Option<()> {
        let path = request.args?.get("Path")?.as_str()?;
        let raw = Path::new(path);
        if remote(raw) {
            return None;
        }
        let target = resolve_inside(root, raw)?;
        if protected(&target, root) || aliased(raw) || aliased(&target) || short_names(&target) || hard_linked(&target) {
            return None;
        }
        if let Some(locations) = request.locations.filter(|locations| !locations.is_null()) {
            for location in locations.as_array()? {
                let path = location.get("path")?.as_str()?;
                if remote(Path::new(path)) || resolve_inside(root, Path::new(path)) != Some(target.clone()) {
                    return None;
                }
            }
        }
        Some(())
    }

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
        let Some(first) = tokens.first() else { return Decision::AskUser };
        let Some(executable) = program(first) else { return Decision::AskUser };
        if suspicious(&tokens) || dangerous(&tokens, &executable) {
            return Decision::AskUser;
        }
        if !self.rules.iter().any(|rule| rule.matches(&executable, &tokens[1..])) {
            return Decision::AskUser;
        }
        Decision::Approve { rule: "allow-list", reason: "command matches the delegated allow list".to_owned() }
    }
}

fn program(token: &str) -> Option<String> {
    if token.is_empty() || token.contains('/') || token.contains('\\') {
        return None;
    }
    if token.len() >= 2 && token.as_bytes()[0].is_ascii_alphabetic() && token.as_bytes()[1] == b':' {
        return None;
    }
    let mut name = if cfg!(windows) { token.to_ascii_lowercase() } else { token.to_owned() };
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if name.len() > suffix.len() && name.to_ascii_lowercase().ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    Some(name)
}

fn breakout(c: char) -> bool {
    matches!(c, ';' | '&' | '|' | '<' | '>' | '`' | '$' | '(' | ')' | '{' | '}' | '\n' | '\r' | '%' | '@' | '#')
}

fn suspicious(tokens: &[String]) -> bool {
    tokens.iter().any(|token| {
        let lower = token.to_ascii_lowercase();
        (token.starts_with('-') && token.contains(':'))
            || lower == "-enc"
            || lower.starts_with("-enc:")
            || lower == "-encodedcommand"
            || lower.starts_with("-encodedcommand:")
            || token.contains('*')
            || token.contains('?')
            || token.contains('[')
            || token.starts_with('~')
            || token.chars().any(lookalike)
    })
}

fn lookalike(c: char) -> bool {
    matches!(c, '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}' | '\u{2013}' | '\u{2014}' | '\u{2015}')
}

fn command_rules(commands: Option<&[String]>) -> impl Iterator<Item = (&str, Rule)> {
    DEFAULT_COMMANDS.iter().copied().filter(move |_| commands.is_none())
        .chain(commands.into_iter().flatten().map(String::as_str))
        .filter_map(|command| Rule::new(command).map(|rule| (command, rule)))
}

pub fn append_delegated_tool_rules(prompt: &mut String, access: AccessLevel, commands: Option<&[String]>) {
    prompt.push_str("\n\nAntigravity tool rules:\n\
        - Stay inside the workspace. Use the file viewer to read, `git ls-files` to list, and `git grep -n` to search. Avoid PowerShell cmdlets, `find`, `dir`, and `findstr` for these tasks.\n\
        - Run one command at a time, without pipes, chaining, or redirection.");
    if access != AccessLevel::Full { return; }

    prompt.push_str("\n- Full access command allow list (normal path and argument checks still apply):");
    let mut any = false;
    for (command, _) in command_rules(commands).filter(|(_, rule)| !rule.rest.is_empty()) {
        use std::fmt::Write as _;
        let _ = write!(prompt, "\n  - {command:?}");
        any = true;
    }
    if !any { prompt.push_str(" none."); }
    prompt.push_str("\n- Commands outside this list wait for the user's approval.");
}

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

fn flag(token: &str, name: &str) -> bool {
    token == name || token.strip_prefix(name).is_some_and(|rest| rest.starts_with('='))
}

fn dangerous(tokens: &[String], program: &str) -> bool {
    let any = |pred: &dyn Fn(&str) -> bool| tokens.iter().any(|token| pred(token));
    match program {
        "cargo" => {
            tokens.get(1).is_some_and(|toolchain| toolchain.starts_with('+'))
                || any(&|token| {
                    token == "-Z" || token.starts_with("-Z")
                        || ["--config", "--manifest-path", "--target-dir", "--artifact-dir", "--out-dir"].iter().any(|name| flag(token, name))
                })
        }
        "git" => {
            tokens.get(1).map(String::as_str).is_none_or(|sub| sub.starts_with('-') || !GIT_READ_ONLY.contains(&sub))
                || any(&|token| token == "-o" || token == "-O" || token.starts_with("-c") || denied_long(token))
                || tokens.get(1..).is_some_and(|rest| rest.iter().any(|token| operand_unsafe(token)))
        }
        "npx" => {
            tokens.get(1).is_none_or(|runner| !NPX_RUNNERS.contains(&runner.as_str()))
                || any(&|token| {
                    matches!(token, "-y" | "--yes" | "-p" | "--package" | "-c" | "--call") || token.starts_with("--package=")
                })
        }
        "npm" => any(&|token| {
            matches!(token, "-g" | "--global") || ["--prefix", "--userconfig", "--globalconfig"].iter().any(|name| flag(token, name))
        }),
        _ => false,
    }
}

fn denied_long(token: &str) -> bool {
    let name = token.split_once('=').map_or(token, |(name, _)| name);
    name.starts_with("--") && name.len() >= 4 && GIT_DENIED.iter().any(|denied| denied.starts_with(name))
}

fn operand_unsafe(token: &str) -> bool {
    let value = if let Some(rest) = token.strip_prefix("--") {
        match rest.split_once('=') {
            Some((_, value)) => value,
            None => return false,
        }
    } else if token.starts_with('-') {
        return false;
    } else {
        token
    };
    value.starts_with('/')
        || value.starts_with('\\')
        || (value.len() >= 2 && value.as_bytes()[0].is_ascii_alphabetic() && value.as_bytes()[1] == b':')
        || value.split(['/', '\\']).any(|part| part == "..")
}

fn resolve_inside(root: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let mut missing: Vec<&OsStr> = Vec::new();
    let mut existing = path;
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

fn protected(target: &Path, root: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else { return true };
    relative.components().any(|component| matches!(component, Component::Normal(name)
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")))
}

fn remote(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let Some(rest) = text.strip_prefix("\\\\") else { return false };
    let Some(inner) = rest.strip_prefix("?\\") else { return true };
    let bytes = inner.as_bytes();
    !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
}

#[cfg(windows)]
fn aliased(path: &Path) -> bool {
    use std::path::Prefix;
    path.components().any(|component| match component {
        Component::Prefix(prefix) => !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(_, _)),
        Component::Normal(name) => {
            let text = name.to_string_lossy();
            text.contains(':') || text.ends_with('.') || text.ends_with(' ') || reserved_device(&text)
        }
        _ => false,
    })
}

#[cfg(not(windows))]
fn aliased(_: &Path) -> bool {
    false
}

#[cfg(windows)]
fn short_names(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => {
            let text = name.to_string_lossy();
            text.as_bytes().windows(2).any(|pair| pair[0] == b'~' && pair[1].is_ascii_digit())
        }
        _ => false,
    })
}

#[cfg(not(windows))]
fn short_names(_: &Path) -> bool {
    false
}

#[cfg(windows)]
fn reserved_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let (fourth, fifth) = (chars.next(), chars.next());
    let device = fourth.is_none()
        && (prefix.eq_ignore_ascii_case("CON") || prefix.eq_ignore_ascii_case("NUL") || prefix.eq_ignore_ascii_case("AUX") || prefix.eq_ignore_ascii_case("PRN"));
    let port = fifth.is_none()
        && (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && fourth.is_some_and(|digit| matches!(digit, '1'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'));
    device || port
}

fn hard_linked(target: &Path) -> bool {
    match std::fs::metadata(target) {
        Ok(meta) if meta.is_file() => links(target, &meta) > 1,
        _ => false,
    }
}

#[cfg(unix)]
fn links(_: &Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.nlink()
}

#[cfg(windows)]
fn links(path: &Path, _: &std::fs::Metadata) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let Ok(file) = std::fs::File::open(path) else { return u64::MAX };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return u64::MAX;
    }
    u64::from(info.nNumberOfLinks)
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
