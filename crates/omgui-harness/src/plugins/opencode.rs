//! OpenCode 1.x `plugin` declarations. OpenCode alone resolves and executes plugins.

use super::{Action, ActionKind, Capability, Details, Installed, Listing, Outcome, Plugin, Preview, Source};
use jsonc_parser::ast::{Array, Object, Value};
use jsonc_parser::common::Ranged;
use jsonc_parser::tokens::Token;
use jsonc_parser::{ParseOptions, Scanner, parse_to_ast};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use url::Url;

const SCHEMA: &str = "https://opencode.ai/config.json";
const RELOAD: &str = "Restart OpenCode for this change to take effect. OMGUI does not verify whether the runtime loaded the plugin.";
const CONFIG_ONLY: &str = "Configured in OpenCode; runtime loading has not been verified.";
const TOGGLE: &str = "OpenCode 1.x has no per-entry enable or disable setting. Add or remove the native configuration reference instead.";
const MANUAL: &str = "Manage this configuration in OpenCode, then refresh.";
const V2: &str = "This editor supports OpenCode 1.x `plugin` configuration, not OpenCode 2 `plugins` configuration. Manage it in OpenCode, then refresh.";
const STALE: &str = "OpenCode configuration or the selected source changed after preview. Refresh and preview the action again.";
const LIMIT: u64 = 1024 * 1024;
const MAX_ROW_ID: usize = 1024;
static EDIT_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn capabilities(plugin: Option<&Plugin>) -> Vec<Capability> {
    let unavailable = |kind, reason: &str| Capability::Unavailable(kind, reason.into());
    let Some(plugin) = plugin else {
        return vec![
            if let Some(notice) = override_notice() {
                unavailable(ActionKind::Install, &notice)
            } else if truthy("OPENCODE_PURE") {
                unavailable(ActionKind::Install, "OpenCode pure mode skips external plugins.")
            } else { Capability::Native(ActionKind::Install) },
            unavailable(ActionKind::AddMarketplace, "There is no OpenCode marketplace in OMGUI. Enter an exact npm package or a local plugin path."),
        ];
    };
    if plugin.installed != Installed::Configured { return Vec::new() }
    let readonly = !plugin.id.starts_with("opencode:edit:");
    let lifecycle = |kind| if readonly { Capability::Handoff(kind, MANUAL.into()) } else { Capability::Native(kind) };
    vec![
        if matches!(plugin.source, Some(Source::Other(_)) | None) && !readonly {
            Capability::Handoff(ActionKind::Update, "Update this type of plugin in OpenCode, then refresh.".into())
        } else { lifecycle(ActionKind::Update) },
        lifecycle(ActionKind::Remove),
        unavailable(ActionKind::Enable, TOGGLE),
        unavailable(ActionKind::Disable, TOGGLE),
    ]
}

pub(super) async fn installed(program: &Path, cwd: &Path) -> Listing {
    if v2_program(program) { return Listing::noticed(V2.into()) }
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || Paths::load(&cwd).listing())
        .await.unwrap_or_else(|err| Listing::noticed(format!("Could not read OpenCode configuration: {err}")))
}

pub(super) fn preview(action: Action, program: &Path, cwd: &Path, row: Option<Plugin>, trusted: &str) -> Result<Preview, String> {
    if v2_program(program) { return Err(V2.into()) }
    let paths = Paths::load(cwd);
    let Draft { edit, effect } = draft(&paths, &action, row.as_ref())?;
    let mut warnings = Vec::new();
    if action.kind != ActionKind::Remove {
        warnings.push(trusted.into());
        if action.scope.as_deref() == Some("project") {
            warnings.push("Project scope controls where the plugin is configured, not what its code can do.".into());
        }
        warnings.push("Publisher, plugin hooks, and runtime compatibility are not verified by OMGUI. OpenCode may run plugin code and hooks on startup.".into());
    }
    Ok(Preview {
        action,
        program: edit.target.clone(),
        args: Vec::new(),
        cwd: cwd.to_owned(),
        effects: vec![effect, "Changes only this configuration reference. OpenCode handles loading; no package, cache or source files are changed by OMGUI.".into()],
        warnings,
        reload: Some(RELOAD.into()),
        expected: row.map(Box::new),
        opencode_edit: Some(edit),
    })
}

