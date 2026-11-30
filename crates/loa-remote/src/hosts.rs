//! Remote hosts: config entries resolved hop by hop with `ssh -G`, and limits checked before a byte is sent.

use loa_util::RwLockExt;
use loa_util::error::{Errc, Error, Result, fail};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::RwLock;

use loa_settings::app::RemoteHost;

use loa_util::exec::NoWindow;
use crate::audit::Action;

/// Which `ssh-agent` socket authenticates a hop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentSocket {
    /// The socket the app was given (normally `SSH_AUTH_SOCK`).
    #[default]
    Default,
    Path(PathBuf),
    /// `IdentityAgent none`: no way to authenticate.
    Disabled,
}

/// One SSH hop: where to connect and as whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub agent: AgentSocket,
}

/// A host the agent can reach; `jumps` are ProxyJump hops in connection order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub target: Endpoint,
    pub jumps: Vec<Endpoint>,
    pub limits: HostLimits,
}

impl Host {
    /// Every hop, jumps first, the target last.
    pub fn hops(&self) -> impl Iterator<Item = &Endpoint> {
        self.jumps.iter().chain(std::iter::once(&self.target))
    }
}

/// The resolved Remote hosts, by name.
#[derive(Debug, Default)]
pub struct HostRegistry(RwLock<BTreeMap<String, Host>>);

impl HostRegistry {
    /// Replaces the whole list, e.g. after the config changed.
    pub fn replace_all(&self, hosts: impl IntoIterator<Item = Host>) {
        *self.0.write_ok() = hosts.into_iter().map(|h| (h.name.clone(), h)).collect();
    }

    pub fn get(&self, name: &str) -> Option<Host> {
        self.0.read_ok().get(name).cloned()
    }
}

/// What the agent may do on one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostLimits {
    /// Absolute path prefixes files must sit under; empty allows no file access, `/` every path.
    pub allowed_paths: Vec<String>,
    /// Refuse writes, edits and commands.
    pub read_only: bool,
    /// Whether `remote_bash` may run at all.
    pub commands: bool,
    /// Writes, edits and commands run without asking.
    pub auto_approve: bool,
}

impl Default for HostLimits {
    fn default() -> Self {
        Self { allowed_paths: Vec::new(), read_only: false, commands: true, auto_approve: false }
    }
}

pub(crate) fn refused(why: impl std::fmt::Display) -> Error {
    Error::new(Errc::PermissionDenied, format!("refused by host limits: {why}"))
}

impl HostLimits {
    pub(crate) fn check_action(&self, action: Action) -> Result<()> {
        if self.read_only && action.mutates() {
            return Err(refused(format!("host is read only; {action} refused")));
        }
        if action == Action::Command && !self.commands {
            return Err(refused("commands are not allowed on this host"));
        }
        Ok(())
    }

    pub(crate) fn check_path(&self, normalized: &str) -> Result<()> {
        if self.allowed_paths.is_empty() {
            return Err(refused(format!("{normalized} refused: no paths are allowed on this host")));
        }
        if self.prefixes().iter().any(|p| within(normalized, p)) {
            return Ok(());
        }
        Err(refused(format!("{normalized} is outside the allowed paths ({})", self.allowed_paths.join(", "))))
    }

    /// The allowed prefixes, normalized; relative ones are dropped so they never allow anything.
    pub(crate) fn prefixes(&self) -> Vec<String> {
        self.allowed_paths.iter().filter_map(|p| normalize(p).ok()).collect()
    }

    /// Whether `/` is allowed, so no path (or symlink) can escape.
    pub(crate) fn allows_every_path(&self) -> bool {
        self.prefixes().iter().any(|p| p == "/")
    }
}

/// Lexically normalizes an absolute POSIX path (`//`, `.`, `..` never above `/`); refuses relative paths and NUL.
pub(crate) fn normalize(path: &str) -> Result<String> {
    if path.contains('\0') {
        return Err(refused("path contains a NUL byte"));
    }
    if !path.starts_with('/') {
        return Err(refused(format!("path `{path}` is not absolute")));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            p => parts.push(p),
        }
    }
    Ok(if parts.is_empty() { "/".to_owned() } else { parts.iter().map(|p| format!("/{p}")).collect() })
}

