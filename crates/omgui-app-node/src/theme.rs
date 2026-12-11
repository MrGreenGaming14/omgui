//! Electron's bounded data view of the shared theme engine and active profile.
mod assets;

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_settings::app::{Appearance, ColorScheme, Config, ConfigStore, Profile, ProfileStore, ThemeRef, valid_slug};
use omgui_theme::{self as engine, THEMES, Variant, local_metadata, read_local, wire};
use serde::{Deserialize, Serialize};
use toml::Value;
use toml_edit::DocumentMut;

use crate::{operation_error, runtime::{Lease, blocking}};

const PROFILE_BYTES: u64 = 2 * 1024 * 1024;
const EDIT_BYTES: usize = 8192;
const DIAGNOSTICS: usize = 128;
// The legacy catalog is process-local. A scan and all resolution against that scan
// are one transaction, even when the same addon serves more than one data directory.
static CATALOG: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    revision: String,
    active: String,
    profile_name: Option<String>,
    variant: &'static str,
    choices: Vec<Choice>,
    values: wire::Values,
    overrides: wire::Values,
    sources: wire::Values,
    recipe_slots: wire::Values,
    notices: Vec<String>,
    assets: Vec<assets::Asset>,
}

#[derive(Serialize)]
struct Choice {
    id: String,
    name: String,
    extends: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
enum Edit {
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
            Some(bytes) => ProfileStore::decode(bytes).map_err(|e| operation_error("Load active profile", e)),
            None => Ok((self.default.clone().expect("a missing profile has a seed"), Vec::new())),
        }
    }

    fn write(self, appearance: &Appearance) -> Result<()> {
        #[derive(Serialize)]
        struct ThemeTable<'a> { theme: &'a Appearance }
        let toml = |e| operation_error("Edit profile theme", e);
        let mut doc = match &self.bytes {
            Some(bytes) => std::str::from_utf8(bytes).map_err(|e| operation_error("Read profile", e))?
                .parse::<DocumentMut>().map_err(toml)?,
            None => toml_edit::ser::to_document(&self.default.expect("a missing profile has a seed"))
                .map_err(|e| operation_error("Create default profile", e))?,
        };
        let mut change = toml_edit::ser::to_document(&ThemeTable { theme: appearance })
            .map_err(|e| operation_error("Serialize profile theme", e))?;
        doc["theme"] = change.remove("theme").expect("theme field is serialized");
        let save = || -> io::Result<()> {
            let parent = self.path.parent().expect("profile file in profile directory");
            let root = parent.parent().expect("profile directory in profiles root");
            if !optional_dir(root)? { fs::create_dir_all(root)?; }
            if !optional_dir(parent)? { fs::create_dir(parent)?; }
            let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
            temporary.write_all(doc.to_string().as_bytes())?;
            temporary.as_file().sync_all()?;
            match &self.bytes {
                Some(original) => {
                    if optional_document(&self.path)?.as_ref() != Some(original) {
                        return Err(io::Error::other("The active profile changed on disk; reopen Appearance and try again"));
                    }
                    temporary.persist(&self.path).map_err(|e| e.error)?;
                }
                None => { temporary.persist_noclobber(&self.path).map_err(|e| e.error)?; }
            }
            omgui_util::fs::sync_dir(parent)
        };
        save().map_err(|e| operation_error("Save active profile", e))
    }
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
        .map_err(|e| operation_error("Read appearance preferences", e))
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
    if let Ok(entries) = engine::local_paths(themes, engine::MAX_THEMES) {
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
        && let Ok(entries) = engine::local_paths(path, *remaining) {
        *remaining -= entries.len();
        for entry in entries { stamp_tree(&entry, depth - 1, remaining, hash); }
    }
}

fn read(data: &Path, dark: bool, known: Option<&str>) -> Option<Snapshot> {
    let raw = read_config(data);
    let settings = raw.as_ref().map_err(|e| operation_error("Read appearance preferences", e)).and_then(|c| config(c.as_deref()));
    let fallback = Config::default();
    let config = settings.as_ref().unwrap_or(&fallback);
    let source = ProfileSource::read(data, config);
    let themes = data.join("themes");
    let revision = revision(data, dark, &raw, &source, &themes);
    if known == Some(revision.as_str()) { return None; }
    let preferred = preferred(config, dark);
    let mut notices = Vec::new();
    if settings.is_err() { notices.push("Appearance preferences could not be read; using defaults".into()); }
    let profile = source.as_ref().map_err(|e| operation_error("Read active profile", e)).and_then(ProfileSource::profile);
    let (appearance, profile_name) = match profile {
        Ok((profile, warnings)) => {
            notices.extend(warnings);
            let name = (settings.is_ok() && !profile.name.trim().is_empty()).then_some(profile.name);
            (profile.appearance, name)
        }
        Err(e) => { notices.push(e.to_string()); (Appearance::default(), None) }
    };
    let catalog = CATALOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    notices.extend(engine::scan_themes(&themes));
    let (set, mut wire, errors) = wire::resolve(&appearance, preferred);
    let mut choices: Vec<Choice> = THEMES.iter().map(|&(id, name, _)| Choice { id: id.into(), name: name.into(), extends: None }).collect();
    choices.extend(engine::user_themes().into_iter().map(|t| Choice { id: t.id, name: t.name, extends: t.extends }));
    drop(catalog);
    let active = if choices.iter().any(|c| c.id == appearance.theme.as_str()) { appearance.theme.0 } else { ThemeRef::SYSTEM.into() };
    notices.extend(errors.into_iter().map(|e| e.to_string()));
    let profile_fonts = source.ok().map(|profile| profile.path.with_file_name("fonts"));
    let assets = assets::collect(&set, profile_fonts.as_deref(), &mut wire, &mut notices);
    #[cfg(not(windows))]
    if set.window_backdrop() != engine::Backdrop::None { notices.push("System backdrop is not supported in this renderer".into()); }
    notices.truncate(DIAGNOSTICS);
    for notice in &mut notices {
        if !notice.starts_with("Theme:") { notice.insert_str(0, "Theme: "); }
        notice.truncate(notice.floor_char_boundary(2048));
    }
    Some(Snapshot {
        revision, active, profile_name, variant: set.variant.as_str(), choices, values: wire.values,
        overrides: wire.overrides, sources: wire.sources, recipe_slots: wire.recipe_slots, notices, assets,
    })
}