pub(super) async fn run(preview: Preview) -> Outcome {
    let mut outcome = Outcome {
        action: preview.action.clone(), ok: false, summary: String::new(), code: None,
        stdout: String::new(), stderr: String::new(), reload: None,
    };
    match tokio::task::spawn_blocking(move || {
        let paths = Paths::load(&preview.cwd);
        let plan = preview.opencode_edit.expect("native OpenCode preview");
        let current = draft(&paths, &preview.action, preview.expected.as_deref())
            .map_err(|reason| format!("{STALE} {reason}"))?;
        if current.edit != plan { return Err(STALE.into()) }
        plan.apply()
    }).await {
        Ok(Ok(())) => {
            outcome.ok = true;
            outcome.summary = if outcome.action.kind == ActionKind::Remove {
                "OpenCode plugin reference removed from the selected configuration."
            } else { "OpenCode plugin reference saved; runtime loading has not been verified." }.into();
            outcome.reload = Some(RELOAD.into());
        }
        Ok(Err(err)) => outcome.summary = err,
        Err(err) => outcome.summary = format!("Could not edit OpenCode configuration: {err}"),
    }
    outcome
}

fn v2_program(program: &Path) -> bool {
    program.file_stem().and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("opencode2"))
}

fn truthy(key: &str) -> bool {
    std::env::var(key).is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn override_notice() -> Option<String> {
    ["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG_CONTENT", "OPENCODE_TEST_MANAGED_CONFIG_DIR"]
        .into_iter().find(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        .map(|key| format!("OpenCode uses custom configuration ({key}). {MANUAL}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope { Project, User }

impl Scope {
    fn from_action(action: &Action) -> Result<Self, String> {
        match action.scope.as_deref() {
            Some("project") => Ok(Self::Project),
            Some("user") => Ok(Self::User),
            _ => Err("Choose OpenCode project or user scope.".into()),
        }
    }

    fn as_str(self) -> &'static str {
        match self { Self::Project => "project", Self::User => "user" }
    }
}

struct Paths {
    project: Result<PathBuf, String>,
    user: Option<PathBuf>,
    legacy_home: Option<PathBuf>,
    custom: Option<String>,
    project_disabled: bool,
    pure: bool,
}

impl Paths {
    fn load(cwd: &Path) -> Self {
        let home = omgui_util::fs::home().filter(|path| path.is_absolute());
        let user = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|path| path.is_absolute())
            .or_else(|| home.as_ref().map(|path| path.join(".config")))
            .map(|path| path.join("opencode"));
        Self {
            project: omgui_util::fs::canonicalize(cwd).map_err(|err| at(cwd, err))
                .and_then(|path| path.is_dir().then_some(path).ok_or_else(|| "The selected OpenCode project directory does not exist.".into())),
            user,
            legacy_home: home.map(|path| path.join(".opencode")),
            custom: override_notice(),
            project_disabled: truthy("OPENCODE_DISABLE_PROJECT_CONFIG"),
            pure: truthy("OPENCODE_PURE"),
        }
    }

    fn candidates(&self, scope: Scope) -> Result<Vec<Candidate>, String> {
        let mut files = Vec::new();
        match scope {
            Scope::User => {
                let user = self.user.as_ref().ok_or("Cannot locate the OpenCode user configuration directory.")?;
                if let Some(home) = &self.legacy_home && home != user {
                    pair(&mut files, home, false);
                }
                pair(&mut files, user, true);
                files.push(Candidate { path: user.join("config.json"), editable: true });
                if exists(&user.join("config"))? {
                    return Err(format!("OpenCode uses a legacy user configuration at {}. {MANUAL}", user.join("config").display()));
                }
            }
            Scope::Project => {
                if self.project_disabled { return Err("Project configuration is disabled by OPENCODE_DISABLE_PROJECT_CONFIG.".into()) }
                let cwd = self.project.as_ref().map_err(Clone::clone)?;
                // OpenCode walks up to the worktree. Never write to an ancestor from a selected subdirectory.
                let mut dirs = Vec::new();
                if self.is_user_config(cwd) { return Err("The selected directory is OpenCode's user configuration, not a project.".into()) }
                for directory in cwd.ancestors() {
                    dirs.push(directory);
                    if exists(&directory.join(".git"))? { break }
                }
                for directory in dirs.iter().rev() { pair(&mut files, &directory.join(".opencode"), *directory == cwd); }
                for directory in dirs { pair(&mut files, directory, directory == cwd); }
            }
        }
        Ok(files)
    }

    fn default_target(&self, scope: Scope) -> &Path {
        match scope {
            Scope::Project => self.project.as_ref().expect("project candidates require a project directory"),
            Scope::User => self.user.as_deref().expect("user candidates require a config directory"),
        }
    }

    fn is_user_config(&self, path: &Path) -> bool {
        [self.user.as_ref(), self.legacy_home.as_ref()].into_iter().flatten().any(|root| path.starts_with(root))
    }

    fn listing(&self) -> Listing {
        let mut listing = Listing::default();
        for scope in [Scope::Project, Scope::User] {
            match self.candidates(scope) {
                Ok(files) => for file in files {
                    if scope == Scope::Project && self.is_user_config(&file.path) { continue }
                    let contents = match read(&file.path) {
                        Ok(Some(text)) => text,
                        Ok(None) => continue,
                        Err(message) => { listing.notices.push(message); continue }
                    };
                    let config = match Config::parse(&contents) {
                        Ok(config) => config,
                        Err(err) => { listing.notices.push(at(&file.path, err)); continue }
                    };
                    let editable = file.editable && self.custom.is_none()
                        && fs::symlink_metadata(&file.path).is_ok_and(|meta| !meta.permissions().readonly());
                    let mut seen = HashSet::new();
                    let mut duplicates = HashSet::new();
                    for entry in config.entries() {
                        if !seen.insert(entry.spec) { duplicates.insert(entry.spec); }
                    }
                    if !duplicates.is_empty() {
                        listing.notices.push(at(&file.path, "Duplicate plugin declarations; edit them in OpenCode, then refresh."));
                    }
                    listing.rows.extend(config.entries().filter(|entry| !duplicates.contains(entry.spec))
                        .map(|entry| entry.row(&file.path, scope, editable)));
                },
                Err(message) => listing.notices.push(message),
            }
        }
        if let Some(message) = &self.custom { listing.notices.push(message.clone()); }
        if self.pure { listing.notices.push("OpenCode pure mode skips external plugins.".into()); }
        listing.notices.push("Shows local `plugin` declarations, not loaded plugins. Auto-discovered files and remote or managed settings are not listed.".into());
        listing
    }
}

struct Candidate { path: PathBuf, editable: bool }

fn pair(files: &mut Vec<Candidate>, directory: &Path, editable: bool) {
    for name in ["opencode.jsonc", "opencode.json"] {
        files.push(Candidate { path: directory.join(name), editable });
    }
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(at(path, err)),
    }
}

fn safe_parent(path: &Path) -> Result<(), String> {
    for directory in path.ancestors().skip(1) {
        match fs::symlink_metadata(directory) {
            Ok(meta) if meta.is_dir() => return match omgui_util::fs::canonicalize(directory) {
                Ok(canonical) if canonical == directory => Ok(()),
                Ok(_) => Err(at(path, format!("A config directory is redirected. {MANUAL}"))),
                Err(err) => Err(at(directory, err)),
            },
            Ok(_) => return Err(at(directory, format!("Not a regular config directory. {MANUAL}"))),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(at(directory, err)),
        }
    }
    unreachable!("absolute config paths have an existing root")
}

fn at(path: &Path, message: impl std::fmt::Display) -> String { format!("{}: {message}", path.display()) }

fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(at(path, format!("Not a regular config file. {MANUAL}"))),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(at(path, err)),
    }
    safe_parent(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|err| at(path, err))?;
    if !file.metadata().map_err(|err| at(path, err))?.is_file() { return Err(at(path, MANUAL)) }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).map_err(|err| at(path, err))?;
    if text.len() as u64 > LIMIT { return Err(at(path, "OpenCode config exceeds the size limit.")) }
    Ok(Some(text))
}

