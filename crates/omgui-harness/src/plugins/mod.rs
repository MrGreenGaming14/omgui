mod actions;
#[cfg(feature = "claude")]
mod claude;
mod details;
#[cfg(feature = "omp")]
mod omp;
#[cfg(feature = "opencode")]
mod opencode;

pub use actions::{capabilities, preview, preview_with_row, run};
pub use details::details;

pub const AGY_MARKETPLACE: &str = "https://antigravity.google/docs/marketplace/#browse-marketplace-plugins";

#[cfg(feature = "acp")]
pub fn agy_executable(program: &Path) -> Result<PathBuf, String> { actions::agy::executable(program) }

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[cfg(any(feature = "claude", feature = "omp"))]
#[derive(Clone, Debug, Default)]
struct Inventory {
    installed: Listing,
    available: Listing,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub rows: Vec<Plugin>,
    pub notices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub catalog: Option<String>,
    pub version: Option<String>,
    pub scope: Option<String>,
    pub description: Option<String>,
    pub publisher: Option<String>,
    pub category: Option<String>,
    pub homepage: Option<String>,
    pub source: Option<Source>,
    pub installed: Installed,
    pub local: Option<PathBuf>,
    /// Codex's `installPolicy` for a catalog row; anything but `AVAILABLE` makes Install unavailable.
    pub install_policy: Option<String>,
    /// Codex's `authPolicy`: `ON_INSTALL` means the plugin may ask for a sign-in.
    pub auth_policy: Option<String>,
    pub native_details: Option<Details>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Installed {
    #[default]
    No,
    /// Declared in native config; no evidence that the runtime loaded it.
    Configured,
    Yes { enabled: Option<bool> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Path(PathBuf),
    Git { url: String, reference: Option<String>, subdir: Option<String> },
    Npm(String),
    Other(String),
}

impl std::fmt::Display for Source {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(formatter, "{}", path.display()),
            Self::Git { url, reference, subdir } => {
                write!(formatter, "git {url}")?;
                let details: Vec<String> = [
                    reference.as_ref().map(|value| format!("ref {value}")),
                    subdir.as_ref().map(|value| format!("path {value}")),
                ]
                .into_iter()
                .flatten()
                .collect();
                if details.is_empty() { Ok(()) } else { write!(formatter, " ({})", details.join(", ")) }
            }
            Self::Npm(package) => write!(formatter, "npm {package}"),
            Self::Other(text) => formatter.write_str(text),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ComponentKind { Skill, Command, Agent, Rule, McpServer, Hook, Lsp, Extension }

pub const COMPONENT_KINDS: [ComponentKind; 8] = [
    ComponentKind::Skill,
    ComponentKind::Command,
    ComponentKind::Agent,
    ComponentKind::Rule,
    ComponentKind::McpServer,
    ComponentKind::Hook,
    ComponentKind::Lsp,
    ComponentKind::Extension,
];

impl ComponentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Skill => "Skills",
            Self::Command => "Commands",
            Self::Agent => "Agents",
            Self::Rule => "Rules",
            Self::McpServer => "MCP servers",
            Self::Hook => "Hooks",
            Self::Lsp => "LSP servers",
            Self::Extension => "Extensions",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub kind: ComponentKind,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub components: Result<Vec<Component>, String>,
    pub facts: Vec<(&'static str, String)>,
    pub warnings: Vec<String>,
}

impl Default for Details {
    fn default() -> Self {
        Self { components: Err(String::new()), facts: Vec::new(), warnings: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind { AddMarketplace, Install, Update, Remove, Enable, Disable }

impl ActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AddMarketplace => "Add marketplace",
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Remove => "Remove",
            Self::Enable => "Enable",
            Self::Disable => "Disable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capability {
    Native(ActionKind),
    Handoff(ActionKind, String),
    Unavailable(ActionKind, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub harness: String,
    pub kind: ActionKind,
    pub target: String,
    pub scope: Option<String>,
}

/// A planned native action. Fields stay private so only `preview` can build one.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    action: Action,
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    effects: Vec<String>,
    warnings: Vec<String>,
    reload: Option<String>,
    expected: Option<Box<Plugin>>,
    #[cfg(feature = "opencode")]
    opencode_edit: Option<opencode::Edit>,
}

impl Preview {
    pub fn action(&self) -> &Action { &self.action }
    pub fn cwd(&self) -> &Path { &self.cwd }
    pub fn effects(&self) -> &[String] { &self.effects }
    pub fn warnings(&self) -> &[String] { &self.warnings }
    pub fn reload(&self) -> Option<&str> { self.reload.as_deref() }

    /// The config edit, or the program and argv as one shell-quoted line.
    pub fn command(&self) -> String {
        #[cfg(feature = "opencode")]
        if self.opencode_edit.is_some() {
            return format!("Edit {}", self.program.display());
        }
        std::iter::once(self.program.display().to_string()).chain(self.args.iter().cloned())
            .map(|word| if shell_safe(&word) { word } else { omgui_util::exec::shell_quote(&word) })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn program(&self) -> &Path { &self.program }
    pub(super) fn args(&self) -> &[String] { &self.args }
    pub(super) fn reload_value(&self) -> Option<&str> { self.reload.as_deref() }
}

fn shell_safe(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"@%_+=:,./-".contains(&byte))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub action: Action,
    pub ok: bool,
    pub summary: String,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub reload: Option<String>,
}

impl Listing {
    fn noticed(message: String) -> Self {
        Self { rows: Vec::new(), notices: vec![message] }
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
impl Inventory {
    fn unavailable(message: String) -> Self {
        Self { installed: Listing::noticed(message.clone()), available: Listing::noticed(message) }
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
impl Plugin {
    fn qualified(id: String, version: Option<String>, scope: Option<String>) -> Self {
        let (name, catalog) = id.rsplit_once('@').filter(|(name, catalog)| !name.is_empty() && !catalog.is_empty())
            .map_or_else(|| (id.clone(), None), |(name, catalog)| (name.to_owned(), Some(catalog.to_owned())));
        Self { id, name, catalog, version, scope, ..Self::default() }
    }

    fn installed_at(&mut self, local: Option<PathBuf>) {
        self.installed = Installed::Yes { enabled: None };
        self.local = local;
    }
}

/// A directory that canonically exists, so a later read stays inside it.
fn proven_dir(path: &Path) -> Option<PathBuf> {
    let path = omgui_util::fs::canonicalize(path).ok()?;
    path.is_dir().then_some(path)
}

/// A catalog's relative plugin source inside its checkout; absolute, `..` and symlinked paths never become local.
#[cfg(any(feature = "claude", feature = "omp"))]
fn resolve_local(root: Option<&Path>, source: &Path) -> Option<PathBuf> {
    let root = root?;
    if source.is_absolute()
        || !source.components().all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return None;
    }
    omgui_util::fs::confine(root, source).ok().filter(|path| path.is_dir())
}

pub async fn installed(id: &str, program: &Path, cwd: &Path) -> Listing {
    #[cfg(not(any(feature = "codex", feature = "acp", feature = "opencode")))]
    let _ = program;
    match id {
        #[cfg(feature = "opencode")]
        "opencode" => opencode::installed(program, cwd).await,
        #[cfg(feature = "acp")]
        "antigravity" => actions::agy::installed(program, cwd).await,
        #[cfg(feature = "codex")]
        "codex" => codex_installed(program, cwd).await,
        #[cfg(feature = "claude")]
        "claude" => metadata(cwd, claude::list, false).await,
        #[cfg(feature = "omp")]
        "omp" => metadata(cwd, omp::list, false).await,
        _ => Listing::noticed(format!("Plugin inventory is unsupported for {id}.")),
    }
}

pub async fn available(id: &str, program: &Path, cwd: &Path) -> Listing {
    #[cfg(not(feature = "codex"))]
    let _ = program;
    match id {
        #[cfg(feature = "opencode")]
        "opencode" => Listing::noticed("No OpenCode gallery is available here. Enter an exact npm name, name@1.2.3, or an absolute local plugin path. OpenCode resolves it after restart.".into()),
        #[cfg(feature = "codex")]
        "codex" => codex_available(program, cwd).await,
        #[cfg(feature = "claude")]
        "claude" => metadata(cwd, claude::list, true).await,
        #[cfg(feature = "omp")]
        "omp" => metadata(cwd, omp::list, true).await,
        #[cfg(feature = "acp")]
        "antigravity" => Listing::noticed(format!("Browse Antigravity's native catalog at {AGY_MARKETPLACE}.")),
        _ => Listing::noticed(format!("Plugin inventory is unsupported for {id}.")),
    }
}

/// Read the harness' local metadata once and keep the requested half. Catalogs need the installed rows to dedupe against.
#[cfg(any(feature = "claude", feature = "omp"))]
async fn metadata(cwd: &Path, read: fn(&Path, &Path) -> Inventory, available: bool) -> Listing {
    let Some(home) = omgui_util::fs::home() else { return Listing::noticed("Cannot locate the harness home directory.".into()) };
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || {
        let inventory = read(&home, &cwd);
        if available { inventory.available } else { inventory.installed }
    })
    .await
    .unwrap_or_else(|err| Listing::noticed(err.to_string()))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> omgui_util::error::Result<Option<T>> {
    use omgui_util::error::{Context, Errc, fail};
    use std::{fs::OpenOptions, io::{ErrorKind, Read}};

    const LIMIT: u64 = 8 * 1024 * 1024;
    let meta = match path.metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).context(path.display()),
    };
    if !meta.is_file() { return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display())) }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).context(path.display())?;
    if !file.metadata().context(path.display())?.is_file() {
        return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).context(path.display())?;
    if bytes.len() as u64 > LIMIT { return fail(Errc::Parse, format!("{} exceeds the plugin metadata size limit", path.display())) }
    serde_json::from_slice(&bytes).map(Some).context(path.display())
}

#[cfg(any(feature = "claude", feature = "omp"))]
struct CatalogPlugin {
    name: String,
    version: Option<String>,
    description: Option<String>,
    publisher: Option<String>,
    category: Option<String>,
    homepage: Option<String>,
    source: Option<Source>,
    local: Option<PathBuf>,
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn catalog(out: &mut Listing, path: &Path, catalog_name: &str, installed: &mut [Plugin], root: Option<&Path>) {
    let entries = match read_json::<serde_json::Value>(path) {
        Ok(Some(manifest)) => catalog_plugins(&manifest, root),
        Ok(None) => return out.notices.push(format!("No cached catalog for {catalog_name}. Refresh it in the harness.")),
        Err(err) => return out.notices.push(format!("Could not read catalog {catalog_name}: {err}")),
    };
    let (entries, invalid) = entries;
    if invalid != 0 { out.notices.push(format!("Skipped {invalid} invalid entries in catalog {catalog_name}.")); }
    for entry in entries {
        let mut matched = false;
        for row in installed.iter_mut().filter(|row| row.name == entry.name && row.catalog.as_deref() == Some(catalog_name)) {
            matched = true;
            row.description = row.description.take().or_else(|| entry.description.clone());
            row.publisher = row.publisher.take().or_else(|| entry.publisher.clone());
            row.category = row.category.take().or_else(|| entry.category.clone());
            row.homepage = row.homepage.take().or_else(|| entry.homepage.clone());
            row.version = row.version.take().or_else(|| entry.version.clone());
            row.source = row.source.take().or_else(|| entry.source.clone());
            row.local = row.local.take().or_else(|| entry.local.clone());
        }
        if matched { continue }
        let id = format!("{}@{catalog_name}", entry.name);
        if out.rows.iter().any(|row| row.id == id) { continue }
        out.rows.push(Plugin {
            id,
            name: entry.name,
            catalog: Some(catalog_name.into()),
            version: entry.version,
            scope: None,
            description: entry.description,
            publisher: entry.publisher,
            category: entry.category,
            homepage: entry.homepage,
            source: entry.source,
            installed: Installed::No,
            local: entry.local,
            install_policy: None,
            auth_policy: None,
            native_details: None,
        });
    }
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn catalog_plugins(manifest: &serde_json::Value, root: Option<&Path>) -> (Vec<CatalogPlugin>, usize) {
    use serde_json::Value;
    let mut entries = Vec::new();
    let mut invalid = 0;
    for entry in manifest.get("plugins").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        if !entry.is_object() || entry.get("version").is_some_and(|version| !version.is_string() && !version.is_null()) {
            invalid += 1;
            continue;
        }
        let Some(name) = string(entry, "name") else { invalid += 1; continue };
        let (source, local) = match entry.get("source") {
            Some(value) => match parse_source(value) {
                Some(source) => {
                    let local = match &source {
                        Source::Path(path) => resolve_local(root, path),
                        _ => None,
                    };
                    (Some(source), local)
                }
                None => (None, None),
            },
            None => (None, None),
        };
        entries.push(CatalogPlugin {
            name,
            version: string(entry, "version"),
            description: string(entry, "description"),
            publisher: entry.get("author").and_then(|author| author.as_str().map(str::to_owned).or_else(|| string(author, "name"))),
            category: string(entry, "category"),
            homepage: string(entry, "homepage"),
            source,
            local,
        });
    }
    (entries, invalid)
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn string(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn field<'a>(fields: &'a serde_json::Map<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    fields.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}

#[cfg(any(feature = "claude", feature = "omp"))]
fn parse_source(value: &serde_json::Value) -> Option<Source> {
    use serde_json::Value;
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(Source::Path(PathBuf::from(text.trim()))),
        Value::Object(fields) => {
            let kind = fields.get("source").and_then(Value::as_str).unwrap_or_default();
            match kind {
                "git-subdir" | "git" | "github" => {
                    let url = field(fields, "url").map(str::to_owned)
                        .or_else(|| field(fields, "repo").map(|repo| format!("https://github.com/{repo}")))?;
                    Some(Source::Git {
                        url,
                        reference: field(fields, "ref").or_else(|| field(fields, "sha")).or_else(|| field(fields, "commit")).map(str::to_owned),
                        subdir: field(fields, "path").map(str::to_owned),
                    })
                }
                "npm" => {
                    let package = field(fields, "package").or_else(|| field(fields, "name"))?;
                    Some(Source::Npm(package.to_owned()))
                }
                "command" => Some(Source::Other("command".into())),
                "" => None,
                other => Some(Source::Other(other.to_owned())),
            }
        }
        _ => None,
    }
}

/// The installed list is local; the available list downloads a remote catalog.
#[cfg(feature = "codex")]
async fn codex_installed(program: &Path, cwd: &Path) -> Listing {
    let unsupported = "This Codex version does not support JSON plugin discovery.";
    let mut listing = match codex_output(program, cwd, &["plugin", "list", "--json"], std::time::Duration::from_secs(10), "Codex plugin discovery timed out.", unsupported).await
        .and_then(|(stdout, _)| parse_codex(&stdout, false)) {
        Ok(listing) => listing,
        Err(message) => return Listing::noticed(message),
    };
    let Some(home) = omgui_util::fs::home() else { return listing };
    let codex = crate::codex::home(&home);
    tokio::task::spawn_blocking(move || {
        codex_bundles(&mut listing.rows, &codex);
        listing
    })
    .await
    .unwrap_or_else(|err| Listing::noticed(err.to_string()))
}

/// Codex keeps each installed bundle at `<CODEX_HOME>/plugins/cache/<marketplace>/<name>/<version>`, the path
/// `codex plugin add --json` reports; remote plugins list no path of their own. Fill what the list omits from the
/// bundle's `.codex-plugin/plugin.json`.
#[cfg(feature = "codex")]
fn codex_bundles(rows: &mut [Plugin], codex: &Path) {
    let part = |part: &str| !part.is_empty() && Path::new(part).components().count() == 1
        && matches!(Path::new(part).components().next(), Some(std::path::Component::Normal(_)));
    for row in rows.iter_mut().filter(|row| matches!(row.installed, Installed::Yes { .. })) {
        if row.local.is_none() && let (Some(catalog), Some(version)) = (row.catalog.as_deref(), row.version.as_deref())
            && [catalog, row.name.as_str(), version].into_iter().all(part) {
            let relative: PathBuf = ["plugins", "cache", catalog, row.name.as_str(), version].iter().collect();
            row.local = omgui_util::fs::confine(codex, &relative).ok().filter(|path| path.is_dir());
        }
        let Some(manifest) = row.local.as_deref()
            .and_then(|root| omgui_util::fs::confine(root, Path::new(".codex-plugin/plugin.json")).ok())
            .and_then(|path| read_json::<serde_json::Value>(&path).ok().flatten()) else { continue };
        let text = |value: Option<&serde_json::Value>| value.and_then(serde_json::Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
        let interface = manifest.get("interface");
        row.description = row.description.take()
            .or_else(|| text(manifest.get("description")))
            .or_else(|| text(interface.and_then(|interface| interface.get("shortDescription"))));
        row.publisher = row.publisher.take()
            .or_else(|| text(manifest.get("author").and_then(|author| author.get("name"))))
            .or_else(|| text(interface.and_then(|interface| interface.get("developerName"))));
        row.homepage = row.homepage.take().or_else(|| text(manifest.get("homepage")));
        row.category = row.category.take().or_else(|| text(interface.and_then(|interface| interface.get("category"))));
    }
}

#[cfg(feature = "codex")]
async fn codex_available(program: &Path, cwd: &Path) -> Listing {
    let unsupported = "This Codex version cannot list catalog plugins.";
    codex_output(program, cwd, &["plugin", "list", "--available", "--json"], std::time::Duration::from_secs(30), "Codex catalog download timed out after 30 s.", unsupported).await
        .and_then(|(stdout, stderr)| {
            let mut listing = parse_codex(&stdout, true)?;
            if String::from_utf8_lossy(&stderr).contains("failed to list remote marketplace") {
                listing.notices.push("Codex could not read its remote catalog; local results are shown.".into());
            }
            if listing.rows.is_empty() && listing.notices.is_empty() {
                listing.notices.push("Codex returned no plugins from its marketplaces.".into());
            }
            Ok(listing)
        })
        .unwrap_or_else(Listing::noticed)
}

#[cfg(feature = "codex")]
async fn codex_output(program: &Path, cwd: &Path, args: &[&str], timeout: std::time::Duration, timed_out: &str, unsupported: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    use omgui_util::workload::{Owner, track_tokio};
    use std::io::ErrorKind;
    use tokio::process::Command;

    let mut cmd = Command::new(omgui_util::exec::resolve(program));
    cmd.args(args).current_dir(cwd);
    let mut cmd = track_tokio(cmd, Owner::Job("Codex plugin discovery".into()))
        .map_err(|error| format!("Could not run Codex plugin discovery: {error}"))?;
    match tokio::time::timeout(timeout, omgui_util::exec::output(&mut cmd)).await {
        Err(_) => Err(timed_out.into()),
        Ok(Err(err)) if err.kind() == ErrorKind::NotFound => Err("Codex executable not found.".into()),
        Ok(Err(err)) => Err(format!("Could not run Codex plugin discovery: {err}")),
        Ok(Ok(output)) if output.status.success() => Ok((output.stdout, output.stderr)),
        Ok(Ok(output)) => {
            let message = String::from_utf8_lossy(&output.stderr);
            if message.contains("unrecognized subcommand") || message.contains("unexpected argument") {
                Err(unsupported.into())
            } else if message.contains("failed to load configured marketplace") {
                Err("Codex could not load a configured marketplace. Check the catalog with the Codex CLI.".into())
            } else {
                Err(format!("Codex plugin discovery failed ({}).", output.status))
            }
        }
    }
}

/// Codex can print a `WARNING: …` line on stdout first: skip whole leading lines until the JSON
/// starts, then parse every remaining line as one document, so trailing junk is an error.
#[cfg(feature = "codex")]
pub(super) fn codex_json(stdout: &[u8]) -> Result<serde_json::Value, String> {
    let text = String::from_utf8_lossy(stdout);
    let Some(start) = text.lines().position(|line| line.starts_with('{')) else {
        return Err("no JSON document".into());
    };
    let payload = text.lines().skip(start).collect::<Vec<_>>().join("\n");
    serde_json::from_str(&payload).map_err(|err| err.to_string())
}

/// Codex's `installed` rows, every one of them well formed: a non-empty string `pluginId` and a
/// boolean `installed`. One malformed row rejects the snapshot; it is never skipped.
#[cfg(feature = "codex")]
pub(super) fn codex_installed_rows(list: &serde_json::Value) -> Result<&[serde_json::Value], String> {
    let Some(rows) = list.get("installed").and_then(serde_json::Value::as_array) else {
        return Err("Unrecognized Codex plugin list output.".into());
    };
    let valid = rows.iter().all(|row| {
        row.get("pluginId").and_then(serde_json::Value::as_str).is_some_and(|id| !id.trim().is_empty())
            && row.get("installed").is_some_and(serde_json::Value::is_boolean)
    });
    if !valid {
        return Err("Unrecognized Codex plugin list output.".into());
    }
    Ok(rows)
}

/// Keeps the requested half; a missing field is an error, not an empty list.
#[cfg(feature = "codex")]
fn parse_codex(stdout: &[u8], available: bool) -> Result<Listing, String> {
    let list: CodexList = serde_json::from_value(codex_json(stdout).map_err(|err| format!("Invalid Codex plugin inventory: {err}"))?)
        .map_err(|err| format!("Invalid Codex plugin inventory: {err}"))?;
    let (field, rows) = if available { ("available", list.available) } else { ("installed", list.installed) };
    let rows = rows.ok_or_else(|| format!("Invalid Codex plugin inventory: missing `{field}`."))?;
    Ok(Listing {
        rows: rows.into_iter().map(|row| {
            let local_source = row.source.as_ref().filter(|source| source.source.as_deref() == Some("local"));
            let (source, local) = match local_source.and_then(|source| source.path.as_deref()) {
                Some(path) => (Source::Path(path.to_owned()), proven_dir(path)),
                None => (Source::Other(format!("marketplace {}", row.marketplace_name)), None),
            };
            let installed = if row.installed.unwrap_or(!available) { Installed::Yes { enabled: row.enabled } } else { Installed::No };
            Plugin {
                id: row.plugin_id,
                name: row.name,
                catalog: Some(row.marketplace_name),
                version: row.version,
                scope: Some("user".into()),
                installed,
                source: Some(source),
                local,
                install_policy: row.install_policy,
                auth_policy: row.auth_policy,
                ..Plugin::default()
            }
        }).collect(),
        notices: Vec::new(),
    })
}

#[cfg(feature = "codex")]
#[derive(Deserialize)]
struct CodexList {
    installed: Option<Vec<CodexRow>>,
    available: Option<Vec<CodexRow>>,
}

#[cfg(feature = "codex")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexRow {
    plugin_id: String,
    name: String,
    marketplace_name: String,
    version: Option<String>,
    #[serde(default)]
    installed: Option<bool>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    source: Option<CodexSource>,
    #[serde(default)]
    install_policy: Option<String>,
    #[serde(default)]
    auth_policy: Option<String>,
}

#[cfg(feature = "codex")]
#[derive(Deserialize)]
struct CodexSource {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    path: Option<PathBuf>,
}

#[cfg(all(test, feature = "codex"))]
mod tests;
