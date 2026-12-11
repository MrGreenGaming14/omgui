//! Electron's profile-backed tile catalog. The portable profile carries requests,
//! not permission decisions or per-instance data.
use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use omgui_settings::app::{CURRENT_VERSION, ConfigStore, Instances, Profile, TileDef, valid_control_id, valid_slug};
use serde::{Deserialize, Serialize, de::IntoDeserializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::{Builder, NamedTempFile};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, value};

const PROFILE_FILE: &str = "profile.toml";
const PRIVATE_DIR: &str = ".user-tiles";
const AUTHORED_DIR: &str = "user-tiles";
const SESSION_READ: &str = "session.read";
const MAX_DEFS: usize = 64;
const MAX_ID: usize = 64;
const MAX_TITLE: usize = 128;
const MAX_SOURCE: usize = 64 * 1024;
const MAX_MANIFEST: usize = 2 * 1024 * 1024;
const MAX_STATE: usize = 16 * 1024;
const MAX_INPUT: usize = 6 * (MAX_SOURCE + MAX_TITLE) + 1024;
const FINGERPRINT_LEN: usize = 64;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UserTileDef {
    pub id: String,
    pub title: String,
    pub source: String,
    pub session_read: bool,
    pub multiple: bool,
    pub granted: bool,
    pub revision: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnavailableTile {
    id: String,
    title: String,
    script_path: String,
}

#[derive(Default)]
struct CatalogEntries {
    definitions: Vec<UserTileDef>,
    unavailable: Vec<UnavailableTile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveInput {
    id: String,
    title: String,
    source: String,
    session_read: bool,
}

pub(crate) struct Instance<'a> {
    pub id: &'a str,
    uuid: &'a str,
}

pub(crate) struct LoadedTile {
    profile: ActiveProfile,
    grant_revision: String,
    pub definition: UserTileDef,
}

struct ActiveProfile {
    dir: PathBuf,
}

struct Manifest {
    doc: DocumentMut,
    imported: bool,
}

/// Only the editor catalog is cached. Execution and consent re-read the actual
/// definition, script and grant before allowing any selected-session access.
#[derive(Default)]
pub(crate) struct Catalog {
    watch: Watch,
    revision: u64,
    json: Option<String>,
}

#[derive(Default)]
struct Watch(HashMap<PathBuf, Option<Stamp>>);

#[derive(PartialEq, Eq)]
struct Stamp {
    kind: fs::FileType,
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, u32, i64, i64),
}

impl Stamp {
    fn for_path(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path).ok().as_ref().map(Self::of)
    }

    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            kind: meta.file_type(),
            len: if meta.is_dir() { 0 } else { meta.len() },
            modified: if meta.is_dir() { None } else { meta.modified().ok() },
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: {
                let (changed, changed_ns) = if meta.is_dir() { (0, 0) } else { (meta.ctime(), meta.ctime_nsec()) };
                (meta.dev(), meta.ino(), meta.mode(), changed, changed_ns)
            },
        }
    }
}

impl Watch {
    fn add(&mut self, path: &Path) {
        if !self.0.contains_key(path) {
            self.0.insert(path.to_owned(), Stamp::for_path(path));
        }
    }

    fn changed(&self) -> bool {
        self.0.iter().any(|(path, last)| &Stamp::for_path(path) != last)
    }
}

impl Catalog {
    pub(crate) fn read(&mut self, data: &Path, known: Option<&str>) -> io::Result<Option<String>> {
        if self.json.is_none() || self.watch.changed() {
            #[derive(Serialize)]
            struct Snapshot<'a> {
                revision: &'a str,
                definitions: Vec<UserTileDef>,
                unavailable: Vec<UnavailableTile>,
                notices: Vec<String>,
            }

            let mut watch = Watch::default();
            let mut notices = Vec::new();
            let CatalogEntries { definitions, unavailable } = match scan_catalog(data, &mut watch, &mut notices) {
                Ok(entries) => entries,
                Err(error) => {
                    notice(&mut notices, format_args!("Could not read the active tile profile: {error}"));
                    CatalogEntries::default()
                }
            };
            self.revision += 1;
            let revision = self.revision.to_string();
            self.json = Some(serde_json::to_string(&Snapshot { revision: &revision, definitions, unavailable, notices }).map_err(malformed)?);
            self.watch = watch;
        }
        Ok(if known.and_then(|value| value.parse().ok()) == Some(self.revision) { None } else { self.json.clone() })
    }
}

fn notice(notices: &mut Vec<String>, message: std::fmt::Arguments<'_>) {
    if notices.len() < MAX_DEFS {
        use std::fmt::Write as _;
        struct Bounded(String);
        impl std::fmt::Write for Bounded {
            fn write_str(&mut self, text: &str) -> std::fmt::Result {
                let remaining = 1_024 - self.0.len();
                if text.len() > remaining {
                    self.0.push_str(&text[..text.floor_char_boundary(remaining)]);
                    return Err(std::fmt::Error);
                }
                self.0.push_str(text);
                Ok(())
            }
        }
        let mut result = Bounded(String::new());
        let _ = result.write_fmt(message);
        notices.push(result.0);
    }
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn malformed(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn missing(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message.into())
}

fn validate_id(id: &str) -> io::Result<()> {
    if id.len() <= MAX_ID && valid_slug(id) {
        Ok(())
    } else {
        Err(invalid("Invalid user tile definition ID"))
    }
}

pub(crate) fn parse_instance(key: &str) -> io::Result<Instance<'_>> {
    let (id, uuid) = key.strip_prefix("user:").and_then(|tail| tail.split_once(':'))
        .ok_or_else(|| invalid("Invalid user tile instance key"))?;
    validate_id(id)?;
    let valid_uuid = uuid.len() == 36 && uuid.bytes().enumerate().all(|(i, byte)| {
        if matches!(i, 8 | 13 | 18 | 23) { byte == b'-' }
        else { matches!(byte, b'0'..=b'9' | b'a'..=b'f') }
    });
    if !valid_uuid {
        return Err(invalid("Invalid user tile instance UUID"));
    }
    Ok(Instance { id, uuid })
}