struct Config<'a> {
    root: Option<Object<'a>>,
    plugin: Option<usize>,
}

impl<'a> Config<'a> {
    fn parse(text: &'a str) -> Result<Self, String> {
        if text.is_empty() { return Ok(Self { root: None, plugin: None }) }
        let parse_error = || format!("Invalid OpenCode JSON/JSONC. {MANUAL}");
        validate_jsonc(text).map_err(|()| parse_error())?;
        let options = ParseOptions { allow_loose_object_property_names: false, ..ParseOptions::default() };
        let Some(Value::Object(root)) = parse_to_ast(text, &Default::default(), &options).map_err(|_| parse_error())?.value
            else { return Err(parse_error()) };
        let mut plugin = None;
        for (index, property) in root.properties.iter().enumerate() {
            match property.name.as_str() {
                name if substituted(name) => return Err(format!("OpenCode substitutes configuration keys in this file. {MANUAL}")),
                "plugins" | "permissions" => return Err(V2.into()),
                "$schema" if property.value.as_string_lit().is_some_and(|s| s.value.contains("/v2/")) => return Err(V2.into()),
                "plugin" => {
                    if plugin.replace(index).is_some() { return Err(format!("Duplicate OpenCode `plugin` fields. {MANUAL}")) }
                    let array = property.value.as_array().ok_or_else(parse_error)?;
                    for value in &array.elements {
                        let entry = Entry::parse(value).ok_or_else(parse_error)?;
                        if substituted(entry.spec) {
                            return Err(format!("OpenCode substitutes variables in this plugin list. {MANUAL}"));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(Self { root: Some(root), plugin })
    }

    fn array(&self) -> Option<&Array<'a>> {
        let property = &self.root.as_ref()?.properties[self.plugin?];
        property.value.as_array()
    }

    fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        self.array().into_iter().flat_map(|array| array.elements.iter()).filter_map(Entry::parse)
    }
}

fn substituted(value: &str) -> bool { value.contains("{env:") || value.contains("{file:") }

/// The span parser accepts missing separators. Check JSON grammar before trusting its edit ranges.
/// Mask only JSONC comments and trailing commas to use the strict JSON parser without reserializing.
fn validate_jsonc(text: &str) -> Result<(), ()> {
    let mut clean = None;
    let mut pending_comma = None;
    let mut depth = 0usize;
    let mut scanner = Scanner::new(text);
    while let Some(token) = scanner.scan().map_err(|_| ())? {
        let start = scanner.token_start();
        let span = match token {
            Token::CommentLine(_) | Token::CommentBlock(_) => {
                clean.get_or_insert_with(|| text.as_bytes().to_vec())[start..scanner.token_end()].fill(b' ');
                continue;
            }
            Token::CloseBrace | Token::CloseBracket => {
                depth = depth.checked_sub(1).ok_or(())?;
                pending_comma.map(|comma| comma..comma + 1)
            }
            Token::OpenBrace | Token::OpenBracket => {
                depth += 1;
                if depth > 128 { return Err(()) }
                None
            }
            _ => None,
        };
        if let Some(span) = span { clean.get_or_insert_with(|| text.as_bytes().to_vec())[span].fill(b' '); }
        pending_comma = (token == Token::Comma).then_some(start);
    }
    let bytes = clean.as_deref().unwrap_or(text.as_bytes());
    serde_json::from_slice::<serde::de::IgnoredAny>(bytes).map(|_| ()).map_err(|_| ())
}

struct Entry<'a> { spec: &'a str, spec_range: Range<usize>, range: Range<usize> }

impl<'a> Entry<'a> {
    fn parse(value: &'a Value<'_>) -> Option<Self> {
        let string = match value {
            Value::StringLit(string) => string,
            Value::Array(array) => match array.elements.as_slice() {
                [Value::StringLit(string), Value::Object(_)] => string,
                _ => return None,
            },
            _ => return None,
        };
        (!string.value.trim().is_empty() && !string.value.chars().any(char::is_control))
            .then(|| Self { spec: &string.value, spec_range: string.range.start..string.range.end, range: value.start()..value.end() })
    }

    fn row(&self, path: &Path, scope: Scope, editable: bool) -> Plugin {
        let (name, source, version) = if let Some(path) = configured_local(self.spec, path) {
            (path.file_name().and_then(|name| name.to_str()).unwrap_or(self.spec).to_owned(), Source::Path(path), None)
        } else if let Some((name, version)) = exact_npm(self.spec) {
            (name.into(), Source::Npm(self.spec.into()), version.map(str::to_owned))
        } else {
            // Native-only references may contain credentials. Do not expose them even in IPC IDs.
            ("Custom plugin source".into(), Source::Other("Manage in OpenCode".into()), None)
        };
        let mut editable = editable && !matches!(source, Source::Other(_));
        let id = if matches!(source, Source::Other(_)) {
            opaque_row_id(path, self.spec)
        } else {
            let id = row_id(path, self.spec, if editable { "edit" } else { "readonly" });
            if id.len() <= MAX_ROW_ID { id } else {
                editable = false;
                opaque_row_id(path, self.spec)
            }
        };
        Plugin {
            id, name, scope: Some(scope.as_str().into()), source: Some(source),
            version, installed: Installed::Configured,
            native_details: Some(Details {
                components: Err("Plugin components are not known from configuration alone.".into()),
                facts: vec![("Configuration", path.display().to_string()), ("Status", CONFIG_ONLY.into())],
                warnings: if editable { Vec::new() } else { vec![MANUAL.into()] },
            }),
            ..Plugin::default()
        }
    }
}

fn row_id(path: &Path, spec: &str, mode: &str) -> String {
    // Paths containing `#` are encoded so provenance and the exact spec cannot alias another row.
    let origin = Url::from_file_path(path).map(|url| String::from(url)).unwrap_or_else(|()| path.display().to_string());
    format!("opencode:{mode}:{origin}#{spec}")
}

fn opaque_row_id(path: &Path, spec: &str) -> String {
    let mut hasher = DefaultHasher::new();
    (path, spec).hash(&mut hasher);
    format!("opencode:readonly:{:016x}", hasher.finish())
}

fn exact_npm(spec: &str) -> Option<(&str, Option<&str>)> {
    npm(spec).filter(|(_, version)| version.is_none_or(|v| semver::Version::parse(v).is_ok()))
}

fn npm(spec: &str) -> Option<(&str, Option<&str>)> {
    let (name, version) = spec.rsplit_once('@').filter(|(name, _)| !name.is_empty())
        .map_or((spec, None), |(name, version)| (name, Some(version)));
    let part = |part: &str| part.as_bytes().first().is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte));
    let valid_name = name.strip_prefix('@').map_or_else(|| part(name), |scoped| {
        scoped.split_once('/').is_some_and(|(scope, name)| part(scope) && part(name))
    });
    (name.len() <= 214 && valid_name && version.is_none_or(|value| !value.is_empty())).then_some((name, version))
}

