use crate::app::schema::{Appearance, CURRENT_VERSION};
use super::button_validation::valid_control_id;
use super::{Stamp, invalid};
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use toml::{Table, Value};

mod archive;
mod tiles;

pub use tiles::{TileInstance, next_tile_tab, parse_tile_tab, tile_tab};

/// The file name of a profile's serialized state inside its directory.
pub const PROFILE_FILE: &str = "profile.toml";

/// Where a profile came from; imported profiles keep `Imported` until re-saved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    #[default]
    Local,
    Imported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Topbar,
    Composer,
    Tile,
}
/// Slash-based serde for `Button.file`: profile files stay portable across platforms.
mod slash_path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::{Path, PathBuf};

    pub fn serialize<S>(file: &Option<PathBuf>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        file.as_deref().map(slash).serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<PathBuf>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<String>::deserialize(deserializer).map(|s| s.map(|s| PathBuf::from(s.replace('\\', "/"))))
    }

    fn slash(path: &Path) -> String {
        path.components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The same encoding for a required path.
    pub mod required {
        use serde::{Deserialize, Deserializer, Serializer};
        use std::path::PathBuf;

        pub fn serialize<S: Serializer>(file: &PathBuf, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_str(&super::slash(file))
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
            String::deserialize(deserializer).map(|s| PathBuf::from(s.replace('\\', "/")))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Button {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    #[serde(default)]
    pub icon_only: bool,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "slash_path")]
    pub file: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bar {
    pub id: String,
    pub place: Place,
    pub buttons: Vec<String>,
}

/// Whether a tile definition opens one tab (`tile.<id>`) or many (`tile.<id>#<n>`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Instances {
    #[default]
    Single,
    Multi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamType {
    String,
    Number,
    Bool,
}

/// A per-instance parameter a tile asks for; `default` must match `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub r#type: ParamType,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
}

/// A scripted tile (#606): a Rhai file under `scripts/` implementing tile API `api`.
/// Capabilities stay strings here; the host parses them against its API version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileDef {
    pub id: String,
    pub api: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(with = "slash_path::required")]
    pub file: PathBuf,
    #[serde(default)]
    pub instances: Instances,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// Composer bar whose actions stay visible in the chat-first workspace.
pub const PINNED_COMPOSER_BAR: &str = "pinned";

/// Where the activity bar is shown for this profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityBarPlacement {
    Auto,
    Left,
    Right,
    Top,
    Bottom,
    #[default]
    Hidden,
}

/// Per-tile presentation. `Preset` keeps the style of the workspace preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TilePresentation {
    #[default]
    Preset,
    Compact,
    Detailed,
}

impl TilePresentation {
    pub fn compact(self, chat_first: bool) -> bool {
        match self {
            Self::Preset => chat_first,
            Self::Compact => true,
            Self::Detailed => false,
        }
    }

    fn is_preset(&self) -> bool { *self == Self::Preset }
}

/// A saved layout, appearance and button set, serialized at `<slug>/profile.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default = "current_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_first: bool,
    #[serde(default, skip_serializing_if = "TilePresentation::is_preset")]
    pub transcript_style: TilePresentation,
    #[serde(default, skip_serializing_if = "TilePresentation::is_preset")]
    pub composer_style: TilePresentation,
    #[serde(default, skip_serializing_if = "TilePresentation::is_preset")]
    pub sidebar_style: TilePresentation,
    #[serde(default = "super::schema::yes")]
    pub show_usage_summary: bool,
    #[serde(default = "super::schema::yes")]
    pub show_single_tab: bool,
    #[serde(default)]
    pub activity_bar: ActivityBarPlacement,
    #[serde(default = "super::schema::yes")]
    pub activity_labels: bool,
    #[serde(default = "super::schema::yes")]
    pub compact_sessions: bool,
    /// Ordered view and action IDs on the activity bar. An empty list hides all shortcuts.
    #[serde(default = "Profile::default_activity_pins")]
    pub activity_pins: Vec<String>,
    /// Accepts both `theme = "light"` and `[theme] name = "light"` (plus any overrides).
    #[serde(rename = "theme", default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub bars: Vec<Bar>,
    #[serde(default)]
    pub buttons: Vec<Button>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TileDef>,
}

