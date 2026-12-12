//! Bounded theme snapshots and profile edits scoped to one app data directory.
mod assets;

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_settings::app::{Appearance, ColorScheme, Config, ConfigStore, Profile, ProfileStore, ThemeRef, valid_slug};
use crate::{THEMES, ThemeCatalog, Variant, local_metadata, read_local, wire};
use serde::{Deserialize, Serialize};
use toml::Value;
use toml_edit::DocumentMut;

pub use assets::Asset;

const PROFILE_BYTES: u64 = 2 * 1024 * 1024;
const DIAGNOSTICS: usize = 128;
pub const SCHEMA_VERSION: u32 = 1;

pub struct ThemeService<'a> {
    data: &'a Path,
}

impl<'a> ThemeService<'a> {
    pub fn new(data: &'a Path) -> Self { Self { data } }

    /// Scan without resolving a profile or loading its asset payloads.
    pub fn catalog(&self) -> (ThemeCatalog, Vec<String>) {
        ThemeCatalog::scan(&self.data.join("themes"))
    }

    /// Returns `None` if the supplied revision still describes the active appearance.
    pub fn read(&self, dark: bool, known: Option<&str>) -> Option<ThemeSnapshot> {
        read(self.data, dark, known)
    }

    /// Callers should serialize edits with other profile and config writes.
    pub fn edit(&self, dark: bool, command: ThemeCommand) -> Result<()> {
        edit(self.data, dark, command)
    }
}

/// Renderer API v1. Colors are sRGB `#rrggbb[aa]`, lengths are logical pixels,
/// and numeric tokens use decimal strings. Recipe names identify semantic parts.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSnapshot {
    pub schema_version: u32,
    pub revision: String,
    pub active: String,
    pub profile_name: Option<String>,
    pub variant: &'static str,
    pub choices: Vec<ThemeChoice>,
    pub values: wire::Values,
    pub overrides: wire::Values,
    pub sources: wire::Values,
    pub recipes: wire::Recipes,
    pub notices: Vec<String>,
    pub assets: Vec<Asset>,
}

#[derive(Serialize)]
pub struct ThemeChoice {
    pub id: String,
    pub name: String,
    pub extends: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum ThemeCommand {
    Select { id: String },
    Override { key: String, value: Option<String> },
    Plain { value: bool },
    Save { id: String, name: String, include_sizing: bool, extend: bool },
    Export { id: String, name: String },
    Delete { id: String },
}

struct ProfileSource {
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    default: Option<Profile>,
}

impl ProfileSource {
    fn read(data: &Path, config: &Config) -> io::Result<Self> {
        if !valid_slug(&config.profile) || config.profile.len() > 128 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid active profile id"));
        }
        let root = data.join("profiles");
        let fresh = !optional_dir(&root)?;
        let store = ProfileStore::new(root);
        let path = store.path(&config.profile);
        let bytes = if !fresh && optional_dir(&store.dir(&config.profile))? { optional_document(&path)? } else { None };
        let default = (bytes.is_none() && config.profile == "default").then(|| Profile::new(config.legacy_theme.clone().unwrap_or_default(), fresh));
        if bytes.is_none() && default.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("active profile `{}` not found", config.profile)));
        }
        Ok(Self { path, bytes, default })
    }

    fn profile(&self) -> Result<(Profile, Vec<String>)> {
        match &self.bytes {
            Some(bytes) => ProfileStore::decode(bytes).context("Load active profile"),
            None => Ok((self.default.clone().expect("a missing profile has a seed"), Vec::new())),
        }
    }

    fn write(self, appearance: &Appearance) -> Result<()> {
        #[derive(Serialize)]
        struct ThemeTable<'a> { theme: &'a Appearance }
        let mut doc = match &self.bytes {
            Some(bytes) => parse_document(bytes).context("Read profile")?,
            None => toml_edit::ser::to_document(&self.default.expect("a missing profile has a seed"))
                .map_err(|e| Error::new(Errc::Internal, format!("Create default profile: {e}")))?,
        };
        let mut change = toml_edit::ser::to_document(&ThemeTable { theme: appearance })
            .map_err(|e| Error::new(Errc::Internal, format!("Serialize profile theme: {e}")))?;
        doc["theme"] = change.remove("theme").expect("theme field is serialized");
        let save = || -> io::Result<()> {
            let parent = self.path.parent().expect("profile file in profile directory");
            let root = parent.parent().expect("profile directory in profiles root");
            if !optional_dir(root)? { fs::create_dir_all(root)?; }
            if !optional_dir(parent)? { fs::create_dir(parent)?; }
            write_document(&self.path, self.bytes.as_deref(), doc)
        };
        save().context("Save active profile")
    }
}