fn file_path(spec: &str) -> Option<PathBuf> {
    let url = Url::parse(spec).ok()?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() || url.host_str().is_some() { return None }
    url.to_file_path().ok()
}

fn configured_local(spec: &str, config: &Path) -> Option<PathBuf> {
    if spec.starts_with("file://") { return file_path(spec) }
    let path = Path::new(spec);
    if path.is_absolute() { Some(path.to_owned()) }
    else if spec.starts_with('.') { Some(config.parent()?.join(path)) }
    else { None }
}

#[derive(PartialEq, Eq)]
enum Identity { Local(PathBuf), Npm(String), Other(String) }

fn identity(spec: &str, config: &Path) -> Identity {
    if let Some(path) = configured_local(spec, config) {
        Identity::Local(omgui_util::fs::canonicalize(&path).unwrap_or(path))
    } else if let Some((name, _)) = npm(spec) {
        Identity::Npm(name.into())
    } else {
        Identity::Other(spec.into())
    }
}

fn selection(raw: &str, update: bool) -> Result<String, String> {
    let raw = raw.trim();
    let candidate = if Path::new(raw).is_absolute() { Some(PathBuf::from(raw)) }
        else if raw.starts_with("file://") { file_path(raw) } else { None };
    if let Some(path) = candidate {
        let path = omgui_util::fs::canonicalize(&path).map_err(|err| at(&path, err))?;
        let js = path.extension().and_then(|extension| extension.to_str())
            .is_some_and(|ext| matches!(ext, "js" | "mjs" | "cjs" | "ts" | "tsx"));
        if !(js && path.is_file() || path.is_dir() && path.join("package.json").is_file()) {
            return Err(at(&path, "Choose a JS/TS plugin file or a plugin directory containing package.json."));
        }
        return Url::from_file_path(&path).map(String::from).map_err(|()| at(&path, "Cannot make an OpenCode file URL."));
    }
    if exact_npm(raw).is_some_and(|(_, version)| !update || version.is_some()) {
        return Ok(raw.into());
    }
    if update {
        Err("Enter the same npm package with a new exact version (name@1.2.3), or a replacement absolute local plugin path.".into())
    } else {
        Err("Enter an exact npm package name (optionally pinned with @1.2.3) or an absolute local plugin path.".into())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Edit {
    target: PathBuf,
    baseline: Vec<(PathBuf, Option<u64>)>,
    changes: Vec<(Range<usize>, String)>,
}

struct Draft { edit: Edit, effect: String }

fn stamp(text: Option<&str>) -> Option<u64> {
    text.map(|text| {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    })
}

fn draft(paths: &Paths, action: &Action, previous: Option<&Plugin>) -> Result<Draft, String> {
    let kind = action.kind;
    match kind {
        ActionKind::Install | ActionKind::Update | ActionKind::Remove => {}
        ActionKind::Enable | ActionKind::Disable => return Err(TOGGLE.into()),
        ActionKind::AddMarketplace => return Err("There is no OpenCode marketplace in OMGUI.".into()),
    }
    if let Some(message) = &paths.custom { return Err(message.clone()) }
    if paths.pure && kind != ActionKind::Remove { return Err("OpenCode pure mode skips external plugins.".into()) }
    let scope = Scope::from_action(action)?;
    let target = match kind {
        ActionKind::Remove => None,
        _ => Some(selection(&action.target, kind == ActionKind::Update)?),
    };
    let requested = match kind {
        ActionKind::Update => {
            let row = previous.filter(|row| row.scope.as_deref() == Some(scope.as_str()) && row.installed == Installed::Configured)
                .ok_or("Refresh and select the exact configured OpenCode plugin to update.")?;
            Some(row.id.as_str())
        }
        ActionKind::Remove => Some(action.target.as_str()),
        _ => None,
    };
    if requested.is_some_and(|id| !id.starts_with("opencode:edit:")) { return Err(MANUAL.into()) }
    let mut candidates = paths.candidates(scope)?;
    if scope == Scope::Project {
        candidates.retain(|candidate| !paths.is_user_config(&candidate.path));
    }
    let mut files = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let text = read(&candidate.path)?;
        files.push((candidate, text));
    }
    let configs = files.iter().map(|(file, text)| Config::parse(text.as_deref().unwrap_or_default()).map_err(|err| at(&file.path, err)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut matching = None;
    let mut same_identity = None;
    let new_identity = target.as_ref().map(|spec| identity(spec, paths.default_target(scope)));
    for (index, ((file, _), config)) in files.iter().zip(&configs).enumerate() {
        for entry in config.entries() {
            let is_requested = file.editable && requested.is_some_and(|id| row_id(&file.path, entry.spec, "edit") == id);
            if is_requested {
                if matching.replace((index, entry)).is_some() {
                    return Err(at(&file.path, format!("Duplicate plugin declarations. {MANUAL}")));
                }
            } else if new_identity.as_ref().is_some_and(|key| *key == identity(entry.spec, &file.path)) {
                same_identity = Some(&file.path);
            }
        }
    }
    if let Some(path) = same_identity {
        return Err(at(path, "This plugin already has a declaration in the selected scope. Select its configured row to update or remove it."));
    }
    let (path, changes, effect) = if let Some(id) = requested {
        let (index, entry) = matching.ok_or("The selected OpenCode plugin is not configured at this scope. Refresh and select it again.")?;
        let (file, text) = &files[index];
        if configured_local(entry.spec, &file.path).is_none() && exact_npm(entry.spec).is_none() {
            return Err(MANUAL.into());
        }
        let text = text.as_deref().expect("entries require config text");
        let changes = if let Some(replacement) = &target {
            match (identity(entry.spec, &file.path), new_identity.expect("update has replacement")) {
                (Identity::Npm(old), Identity::Npm(new)) if old == new => {}
                (Identity::Local(old), Identity::Local(new)) if old != new => {}
                _ => return Err("Choose a different source for the local plugin, or a different exact version of the same npm package.".into()),
            }
            if entry.spec == replacement { return Err("Choose a different exact plugin version.".into()) }
            vec![(entry.spec_range.clone(), quoted(replacement))]
        } else {
            let array = configs[index].array().expect("entries require plugin array");
            removal(text, array, entry.range.clone())
        };
        if previous.is_some_and(|row| row.id != id) { return Err(STALE.into()) }
        let effect = match &target {
            Some(replacement) => format!("Replace {} with {replacement} in OpenCode {} configuration.", entry.spec, scope.as_str()),
            None => format!("Remove {} from OpenCode {} configuration.", entry.spec, scope.as_str()),
        };
        (file.path.clone(), changes, effect)
    } else {
        let parent = paths.default_target(scope);
        // Preserve the user's chosen file. Prefer the effective user `plugin` field over an existing
        // higher-priority file without a `plugin` field, which would replace the whole user array.
        let existing = (scope == Scope::User).then(|| files.iter().zip(&configs)
            .position(|((file, _), config)| file.editable && config.plugin.is_some())).flatten()
            .or_else(|| files.iter().position(|(file, text)| file.editable && text.is_some()));
        let spec = target.as_deref().expect("install has target");
        let (path, changes) = if let Some(index) = existing {
            let (file, text) = &files[index];
            (file.path.clone(), insertion(text.as_deref().unwrap_or_default(), &configs[index], spec))
        } else {
            let path = parent.join("opencode.jsonc");
            (path, insertion("", &Config { root: None, plugin: None }, spec))
        };
        (path, changes, format!("Add {spec} to OpenCode {} configuration.", scope.as_str()))
    };
    safe_parent(&path)?;
    if target.as_ref().is_some_and(|spec| row_id(&path, spec, "edit").len() > MAX_ROW_ID) {
        return Err(at(&path, format!("The plugin reference is too long for OMGUI. {MANUAL}")));
    }
    if fs::symlink_metadata(&path).is_ok_and(|meta| meta.permissions().readonly()) {
        return Err(at(&path, format!("OpenCode configuration is read-only. {MANUAL}")));
    }
    Ok(Draft { edit: Edit { target: path, baseline: files.into_iter().map(|(file, text)| (file.path, stamp(text.as_deref()))).collect(), changes }, effect })
}

impl Edit {
    fn apply(self) -> Result<(), String> {
        let _guard = EDIT_LOCK.lock().expect("OpenCode configuration edit lock");
        let path = &self.target;
        let parent = path.parent().expect("config file has parent");
        safe_parent(path)?;
        let before = read(path)?;
        let expected = self.baseline.iter().find(|(candidate, _)| candidate == path).and_then(|(_, stamp)| *stamp);
        if stamp(before.as_deref()) != expected { return Err(STALE.into()) }
        let mut next = before.unwrap_or_default();
        for (range, replacement) in self.changes.into_iter().rev() { next.replace_range(range, &replacement); }
        if next.len() as u64 > LIMIT { return Err(at(path, "OpenCode config would exceed the size limit.")) }
        fs::create_dir_all(parent).map_err(|err| at(parent, err))?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|err| at(path, err))?;
        temporary.write_all(next.as_bytes()).map_err(|err| at(path, err))?;
        if expected.is_some() {
            let metadata = fs::symlink_metadata(path).map_err(|err| at(path, err))?;
            if !metadata.is_file() { return Err(STALE.into()) }
            if metadata.permissions().readonly() { return Err(at(path, "OpenCode configuration is read-only.")) }
            temporary.as_file().set_permissions(metadata.permissions()).map_err(|err| at(path, err))?;
        }
        temporary.as_file().sync_all().map_err(|err| at(path, err))?;
        safe_parent(path)?;
        for (file, old) in self.baseline {
            if stamp(read(&file)?.as_deref()) != old { return Err(STALE.into()) }
        }
        let result = if expected.is_some() { temporary.persist(path) } else { temporary.persist_noclobber(path) };
        result.map_err(|err| at(path, err.error))?;
        omgui_util::fs::sync_dir(parent).map_err(|err| at(path, format!("Reference changed, but could not sync the config directory: {err}")))
    }
}

fn quoted(spec: &str) -> String { serde_json::to_string(spec).expect("string serialization") }

/// Append a member without changing the existing entries, comments, or trailing-comma style.
fn append(text: &str, start: usize, close: usize, last: Option<Range<usize>>, member: &str) -> Vec<(Range<usize>, String)> {
    let mut changes = Vec::with_capacity(2);
    let trailing = last.as_ref().is_some_and(|last| comma(text, last.end, close).is_some());
    if let Some(last) = &last && !trailing { changes.push((last.end..last.end, ",".into())); }
    let close_line = text[..close].rfind('\n').map_or(0, |newline| newline + 1);
    let tail = if trailing { "," } else { "" };
    if close_line > start && text[close_line..close].bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        let indent = last.as_ref().and_then(|last| {
            let line = text[..last.start].rfind('\n').map_or(0, |newline| newline + 1);
            (line > start && text[line..last.start].bytes().all(|byte| matches!(byte, b' ' | b'\t')))
                .then(|| text[line..last.start].to_owned())
        }).unwrap_or_else(|| format!("{}  ", &text[close_line..close]));
        let newline = if text[..close_line].ends_with("\r\n") { "\r\n" } else { "\n" };
        changes.push((close_line..close_line, format!("{indent}{member}{tail}{newline}")));
    } else {
        let space = if last.is_some() && !text[..close].ends_with(char::is_whitespace) { " " } else { "" };
        changes.push((close..close, format!("{space}{member}{tail}")));
    }
    changes
}

fn insertion(text: &str, config: &Config<'_>, spec: &str) -> Vec<(Range<usize>, String)> {
    let value = quoted(spec);
    if let Some(array) = config.array() {
        append(text, array.range.start, array.range.end - 1, array.elements.last().map(|value| value.start()..value.end()), &value)
    } else if let Some(root) = &config.root {
        append(text, root.range.start, root.range.end - 1, root.properties.last().map(|prop| prop.start()..prop.end()), &format!("\"plugin\": [{value}]"))
    } else {
        vec![(0..0, format!("{{\n  \"$schema\": \"{SCHEMA}\",\n  \"plugin\": [{value}]\n}}\n"))]
    }
}

fn comma(text: &str, start: usize, end: usize) -> Option<usize> {
    let mut scanner = Scanner::new(&text[start..end]);
    while let Some(token) = scanner.scan().expect("gap belongs to a parsed config") {
        if token == Token::Comma { return Some(start + scanner.token_start()) }
    }
    None
}

fn removal(text: &str, array: &Array<'_>, range: Range<usize>) -> Vec<(Range<usize>, String)> {
    let index = array.elements.iter().position(|value| value.start() == range.start).expect("selected entry belongs to array");
    let after = array.elements.get(index + 1).map_or(array.range.end - 1, Ranged::start);
    if let Some(comma) = comma(text, range.end, after) {
        return vec![(range, String::new()), (comma..comma + 1, String::new())];
    }
    if index > 0 && let Some(comma) = comma(text, array.elements[index - 1].end(), range.start) {
        return vec![(comma..comma + 1, String::new()), (range, String::new())];
    }
    vec![(range, String::new())]
}

#[cfg(test)]
#[path = "opencode_tests.rs"]
mod tests;