impl Profile {
    pub const DEFAULT_ACTIVITY_PINS: [&str; 12] = [
        "action.panels", "chat", "files", "diff", "agents", "terminal",
        "action.pins", "action.spacer", "action.commands", "action.layout", "action.configs", "action.settings",
    ];

    pub fn default_activity_pins() -> Vec<String> {
        Self::DEFAULT_ACTIVITY_PINS.into_iter().map(str::to_owned).collect()
    }

    /// Creates a default-named profile with the selected workspace preset.
    pub fn new(appearance: Appearance, chat_first: bool) -> Self {
        Self {
            version: CURRENT_VERSION,
            name: "Default".to_owned(),
            origin: Origin::Local,
            chat_first,
            transcript_style: TilePresentation::Preset,
            composer_style: TilePresentation::Preset,
            sidebar_style: TilePresentation::Preset,
            show_usage_summary: true,
            show_single_tab: true,
            activity_bar: ActivityBarPlacement::default(),
            activity_labels: true,
            compact_sessions: true,
            activity_pins: Self::default_activity_pins(),
            appearance,
            layout: if chat_first { Layout::chat_first() } else { Layout::default() },
            bars: Vec::new(),
            buttons: Vec::new(),
            tiles: Vec::new(),
        }
    }
}

impl Default for Profile {
    fn default() -> Self { Self::new(Appearance::default(), false) }
}

fn current_version() -> u32 { CURRENT_VERSION }

// Windows-reserved device names are legal `[a-z0-9-]` strings but unusable as directory names on Windows.
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul",
    "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `slug` is a safe profile directory name: lowercase `[a-z0-9-]+`, not reserved.
pub fn valid_slug(slug: &str) -> bool {
    valid_control_id(slug) && !RESERVED.contains(&slug)
}

fn slug_from_name(name: &str) -> String {
    let slug: String = name.chars().filter_map(|c| {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            Some(c)
        } else if c.is_ascii_uppercase() {
            Some(c.to_ascii_lowercase())
        } else if c == '-' || c == '_' || c == ' ' {
            Some('-')
        } else {
            None
        }
    }).collect();
    if valid_slug(&slug) { slug } else { "profile".to_owned() }
}

/// A profile's `profile.toml` stamp: metadata plus a content fingerprint, so same-size
/// same-timestamp rewrites still compare unequal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileStamp {
    pub modified: SystemTime,
    pub len: u64,
    pub fingerprint: u64,
}

/// On-disk stamps: the TOML bytes plus asset maps keyed by paths relative to the
/// `scripts/` / `fonts/` roots.
#[derive(Clone, Debug, Default)]
pub struct ProfileStamps {
    pub profile: Option<ProfileStamp>,
    pub scripts: BTreeMap<PathBuf, Stamp>,
    pub fonts: BTreeMap<PathBuf, Stamp>,
}

/// On-disk storage for profiles, rooted at `<data>/profiles`.
#[derive(Clone, Debug)]
pub struct ProfileStore {
    root: PathBuf,
}

impl ProfileStore {
    pub fn new(root: PathBuf) -> Self { Self { root } }

    pub fn dir(&self, slug: &str) -> PathBuf { self.root.join(slug) }

    pub fn path(&self, slug: &str) -> PathBuf { self.dir(slug).join(PROFILE_FILE) }

    fn check_slug(slug: &str) -> Result<()> {
        if valid_slug(slug) {
            Ok(())
        } else {
            Err(invalid("slug", format!("{slug:?} is not a valid profile slug ([a-z0-9-]+, not a reserved Windows name)")))
        }
    }

