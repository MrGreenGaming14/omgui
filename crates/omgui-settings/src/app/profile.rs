use crate::app::schema::{Appearance, CURRENT_VERSION};
use super::{Stamp, invalid};
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use toml::Table;

/// The file name of a profile's serialized state inside its directory.
pub const PROFILE_FILE: &str = "profile.toml";

/// Where a profile came from; an imported profile keeps `Imported` until the
/// user re-saves it as a fresh local profile.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bar {
    pub id: String,
    pub place: Place,
    pub buttons: Vec<String>,
}

/// A saved layout, appearance and button set, serialized at `<slug>/profile.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default = "current_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub origin: Origin,
    /// Accepts both `theme = "light"` and `[theme] name = "light"` (plus any overrides).
    #[serde(rename = "theme", default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub bars: Vec<Bar>,
    #[serde(default)]
    pub buttons: Vec<Button>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            name: "Default".to_owned(),
            origin: Origin::Local,
            appearance: Appearance::default(),
            layout: Layout::default(),
            bars: Vec::new(),
            buttons: Vec::new(),
        }
    }
}

fn current_version() -> u32 { CURRENT_VERSION }

// Windows-reserved device names are legal `[a-z0-9-]` strings but unusable as
// directory names on Windows.
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul",
    "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `slug` is a safe profile directory name: lowercase `[a-z0-9-]+`
/// and not a Windows-reserved device name.
pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !RESERVED.contains(&slug)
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

/// A profile's `profile.toml` stamp: metadata plus a content fingerprint, so a
/// rewrite with the same size and timestamp still compares unequal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileStamp {
    pub modified: SystemTime,
    pub len: u64,
    pub fingerprint: u64,
}