fn parse_document(bytes: &[u8]) -> Result<DocumentMut> {
    std::str::from_utf8(bytes).map_err(|e| Error::new(Errc::Parse, e.to_string()))?
        .parse::<DocumentMut>().map_err(|e| Error::new(Errc::Parse, e.to_string()))
}

fn write_document(path: &Path, original: Option<&[u8]>, doc: DocumentMut) -> io::Result<()> {
    let parent = path.parent().expect("document in data directory");
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(doc.to_string().as_bytes())?;
    temporary.as_file().sync_all()?;
    if let Some(original) = original {
        if optional_document(path)?.as_deref() != Some(original) {
            return Err(io::Error::other(format!("{} changed on disk; reopen Appearance and try again", path.display())));
        }
        temporary.persist(path).map_err(|e| e.error)?;
    } else {
        temporary.persist_noclobber(path).map_err(|e| e.error)?;
    }
    omgui_util::fs::sync_dir(parent)
}

// Selecting System supersedes the old app-wide choice, not unrelated preferences.
fn clear_legacy_color_scheme(data: &Path, original: &[u8]) -> Result<()> {
    let mut doc = parse_document(original).context("Read app config")?;
    // toml_edit attaches standalone comments to the following key.
    if let Some(prefix) = doc.as_table().key("color_scheme").and_then(|k| k.leaf_decor().prefix())
        .and_then(|raw| raw.as_str()).filter(|s| s.contains('#')) {
        doc.set_trailing(format!("{}{prefix}", doc.trailing().as_str().unwrap_or("")));
    }
    doc.remove("color_scheme");
    write_document(ConfigStore::in_dir(data).path(), Some(original), doc).context("Save app config")
}

fn optional_dir(path: &Path) -> io::Result<bool> {
    match local_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} isn't a directory", path.display()))),
    }
}