    /// All profiles as `(slug, name)`; broken ones appear with their slug as name.
    pub fn list(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.root) else { return out };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(slug) = file_name.to_str() else { continue };
            if !valid_slug(slug) || !entry.path().is_dir() {
                continue;
            }
            let name = self.load(slug).map_or_else(|_| slug.to_owned(), |p| p.name);
            out.push((slug.to_owned(), name));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn load(&self, slug: &str) -> Result<Profile> {
        self.load_with_warnings(slug).map(|(profile, _)| profile)
    }

    /// Like [`Self::load`], plus warnings for malformed control entries that were skipped.
    pub fn load_with_warnings(&self, slug: &str) -> Result<(Profile, Vec<String>)> {
        Self::check_slug(slug)?;
        let path = self.path(slug);
        let Some(bytes) = omgui_util::fs::read_optional(&path).with_context(|| format!("can't read {}", path.display()))? else {
            return fail(Errc::NotFound, format!("no profile `{slug}`"));
        };
        Self::decode(&bytes)
    }

    /// Parses `profile.toml` bytes (or an archive's entry) into a [`Profile`],
    /// validating version and types; malformed control entries are skipped with warnings.
    fn decode(bytes: &[u8]) -> Result<(Profile, Vec<String>)> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error::new(Errc::Parse, format!("the profile isn't UTF-8: {e}")))?;
        let mut doc: Table = text.parse().map_err(|e| Error::new(Errc::Parse, format!("the profile isn't valid TOML: {e}")))?;
        if let Some(value) = doc.get("version") {
            match value.as_integer().and_then(|v| u32::try_from(v).ok()) {
                None => return Err(invalid("version", format!("must be a non-negative integer, found {value}"))),
                Some(found) if found > CURRENT_VERSION => {
                    return fail(Errc::Unsupported, format!("the profile is schema version {found} but this app understands up to version {CURRENT_VERSION}; update the app to use it"));
                }
                Some(_) => {}
            }
        }
        let mut warnings = Vec::new();
        let buttons = decode_controls::<Button>(&mut doc, "buttons", "Button", &mut warnings)?;
        let bars = decode_controls::<Bar>(&mut doc, "bars", "Bar", &mut warnings)?;
        let mut tiles = decode_controls::<TileDef>(&mut doc, "tiles", "Tile", &mut warnings)?;
        warnings.extend(super::button_validation::retain_valid_tiles(&mut tiles));
        let mut profile: Profile = serde_path_to_error::deserialize(doc).map_err(|e| {
            let key = e.path().to_string();
            invalid(if key == "." { "(top level)".to_owned() } else { key }, e.into_inner().message().to_owned())
        })?;
        profile.buttons = buttons;
        profile.bars = bars;
        profile.tiles = tiles;
        Ok((profile, warnings))
    }

    fn encode(profile: &Profile) -> Result<String> {
        let mut current;
        let profile = if profile.version == CURRENT_VERSION {
            profile
        } else {
            current = profile.clone();
            current.version = CURRENT_VERSION;
            &current
        };
        toml::to_string(profile).map_err(|e| Error::new(Errc::Internal, format!("can't serialize the profile: {e}")))
    }

    pub fn save(&self, slug: &str, profile: &Profile) -> Result<()> {
        Self::check_slug(slug)?;
        let path = self.path(slug);
        write_atomic(&path, Self::encode(profile)?.as_bytes(), None).with_context(|| format!("can't write {}", path.display()))
    }

    // Stage assets and TOML before moving the complete profile into place.
    fn create_with(&self, name: &str, profile: &Profile, fill: impl FnOnce(&Path) -> Result<()>) -> Result<String> {
        let slug = self.free_slug(&slug_from_name(name));
        let mut profile = profile.clone();
        profile.name = name.to_owned();
        self.stage(&slug, |staging| {
            fill(staging)?;
            write_atomic(&staging.join(PROFILE_FILE), Self::encode(&profile)?.as_bytes(), None)
                .with_context(|| staging.display())
        })?;
        Ok(slug)
    }

    fn stage(&self, slug: &str, populate: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        std::fs::create_dir_all(&self.root).with_context(|| self.root.display())?;
        let staging = tempfile::Builder::new().prefix(".staging-").tempdir_in(&self.root)
            .with_context(|| self.root.display())?;
        populate(staging.path())?;
        std::fs::rename(staging.path(), self.dir(slug))
            .with_context(|| format!("can't move {} into place", staging.path().display()))?;
        let _ = staging.keep();
        Ok(())
    }

    pub fn create(&self, name: &str, profile: &Profile) -> Result<String> {
        self.create_with(name, profile, |_| Ok(()))
    }

    /// Like `create`, but copies the source profile's `scripts/`/`fonts/` trees
    /// (never following symlinks) into the new profile; an absent source copies nothing.
    pub fn create_from(&self, name: &str, profile: &Profile, source_slug: &str) -> Result<String> {
        Self::check_slug(source_slug)?;
        let source = self.dir(source_slug);
        self.create_with(name, profile, |staging| {
            copy_tree(&source.join("scripts"), &staging.join("scripts"))?;
            copy_tree(&source.join("fonts"), &staging.join("fonts"))
        })
    }

    /// Renames a profile: only the stored name changes, never the slug.
    pub fn rename(&self, slug: &str, name: &str) -> Result<()> {
        Self::check_slug(slug)?;
        if name.trim().is_empty() {
            return Err(invalid("name", "must not be empty"));
        }
        let mut profile = self.load(slug)?;
        profile.name = name.to_owned();
        self.save(slug, &profile)
    }

    /// Deletes a profile, refusing the active profile and the last one.
    pub fn delete(&self, slug: &str, active_slug: &str) -> Result<()> {
        Self::check_slug(slug)?;
        if slug == active_slug {
            return fail(Errc::Busy, format!("profile `{slug}` is active and can't be deleted"));
        }
        if self.list().len() <= 1 {
            return fail(Errc::Rejected, "refusing to delete the last profile");
        }
        let dir = self.dir(slug);
        std::fs::remove_dir_all(&dir).with_context(|| dir.display())
    }

    /// Stamps the profile TOML and its script and font files.
    pub fn stamps(&self, slug: &str) -> ProfileStamps {
        let mut stamps = ProfileStamps::default();
        if valid_slug(slug) {
            stamps.profile = self.profile_stamp(slug);
            scan_dir(&self.dir(slug).join("scripts"), &mut stamps.scripts, true);
            scan_dir(&self.dir(slug).join("fonts"), &mut stamps.fonts, false); // fonts stay (modified, len): MB-sized, scanned every 500 ms tick
        }
        stamps
    }

    /// The `profile.toml` stamp, reading its bytes so same-time same-size rewrites
    /// still compare unequal; `None` for invalid slugs or a missing file.
    pub fn profile_stamp(&self, slug: &str) -> Option<ProfileStamp> {
        if !valid_slug(slug) {
            return None;
        }
        let path = self.path(slug);
        let meta = std::fs::metadata(&path).ok()?;
        let bytes = std::fs::read(&path).ok()?;
        Some(ProfileStamp { modified: meta.modified().ok()?, len: meta.len(), fingerprint: fingerprint(&bytes) })
    }

    /// Writes a recovery copy of `profile` into `.recovery/` (never the active TOML)
    /// with a unique name; fails if `.recovery` is a regular file.
    pub fn recover(&self, slug: &str, profile: &Profile) -> Result<PathBuf> {
        Self::check_slug(slug)?;
        let bytes = Self::encode(profile)?;
        let dir = self.root.join(".recovery");
        std::fs::create_dir_all(&dir).with_context(|| dir.display())?;
        for _ in 0..100 {
            let path = dir.join(format!("{slug}.{}.toml", unique_suffix()));
            if path.exists() {
                continue;
            }
            write_atomic(&path, bytes.as_bytes(), None).with_context(|| format!("can't write {}", path.display()))?;
            return Ok(path);
        }
        fail(Errc::Io, format!("can't find a free recovery file name in {}", dir.display()))
    }

    /// Writes a portable `.omgui-profile` zip of `slug` to `dest`: the profile TOML,
    /// its `scripts/*.rhai` and `fonts/*.{ttf,otf,ttc}` trees, and the user theme it
    /// references. Missing assets are skipped and reported as notices.
    pub fn export(&self, slug: &str, dest: &Path) -> Result<Vec<String>> {
        let profile = self.load(slug)?;
        self.export_snapshot(slug, &profile, dest)
    }

    /// Like [`Self::export`], but archives `profile` as it is live in memory; the
    /// assets still come from `slug`.
    pub fn export_snapshot(&self, slug: &str, profile: &Profile, dest: &Path) -> Result<Vec<String>> {
        Self::check_slug(slug)?;
        archive::export(self, slug, profile, dest)
    }

    /// Imports a `.omgui-profile` zip: `profile.toml` is required and parsed before
    /// anything is written, assets land in a staging directory renamed to a free slug,
    /// and a referenced user theme is copied beside the profiles root, renamed with
    /// `-<slug>` on a byte-different collision, the profile's reference rewritten.
    pub fn import(&self, src: &Path) -> Result<(String, Vec<String>)> {
        archive::import(self, src)
    }

    fn free_slug(&self, base: &str) -> String {
        // Palette commands own these slugs; profiles created externally keep them.
        let taken: HashSet<String> = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries.flatten().filter_map(|e| e.file_name().to_str().map(|n| n.to_ascii_lowercase())).collect(),
            Err(_) => HashSet::new(),
        };
        let free = |slug: &str| valid_slug(slug) && !taken.contains(slug); // valid slugs are already lowercase
        if !matches!(base, "new" | "import" | "export" | "preview-chat-first") && free(base) {
            return base.to_owned();
        }
        (2u32..).find_map(|n| {
            let candidate = format!("{base}-{n}");
            free(&candidate).then_some(candidate)
        }).unwrap()
    }

}
/// Decodes one `buttons`/`bars` array out of `doc`, skipping malformed entries with a
/// warning each while keeping survivors; a missing field yields an empty list and a
/// non-array field is a strict structural error.
fn decode_controls<T: serde::de::DeserializeOwned>(
    doc: &mut Table,
    key: &str,
    label: &str,
    warnings: &mut Vec<String>,
) -> Result<Vec<T>> {
    let Some(value) = doc.remove(key) else {
        return Ok(Vec::new());
    };
    let entries = match value {
        Value::Array(entries) => entries,
        value => return Err(invalid(key, format!("must be an array, found {value}"))),
    };
    let mut kept = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let id = entry.as_table().and_then(|table| table.get("id")).and_then(Value::as_str)
            .map(str::to_owned);
        match serde_path_to_error::deserialize::<_, T>(entry) {
            Ok(control) => kept.push(control),
            Err(error) => {
                let path = error.path().to_string();
                let message = error.into_inner().message().to_owned();
                let detail = if path == "." { message } else { format!("{path}: {message}") };
                let id = id.map(|id| format!(" `{id}`")).unwrap_or_default();
                warnings.push(format!("{label} #{index}{id} skipped: {detail}"));
            }
        }
    }
    Ok(kept)
}