pub(crate) fn within(path: &str, prefix: &str) -> bool {
    prefix == "/" || path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn split(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(0) => ("/", &path[1..]),
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("/", path),
    }
}

const MAX_JUMPS: usize = 16;

/// `ssh -G -F <config>`: the user's OpenSSH client evaluates the config, `Match` blocks included.
#[derive(Clone, Debug)]
pub struct OpenSshCli {
    pub program: PathBuf,
    pub config: PathBuf,
}

impl OpenSshCli {
    pub fn new(config: PathBuf) -> Self {
        Self { program: PathBuf::from("ssh"), config }
    }

    /// The config's concrete `Host` aliases.
    pub fn aliases(&self) -> Vec<String> {
        loa_util::ssh::aliases(&self.config)
    }

    /// Resolves one hop the way `ssh [-l user] [-p port] host` would.
    pub fn lookup(&self, host: &str, user: Option<&str>, port: Option<u16>) -> Result<ResolvedHost> {
        let config = if self.config.is_file() { self.config.display().to_string() } else { "none".to_owned() };
        let mut args = vec!["-F".to_owned(), config];
        args.extend(user.into_iter().flat_map(|u| ["-l".to_owned(), u.to_owned()]));
        args.extend(port.into_iter().flat_map(|p| ["-p".to_owned(), p.to_string()]));
        let output = std::process::Command::new(&self.program).no_window().arg("-G").args(&args).arg("--").arg(host).output();
        let output = output.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::new(
                Errc::NotFound,
                format!("no OpenSSH client found (`{}` is not installed or not on PATH); install OpenSSH to use Remote hosts", self.program.display()),
            ),
            _ => Error::new(Errc::InvalidArgument, format!("resolving {host}: {e}")),
        })?;
        if !output.status.success() {
            return fail(Errc::InvalidArgument, format!("resolving {host}: ssh -G: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        let resolved = ResolvedHost::parse(&String::from_utf8_lossy(&output.stdout));
        if resolved.hostname.is_empty() || resolved.port == 0 {
            return fail(Errc::InvalidArgument, format!("resolving {host}: ssh -G printed no hostname or port"));
        }
        Ok(resolved)
    }
}

/// What `ssh -G` reports for one host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedHost {
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub proxy_jump: Option<String>,
    pub identity_agent: Option<String>,
}

impl ResolvedHost {
    /// Parses `ssh -G` output (`key value` lines); `none` means unset.
    fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.trim().split_once(' ')) {
            let set = (!value.eq_ignore_ascii_case("none")).then(|| value.to_owned());
            match key {
                "hostname" => out.hostname = value.to_owned(),
                "user" => out.user = value.to_owned(),
                "port" => out.port = value.parse().unwrap_or(0),
                "proxyjump" => out.proxy_jump = set,
                "identityagent" => out.identity_agent = set,
                _ => {}
            }
        }
        out
    }
}

/// Every entry as a [`Host`] (the entry's own user, port and ProxyJump win), and the names that failed.
pub fn load(entries: &BTreeMap<String, RemoteHost>, ssh: &OpenSshCli) -> (Vec<Host>, Vec<(String, Error)>) {
    let (mut hosts, mut failed) = (Vec::new(), Vec::new());
    for (name, entry) in entries {
        let limits = HostLimits {
            allowed_paths: entry.allowed_paths.clone(),
            read_only: entry.read_only,
            commands: entry.commands,
            auto_approve: entry.auto_approve,
        };
        match chain(ssh, &entry.host, entry.user.as_deref(), entry.port, entry.proxy_jump.as_deref(), &mut Vec::new()) {
            Ok((target, jumps)) => hosts.push(Host { name: name.clone(), target, jumps, limits }),
            Err(e) => failed.push((name.clone(), e)),
        }
    }
    (hosts, failed)
}

