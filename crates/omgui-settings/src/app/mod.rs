mod button_validation;
mod controls;
mod preferences;
mod profile;
mod schema;
mod validate;

pub use button_validation::{validate_button, validate_tile};
pub use controls::{ActionKind, Button, ButtonAction, ButtonCondition, Instances, ParamSpec, ParamType, TileDef};
pub use preferences::ThemePreferences;

pub use profile::{
    ActivityBarPlacement, Axis, Bar, HiddenStack, Layout, Origin, PINNED_COMPOSER_BAR, PROFILE_VERSION, Place, Profile, ProfileStamp,
    ProfileStamps, ProfileStore, Tile, TileInstance, TilePresentation, WindowTab, next_tile_tab, parse_tile_tab, tile_tab,
};
pub use schema::{
    ActiveProject, Appearance, ApprovalPreference, BrowserCapture, BusySendMode, CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, CHAT_TEXT_SIZE_DEFAULT, CHAT_TEXT_SIZE_MAX, CHAT_TEXT_SIZE_MIN, CHAT_TEXT_SIZE_STEP, CURRENT_VERSION, Config, DecisionDefault, Discovery, HarnessSettings, InteropHarness, InteropSettings,
    ComposerGlowPalette, ComposerGlowSettings, ComposerGlowSource,
    default_sandbox,
    NetworkSettings, Relay, SessionHook, SurfaceSettings, UnattendedSettings, UpdateChannel, UpdaterSettings, valid_chat_text_size,
};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use toml::{Table, Value};

pub(crate) fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("`{}` {}", key.into(), reason.into()))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnknownKey {
    path: Vec<String>,
    value: Value,
}

pub type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Clone, Debug)]
pub struct ConfigStore {
    path: PathBuf,
    cache: Arc<Mutex<Option<(Stamp, Config)>>>,
}

impl ConfigStore {
    pub fn in_dir(config_dir: &Path) -> Self {
        Self { path: config_dir.join("config.toml"), cache: Arc::default() }
    }

    pub fn path(&self) -> &Path { &self.path }

    pub fn load(&self) -> Result<Config> {
        let on_disk = stamp(&self.path);
        if let Some((cached, config)) = self.cache.locked().as_ref()
            && Some(*cached) == on_disk
        {
            return Ok(config.clone());
        }
        let Some(text) = omgui_fs::read_optional(&self.path).with_context(|| format!("can't read {}", self.path.display()))? else {
            *self.cache.locked() = None;
            return Ok(Config::default());
        };
        let config = Self::decode(&text)?;
        *self.cache.locked() = on_disk.map(|at| (at, config.clone()));
        Ok(config)
    }

    pub fn decode(bytes: &[u8]) -> Result<Config> {
        let text = std::str::from_utf8(bytes).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("the config isn't UTF-8: {e}")))?;
        let doc: Table = text.parse().map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("the config isn't valid TOML: {e}")))?;
        decode(doc)
    }

    pub fn save(&self, config: &Config) -> Result<()> {
        config.validate()?;
        *self.cache.locked() = None;
        omgui_fs::write_atomic(&self.path, encode(config)?.as_bytes(), None).with_context(|| format!("can't write {}", self.path.display()))?;
        let mut cached = config.clone();
        cached.legacy_theme = None;
        *self.cache.locked() = stamp(&self.path).map(|at| (at, cached));
        Ok(())
    }

    pub fn edit<R>(&self, change: impl FnOnce(&mut Config) -> R) -> Result<R> {
        let mut config = self.load()?;
        let before = config.clone();
        let out = change(&mut config);
        if config != before {
            self.save(&config)?;
        }
        Ok(out)
    }

    pub fn stamp(&self) -> Option<Stamp> { stamp(&self.path) }
}