fn walk_files(root: &Path, mut visit: impl FnMut(&Path, std::fs::DirEntry)) {
    if !std::fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                visit(path.strip_prefix(root).unwrap(), entry);
            }
        }
    }
}

const MAX_SCRIPT_STAMP_BYTES: u64 = 1024 * 1024;

// FNV-1a 64-bit hash, so same-size rewrites with restored mtimes still compare unequal.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn scan_dir(dir: &Path, out: &mut BTreeMap<PathBuf, Stamp>, fingerprint_scripts: bool) {
    walk_files(dir, |rel, entry| {
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
        {
            let stamp = if fingerprint_scripts && meta.len() <= MAX_SCRIPT_STAMP_BYTES {
                File::open(entry.path()).and_then(|f| {
                    let mut b = Vec::new();
                    f.take(MAX_SCRIPT_STAMP_BYTES + 1).read_to_end(&mut b).map(|_| b)
                }).ok().filter(|b| b.len() as u64 <= MAX_SCRIPT_STAMP_BYTES)
                    .map_or((modified, meta.len()), |b| (modified, fingerprint(&b)))
            } else {
                (modified, meta.len())
            };
            out.insert(rel.to_path_buf(), stamp);
        }
    });
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(src) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(Error::from(err)).with_context(|| src.display()),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst).with_context(|| dst.display())?;
    for entry in std::fs::read_dir(src).with_context(|| src.display())? {
        let entry = entry.with_context(|| src.display())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).with_context(|| path.display())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let to = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_tree(&path, &to)?;
        } else {
            std::fs::copy(&path, &to).with_context(|| format!("can't copy {} to {}", path.display(), to.display()))?;
        }
    }
    Ok(())
}

