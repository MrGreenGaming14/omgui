use omgui_util::RwLockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use omgui_settings::app::RemoteHost;

use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track};
use crate::audit::Action;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AgentSocket {
    #[default]
    Default,
    Path(PathBuf),
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub alias: String,
    pub hostname: String,
    pub port: u16,
    pub user: String,
    pub agent: AgentSocket,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub target: Endpoint,
    pub jumps: Vec<Endpoint>,
    pub entry: RemoteHost,
}

impl Host {
    pub fn hops(&self) -> impl Iterator<Item = &Endpoint> {
        self.jumps.iter().chain(std::iter::once(&self.target))
    }
}

#[derive(Debug)]
struct Entry {
    host: Host,
    /// Stable only while this exact host entry remains continuously configured.
    generation: u64,
}

#[derive(Debug, Default)]
pub struct HostRegistry(RwLock<BTreeMap<String, Entry>>, AtomicU64);

impl HostRegistry {
    pub fn replace_all(&self, hosts: impl IntoIterator<Item = Host>) {
        let mut current = self.0.write_ok();
        let mut updated = BTreeMap::new();
        for host in hosts {
            let generation = match current.get(&host.name) {
                Some(entry) if entry.host == host => entry.generation,
                _ => self.1.fetch_add(1, Ordering::Relaxed) + 1,
            };
            updated.insert(host.name.clone(), Entry { host, generation });
        }
        *current = updated;
    }

    pub fn get(&self, name: &str) -> Option<Host> {
        self.0.read_ok().get(name).map(|entry| entry.host.clone())
    }

    /// The host plus a generation that changes whenever this entry is removed, replaced or
    /// its policy changes, even if an identical entry is later re-added.
    pub(crate) fn snapshot(&self, name: &str) -> Option<(Host, u64)> {
        self.0.read_ok().get(name).map(|entry| (entry.host.clone(), entry.generation))
    }
}

pub(crate) fn refused(why: impl std::fmt::Display) -> Error {
    Error::new(Errc::PermissionDenied, format!("refused by host limits: {why}"))
}

pub(crate) trait Limits {
    fn check_action(&self, action: Action) -> Result<()>;
    fn check_path(&self, normalized: &str) -> Result<Vec<String>>;
}

impl Limits for RemoteHost {
    fn check_action(&self, action: Action) -> Result<()> {
        if self.read_only && action.mutates() {
            return Err(refused(format!("host is read only; {action} refused")));
        }
        if action == Action::Command && !self.commands {
            return Err(refused("commands are not allowed on this host"));
        }
        Ok(())
    }

    fn check_path(&self, normalized: &str) -> Result<Vec<String>> {
        if self.allowed_paths.is_empty() {
            return Err(refused(format!("{normalized} refused: no paths are allowed on this host")));
        }
        let prefixes: Vec<_> = self.allowed_paths.iter().filter_map(|p| normalize(p).ok()).collect();
        if prefixes.iter().any(|p| within(normalized, p)) {
            return Ok(prefixes);
        }
        Err(refused(format!("{normalized} is outside the allowed paths ({})", self.allowed_paths.join(", "))))
    }
}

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

#[derive(Clone, Debug)]
pub struct OpenSshCli {
    pub program: PathBuf,
    pub config: PathBuf,
}

impl OpenSshCli {
    pub fn new(config: PathBuf) -> Self {
        Self { program: PathBuf::from("ssh"), config }
    }

    pub fn aliases(&self) -> Vec<String> {
        omgui_util::ssh::aliases(&self.config)
    }

    pub fn lookup(&self, host: &str, user: Option<&str>, port: Option<u16>) -> Result<ResolvedHost> {
        let config = if self.config.is_file() { self.config.display().to_string() } else { "none".to_owned() };
        let mut args = vec!["-F".to_owned(), config];
        args.extend(user.into_iter().flat_map(|u| ["-l".to_owned(), u.to_owned()]));
        args.extend(port.into_iter().flat_map(|p| ["-p".to_owned(), p.to_string()]));
        let mut command = std::process::Command::new(&self.program);
        command.no_window().arg("-G").args(&args).arg("--").arg(host);
        let command = track(&mut command, Owner::Job("OpenSSH configuration".into()))?;
        let output = command.output();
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedHost {
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub proxy_jump: Option<String>,
    pub identity_agent: Option<String>,
}

impl ResolvedHost {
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

pub fn load(entries: &BTreeMap<String, RemoteHost>, ssh: &OpenSshCli) -> (Vec<Host>, Vec<(String, Error)>) {
    let (mut hosts, mut failed) = (Vec::new(), Vec::new());
    for (name, entry) in entries {
        match chain(ssh, &entry.host, entry.user.as_deref(), entry.port, entry.proxy_jump.as_deref(), &mut Vec::new()) {
            Ok((target, jumps)) => hosts.push(Host { name: name.clone(), target, jumps, entry: entry.clone() }),
            Err(e) => failed.push((name.clone(), e)),
        }
    }
    (hosts, failed)
}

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
            Some(rest) => omgui_util::fs::home().unwrap_or_default().join(rest),
            None => PathBuf::from(v),
        }),
    };
    Endpoint { alias: alias.to_owned(), hostname: r.hostname, port: r.port, user: r.user, agent }
}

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