fn decode(mut doc: Table) -> Result<Config> {
    let value = doc.remove("version").ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, "the config has no top level `version` key"))?;
    match value.as_integer().and_then(|v| u32::try_from(v).ok()) {
        None => return Err(invalid("version", format!("must be a non-negative integer, found {value}"))),
        Some(found) if found > CURRENT_VERSION => {
            return fail(Errc::Unsupported, format!("the config is schema version {found} but this app understands up to version {CURRENT_VERSION}; update the app to use it"));
        }
        Some(found) if found < CURRENT_VERSION => return fail(Errc::Unsupported, format!("there is no migration from config version {found} to {}", found + 1)),
        Some(_) => {}
    }
    // Migrate before strict decoding so old keys cannot be emitted again by the unknown-key store.
    if let Some(legacy) = doc.remove("jam") {
        let Value::Table(legacy) = legacy else { return Err(invalid("jam", "expected a table")); };
        let mut target = &mut doc;
        for key in ["extensions", "jam", "settings"] {
            target = target.entry(key).or_insert_with(|| Value::Table(Table::new())).as_table_mut()
                .ok_or_else(|| invalid(key, "expected a table"))?;
        }
        for (key, value) in legacy { target.entry(key).or_insert(value); }
    }
    let source = doc.clone();
    let mut ignored = Vec::new();
    let mut on_ignored = |path: serde_ignored::Path<'_>| ignored.extend(segments(&path));
    let mut config: Config = serde_path_to_error::deserialize(serde_ignored::Deserializer::new(doc, &mut on_ignored)).map_err(|e| {
        let key = e.path().to_string();
        invalid(if key == "." { "(top level)".to_owned() } else { key }, e.into_inner().message().to_owned())
    })?;
    if let Some(mode) = config.harness.approval_mode.take() {
        let adapter = match mode.as_str() {
            "always-ask" | "always-ask-cached" | "write" | "yolo" => Some("omp"),
            "default" | "plan" | "dontAsk" | "acceptEdits" | "bypassPermissions" | "auto" => Some("claude-code"),
            _ => None,
        };
        if let Some(adapter) = adapter {
            config.harness.approval_modes.entry(adapter.to_owned()).or_insert(ApprovalPreference { mode, selection: String::new() });
        }
    }
    config.unknown = ignored.into_iter().filter_map(|path| Some(UnknownKey { value: lookup(&source, &path)?.clone(), path })).collect();
    config.validate()?;
    Ok(config)
}

fn encode(config: &Config) -> Result<String> {
    let serialize = |e: toml::ser::Error| omgui_util_api::error::err(Errc::Internal, format!("can't serialize the config: {e}"));
    let mut doc = Table::try_from(config).map_err(serialize)?;
    doc.insert("version".to_owned(), Value::Integer(CURRENT_VERSION.into()));
    for key in &config.unknown {
        let Some((last, parents)) = key.path.split_last() else { continue };
        if parents.first().is_some_and(|key| key == "composer_glow") {
            doc.entry("composer_glow").or_insert_with(|| Value::Table(Table::new()));
        }
        if let Some(table) = parents.iter().try_fold(&mut doc, |table, k| table.get_mut(k)?.as_table_mut()) {
            table.entry(last.clone()).or_insert_with(|| key.value.clone());
        }
    }
    toml::to_string(&doc).map_err(serialize)
}

#[cfg(test)]
mod jam_tests;

fn segments(path: &serde_ignored::Path<'_>) -> Option<Vec<String>> {
    use serde_ignored::Path;
    match path {
        Path::Root => Some(Vec::new()),
        Path::Seq { .. } => None,
        Path::Map { parent, key } => {
            let mut v = segments(parent)?;
            v.push(key.clone());
            Some(v)
        }
        Path::Some { parent } | Path::NewtypeStruct { parent } | Path::NewtypeVariant { parent } => segments(parent),
    }
}

fn lookup<'a>(doc: &'a Table, path: &[String]) -> Option<&'a Value> {
    let (last, parents) = path.split_last()?;
    parents.iter().try_fold(doc, |table, key| table.get(key)?.as_table())?.get(last)
}