fn unique_suffix() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or_else(|_| "0".to_owned(), |d| d.as_nanos().to_string())
}

/// A layout tree node. One variant of `Tile` is serialized per node; serde's
/// `untagged` discriminates on the present keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tile {
    /// A split of the available space, side by side (`Row`) or stacked (`Column`).
    Split {
        split: Axis,
        ratio: f32,
        a: Box<Tile>,
        b: Box<Tile>,
    },
    /// A stack of tab ids; the active tab index defaults to 0.
    Stack {
        tabs: Vec<String>,
        #[serde(default)]
        active: usize,
    },
}

/// The direction of a split, in layout terms: `Row` = side by side
/// (pane_grid `Axis::Vertical`), `Column` = stacked (pane_grid `Axis::Horizontal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Row,
    Column,
}

/// A stack hidden from the grid, with enough information to put it back next
/// to the same sibling at the same side and ratio.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HiddenStack {
    pub tabs: Vec<String>,
    pub active: usize,
    /// A tab id of the surviving sibling stack to anchor the restore to.
    pub beside: String,
    /// The last tab id of the surviving sibling when it spans a subtree,
    /// anchoring the restore to the sibling's far edge. Omitted when the
    /// sibling is a single stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside_end: Option<String>,
    pub axis: Axis,
    /// `true` when the hidden stack sat after the sibling (right/bottom).
    pub after: bool,
    pub ratio: f32,
}