fn checked_entry(path: &Path, directory: bool) -> io::Result<Option<Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let linked = meta.file_type().is_symlink();
    #[cfg(windows)]
    let linked = linked || {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT (also junctions)
    };
    if linked || if directory { !meta.is_dir() } else { !meta.is_file() } {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("Unsafe tile storage path: {}", path.display())));
    }
    Ok(Some(meta))
}

fn checked_dir(path: &Path, create: bool) -> io::Result<bool> {
    if checked_entry(path, true)?.is_some() {
        return Ok(true);
    }
    if !create {
        return Ok(false);
    }
    match fs::create_dir(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(checked_entry(path, true)?.is_some()),
        Err(err) => Err(err),
    }
}

fn read_bytes(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    Ok(read_file(path, limit)?.map(|(bytes, _)| bytes))
}

fn read_file(path: &Path, limit: usize) -> io::Result<Option<(Vec<u8>, Metadata)>> {
    let Some(meta) = checked_entry(path, false)? else { return Ok(None) };
    if meta.len() > limit as u64 {
        return Err(malformed(format!("{} exceeds {limit} bytes", path.display())));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(malformed(format!("{} exceeds {limit} bytes", path.display())));
    }
    Ok(Some((bytes, meta)))
}

// The settings utility intentionally follows destination symlinks. Tile storage
// must not do that: the atomic rename here replaces the directory entry itself.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    checked_entry(path, false)?;
    let mut temporary = NamedTempFile::new_in(path.parent().expect("tile file has a parent"))?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn active_profile(data_dir: &Path, create_default: bool) -> io::Result<Option<ActiveProfile>> {
    profile_observed(data_dir, create_default, |_| {})
}

fn profile_observed(data_dir: &Path, create_default: bool, mut watch: impl FnMut(&Path)) -> io::Result<Option<ActiveProfile>> {
    watch(data_dir);
    let data_exists = checked_entry(data_dir, true)?.is_some();
    if !data_exists && !create_default {
        return Ok(None);
    }
    if !data_exists {
        fs::create_dir_all(data_dir)?;
    }
    let data_dir = fs::canonicalize(data_dir)?;
    let config_store = ConfigStore::in_dir(&data_dir);
    watch(config_store.path());
    if checked_entry(config_store.path(), false)?.is_some_and(|meta| meta.len() > MAX_MANIFEST as u64) {
        return Err(malformed("Tile profile config is too large"));
    }
    let config = config_store.load().map_err(malformed)?;
    if config.profile.len() > 255 || !valid_slug(&config.profile) {
        return Err(invalid("Invalid active profile slug"));
    }
    let create = create_default && config.profile == "default";
    let profiles = data_dir.join("profiles");
    watch(&profiles);
    let fresh = checked_entry(&profiles, true)?.is_none();
    if !checked_dir(&profiles, create)? {
        return Ok(None);
    }
    let dir = profiles.join(config.profile);
    watch(&dir);
    if !checked_dir(&dir, create)? {
        return Ok(None);
    }
    let profile = ActiveProfile { dir };
    let path = profile.dir.join(PROFILE_FILE);
    if create && checked_entry(&path, false)?.is_none() {
        let default = Profile::new(config.legacy_theme.unwrap_or_default(), fresh);
        let encoded = toml_edit::ser::to_string(&default).map_err(malformed)?;
        let mut temporary = NamedTempFile::new_in(&profile.dir)?;
        temporary.write_all(encoded.as_bytes())?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(&path) {
            Ok(_) => {},
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => { checked_entry(&path, false)?; },
            Err(error) => return Err(error.error),
        }
    }
    Ok(Some(profile))
}

impl ActiveProfile {
    fn manifest(&self) -> io::Result<Option<Manifest>> {
        let Some(bytes) = read_bytes(&self.dir.join(PROFILE_FILE), MAX_MANIFEST)? else { return Ok(None) };
        let doc: DocumentMut = std::str::from_utf8(&bytes).map_err(malformed)?.parse().map_err(malformed)?;
        if doc.get("name").and_then(Item::as_str).is_none() {
            return Err(malformed("The active profile needs a name"));
        }
        if let Some(version) = doc.get("version")
            && version.as_integer().and_then(|version| u32::try_from(version).ok()).is_none_or(|version| version > CURRENT_VERSION)
        {
            return Err(malformed("Unsupported tile profile schema version"));
        }
        let imported = match doc.get("origin") {
            None => false,
            Some(origin) if origin.as_str() == Some("local") => false,
            Some(origin) if origin.as_str() == Some("imported") => true,
            Some(_) => return Err(malformed("Invalid tile profile origin")),
        };
        Ok(Some(Manifest { doc, imported }))
    }

    fn private_dir(&self, section: &str, create: bool) -> io::Result<Option<PathBuf>> {
        self.private_dir_observed(section, create, |_| {})
    }

    fn private_dir_observed(&self, section: &str, create: bool, mut watch: impl FnMut(&Path)) -> io::Result<Option<PathBuf>> {
        if !checked_dir(&self.dir, false)? {
            return Ok(None);
        }
        let private = self.dir.join(PRIVATE_DIR);
        watch(&private);
        if !checked_dir(&private, create)? {
            return Ok(None);
        }
        let section = private.join(section);
        watch(&section);
        Ok(checked_dir(&section, create)?.then_some(section))
    }

    fn grant_path(&self, id: &str, create: bool) -> io::Result<Option<PathBuf>> {
        Ok(self.private_dir("grants", create)?.map(|dir| dir.join(id)))
    }

    fn grant_record(&self, id: &str, mut watch: impl FnMut(&Path)) -> io::Result<Option<Vec<u8>>> {
        let mut read = || {
            let Some(dir) = self.private_dir_observed("grants", false, &mut watch)? else { return Ok(None) };
            let path = dir.join(id);
            watch(&path);
            read_bytes(&path, FINGERPRINT_LEN)
        };
        match read() {
            // Invalid or unsafe sidecars are never interpreted as a grant.
            Err(error) if matches!(error.kind(), io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied) => Ok(None),
            result => result,
        }
    }

