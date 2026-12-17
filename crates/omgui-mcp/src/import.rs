use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use omgui_contracts_account::McpTransport;

use crate::spec::ServerSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum App {
    Claude,
    Cursor,
    Codex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub app: App,
    pub path: PathBuf,
    pub project: Option<PathBuf>,
}

impl Source {
    fn read(&self) -> Result<Vec<Found>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            read => read.map_err(|e| format!("reading {}: {e}", self.path.display()))?,
        };
        let root = self.parse(&text).map_err(|e| format!("parsing {}: {e}", self.path.display()))?;
        let key = if self.app == App::Codex { "mcp_servers" } else { "mcpServers" };
        let local = self.project.as_ref().map(|project| &root["projects"][project.to_string_lossy().as_ref()]);
        let mut found = Vec::new();
        for scope in std::iter::once(&root).chain(local) {
            let Some(servers) = scope[key].as_object() else { continue };
            let mut entries: Vec<_> = servers.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            found.extend(entries.into_iter().map(|(name, entry)| Found { app: self.app, file: self.path.clone(), name: name.clone(), spec: entry_spec(name, entry) }));
        }
        Ok(found)
    }

    fn parse(&self, text: &str) -> Result<Value, String> {
        if self.app == App::Codex {
            let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
            serde_json::to_value(table).map_err(|e| e.to_string())
        } else {
            serde_json::from_str(text).map_err(|e| e.to_string())
        }
    }
}

fn string(entry: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match entry.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("`{key}` isn't a string")),
    }
}

fn strings(entry: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match entry.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(|item| item.as_str().map(str::to_owned).ok_or_else(|| format!("`{key}` holds a non string"))).collect(),
        Some(_) => Err(format!("`{key}` isn't a list")),
    }
}

fn strings_map(entry: &Map<String, Value>, key: &str) -> Result<BTreeMap<String, String>, String> {
    let scalar = |(name, value): (&String, &Value)| match value {
        Value::String(text) => Ok((name.clone(), text.clone())),
        Value::Number(_) | Value::Bool(_) => Ok((name.clone(), value.to_string())),
        _ => Err(format!("`{key}.{name}` isn't a string")),
    };
    match entry.get(key) {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(items)) => items.iter().map(scalar).collect(),
        Some(_) => Err(format!("`{key}` isn't a map")),
    }
}

fn entry_spec(name: &str, entry: &Value) -> Result<ServerSpec, String> {
    let entry = entry.as_object().ok_or("the entry isn't an object")?;
    let kind = string(entry, "type")?;
    let http = matches!(kind.as_deref(), Some("http" | "streamable-http" | "streamableHttp"));
    match kind.as_deref() {
        Some("sse") => return Err("SSE servers aren't supported, only streamable HTTP".into()),
        Some(kind) if kind != "stdio" && !http => return Err(format!("transport `{kind}` isn't supported")),
        _ => {}
    }
    if entry.get("envFile").is_some_and(|v| !v.is_null()) {
        return Err("`envFile` isn't supported".into());
    }
    if let Some(var) = string(entry, "bearer_token_env_var")? {
        return Err(format!("the bearer token comes from the environment variable `{var}`, which isn't supported"));
    }
    if !strings_map(entry, "env_http_headers")?.is_empty() {
        return Err("headers taken from environment variables (`env_http_headers`) aren't supported".into());
    }
    if string(entry, "cwd")?.is_some() {
        return Err("a working directory (`cwd`) isn't supported".into());
    }
    let transport = match (string(entry, "command")?, string(entry, "url")?) {
        (Some(command), _) if !http => McpTransport::Stdio { command, args: strings(entry, "args")?, env: strings_map(entry, "env")? },
        (_, Some(url)) => {
            let mut headers = strings_map(entry, "headers")?;
            headers.extend(strings_map(entry, "http_headers")?);
            if let Some(token) = string(entry, "bearer_token")? {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            }
            McpTransport::Http { url, headers }
        }
        _ => return Err("the entry needs a `command` or a `url`".into()),
    };
    let flag = |key: &str| entry.get(key).and_then(Value::as_bool);
    let spec = ServerSpec { name: name.to_owned(), enabled: flag("enabled").unwrap_or(true) && !flag("disabled").unwrap_or(false), transport };
    spec.validate().map_err(|e| e.message)?;
    Ok(spec)
}

pub fn defaults(home: &Path, project: Option<&Path>) -> Vec<Source> {
    let source = |app, path: PathBuf, project: Option<&Path>| Source { app, path, project: project.map(Path::to_path_buf) };
    let mut files = vec![source(App::Claude, home.join(".claude.json"), project)];
    if let Some(project) = project {
        files.push(source(App::Claude, project.join(".mcp.json"), None));
    }
    files.push(source(App::Cursor, home.join(".cursor/mcp.json"), None));
    if let Some(project) = project {
        files.push(source(App::Cursor, project.join(".cursor/mcp.json"), None));
    }
    files.push(source(App::Codex, home.join(".codex/config.toml"), None));
    files
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub app: App,
    pub file: PathBuf,
    pub name: String,
    pub spec: Result<ServerSpec, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Imported(ServerSpec),
    Duplicate { existing: String },
    Unsupported { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    pub app: App,
    pub file: PathBuf,
    pub name: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub file: PathBuf,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub entries: Vec<ImportEntry>,
}

impl ImportReport {
    pub fn imported(&self) -> impl Iterator<Item = &ServerSpec> {
        self.entries.iter().filter_map(|entry| if let Outcome::Imported(spec) = &entry.outcome { Some(spec) } else { None })
    }
}

pub fn plan_found(existing: &[ServerSpec], found: impl IntoIterator<Item = Found>) -> ImportReport {
    let mut known = existing.to_vec();
    let entries = found.into_iter().map(|Found { app, file, name, spec }| {
        let outcome = match spec {
            Err(reason) => Outcome::Unsupported { reason },
            Ok(spec) => match known.iter().find(|other| other.same_server(&spec) || other.name == spec.name) {
                Some(other) => Outcome::Duplicate { existing: other.name.clone() },
                None => {
                    known.push(spec.clone());
                    Outcome::Imported(spec)
                }
            },
        };
        ImportEntry { app, file, name, outcome }
    });
    ImportReport { entries: entries.collect() }
}

pub fn scan(files: &[Source]) -> (Vec<Found>, Vec<FileError>) {
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    for file in files {
        match file.read() {
            Ok(entries) => found.extend(entries),
            Err(message) => errors.push(FileError { file: file.path.clone(), message }),
        }
    }
    (found, errors)
}