fn checked_value(key: &str, input: &str) -> Result<Value> {
    let input = input.trim();
    if input.is_empty() || input.len() > 4096 || input.chars().any(char::is_control) {
        return Err(Error::from_reason("An override must be nonempty and at most 4096 bytes"));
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
    let mut trial = (*engine::builtin_tokens(Variant::Dark)).clone();
    if let Some(err) = trial.apply_table(&layer).first() {
        return Err(operation_error("Invalid theme override", err));
    }
    Ok(authored)
}

fn validate_id(id: &str) -> Result<()> {
    if id.len() <= 128 && valid_slug(id) && !THEMES.iter().any(|&(builtin, ..)| builtin == id) { Ok(()) }
    else { Err(Error::from_reason("Invalid user theme ID")) }
}

fn validate_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) { Ok(name) }
    else { Err(Error::from_reason("A theme name must be nonempty and at most 256 bytes")) }
}

fn edit(data: &Path, dark: bool, edit: Edit) -> Result<()> {
    let raw = read_config(data).map_err(|e| operation_error("Read appearance preferences", e))?;
    let config = config(raw.as_deref())?;
    let preferred = preferred(&config, dark);
    let source = ProfileSource::read(data, &config).map_err(|e| operation_error("Read active profile", e))?;
    let before = source.profile()?.0.appearance;
    let mut appearance = before.clone();
    let dir = data.join("themes");
    let _catalog = CATALOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    engine::scan_themes(&dir);
    match edit {
        Edit::Select { id } => {
            if !engine::theme_choices().iter().any(|(choice, _)| choice == &id) { return Err(Error::from_reason("Unknown theme")); }
            appearance.theme = ThemeRef(id);
            if appearance.theme.as_str() == ThemeRef::SYSTEM && config.color_scheme.is_some() {
                crate::preferences::clear_legacy_color_scheme(data)?;
            }
        }
        Edit::Override { key, value } => {
            if key.len() > 128 || !key.contains('.') || !key.split('.').all(|part| !part.is_empty()
                && part.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))) {
                return Err(Error::from_reason("Invalid theme token name"));
            }
            let value = value.as_deref().map(|input| checked_value(&key, input)).transpose()?;
            engine::set_override(&mut appearance.overrides, &key, value);
        }
        Edit::Plain { value } => {
            let base = if value { false } else {
                engine::resolve(&Appearance { theme: appearance.theme.clone(), ..Appearance::default() }, preferred).0.window.plain
            };
            engine::set_override(&mut appearance.overrides, "window.plain", (value || base).then_some(Value::Boolean(value)));
        }
        Edit::Save { id, name, include_sizing, extend } => {
            validate_id(&id)?;
            appearance = engine::save_as_theme_named(&dir, &id, validate_name(&name)?, &appearance, preferred, include_sizing, extend)
                .map_err(|e| operation_error("Save theme", e))?;
        }
        Edit::Export { id, name } => {
            validate_id(&id)?;
            let set = engine::resolve(&appearance, preferred).0;
            return engine::export_theme_named(&dir, &id, validate_name(&name)?, &set).map_err(|e| operation_error("Export theme", e));
        }
        Edit::Delete { id } => {
            validate_id(&id)?;
            engine::delete_theme(&dir, &id).map_err(|e| operation_error("Delete theme", e))?;
            if appearance.theme.as_str() == id { appearance.theme = ThemeRef::default(); }
        }
    }
    if appearance != before { source.write(&appearance)?; }
    Ok(())
}

#[napi]
pub(crate) async fn theme_read(data_dir: String, dark: bool, revision: Option<String>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    lease.observe_theme_system(dark);
    blocking(move || {
        let snapshot = read(lease.data_dir(), dark, revision.as_deref());
        serde_json::to_string(&snapshot).map_err(|e| operation_error("Serialize theme", e))
    }).await
}

#[napi]
pub(crate) async fn theme_edit(data_dir: String, json: String) -> Result<()> {
    if json.len() > EDIT_BYTES { return Err(Error::from_reason("Theme edit request is too large")); }
    let change = serde_json::from_str(&json).map_err(|e| operation_error("Read theme edit", e))?;
    let lease = Lease::acquire(data_dir).await?;
    // Share the profile transaction with user-tile writes to avoid lost profile fields.
    lease.user_tiles(move |lease, _| edit(lease.data_dir(), lease.theme_system_dark(), change)).await
}