/// Adds every alias `entries` doesn't have yet, read only with no paths or commands; returns the names added.
pub fn import_aliases(entries: &mut BTreeMap<String, RemoteHost>, ssh: &OpenSshCli) -> Vec<String> {
    let added: Vec<String> = ssh.aliases().into_iter().filter(|alias| !entries.contains_key(alias)).collect();
    entries.extend(added.iter().map(|alias| {
        let entry = RemoteHost {
            host: alias.clone(),
            user: None,
            port: None,
            proxy_jump: None,
            allowed_paths: Vec::new(),
            read_only: true,
            commands: false,
            auto_approve: false,
        };
        (alias.clone(), entry)
    }));
    added
}

/// Resolves `host` and its ProxyJump list: the first jump recursively, the others as given.
fn chain(ssh: &OpenSshCli, host: &str, user: Option<&str>, port: Option<u16>, jump: Option<&str>, stack: &mut Vec<String>) -> Result<(Endpoint, Vec<Endpoint>)> {
    let key = host.to_ascii_lowercase();
    if stack.contains(&key) {
        return fail(Errc::InvalidArgument, format!("ProxyJump chain for `{}` loops back on itself", stack[0]));
    }
    let too_deep = |name: &str| fail(Errc::InvalidArgument, format!("ProxyJump chain for `{name}` is deeper than {MAX_JUMPS} hops"));
    if stack.len() > MAX_JUMPS {
        return too_deep(&stack[0]);
    }
    let resolved = ssh.lookup(host, user, port)?;
    let list = jump.map(str::to_owned).or_else(|| resolved.proxy_jump.clone()).filter(|l| !l.eq_ignore_ascii_case("none"));
    let mut jumps = Vec::new();
    for (i, spec) in list.iter().flat_map(|l| l.split(',')).enumerate() {
        let (h, u, p) = parse_jump(spec.trim()).map_err(|message| Error::new(Errc::InvalidArgument, format!("resolving {host}: {message}")))?;
        if i == 0 {
            stack.push(key.clone());
            let (first, before) = chain(ssh, &h, u.as_deref(), p, None, stack)?;
            stack.pop();
            jumps.extend(before);
            jumps.push(first);
        } else {
            jumps.push(endpoint(&h, ssh.lookup(&h, u.as_deref(), p)?));
        }
    }
    if jumps.len() > MAX_JUMPS {
        return too_deep(host);
    }
    Ok((endpoint(host, resolved), jumps))
}

fn endpoint(alias: &str, r: ResolvedHost) -> Endpoint {
    let agent = match r.identity_agent.as_deref() {
        None | Some("SSH_AUTH_SOCK" | "$SSH_AUTH_SOCK") => AgentSocket::Default,
        Some(v) if v.eq_ignore_ascii_case("none") => AgentSocket::Disabled,
        Some(v) => AgentSocket::Path(match v.strip_prefix("~/").or_else(|| v.strip_prefix(r"~\").filter(|_| cfg!(windows))) {
            Some(rest) => loa_util::fs::home().unwrap_or_default().join(rest),
            None => PathBuf::from(v),
        }),
    };
    Endpoint { alias: alias.to_owned(), hostname: r.hostname, port: r.port, user: r.user, agent }
}

/// `[ssh://][user@]host[:port]`, IPv6 hosts in brackets.
fn parse_jump(spec: &str) -> std::result::Result<(String, Option<String>, Option<u16>), String> {
    let bad = |what: &str| format!("ProxyJump `{spec}`: {what}");
    let s = spec.strip_prefix("ssh://").unwrap_or(spec);
    let (user, hostport) = s.rsplit_once('@').map_or((None, s), |(u, h)| (Some(u.to_owned()), h));
    let (host, port) = match hostport.strip_prefix('[') {
        Some(rest) => match rest.split_once(']').ok_or_else(|| bad("missing `]`"))? {
            (host, "") => (host, None),
            (host, after) => (host, Some(after.strip_prefix(':').ok_or_else(|| bad("junk after `]`"))?)),
        },
        None => match hostport.split_once(':') {
            Some((h, p)) if !p.contains(':') => (h, Some(p)),
            _ => (hostport, None),
        },
    };
    if host.is_empty() {
        return Err(bad("empty host"));
    }
    let port = port.map(|p| p.parse::<u16>().ok().filter(|&p| p != 0).ok_or_else(|| bad("bad port"))).transpose()?;
    Ok((host.to_owned(), user, port))
}