fn optional_document(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match read_local(path, PROFILE_BYTES) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_config(data: &Path) -> io::Result<Option<Vec<u8>>> {
    optional_document(ConfigStore::in_dir(data).path())
}

fn config(raw: Option<&[u8]>) -> Result<Config> {
    raw.map(ConfigStore::decode).transpose().map(|c| c.unwrap_or_default())
        .context("Read appearance preferences")
}

fn preferred(config: &Config, dark: bool) -> Variant {
    match config.color_scheme {
        Some(ColorScheme::Dark) => Variant::Dark,
        Some(ColorScheme::Light) => Variant::Light,
        None if dark => Variant::Dark,
        None => Variant::Light,
    }
}

fn revision(data: &Path, dark: bool, cfg: &io::Result<Option<Vec<u8>>>, profile: &io::Result<ProfileSource>, themes: &Path) -> String {
    let mut hash = DefaultHasher::new();
    SCHEMA_VERSION.hash(&mut hash);
    data.hash(&mut hash);
    dark.hash(&mut hash);
    match cfg { Ok(bytes) => bytes.hash(&mut hash), Err(e) => e.to_string().hash(&mut hash) }
    match profile {
        Ok(source) => {
            source.path.hash(&mut hash);
            source.bytes.hash(&mut hash);
            stamp_tree(&source.path.with_file_name("fonts"), 1, &mut 128, &mut hash);
        }
        Err(e) => e.to_string().hash(&mut hash),
    }
    stamp(themes, &mut hash);
    if let Ok(entries) = crate::local_paths(themes, crate::MAX_THEMES) {
        for entry in entries {
            match stamp(&entry, &mut hash) {
                Some(meta) if meta.is_dir() => {
                    stamp(&entry.join("theme.toml"), &mut hash);
                    stamp_tree(&entry.join("fonts"), 1, &mut 128, &mut hash);
                    stamp_tree(&entry.join("icons"), 1, &mut 128, &mut hash);
                    stamp_tree(&entry.join("images"), 8, &mut 512, &mut hash);
                }
                _ => {}
            }
        }
    }
    format!("{:016x}", hash.finish())
}

fn stamp(path: &Path, hash: &mut DefaultHasher) -> Option<fs::Metadata> {
    path.file_name().hash(hash);
    match local_metadata(path) {
        Ok(meta) => {
            (meta.is_dir(), meta.is_file(), meta.len(), meta.modified().ok(), meta.created().ok()).hash(hash);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                (meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(hash);
            }
            Some(meta)
        }
        Err(e) => { e.kind().hash(hash); None }
    }
}

fn stamp_tree(path: &Path, depth: usize, remaining: &mut usize, hash: &mut DefaultHasher) {
    if stamp(path, hash).is_some_and(|meta| meta.is_dir()) && depth > 0 && *remaining > 0
        && let Ok(entries) = crate::local_paths(path, *remaining) {
        *remaining -= entries.len();
        for entry in entries { stamp_tree(&entry, depth - 1, remaining, hash); }
    }
}

fn read(data: &Path, dark: bool, known: Option<&str>) -> Option<ThemeSnapshot> {
    let raw = read_config(data);
    let settings = raw.as_ref().ok().and_then(|c| config(c.as_deref()).ok());
    let fallback = Config::default();
    let config = settings.as_ref().unwrap_or(&fallback);
    let source = ProfileSource::read(data, config);
    let themes = data.join("themes");
    let revision = revision(data, dark, &raw, &source, &themes);
    if known == Some(revision.as_str()) { return None; }
    let preferred = preferred(config, dark);
    let mut notices = Vec::new();
    if settings.is_none() { notices.push("Appearance preferences could not be read; using defaults".into()); }
    let profile = source.as_ref().map_err(|e| Error::new(Errc::Io, format!("Read active profile: {e}"))).and_then(ProfileSource::profile);
    let (appearance, profile_name) = match profile {
        Ok((profile, warnings)) => {
            notices.extend(warnings);
            let name = (settings.is_some() && !profile.name.trim().is_empty()).then_some(profile.name);
            (profile.appearance, name)
        }
        Err(e) => { notices.push(e.to_string()); (Appearance::default(), None) }
    };
    let (catalog, warnings) = ThemeCatalog::scan(&themes);
    notices.extend(warnings);
    let (set, mut wire, errors) = wire::resolve(&catalog, &appearance, preferred);
    let mut choices: Vec<_> = THEMES.iter().map(|&(id, name, _)| ThemeChoice { id: id.into(), name: name.into(), extends: None }).collect();
    choices.extend(catalog.user_themes().iter().map(|t| ThemeChoice { id: t.id.clone(), name: t.name.clone(), extends: t.extends.clone() }));
    let active = if choices.iter().any(|c| c.id == appearance.theme.as_str()) { appearance.theme.0 } else { ThemeRef::SYSTEM.into() };
    notices.extend(errors.into_iter().map(|e| e.to_string()));
    let profile_fonts = source.ok().map(|profile| profile.path.with_file_name("fonts"));
    let assets = assets::collect(&set, profile_fonts.as_deref(), &mut wire, &mut notices);
    notices.truncate(DIAGNOSTICS);
    for notice in &mut notices {
        if !notice.starts_with("Theme:") { notice.insert_str(0, "Theme: "); }
        notice.truncate(notice.floor_char_boundary(2048));
    }
    Some(ThemeSnapshot {
        schema_version: SCHEMA_VERSION,
        revision, active, profile_name, variant: set.variant.as_str(), choices, values: wire.values,
        overrides: wire.overrides, sources: wire.sources, recipes: wire.recipes, notices, assets,
    })
}

fn checked_value(key: &str, input: &str) -> Result<Value> {
    let input = input.trim();
    if input.is_empty() || input.len() > 4096 || input.chars().any(char::is_control) {
        return fail(Errc::InvalidArgument, "An override must be nonempty and at most 4096 bytes");
    }
    let family = key.strip_prefix("font.").is_some_and(|key| !key.contains('.') || key.ends_with(".family"));
    let authored = if family && !input.starts_with(['"', '\'']) {
        Value::String(input.to_owned())
    } else {
        match format!("value = {input}").parse::<toml::Table>() {
            Ok(mut table) if table.len() == 1 && !matches!(table.get("value"), Some(Value::Table(_) | Value::Datetime(_))) => {
                table.remove("value").unwrap_or_else(|| Value::String(input.to_owned()))
            }
            _ => Value::String(input.to_owned()),
        }
    };
    let mut layer = toml::Table::new();
    layer.insert(key.to_owned(), authored.clone());
    let mut trial = (*crate::builtin_tokens(Variant::Dark)).clone();
    if let Some(err) = trial.apply_table(&layer).first() {
        return fail(Errc::InvalidArgument, format!("Invalid theme override: {err}"));
    }
    Ok(authored)
}

fn validate_id(id: &str) -> Result<()> {
    if id.len() <= 128 && valid_slug(id) && !THEMES.iter().any(|&(builtin, ..)| builtin == id) { Ok(()) }
    else { fail(Errc::InvalidArgument, "Invalid user theme ID") }
}

fn validate_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) { Ok(name) }
    else { fail(Errc::InvalidArgument, "A theme name must be nonempty and at most 256 bytes") }
}