/// On-disk stamps: the TOML bytes plus asset maps keyed by paths relative to
/// the `scripts/` / `fonts/` roots.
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

    /// All profiles as `(slug, name)`; broken ones still appear with their slug as name.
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
        Self::check_slug(slug)?;
        let path = self.path(slug);
        let Some(bytes) = omgui_util::fs::read_optional(&path).with_context(|| format!("can't read {}", path.display()))? else {
            return fail(Errc::NotFound, format!("no profile `{slug}`"));
        };
        let text = String::from_utf8(bytes).map_err(|e| Error::new(Errc::Parse, format!("the profile isn't UTF-8: {e}")))?;
        let doc: Table = text.parse().map_err(|e| Error::new(Errc::Parse, format!("the profile isn't valid TOML: {e}")))?;
        if let Some(value) = doc.get("version") {
            match value.as_integer().and_then(|v| u32::try_from(v).ok()) {
                None => return Err(invalid("version", format!("must be a non-negative integer, found {value}"))),
                Some(found) if found > CURRENT_VERSION => {
                    return fail(Errc::Unsupported, format!("the profile is schema version {found} but this app understands up to version {CURRENT_VERSION}; update the app to use it"));
                }
                Some(_) => {}
            }
        }
        serde_path_to_error::deserialize(doc).map_err(|e| {
            let key = e.path().to_string();
            invalid(if key == "." { "(top level)".to_owned() } else { key }, e.into_inner().message().to_owned())
        })
    }

    fn encode(profile: &Profile) -> Result<String> {
        let mut profile = profile.clone();
        profile.version = CURRENT_VERSION;
        toml::to_string(&profile).map_err(|e| Error::new(Errc::Internal, format!("can't serialize the profile: {e}")))
    }

    pub fn save(&self, slug: &str, profile: &Profile) -> Result<()> {
        Self::check_slug(slug)?;
        let path = self.path(slug);
        write_atomic(&path, Self::encode(profile)?.as_bytes(), None).with_context(|| format!("can't write {}", path.display()))
    }

    /// Creates a new profile named `name`, letting `fill` lay assets under a
    /// unique staging directory before the TOML is written, then moving it into
    /// place; returns its slug. `-2`, `-3`, … are tried on collisions and
    /// `new` is reserved for the `profile.new` command. Failures leave no
    /// directory behind and never touch an existing directory.
    fn create_with(&self, name: &str, profile: &Profile, fill: impl FnOnce(&Path) -> Result<()>) -> Result<String> {
        let slug = self.free_slug(&slug_from_name(name));
        let mut profile = profile.clone();
        profile.name = name.to_owned();
        let staging = self.root.join(format!(".create-{slug}-{}", unique_suffix()));
        let staged = (|| -> Result<()> {
            std::fs::create_dir_all(&staging).with_context(|| staging.display())?;
            fill(&staging)?;
            write_atomic(&staging.join(PROFILE_FILE), Self::encode(&profile)?.as_bytes(), None).with_context(|| staging.display())?;
            Ok(())
        })();
        match staged {
            Ok(()) => match std::fs::rename(&staging, &self.dir(&slug)) {
                Ok(()) => Ok(slug),
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&staging);
                    Err(Error::new(Errc::Io, format!("can't move {} into place: {err}", staging.display())))
                }
            },
            Err(err) => {
                let _ = std::fs::remove_dir_all(&staging);
                Err(err)
            }
        }
    }

    pub fn create(&self, name: &str, profile: &Profile) -> Result<String> {
        self.create_with(name, profile, |_| Ok(()))
    }

    /// Like `create`, but copies the source profile's `scripts/` and `fonts/`
    /// (recursively, never following symlinks) into the new profile's own
    /// directory. An absent source falls back to copying no assets.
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

    /// Deletes a profile, refusing the active profile and the last profile.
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

    /// Stamps for the profile TOML and its `scripts/`/`fonts/` trees; missing
    /// or unreadable files simply stamp as empty.
    pub fn stamps(&self, slug: &str) -> ProfileStamps {
        let mut stamps = ProfileStamps::default();
        if !valid_slug(slug) {
            return stamps;
        }
        stamps.profile = profile_file_stamp(&self.path(slug));
        let _ = scan_dir(&self.dir(slug).join("scripts"), &mut stamps.scripts);
        let _ = scan_dir(&self.dir(slug).join("fonts"), &mut stamps.fonts);
        stamps
    }

    /// The `profile.toml` stamp, reading its bytes so same-time same-size
    /// rewrites still compare unequal. `None` for invalid slugs or a missing file.
    pub fn profile_stamp(&self, slug: &str) -> Option<ProfileStamp> {
        if !valid_slug(slug) {
            return None;
        }
        profile_file_stamp(&self.path(slug))
    }

    /// Writes a recovery copy of `profile` into `.recovery/` (never the active
    /// TOML) with a unique name; the call fails if `.recovery` is a regular file.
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

    fn free_slug(&self, base: &str) -> String {
        // `new` is owned by the exact palette command `profile.new`, so a
        // fresh profile is never allocated that slug; one created externally
        // keeps its slug and stays readable/switchable.
        if base != "new" && !self.has_slug(base) {
            return base.to_owned();
        }
        (2u32..).find_map(|n| {
            let candidate = format!("{base}-{n}");
            (!self.has_slug(&candidate)).then_some(candidate)
        }).unwrap()
    }

    fn has_slug(&self, slug: &str) -> bool {
        if !valid_slug(slug) {
            return true;
        }
        let lower = slug.to_ascii_lowercase();
        std::fs::read_dir(&self.root).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.path().is_dir() && e.file_name().to_str().is_some_and(|n| n.to_ascii_lowercase() == lower)
            })
        })
    }
}

fn profile_file_stamp(path: &Path) -> Option<ProfileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let bytes = std::fs::read(path).ok()?;
    Some(ProfileStamp {
        modified: meta.modified().ok()?,
        len: meta.len(),
        fingerprint: fingerprint(&bytes),
    })
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn scan_dir(dir: &Path, out: &mut BTreeMap<PathBuf, Stamp>) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    let mut stack = vec![(dir.to_path_buf(), PathBuf::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = prefix.join(entry.file_name());
            if meta.is_dir() {
                stack.push((entry.path(), rel));
            } else {
                out.insert(rel, (meta.modified()?, meta.len()));
            }
        }
    }
    Ok(())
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
    /// A split of the available space, side by side (`Row`) or stacked
    /// (`Column`).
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
/// (pane_grid `Axis::Vertical`), `Column` = stacked (pane_grid
/// `Axis::Horizontal`).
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