/// A tab popped out into its own OS window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowTab {
    pub tab: String,
    pub width: f32,
    pub height: f32,
}

/// The serialized tile layout. `hidden` and `windows` default to empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub main: Tile,
    #[serde(default)]
    pub hidden: Vec<HiddenStack>,
    #[serde(default)]
    pub windows: Vec<WindowTab>,
}

impl Layout {
    pub const CHAT_FIRST_NAV_RATIO: f32 = 272.0 / 1280.0;
    pub const CHAT_FIRST_INSPECTOR_RATIO: f32 = 736.0 / 1008.0;

    /// Two editable panes and a hidden Side questions inspector on the right.
    pub fn chat_first() -> Self {
        let stack = |tab: &str| Box::new(Tile::Stack { tabs: vec![tab.to_owned()], active: 0 });
        Self {
            main: Tile::Split {
                split: Axis::Row,
                ratio: Self::CHAT_FIRST_NAV_RATIO,
                a: stack("sidebar"),
                b: stack("chat"),
            },
            hidden: vec![HiddenStack {
                tabs: vec!["btw".to_owned()],
                active: 0,
                beside: "chat".to_owned(),
                beside_end: None,
                axis: Axis::Row,
                after: true,
                ratio: Self::CHAT_FIRST_INSPECTOR_RATIO,
            }],
            windows: Vec::new(),
        }
    }
}

