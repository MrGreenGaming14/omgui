//! The app-side answer to a delegated Antigravity child's permission requests (#842).
//!
//! `agy` still asks before every action (`toolPermission: strict`); this module decides which of those
//! requests the app may answer itself. Read-only answers safe workspace reads and refuses other tools.
//!
//! Access is a user grant, not a sandbox:
//!
//! - `Edits` auto-approves file reads and writes whose pathname resolves inside the child's own
//!   working directory. That check is pathname based, so a process already running in the workspace can
//!   still swap a path between the app's check and `agy`'s use. Nothing else runs without an approval.
//! - `Full` is the user's explicit grant to run the repository's own build and test code (cargo build
//!   scripts and tests, npm scripts) with the user's OS privileges. The allow list narrows which
//!   commands start unattended; it does not sandbox them.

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

/// Git options that write or run code outside the workspace. Long options also match git's unambiguous
/// abbreviations (from two characters after `--`: `--ou`, `--ex`, `--no-ind`, …), which git accepts.
const GIT_DENIED: &[&str] = &[
    "--output",
    "--ext-diff",
    "--open-files-in-pager",
    "--no-index",
    "--textconv",
    "--config-env",
    "--contents",
];

/// The only git subcommands a delegated child may run unattended.
const GIT_READ_ONLY: &[&str] = &["status", "diff", "log", "show", "grep", "ls-files", "blame"];

/// `npx` runners that are normally already installed in a project's `node_modules`.
const NPX_RUNNERS: &[&str] = &["vitest", "jest", "eslint", "tsc"];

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
    Deny { rule: &'static str, reason: &'static str },
    /// The request goes to the user, as every request did before #842.
    AskUser,
}

#[derive(Clone, Debug)]
enum Part {
    Literal(String),
    Any,
}

/// One configured command prefix: the normalized program name and the tokens that must follow it.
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

/// The delegated access level and the command prefixes the user allowed for this child.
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
            rules: if config.delegated_access == Some(AccessLevel::Full) { patterns(config.delegated_commands.as_deref()) } else { Vec::new() },
        }
    }

    /// Decides one request against `root`, the child's own working directory.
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

    /// Whether the file request addresses a plain path inside the workspace, outside `.git` and `.agents`,
    /// with no alias, short name or hard link that makes the pathname mean something else.
    fn file(&self, root: &Path, request: &PolicyRequest<'_>) -> Option<()> {
        let path = request.args?.get("Path")?.as_str()?;
        let raw = Path::new(path);
        // Remote and device forms are refused by syntax, before any canonicalize, metadata or exists call.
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

/// The executable name rules and structured denials both see: no directory, no case on Windows, and no
/// script/executable suffix. `None` refuses any program the shell could resolve elsewhere (a relative or
/// absolute path), so `C:\x\cargo test` and `./cargo test` ask instead of slipping past the denials.
fn program(token: &str) -> Option<String> {
    if token.is_empty() || token.contains('/') || token.contains('\\') {
        return None;
    }
    // A drive-qualified name (`C:cargo`) resolves through the shell context, not the bare command.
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

/// Characters that start another command, expand a variable, redirect, splat or comment in the shells
/// `agy` uses (Windows PowerShell and POSIX shells).
fn breakout(c: char) -> bool {
    matches!(c, ';' | '&' | '|' | '<' | '>' | '`' | '$' | '(' | ')' | '{' | '}' | '\n' | '\r' | '%' | '@' | '#')
}

/// Shell or PowerShell syntax that changes what a token means: parameter values (`-Path:C:\x`),
/// `-EncodedCommand`/`-enc`, and unicode quote or dash look-alikes. Anything odd goes to Ask.
fn suspicious(tokens: &[String]) -> bool {
    tokens.iter().any(|token| {
        let lower = token.to_ascii_lowercase();
        (token.starts_with('-') && token.contains(':'))
            || lower == "-enc"
            || lower.starts_with("-enc:")
            || lower == "-encodedcommand"
            || lower.starts_with("-encodedcommand:")
            // Shell globs and home expansion would let one token name a set of paths elsewhere.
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

/// The configured prefixes, or the defaults when the user set none. A malformed pattern is dropped: it
/// can then never match, which fails closed without refusing the whole session.
fn patterns(commands: Option<&[String]>) -> Vec<Rule> {
    match commands {
        None => DEFAULT_COMMANDS.iter().filter_map(|command| Rule::new(command)).collect(),
        Some(commands) => commands.iter().filter_map(|command| Rule::new(command)).collect(),
    }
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

/// Whether `token` is `name` or `name=value`.
fn flag(token: &str, name: &str) -> bool {
    token == name || token.strip_prefix(name).is_some_and(|rest| rest.starts_with('='))
}

/// Structured denials for the program's own flags, applied whatever allow-list rule matched.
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
        // `npx` may still download a runner that isn't installed; no flag this policy can add would change
        // that without rewriting the command, so the container stays at Ask for anything unusual.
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

/// A git long option, or any abbreviation of one, that is on the denied list.
fn denied_long(token: &str) -> bool {
    let name = token.split_once('=').map_or(token, |(name, _)| name);
    name.starts_with("--") && name.len() >= 4 && GIT_DENIED.iter().any(|denied| denied.starts_with(name))
}

/// A git operand, or the value of a `--option=value`, that names a path outside the workspace: absolute
/// (`/…`, `C:…`, `\\…`) or climbing with a `..` component.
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

/// Resolves `path` under `root`, following links in its deepest existing ancestor. `None` when the path is
/// relative, can't be resolved, or lands outside the workspace.
fn resolve_inside(root: &Path, path: &Path) -> Option<PathBuf> {
    // Do not collapse `..`: resolving it before a symlink can check a different file from the one agy opens.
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

/// Whether the path sits in a `.git` or `.agents` folder of the workspace; `agy` runs `.agents` files itself.
fn protected(target: &Path, root: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else { return true };
    relative.components().any(|component| matches!(component, Component::Normal(name)
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")))
}

/// A remote or device pathname form the app must not even probe: UNC (`\\server`, `//server`), device
/// namespaces (`\\.\`, `\\?\UNC\`, any `\\?\` other than a plain drive form). Checked on the text alone,
/// before any canonicalize, metadata or exists call.
fn remote(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let Some(rest) = text.strip_prefix("\\\\") else { return false };
    let Some(inner) = rest.strip_prefix("?\\") else { return true };
    let bytes = inner.as_bytes();
    !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
}

/// A Windows pathname form that aliases a different file: alternate data streams, trailing dots or spaces,
/// reserved device names, or a device-namespace prefix other than a plain `\\?\C:\…`.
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

/// Whether a component looks like an 8.3 short name (`PROGRA~1`) that canonicalization did not expand.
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

/// Whether an existing file has more than one hard link, so writing it changes a file elsewhere too.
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
    // A file that exists but can't be opened for information can't be ruled out as a hard link.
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