    fn revoke(&self, id: &str) -> io::Result<()> {
        let Some(path) = self.grant_path(id, false)? else { return Ok(()) };
        // Removing the leaf never follows a link, including a dangling one.
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn script_path_observed(&self, relative: &Path, mut watch: impl FnMut(&Path)) -> io::Result<Option<PathBuf>> {
        // `relative` came from a validated declaration. Watch the first missing
        // ancestor, but do not inspect the leaf until its ancestors are present.
        let mut path = self.dir.join("scripts");
        for component in relative.components() {
            watch(&path);
            if !checked_dir(&path, false)? {
                return Ok(None);
            }
            path.push(component.as_os_str());
        }
        watch(&path);
        Ok(Some(path))
    }

    fn new_script(&self, id: &str, source: &str) -> io::Result<(String, NamedTempFile)> {
        let scripts = self.dir.join("scripts");
        checked_dir(&scripts, true)?;
        let scripts = scripts.join(AUTHORED_DIR);
        checked_dir(&scripts, true)?;
        let mut staged = Builder::new().prefix(&format!("{id}-")).suffix(".rhai").tempfile_in(scripts)?;
        staged.write_all(source.as_bytes())?;
        staged.as_file().sync_all()?;
        let file = staged.path().file_name().and_then(|name| name.to_str()).expect("generated script name is UTF-8");
        Ok((format!("{AUTHORED_DIR}/{file}"), staged))
    }
}

fn validate_script_path(relative: &Path) -> io::Result<()> {
    if relative.as_os_str().len() > 1024
        || !relative.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("rhai"))
    {
        return Err(invalid("Tile script must be a relative .rhai file inside scripts/"));
    }
    for part in relative.components() {
        let Component::Normal(name) = part else { return Err(invalid("Invalid tile script path")) };
        let name = name.to_str().ok_or_else(|| invalid("Invalid tile script path encoding"))?;
        let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
        if name.len() > 255 || name.contains(['<', '>', ':', '\\', '|', '?', '*', '"'])
            || name.ends_with(['.', ' ']) || name.chars().any(char::is_control)
            || (valid_control_id(&stem) && !valid_slug(&stem))
            || matches!(stem.as_str(), "conin$" | "conout$" | "com¹" | "com²" | "com³" | "lpt¹" | "lpt²" | "lpt³")
        {
            return Err(invalid("Invalid tile script path component"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Entries<'a> {
    Empty,
    Tables(&'a ArrayOfTables),
    Inline(&'a Array),
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Table(&'a Table),
    Inline(&'a InlineTable),
}

impl<'a> Entries<'a> {
    fn get(doc: &'a DocumentMut, key: &str) -> io::Result<Self> {
        match doc.get(key) {
            None => Ok(Self::Empty),
            Some(Item::ArrayOfTables(tables)) => Ok(Self::Tables(tables)),
            Some(item) => item.as_array().map(Self::Inline).ok_or_else(|| malformed(format!("Profile `{key}` must be an array"))),
        }
    }

    fn len(self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Tables(tables) => tables.len(),
            Self::Inline(array) => array.len(),
        }
    }

    fn iter(self) -> impl Iterator<Item = (usize, Entry<'a>)> {
        let (tables, array) = match self {
            Self::Empty => (None, None),
            Self::Tables(tables) => (Some(tables), None),
            Self::Inline(array) => (None, Some(array)),
        };
        tables.into_iter().flat_map(ArrayOfTables::iter).enumerate().map(|(i, table)| (i, Entry::Table(table)))
            .chain(array.into_iter().flat_map(Array::iter).enumerate().filter_map(|(i, val)| Some((i, Entry::Inline(val.as_inline_table()?)))))
    }

    fn find(self, id: &str) -> io::Result<Option<(usize, Entry<'a>)>> {
        let mut matches = self.iter().filter(|(_, entry)| entry.string("id") == Some(id));
        let first = matches.next();
        if matches.next().is_some() {
            return Err(malformed(format!("Duplicate tile ID `{id}` in the active profile")));
        }
        Ok(first)
    }
}

impl<'a> Entry<'a> {
    fn string(self, key: &str) -> Option<&'a str> {
        match self {
            Self::Table(table) => table.get(key)?.as_str(),
            Self::Inline(table) => table.get(key)?.as_str(),
        }
    }

    fn decode(self) -> io::Result<TileDef> {
        let table = match self {
            Self::Table(table) => table.clone().into_inline_table(),
            Self::Inline(table) => table.clone(),
        };
        let def = TileDef::deserialize(toml_edit::Value::InlineTable(table).into_deserializer()).map_err(malformed)?;
        def.validate().map_err(malformed)?;
        validate_id(&def.id)?;
        validate_script_path(&def.file)?;
        if def.api != 1 || !def.params.is_empty()
            || !(def.capabilities.is_empty() || def.capabilities.len() == 1 && def.capabilities[0] == SESSION_READ)
        {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("Tile `{}` uses unsupported API, parameters or capabilities", def.id)));
        }
        Ok(def)
    }
}

fn validate_title(title: &str) -> io::Result<()> {
    if title.len() > MAX_TITLE || title.trim().is_empty() || title.chars().any(char::is_control) {
        return Err(invalid(format!("Tile title must be nonempty, without control characters, and at most {MAX_TITLE} bytes")));
    }
    Ok(())
}

pub(crate) fn validate_source(source: &str) -> io::Result<()> {
    if source.len() > MAX_SOURCE || source.trim().is_empty() {
        return Err(invalid(format!("Tile source must be nonempty and at most {MAX_SOURCE} bytes")));
    }
    Ok(())
}

fn fingerprint(profile: &ActiveProfile, imported: bool, def: &TileDef, source: &str) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"omgui user tile grant v1\0");
    hash.update(profile.dir.as_os_str().as_encoded_bytes());
    hash.update([0, u8::from(imported)]);
    hash.update(serde_json::to_vec(def).map_err(malformed)?);
    hash.update([0]);
    hash.update(source.as_bytes());
    Ok(hex(hash))
}

fn hex(hash: Sha256) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(FINGERPRINT_LEN);
    for byte in hash.finalize() {
        write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

fn grant_revision(revision: &str, meta: &Metadata) -> String {
    let mut hash = Sha256::new();
    hash.update(b"omgui user tile grant generation v1\0");
    hash.update(revision.as_bytes());
    // A replacement or rewrite cannot restore a grant by putting the old
    // bytes back. Do not also bind to profile.toml's generation: editing an
    // unrelated tile or the active theme must not revoke this script.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
        hash.update(meta.ctime().to_le_bytes());
        hash.update(meta.ctime_nsec().to_le_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        hash.update(meta.creation_time().to_le_bytes());
        hash.update(meta.last_write_time().to_le_bytes());
    }
    hex(hash)
}

enum Definition {
    Ready(UserTileDef, String),
    MissingScript(TileDef),
}

// Absence is a catalog state, not an error fallback. A failed filesystem
// safety check or unreadable/invalid source must still be reported as an error.
fn read_definition(profile: &ActiveProfile, imported: bool, entry: Entry<'_>, mut watch: impl FnMut(&Path)) -> io::Result<Definition> {
    let def = entry.decode()?;
    validate_title(&def.title)?;
    let Some(script) = profile.script_path_observed(&def.file, &mut watch)? else {
        return Ok(Definition::MissingScript(def));
    };
    let Some((bytes, meta)) = read_file(&script, MAX_SOURCE)? else {
        return Ok(Definition::MissingScript(def));
    };
    let source = String::from_utf8(bytes).map_err(malformed)?;
    validate_source(&source)?;
    let revision = fingerprint(profile, imported, &def, &source)?;
    let session_read = !def.capabilities.is_empty();
    let (grant_revision, granted) = if session_read {
        let grant_revision = grant_revision(&revision, &meta);
        let granted = profile.grant_record(&def.id, &mut watch)?.as_deref() == Some(grant_revision.as_bytes());
        (grant_revision, granted)
    } else {
        (String::new(), false)
    };
    let definition = UserTileDef {
        id: def.id, title: def.title, source, session_read,
        multiple: def.instances == Instances::Multi, granted, revision,
    };
    Ok(Definition::Ready(definition, grant_revision))
}

fn scan_catalog(data_dir: &Path, watch: &mut Watch, notices: &mut Vec<String>) -> io::Result<CatalogEntries> {
    let Some(profile) = profile_observed(data_dir, false, |path| watch.add(path))? else { return Ok(CatalogEntries::default()) };
    watch.add(&profile.dir.join(PROFILE_FILE));
    let Some(manifest) = profile.manifest()? else { return Ok(CatalogEntries::default()) };
    let entries = Entries::get(&manifest.doc, "tiles")?;
    let mut counts = HashMap::new();
    let mut tables = 0;
    for (_, entry) in entries.iter() {
        tables += 1;
        if let Some(id) = entry.string("id") {
            *counts.entry(id).or_insert(0usize) += 1;
        }
    }
    if tables != entries.len() {
        notice(notices, format_args!("Tile definitions must be TOML tables."));
    }
    if entries.len() > MAX_DEFS {
        notice(notices, format_args!("Only the first {MAX_DEFS} tile definitions can be opened from this profile."));
    }
    // A malformed entry within the supported range cannot hide the others.
    let mut catalog = CatalogEntries::default();
    for (index, entry) in entries.iter().take_while(|(index, _)| *index < MAX_DEFS) {
        let Some(id) = entry.string("id") else {
            notice(notices, format_args!("Tile {} needs an ID.", index + 1));
            continue;
        };
        if counts[id] != 1 {
            notice(notices, format_args!("Duplicate tile ID “{id}” in the active profile."));
            continue;
        }
        match read_definition(&profile, manifest.imported, entry, |path| watch.add(path)) {
            Ok(Definition::Ready(definition, _)) => catalog.definitions.push(definition),
            Ok(Definition::MissingScript(TileDef { id, title, file, .. })) => {
                let mut script_path = String::with_capacity("scripts/".len() + file.as_os_str().len());
                script_path.push_str("scripts");
                for component in file.iter() {
                    script_path.push('/');
                    script_path.push_str(component.to_str().expect("validated UTF-8 tile script path"));
                }
                catalog.unavailable.push(UnavailableTile { id, title, script_path });
            }
            Err(error) => notice(notices, format_args!("Could not load “{id}”: {error}")),
        }
    }
    Ok(catalog)
}

#[cfg(test)]
fn list(data_dir: &Path) -> io::Result<Vec<UserTileDef>> {
    Ok(scan_catalog(data_dir, &mut Watch::default(), &mut Vec::new())?.definitions)
}

pub(crate) fn load(data_dir: &Path, id: &str) -> io::Result<LoadedTile> {
    validate_id(id)?;
    let profile = active_profile(data_dir, false)?.ok_or_else(|| missing("No active tile profile"))?;
    let manifest = profile.manifest()?.ok_or_else(|| missing("No active tile profile"))?;
    let (_, entry) = Entries::get(&manifest.doc, "tiles")?.find(id)?.ok_or_else(|| missing(format!("No user tile `{id}` in the active profile")))?;
    match read_definition(&profile, manifest.imported, entry, |_| {})? {
        Definition::Ready(definition, grant_revision) => Ok(LoadedTile { profile, grant_revision, definition }),
        Definition::MissingScript(_) => Err(missing(format!("Missing script for tile `{id}`"))),
    }
}

fn same_script(file: &Path, other: &str) -> bool {
    let other = other.replace('\\', "/");
    file.components().map(|part| part.as_os_str().to_string_lossy())
        .zip(Path::new(&other).components().map(|part| part.as_os_str().to_string_lossy()))
        .all(|(left, right)| left.eq_ignore_ascii_case(&right))
        && file.components().count() == Path::new(&other).components().count()
}

fn shared_script(doc: &DocumentMut, tiles: Entries<'_>, index: usize, path: &Path) -> io::Result<bool> {
    Ok(tiles.iter().filter(|(i, _)| *i != index).map(|(_, entry)| entry)
        .chain(Entries::get(doc, "buttons")?.iter().map(|(_, entry)| entry))
        .filter_map(|entry| entry.string("file")).any(|file| same_script(path, file)))
}

fn edit_definition(doc: &mut DocumentMut, input: &SaveInput, index: Option<usize>, file: Option<&str>) {
    fn set(table: &mut dyn TableLike, input: &SaveInput, file: Option<&str>) {
        table.insert("title", value(&input.title));
        if let Some(file) = file { table.insert("file", value(file)); }
        if input.session_read {
            table.insert("capabilities", value([SESSION_READ].into_iter().collect::<Array>()));
        } else {
            table.remove("capabilities");
        }
    }

    let entries = doc.entry("tiles").or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    if let Some(index) = index {
        let table: &mut dyn TableLike = match entries {
            Item::ArrayOfTables(tables) => tables.get_mut(index).expect("existing tile index"),
            _ => entries.as_array_mut().and_then(|items| items.get_mut(index)).and_then(toml_edit::Value::as_inline_table_mut)
                .expect("existing inline tile"),
        };
        set(table, input, file);
    } else {
        let mut table = Table::new();
        table.insert("id", value(&input.id));
        table.insert("api", value(1_i64));
        table.insert("instances", value("multi"));
        set(&mut table, input, file);
        match entries {
            Item::ArrayOfTables(tables) => tables.push(table),
            _ => entries.as_array_mut().expect("existing tile array").push(table.into_inline_table()),
        }
    }
}

pub(crate) fn save(data_dir: &Path, input_json: &str, validate: impl FnOnce(&str, bool) -> io::Result<()>) -> io::Result<()> {
    if input_json.len() > MAX_INPUT {
        return Err(invalid("Tile editor input is too large"));
    }
    let mut input: SaveInput = serde_json::from_str(input_json).map_err(malformed)?;
    validate_id(&input.id)?;
    input.title = input.title.trim().to_owned();
    validate_title(&input.title)?;
    validate_source(&input.source)?;
    validate(&input.source, input.session_read)?;

    let profile = active_profile(data_dir, true)?.ok_or_else(|| missing("No active tile profile"))?;
    let mut manifest = profile.manifest()?.ok_or_else(|| missing("No active tile profile"))?;
    let entries = Entries::get(&manifest.doc, "tiles")?;
    let mut index = None;
    let mut keep_source = false;
    if let Some((existing, entry)) = entries.find(&input.id)? {
        let definition = entry.decode()?;
        index = Some(existing);
        if let Some(path) = profile.script_path_observed(&definition.file, |_| {})? {
            let old = read_bytes(&path, MAX_SOURCE)?;
            let metadata_unchanged = input.title == definition.title && input.session_read == !definition.capabilities.is_empty();
            keep_source = old.as_deref() == Some(input.source.as_bytes());
            if metadata_unchanged && keep_source {
                return Ok(());
            }
            // A source-only edit to an unshared file needs just one atomic write. A
            // two-file edit or a shared script uses a fresh file and commits the
            // manifest last, so other entries and the previous version remain intact.
            if metadata_unchanged && old.is_some() && !shared_script(&manifest.doc, entries, existing, &definition.file)? {
                profile.revoke(&input.id)?;
                return write_atomic(&path, input.source.as_bytes());
            }
        }
    } else if entries.len() >= MAX_DEFS {
        return Err(invalid(format!("The active profile already has {MAX_DEFS} tile definitions")));
    }

    let staged = if keep_source { None } else { Some(profile.new_script(&input.id, &input.source)?) };
    edit_definition(&mut manifest.doc, &input, index, staged.as_ref().map(|(file, _)| file.as_str()));
    let encoded = manifest.doc.to_string();
    if encoded.len() > MAX_MANIFEST {
        return Err(invalid("The edited tile profile exceeds its size limit"));
    }
    // A grant is intentionally lost on edits, even if the same source is later
    // restored. Invalidation comes before replacing either source or metadata.
    profile.revoke(&input.id)?;
    let path = profile.dir.join(PROFILE_FILE);
    if let Some((_, staged)) = staged {
        let (_, source) = staged.keep().map_err(|error| error.error)?;
        if let Err(error) = write_atomic(&path, encoded.as_bytes()) {
            let _ = fs::remove_file(source);
            return Err(error);
        }
    } else {
        write_atomic(&path, encoded.as_bytes())?;
    }
    Ok(())
}

pub(crate) fn grant_review(data_dir: &Path, id: &str) -> io::Result<String> {
    let loaded = load(data_dir, id)?;
    if !loaded.definition.session_read {
        return Err(invalid("This tile does not request session read access"));
    }
    review_json(&loaded)
}

fn review_json(loaded: &LoadedTile) -> io::Result<String> {
    #[derive(Serialize)]
    struct Review<'a> {
        #[serde(flatten)]
        definition: &'a UserTileDef,
        grant_revision: &'a str,
    }
    serde_json::to_string(&Review { definition: &loaded.definition, grant_revision: &loaded.grant_revision }).map_err(malformed)
}

pub(crate) fn set_grant(data_dir: &Path, id: &str, allow: bool, reviewed_json: Option<&str>) -> io::Result<()> {
    validate_id(id)?;
    if !allow {
        return active_profile(data_dir, false)?.map_or(Ok(()), |profile| profile.revoke(id));
    }
    let reviewed = reviewed_json.filter(|json| json.len() <= MAX_INPUT)
        .ok_or_else(|| invalid("A host confirmation is required to grant session read access"))?;
    let loaded = load(data_dir, id)?;
    if !loaded.definition.session_read || review_json(&loaded)? != reviewed {
        return Err(invalid("The tile or active profile changed after review"));
    }
    let path = loaded.profile.grant_path(id, true)?.ok_or_else(|| missing("No active tile profile"))?;
    write_atomic(&path, loaded.grant_revision.as_bytes())
}

impl LoadedTile {
    pub(crate) fn revision(&self) -> &str { &self.definition.revision }

    fn state_path(&self, instance: &Instance<'_>, create: bool) -> io::Result<Option<PathBuf>> {
        if instance.id != self.definition.id {
            return Err(invalid("Tile instance and definition do not match"));
        }
        let Some(dir) = self.profile.private_dir("state", create)? else { return Ok(None) };
        let dir = dir.join(instance.id);
        if !checked_dir(&dir, create)? { return Ok(None) }
        Ok(Some(dir.join(format!("{}.json", instance.uuid))))
    }

    pub(crate) fn read_state(&self, instance: &Instance<'_>) -> io::Result<Value> {
        let Some(path) = self.state_path(instance, false)? else { return Ok(Value::Null) };
        read_bytes(&path, MAX_STATE)?.map_or(Ok(Value::Null), |bytes| serde_json::from_slice(&bytes).map_err(malformed))
    }

    pub(crate) fn write_state(&self, instance: &Instance<'_>, state: &Value) -> io::Result<()> {
        struct Bounded(Vec<u8>);
        impl Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if bytes.len() > MAX_STATE - self.0.len() {
                    return Err(invalid(format!("Tile state exceeds {MAX_STATE} bytes")));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        let mut encoded = Bounded(Vec::new());
        serde_json::to_writer(&mut encoded, state).map_err(malformed)?;
        let path = self.state_path(instance, true)?.ok_or_else(|| missing("No active tile profile"))?;
        write_atomic(&path, &encoded.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_settings::app::{Origin, ProfileStore};
    use serde_json::json;
    use tempfile::tempdir;

    const FIRST: &str = "user:counter:00112233-4455-4677-8899-aabbccddeeff";
    const SECOND: &str = "user:counter:00112233-4455-4677-8899-aabbccddee00";
    const SOURCE: &str = "fn view(state, ctx) { ui.text(`Counter`) }";
    const EDITED: &str = "fn view(state, ctx) { ui.text(`Updated`) }";

    fn input(id: &str, title: &str, source: &str, session_read: bool) -> String {
        json!({"id": id, "title": title, "source": source, "sessionRead": session_read}).to_string()
    }

    fn save_tile(data: &Path, id: &str, title: &str, source: &str, session_read: bool) -> io::Result<()> {
        save(data, &input(id, title, source, session_read), |_, _| Ok(()))
    }

    fn select(data: &Path, slug: &str) {
        ConfigStore::in_dir(data).edit(|config| config.profile = slug.into()).unwrap();
    }

    fn create_manifest(data: &Path, slug: &str, contents: &str) -> PathBuf {
        let dir = data.join("profiles").join(slug);
        fs::create_dir_all(dir.join("scripts")).unwrap();
        fs::write(dir.join(PROFILE_FILE), contents).unwrap();
        dir
    }

    fn grant(data: &Path, id: &str) {
        let reviewed = grant_review(data, id).unwrap();
        set_grant(data, id, true, Some(&reviewed)).unwrap();
    }

    #[test]
    fn catalog_recovers_when_a_missing_nested_script_is_created() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        let profile = create_manifest(data, "default", r#"
name = "Live tile"
[[tiles]]
id = "counter"
api = 1
title = "Counter"
file = 'nested\deep/counter.rhai'
capabilities = ["session.read"]
"#);
        let mut catalog = Catalog::default();
        let missing: Value = serde_json::from_str(&catalog.read(data, None).unwrap().unwrap()).unwrap();
        assert_eq!(missing["definitions"], json!([]));
        assert_eq!(missing["unavailable"], json!([{
            "id": "counter", "title": "Counter", "scriptPath": "scripts/nested/deep/counter.rhai",
        }]));
        assert_eq!(missing["notices"], json!([]));
        assert!(catalog.read(data, missing["revision"].as_str()).unwrap().is_none());

        let nested = profile.join("scripts/nested/deep");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("counter.rhai"), SOURCE).unwrap();
        let ready: Value = serde_json::from_str(&catalog.read(data, missing["revision"].as_str()).unwrap().unwrap()).unwrap();
        assert_eq!(ready["definitions"][0]["source"], SOURCE);
        assert_eq!(ready["definitions"][0]["sessionRead"], true);
        assert_eq!(ready["definitions"][0]["granted"], false);
        assert_eq!(ready["unavailable"], json!([]));
        assert_eq!(ready["notices"], json!([]));
        assert!(catalog.read(data, ready["revision"].as_str()).unwrap().is_none());
    }

    #[test]
    fn catalog_does_not_offer_script_recovery_for_invalid_or_duplicate_tiles() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        let profile = create_manifest(data, "default", r#"
name = "Invalid definitions"
tiles = [
  { id = "duplicate", api = 1, title = "First", file = "first.rhai" },
  { id = "duplicate", api = 1, file = "second.rhai" },
  { id = "malformed", api = 1, title = " ", file = "malformed.rhai" },
  { id = "unsupported", api = 2, title = "Unsupported", file = "unsupported.rhai" },
  { id = "traversal", api = 1, title = "Traversal", file = "../outside.rhai" },
  { id = "absolute", api = 1, title = "Absolute", file = "/outside.rhai" },
  { id = "wrong-type", api = 1, title = "Directory", file = "directory.rhai" },
  { id = "empty", api = 1, title = "Empty source", file = "empty.rhai" },
]
"#);
        fs::create_dir(profile.join("scripts/directory.rhai")).unwrap();
        fs::write(profile.join("scripts/empty.rhai"), "").unwrap();

        let snapshot: Value = serde_json::from_str(&Catalog::default().read(data, None).unwrap().unwrap()).unwrap();
        assert_eq!(snapshot["unavailable"], json!([]));
        assert_eq!(snapshot["definitions"], json!([]));
        let notices = snapshot["notices"].as_array().unwrap();
        assert!(notices.iter().filter_map(Value::as_str).any(|notice| notice.contains("Duplicate tile ID")));
        assert!(notices.iter().filter_map(Value::as_str).any(|notice| notice.contains("Tile title must be nonempty")));
    }

    #[test]
    fn first_save_creates_a_real_default_profile_but_discovery_does_not() {
        let scratch = tempdir().unwrap();
        let data = scratch.path().join("new-data");
        assert!(list(&data).unwrap().is_empty());
        assert!(!data.exists());
        let bad = input("counter", "Counter", SOURCE, false);
        assert!(save(&data, &bad, |_, _| Err(invalid("compile refused"))).is_err());
        assert!(!data.exists());

        save_tile(&data, "counter", "Counter", SOURCE, false).unwrap();
        let profiles = ProfileStore::new(data.join("profiles"));
        let profile = profiles.load("default").unwrap();
        let def = &profile.tiles[0];
        assert_eq!(def.id, "counter");
        assert_eq!(def.api, 1);
        assert_eq!(def.instances, Instances::Multi);
        assert_eq!(fs::read_to_string(profiles.dir("default").join("scripts").join(&def.file)).unwrap(), SOURCE);

        select(&data, "absent");
        assert!(list(&data).unwrap().is_empty());
        assert!(save_tile(&data, "elsewhere", "Elsewhere", SOURCE, false).is_err());
        assert!(!profiles.dir("absent").exists());
        assert_eq!(profiles.load("default").unwrap().tiles.len(), 1);
    }

    #[test]
    fn edits_supported_tiles_without_rewriting_other_entries_or_import_trust() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        let supported = r#"
version = 1
name = "Imported fixture"
origin = "imported"
# Keep profile metadata that this host does not know about.
other_future_field = "preserve"

[[buttons]]
id = "shared-button"
label = "Shared button"
file = "shared.rhai"

[[tiles]]
id = "counter"
api = 1
title = "Counter"
icon = "spark"
file = "shared.rhai"
instances = "single"
"#;
        let unsupported = r#"
[[tiles]] # From another host
id = "other"
api = 1
title = "Other"
file = "other.rhai"
capabilities = ["command.spawn"]

[tiles.params.count]
type = "number"
default = 2
"#;
        let dir = create_manifest(data, "work", &format!("{supported}{unsupported}"));
        select(data, "work");
        fs::write(dir.join("scripts/shared.rhai"), SOURCE).unwrap();
        fs::write(dir.join("scripts/other.rhai"), SOURCE).unwrap();

        let before = fs::read_to_string(dir.join(PROFILE_FILE)).unwrap();
        assert!(save_tile(data, "other", "Other", EDITED, false).is_err());
        assert_eq!(fs::read_to_string(dir.join(PROFILE_FILE)).unwrap(), before);
        save_tile(data, "counter", "Counter", EDITED, false).unwrap();
        save_tile(data, "counter", "Changed", EDITED, true).unwrap();
        let after: DocumentMut = fs::read_to_string(dir.join(PROFILE_FILE)).unwrap().parse().unwrap();
        assert_eq!(after.get("other_future_field").and_then(Item::as_str), Some("preserve"));
        assert_eq!(fs::read_to_string(dir.join("scripts/shared.rhai")).unwrap(), SOURCE);
        let profile = ProfileStore::new(data.join("profiles")).load("work").unwrap();
        assert_eq!(profile.origin, Origin::Imported);
        assert_eq!(profile.tiles[0].icon.as_deref(), Some("spark"));
        assert_eq!(profile.tiles[0].instances, Instances::Single);
        let other = after["tiles"].as_array_of_tables().unwrap().iter()
            .find(|tile| tile["id"].as_str() == Some("other")).unwrap();
        assert_eq!(other["params"]["count"]["default"].as_integer(), Some(2));
        assert_eq!(other["capabilities"].as_array().unwrap().get(0).and_then(toml_edit::Value::as_str), Some("command.spawn"));
        let defs = list(data).unwrap();
        assert_eq!(defs.len(), 1);
        let definition = &defs[0];
        assert_eq!(definition.source, EDITED);
        assert!(definition.session_read && !definition.multiple && !definition.granted);
    }

    #[test]
    fn inline_manifest_ignores_self_grants_and_preserves_inline_neighbors() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        let dir = create_manifest(data, "default", r#"
name = "Inline profile"
granted = true
tiles = [
  { id = "counter", api = 1, title = "Counter", file = "counter.rhai", capabilities = ["session.read"] },
  { id = "pretender", api = 1, title = "Pretender", file = "counter.rhai", granted = true },
]
"#);
        fs::write(dir.join("scripts/counter.rhai"), SOURCE).unwrap();
        assert!(!load(data, "counter").unwrap().definition.granted);
        assert!(load(data, "pretender").is_err());
        save_tile(data, "counter", "Updated", SOURCE, true).unwrap();
        save_tile(data, "additional", "Additional", SOURCE, false).unwrap();
        assert_eq!(list(data).unwrap().into_iter().map(|def| def.id).collect::<Vec<_>>(), ["counter", "additional"]);
        assert!(fs::read_to_string(dir.join(PROFILE_FILE)).unwrap().contains("id = \"pretender\""));
    }

    #[test]
    fn grants_require_current_review_and_do_not_follow_edits_or_profile_switches() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        save_tile(data, "counter", "Counter", SOURCE, true).unwrap();
        let profiles = ProfileStore::new(data.join("profiles"));
        let original = profiles.load("default").unwrap();
        let second = profiles.create_from("Other", &original, "default").unwrap();
        let reviewed = grant_review(data, "counter").unwrap();
        assert!(set_grant(data, "counter", true, None).is_err());
        select(data, &second);
        assert!(set_grant(data, "counter", true, Some(&reviewed)).is_err());
        assert!(!load(data, "counter").unwrap().definition.granted);

        select(data, "default");
        set_grant(data, "counter", true, Some(&reviewed)).unwrap();
        assert!(load(data, "counter").unwrap().definition.granted);
        let reviewed_granted = grant_review(data, "counter").unwrap();
        let path = profiles.dir("default").join("scripts").join(&original.tiles[0].file);
        fs::write(&path, EDITED).unwrap();
        assert!(set_grant(data, "counter", true, Some(&reviewed_granted)).is_err());
        assert!(!load(data, "counter").unwrap().definition.granted);
        assert!(!list(data).unwrap()[0].granted);

        grant(data, "counter");
        save_tile(data, "counter", "Counter", SOURCE, true).unwrap();
        save_tile(data, "counter", "Counter", EDITED, true).unwrap();
        assert!(!load(data, "counter").unwrap().definition.granted);
        grant(data, "counter");
        save_tile(data, "counter", "Counter", EDITED, true).unwrap();
        assert!(load(data, "counter").unwrap().definition.granted, "identical save should not revoke");

        fs::remove_file(path).unwrap();
        set_grant(data, "counter", false, None).unwrap();
        save_tile(data, "counter", "Counter", EDITED, true).unwrap();
        assert!(!load(data, "counter").unwrap().definition.granted);
        select(data, &second);
        assert!(!load(data, "counter").unwrap().definition.granted);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_valid_grant_is_not_a_grant_and_revocation_leaves_the_target_alone() {
        use std::os::unix::fs::symlink;

        let scratch = tempdir().unwrap();
        let data = scratch.path();
        save_tile(data, "counter", "Counter", SOURCE, true).unwrap();
        grant(data, "counter");
        let loaded = load(data, "counter").unwrap();
        let path = loaded.profile.grant_path("counter", false).unwrap().unwrap();
        let unrelated = data.join("other-record");
        fs::rename(&path, &unrelated).unwrap();
        symlink(&unrelated, &path).unwrap();
        assert!(!load(data, "counter").unwrap().definition.granted);
        set_grant(data, "counter", false, None).unwrap();
        assert!(!path.symlink_metadata().is_ok());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), loaded.grant_revision);
    }

    #[test]
    fn state_is_bounded_and_scoped_to_definition_instance_and_profile() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        save_tile(data, "counter", "Counter", SOURCE, false).unwrap();
        save_tile(data, "reader", "Reader", SOURCE, false).unwrap();
        let first = parse_instance(FIRST).unwrap();
        let second = parse_instance(SECOND).unwrap();
        let loaded = load(data, "counter").unwrap();
        loaded.write_state(&first, &json!({"value": 5})).unwrap();
        assert_eq!(loaded.read_state(&second).unwrap(), Value::Null);
        assert!(loaded.write_state(&first, &json!("x".repeat(MAX_STATE))).is_err());
        assert_eq!(load(data, "counter").unwrap().read_state(&first).unwrap(), json!({"value": 5}));
        assert!(load(data, "reader").unwrap().read_state(&first).is_err());
        let profiles = ProfileStore::new(data.join("profiles"));
        let another = profiles.create_from("Another", &profiles.load("default").unwrap(), "default").unwrap();
        select(data, &another);
        assert_eq!(load(data, "counter").unwrap().read_state(&first).unwrap(), Value::Null);
        assert_eq!(loaded.read_state(&first).unwrap(), json!({"value": 5}));
    }

