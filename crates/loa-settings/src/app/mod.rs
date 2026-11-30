//! The app's own `config.toml` with a schema version. Keys this build does not know are kept on load and
//! written back on save, so a newer app's additive keys survive an older app's edit.

mod schema;
mod validate;

pub use schema::{
    ActiveProject, Appearance, BrowserCapture, CURRENT_VERSION, Config, DEFAULT_PORT, DecisionDefault, Discovery, HarnessSettings,
    McpServer, NetworkSettings, ProjectSettings, Relay, RemoteHost, SurfaceSettings, ThemeRef, UnattendedSettings, UpdaterSettings,
};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use loa_util::LockExt;
use loa_util::error::{Context, Errc, Error, Result, fail};
use tokio::sync::watch;
use toml::{Table, Value};

/// An [`Errc::InvalidArgument`] error naming the dotted `key`.
pub(crate) fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Error {
    Error::new(Errc::InvalidArgument, format!("`{}` {}", key.into(), reason.into()))
}

/// A key the schema does not know, by its table path, kept for the next save.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnknownKey {
    path: Vec<String>,
    value: Value,
}

/// Modification time and length of the file: the read cache's key.
type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Reads and writes `config.toml` in one directory; clones share the save counter and the read cache.
#[derive(Clone, Debug)]
pub struct ConfigStore {
    path: PathBuf,
    saves: Arc<watch::Sender<u64>>,
    cache: Arc<Mutex<Option<(Stamp, Config)>>>,
}

impl ConfigStore {
    pub fn in_dir(config_dir: &Path) -> Self {
        Self { path: config_dir.join("config.toml"), saves: Arc::new(watch::Sender::new(0)), cache: Arc::default() }
    }

    pub fn path(&self) -> &Path { &self.path }

    /// The file, or the defaults when it does not exist; an unchanged file comes from memory. Another schema version is refused.
    pub fn load(&self) -> Result<Config> {
        let on_disk = stamp(&self.path);
        if let Some((cached, config)) = self.cache.locked().as_ref()
            && Some(*cached) == on_disk
        {
            return Ok(config.clone());
        }
        let Some(text) = loa_util::fs::read_optional(&self.path).with_context(|| format!("can't read {}", self.path.display()))? else {
            *self.cache.locked() = None;
            return Ok(Config::default());
        };
        let text = String::from_utf8(text).map_err(|e| Error::new(Errc::Parse, format!("the config isn't UTF-8: {e}")))?;
        let doc: Table = text.parse().map_err(|e| Error::new(Errc::Parse, format!("the config isn't valid TOML: {e}")))?;
        let config = decode(doc)?;
        *self.cache.locked() = on_disk.map(|at| (at, config.clone()));
        Ok(config)
    }

    /// Validates `config` and replaces the file with it atomically.
    pub fn save(&self, config: &Config) -> Result<()> {
        config.validate()?;
        *self.cache.locked() = None;
        loa_util::fs::write_atomic(&self.path, encode(config)?.as_bytes(), None).with_context(|| format!("can't write {}", self.path.display()))?;
        *self.cache.locked() = stamp(&self.path).map(|at| (at, config.clone()));
        self.saves.send_modify(|n| *n += 1);
        Ok(())
    }

    /// Loads, lets `change` edit and saves when anything changed, so keys others wrote meanwhile survive.
    pub fn edit<R>(&self, change: impl FnOnce(&mut Config) -> R) -> Result<R> {
        let mut config = self.load()?;
        let before = config.clone();
        let out = change(&mut config);
        if config != before {
            self.save(&config)?;
        }
        Ok(out)
    }

    /// Counts the saves made through this store and its clones.
    pub fn watch(&self) -> watch::Receiver<u64> { self.saves.subscribe() }
}

/// Turns a document into a validated [`Config`], keeping the keys the schema ignores.
fn decode(mut doc: Table) -> Result<Config> {
    let value = doc.remove("version").ok_or_else(|| Error::new(Errc::InvalidArgument, "the config has no top level `version` key"))?;
    match value.as_integer().and_then(|v| u32::try_from(v).ok()) {
        None => return Err(invalid("version", format!("must be a non-negative integer, found {value}"))),
        Some(found) if found > CURRENT_VERSION => {
            return fail(Errc::Unsupported, format!("the config is schema version {found} but this app understands up to version {CURRENT_VERSION}; update the app to use it"));
        }
        Some(found) if found < CURRENT_VERSION => return fail(Errc::Unsupported, format!("there is no migration from config version {found} to {}", found + 1)),
        Some(_) => {}
    }
    let source = doc.clone();
    let mut ignored = Vec::new();
    let mut on_ignored = |path: serde_ignored::Path<'_>| ignored.extend(segments(&path));
    let mut config: Config = serde_path_to_error::deserialize(serde_ignored::Deserializer::new(doc, &mut on_ignored)).map_err(|e| {
        let key = e.path().to_string();
        invalid(if key == "." { "(top level)".to_owned() } else { key }, e.into_inner().message().to_owned())
    })?;
    config.unknown = ignored.into_iter().filter_map(|path| Some(UnknownKey { value: lookup(&source, &path)?.clone(), path })).collect();
    config.validate()?;
    Ok(config)
}

/// The TOML text of `config`, version and unknown keys included.
fn encode(config: &Config) -> Result<String> {
    let serialize = |e: toml::ser::Error| Error::new(Errc::Internal, format!("can't serialize the config: {e}"));
    let mut doc = Table::try_from(config).map_err(serialize)?;
    doc.insert("version".to_owned(), Value::Integer(CURRENT_VERSION.into()));
    for key in &config.unknown {
        // A key whose parent table is gone (a deleted server or project) goes with it.
        let Some((last, parents)) = key.path.split_last() else { continue };
        if let Some(table) = parents.iter().try_fold(&mut doc, |table, k| table.get_mut(k)?.as_table_mut()) {
            table.entry(last.clone()).or_insert_with(|| key.value.clone());
        }
    }
    toml::to_string(&doc).map_err(serialize)
}

/// The table keys of an ignored value; `None` inside arrays, which the schema has none of tables.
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