fn edit(data: &Path, dark: bool, command: ThemeCommand) -> Result<()> {
    let raw = read_config(data).context("Read appearance preferences")?;
    let config = config(raw.as_deref())?;
    let preferred = preferred(&config, dark);
    let source = ProfileSource::read(data, &config).context("Read active profile")?;
    let before = source.profile()?.0.appearance;
    let mut appearance = before.clone();
    let dir = data.join("themes");
    match command {
        ThemeCommand::Select { id } => {
            if !THEMES.iter().any(|&(builtin, ..)| builtin == id)
                && !ThemeCatalog::scan(&dir).0.user_themes().iter().any(|t| t.id == id) {
                return fail(Errc::InvalidArgument, "Unknown theme");
            }
            appearance.theme = ThemeRef(id);
            if appearance.theme.as_str() == ThemeRef::SYSTEM && config.color_scheme.is_some() && let Some(original) = raw.as_deref() {
                clear_legacy_color_scheme(data, original)?;
            }
        }
        ThemeCommand::Override { key, value } => {
            if key.len() > 128 || !key.contains('.') || !key.split('.').all(|part| !part.is_empty()
                && part.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))) {
                return fail(Errc::InvalidArgument, "Invalid theme token name");
            }
            let value = value.as_deref().map(|input| checked_value(&key, input)).transpose()?;
            crate::set_override(&mut appearance.overrides, &key, value);
        }
        ThemeCommand::Plain { value } => {
            let base = if value { false } else {
                ThemeCatalog::scan(&dir).0.resolve(&Appearance { theme: appearance.theme.clone(), ..Appearance::default() }, preferred).0.window.plain
            };
            crate::set_override(&mut appearance.overrides, "window.plain", (value || base).then_some(Value::Boolean(value)));
        }
        ThemeCommand::Save { id, name, include_sizing, extend } => {
            validate_id(&id)?;
            appearance = ThemeCatalog::scan(&dir).0.save_as_theme_named(&dir, &id, validate_name(&name)?, &appearance, preferred, include_sizing, extend)
                .context("Save theme")?;
        }
        ThemeCommand::Export { id, name } => {
            validate_id(&id)?;
            let set = ThemeCatalog::scan(&dir).0.resolve(&appearance, preferred).0;
            return crate::export_theme_named(&dir, &id, validate_name(&name)?, &set).context("Export theme");
        }
        ThemeCommand::Delete { id } => {
            validate_id(&id)?;
            crate::delete_theme(&dir, &id).context("Delete theme")?;
            if appearance.theme.as_str() == id { appearance.theme = ThemeRef::default(); }
        }
    }
    if appearance != before { source.write(&appearance)?; }
    Ok(())
}