    #[test]
    fn rejects_invalid_ids_and_manifest_traversal_and_bounds_source() {
        let scratch = tempdir().unwrap();
        let data = scratch.path();
        for id in ["../outside", "upperCase", "aux", "com3", "a:b", &"x".repeat(65)] {
            assert!(save_tile(data, id, "Tile", SOURCE, false).is_err());
        }
        for key in [FIRST.replace("counter", "../other"), FIRST.replace("aabb", "AABB"), format!("{FIRST}:extra")] {
            assert!(parse_instance(&key).is_err());
        }
        assert!(save_tile(data, "counter", "Counter", &"x".repeat(MAX_SOURCE + 1), false).is_err());
        let dir = create_manifest(data, "default", r#"
name = "Traversal"
[[tiles]]
id = "counter"
api = 1
title = "Counter"
file = "../outside.rhai"
"#);
        let outside = dir.join("outside.rhai");
        fs::write(&outside, SOURCE).unwrap();
        assert!(load(data, "counter").is_err());
        assert!(save_tile(data, "counter", "Counter", EDITED, false).is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), SOURCE);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_storage_and_loads_one_definition_without_loading_its_neighbors() {
        use std::os::unix::fs::symlink;

        let scratch = tempdir().unwrap();
        let data = scratch.path();
        let dir = create_manifest(data, "default", r#"
name = "Symlink test"
[[tiles]]
id = "counter"
api = 1
title = "Counter"
file = "counter.rhai"

[[tiles]]
id = "unsafe"
api = 1
title = "Unsafe"
file = "linked/script.rhai"

[[tiles]]
id = "dangling"
api = 1
title = "Dangling"
file = "dangling.rhai"
"#);
        fs::write(dir.join("scripts/counter.rhai"), SOURCE).unwrap();
        let outside = data.join("elsewhere");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("script.rhai"), EDITED).unwrap();
        symlink(&outside, dir.join("scripts/linked")).unwrap();
        symlink(outside.join("absent.rhai"), dir.join("scripts/dangling.rhai")).unwrap();
        let snapshot: Value = serde_json::from_str(&Catalog::default().read(data, None).unwrap().unwrap()).unwrap();
        assert_eq!(snapshot["unavailable"], json!([]));
        assert_eq!(snapshot["definitions"][0]["id"], "counter");
        assert_eq!(snapshot["definitions"].as_array().unwrap().len(), 1);
        assert_eq!(load(data, "counter").unwrap().definition.source, SOURCE);
        assert!(load(data, "unsafe").is_err());
        assert!(save_tile(data, "unsafe", "Unsafe", SOURCE, false).is_err());
        assert_eq!(fs::read_to_string(outside.join("script.rhai")).unwrap(), EDITED);

        let instance = parse_instance(FIRST).unwrap();
        let loaded = load(data, "counter").unwrap();
        loaded.write_state(&instance, &json!(2)).unwrap();
        let state = loaded.state_path(&instance, false).unwrap().unwrap();
        fs::remove_file(&state).unwrap();
        let target = outside.join("outside.json");
        fs::write(&target, "8").unwrap();
        symlink(&target, &state).unwrap();
        assert!(loaded.read_state(&instance).is_err());
        assert!(loaded.write_state(&instance, &json!(3)).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "8");

        fs::rename(dir.join(PROFILE_FILE), outside.join(PROFILE_FILE)).unwrap();
        symlink(outside.join(PROFILE_FILE), dir.join(PROFILE_FILE)).unwrap();
        assert!(list(data).is_err());
        assert!(save_tile(data, "counter", "Counter", EDITED, false).is_err());
    }
}