impl Default for Layout {
    fn default() -> Self {
        let stack = |tabs: &[&str]| Tile::Stack { tabs: tabs.iter().map(|s| s.to_string()).collect(), active: 0 };
        Self {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.19,
                a: Box::new(stack(&["sidebar"])),
                b: Box::new(Tile::Split {
                    split: Axis::Row,
                    ratio: 0.70,
                    a: Box::new(stack(&["chat"])),
                    b: Box::new(stack(&["diff", "files", "terminal", "tools"])),
                }),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_skips_malformed_controls_but_stays_strict_elsewhere() {
        let text = r#"version = 1
name = "X"
[[buttons]]
id = "ok"
label = "OK"
steps = ["notify: hi"]
[[buttons]]
id = "bad"
label = "Bad"
steps = "notify"
[[bars]]
id = "main"
place = "topbar"
buttons = ["ok"]
[[bars]]
id = "weird"
place = "sideways"
buttons = ["ok"]
"#;
        let (profile, warnings) = ProfileStore::decode(text.as_bytes()).unwrap();
        assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok"]);
        assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["main"]);
        assert!(warnings.iter().any(|w| w.contains("Button #1 `bad` skipped")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("Bar #1 `weird` skipped")), "{warnings:?}");

        let err = ProfileStore::decode(b"version = 1\nname = 7\n").unwrap_err();
        assert!(err.to_string().contains("name"), "{err}");
        let err = ProfileStore::decode(b"version = \"high\"\n").unwrap_err();
        assert!(err.to_string().contains("version"), "{err}");
        let err = ProfileStore::decode(b"version = 1\nname = \"X\"\nbuttons = \"oops\"\n").unwrap_err();
        assert!(err.to_string().contains("buttons"), "{err}");
    }
}

#[cfg(test)]
mod tile_tests {
    use super::*;

    #[test]
    fn decode_keeps_valid_tiles_and_skips_bad_ones_with_reasons() {
        let text = r#"name = "X"
[[tiles]]
id = "actions"
api = 1
title = "GitHub Actions"
icon = "play"
file = 'sub\actions.rhai'
instances = "multi"
capabilities = ["shell", "timer"]
[tiles.params.limit]
type = "number"
label = "Runs to show"
default = 10
[[tiles]]
id = "actions"
api = 1
title = "Dup"
file = "a.rhai"
[[tiles]]
id = "Bad"
api = 1
title = "B"
file = "a.rhai"
[[tiles]]
id = "zero"
api = 0
title = "Z"
file = "a.rhai"
[[tiles]]
id = "abs"
api = 1
title = "A"
file = "../a.rhai"
[[tiles]]
id = "param"
api = 1
title = "P"
file = "a.rhai"
params.flag = { type = "bool", label = "F", default = "yes" }
[[tiles]]
id = "extra"
api = 1
title = "E"
file = "a.rhai"
bogus = 1
[[tiles]]
id = "nofile"
api = 1
title = "N"
"#;
        let (profile, warnings) = ProfileStore::decode(text.as_bytes()).unwrap();
        let [tile] = profile.tiles.as_slice() else { panic!("{:?}", profile.tiles) };
        assert_eq!((tile.file.to_str(), tile.instances, tile.capabilities.len()), (Some("sub/actions.rhai"), Instances::Multi, 2));
        assert_eq!(tile.params["limit"], ParamSpec { r#type: ParamType::Number, label: "Runs to show".into(), default: Some(10.into()) });
        for expect in ["Tile `actions` skipped: duplicate id", "Tile `Bad` skipped: invalid id", "Tile `zero` skipped: api must be at least 1",
            "Tile `abs` skipped: script file", "Tile `param` skipped: param `flag`", "Tile #6 `extra` skipped", "Tile #7 `nofile` skipped"] {
            assert!(warnings.iter().any(|w| w.starts_with(expect)), "{expect}: {warnings:?}");
        }
        assert_eq!(warnings.len(), 7, "{warnings:?}");

        let encoded = ProfileStore::encode(&profile).unwrap();
        assert_eq!(ProfileStore::decode(encoded.as_bytes()).unwrap(), (profile, vec![]));
        let err = ProfileStore::decode(b"name = \"X\"\ntiles = 3\n").unwrap_err();
        assert!(err.to_string().contains("tiles"), "{err}");
    }
}
