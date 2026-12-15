use super::tokens::{TokenSet, color_value, export_font, flatten, override_value};
use super::{ColorRole, THEMES, TextRole, Variant, builtin_tokens};
use omgui_settings::app::{Appearance, ThemeRef};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use omgui_util::error::{Context, Errc, Error, Result};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

/// Override kinds `save_as_theme` always moves into the new theme.
const LOOK_KINDS: &[&str] = &["color", "radius", "alpha", "style", "chat"];

/// Override kinds `save_as_theme` moves only when asked to include fonts and sizing.
pub const SIZING_KINDS: &[&str] = &["font", "text", "space", "scale", "layout", "line"];

/// The file inside a theme folder (`<themes>/<id>/theme.toml`).
const FOLDER_FILE: &str = "theme.toml";
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];
const MAX_THEME_BYTES: u64 = 256 * 1024;
const MAX_ASSET_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ASSETS: usize = 128;
pub const MAX_THEMES: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct UserTheme {
    pub id: String,
    pub name: String,
    pub base: Variant,
    pub table: toml::Table,
    /// Font files shipped in a theme folder's `fonts/` (absolute, sorted); empty for single-file themes.
    pub fonts: Vec<PathBuf>,
    /// Absolute theme folder (`<themes>/<id>`) for folder themes; None for single-file themes.
    pub folder: Option<PathBuf>,
    /// The user theme this theme extends (`extends = "<id>"`), if any.
    pub extends: Option<String>,
}

/// A validated snapshot of one themes directory. Rescan after changing files.
#[derive(Debug, Default)]
pub struct ThemeCatalog {
    themes: Vec<UserTheme>,
}

impl ThemeCatalog {
    pub fn user_themes(&self) -> &[UserTheme] { &self.themes }

    fn user_theme(&self, id: &str) -> Option<&UserTheme> {
        self.themes.binary_search_by(|t| t.id.as_str().cmp(id)).ok().map(|i| &self.themes[i])
    }

    fn theme_layer(&self, id: &str) -> Option<&UserTheme> {
        static AURORA_GLASS: LazyLock<UserTheme> = LazyLock::new(|| {
            let mut table: toml::Table = toml::from_str(include_str!("aurora-glass.toml"))
                .expect("valid Aurora Glass theme TOML");
            let Some(toml::Value::String(name)) = table.remove("name") else { panic!("missing Aurora Glass theme name") };
            let base = table.remove("base").as_ref().and_then(toml::Value::as_str).and_then(Variant::parse)
                .expect("valid Aurora Glass base variant");
            UserTheme { id: ThemeRef::AURORA_GLASS.into(), name, base, table, fonts: Vec::new(), folder: None, extends: None }
        });
        if id == ThemeRef::AURORA_GLASS { Some(&AURORA_GLASS) } else { self.user_theme(id) }
    }

    /// The scan excludes cycles and missing parents. Return root first and active theme last.
    pub fn theme_chain(&self, id: &str) -> Vec<&UserTheme> {
        let mut chain = Vec::new();
        let mut current = self.theme_layer(id);
        while let Some(theme) = current {
            chain.push(theme);
            current = theme.extends.as_deref().and_then(|parent| self.user_theme(parent));
        }
        chain.reverse();
        chain
    }

    /// Ids of user themes that extend `id` directly or transitively, sorted.
    pub fn theme_children(&self, id: &str) -> Vec<String> {
        let mut kids: HashMap<&str, Vec<&str>> = HashMap::new();
        for t in &self.themes {
            if let Some(p) = t.extends.as_deref() {
                kids.entry(p).or_default().push(t.id.as_str());
            }
        }
        let mut out = Vec::new();
        let mut stack: Vec<&str> = kids.get(id).cloned().unwrap_or_default();
        while let Some(c) = stack.pop() {
            if out.iter().any(|o| o == c) { continue }
            out.push(c.to_owned());
            if let Some(grand) = kids.get(c) { stack.extend(grand.iter().copied()); }
        }
        out.sort();
        out
    }

    pub fn theme_choices(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = THEMES.iter().map(|(id, name, _)| (id.to_string(), name.to_string())).collect();
        out.extend(self.themes.iter().map(|t| (t.id.clone(), t.name.clone())));
        out
    }

    /// Every font file the scanned user themes ship.
    pub fn theme_font_files(&self) -> Vec<PathBuf> {
        self.themes.iter().flat_map(|t| &t.fonts).cloned().collect()
    }

    /// The value the theme layer declares for the dotted `key`, if any.
    pub fn theme_value(&self, id: &str, key: &str) -> Option<toml::Value> {
        override_value(&self.theme_layer(id)?.table, key).cloned()
    }
}

/// The newest modification time of the themes folder, its entries, and each theme folder's `theme.toml`,
/// `fonts/`, `images/` and `icons/`.
pub fn themes_stamp(dir: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(dir).ok()?;
    let mut stamp = meta.modified().ok()?;
    let mut bump = |path: &Path| {
        if let Ok(m) = fs::metadata(path).and_then(|m| m.modified()) {
            stamp = stamp.max(m);
        }
    };
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            bump(&path);
            if !path.is_dir() { continue }
            bump(&path.join(FOLDER_FILE));
            for sub in ["fonts", "images", "icons"] {
                let sub = path.join(sub);
                bump(&sub);
                if let Ok(files) = fs::read_dir(&sub) {
                    for file in files.filter_map(|e| e.ok()) {
                        bump(&file.path());
                    }
                }
            }
        }
    }
    Some(stamp)
}

fn valid_id(id: &str) -> bool { id.len() <= 128 && omgui_settings::app::valid_slug(id) }

/// Metadata without following symlinks or Windows reparse points.
pub fn local_metadata(path: &Path) -> io::Result<fs::Metadata> {
    reject_links(fs::symlink_metadata(path)?)
}

fn reject_links(meta: fs::Metadata) -> io::Result<fs::Metadata> {
    let linked = meta.is_symlink();
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        linked || meta.file_attributes() & 0x400 != 0
    };
    if linked { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "linked theme paths are not supported")); }
    Ok(meta)
}

pub fn read_local(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let meta = local_metadata(path)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("expected a regular file of at most {limit} bytes")));
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        fs::File::from(open(path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?)
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?
    };
    #[cfg(not(any(unix, windows)))]
    let file = fs::File::open(path)?;
    let opened = reject_links(file.metadata()?)?;
    if !opened.is_file() || opened.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "theme file is no longer safe to read"));
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("file exceeds {limit} bytes")));
    }
    Ok(bytes)
}

fn local_is_file(path: &Path) -> bool { local_metadata(path).is_ok_and(|m| m.is_file()) }
fn local_is_dir(path: &Path) -> bool { local_metadata(path).is_ok_and(|m| m.is_dir()) }

pub fn local_paths(dir: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
    match local_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
        Ok(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a theme folder")),
    }
    let mut paths: Vec<_> = fs::read_dir(dir)?.take(limit + 1).collect::<io::Result<Vec<_>>>()?
        .into_iter().map(|entry| entry.path()).collect();
    if paths.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("too many entries (limit {limit})")));
    }
    paths.sort_unstable();
    Ok(paths)
}

impl ThemeCatalog {
    pub fn scan(dir: &Path) -> (Self, Vec<String>) {
        let mut notices = Vec::new();
        let mut themes = Vec::new();
        let entries = match local_paths(dir, MAX_THEMES) {
            Ok(entries) => entries,
            Err(e) => {
                notices.push(format!("can't scan themes in {}: {e}", dir.display()));
                Vec::new()
            }
        };
        if !entries.is_empty() {
            let files: Vec<&Path> = entries.iter().map(PathBuf::as_path).filter(|p| local_is_file(p) && p.extension().and_then(|e| e.to_str()) == Some("toml")).collect();
            let folders: Vec<&Path> = entries.iter().map(PathBuf::as_path).filter(|p| local_is_dir(p) && local_is_file(&p.join(FOLDER_FILE))).collect();
            let file_ids: Vec<&str> = files.iter().filter_map(|p| p.file_stem().and_then(|s| s.to_str())).collect();
            for path in files {
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
                themes.extend(load_theme(stem, path, &path.display().to_string(), None, Vec::new(), &mut notices));
            }
            for folder in folders {
                let Some(id) = folder.file_name().and_then(|s| s.to_str()) else { continue };
                let shown = folder.display().to_string();
                if file_ids.contains(&id) {
                    notices.push(format!("theme folder `{shown}` skipped: theme file `{id}.toml` already uses id `{id}`"));
                    continue;
                }
                let abs = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
                let fonts = match asset_paths(&folder.join("fonts"), FONT_EXTENSIONS) {
                    Ok(fonts) => fonts,
                    Err(e) => {
                        notices.push(format!("can't scan fonts in {shown}: {e}"));
                        Vec::new()
                    }
                };
                themes.extend(load_theme(id, &folder.join(FOLDER_FILE), &shown, Some(abs), fonts, &mut notices));
            }
            themes.sort_by(|a, b| a.id.cmp(&b.id));
        }
        // Chain validation: cycles, missing parents, depth, then effective bases for extends themes.
        let ext_of: HashMap<&str, Option<&str>> = themes.iter().map(|t| (t.id.as_str(), t.extends.as_deref())).collect();
        let base_of: HashMap<&str, Variant> = themes.iter().map(|t| (t.id.as_str(), t.base)).collect();
        let mut skipped: HashSet<String> = HashSet::new();
        let mut handled: HashSet<String> = HashSet::new();
        for t in &themes {
            if handled.contains(&t.id) || ext_of.get(t.id.as_str()).copied().flatten().is_none() { continue }
            let mut path: Vec<&str> = vec![t.id.as_str()];
            let mut cur = ext_of.get(t.id.as_str()).copied().flatten();
            let mut cycle: Option<Vec<&str>> = None;
            while let Some(p) = cur {
                if let Some(pos) = path.iter().position(|x| *x == p) {
                    let mut c = path[pos..].to_vec();
                    c.push(p);
                    cycle = Some(c);
                    break;
                }
                path.push(p);
                cur = ext_of.get(p).copied().flatten();
            }
            if let Some(c) = cycle {
                for m in &c { handled.insert((*m).to_owned()); }
                notices.push(format!("theme cycle: {}", c.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(" -> ")));
                for m in c { skipped.insert(m.to_owned()); }
            }
        }
        for t in &themes {
            if skipped.contains(&t.id) { continue }
            let mut current = t.id.as_str();
            while let Some(parent) = ext_of.get(current).copied().flatten() {
                if !base_of.contains_key(parent) || skipped.contains(parent) {
                    notices.push(format!("theme `{}` skipped: extends `{parent}` not found", t.id));
                    skipped.insert(t.id.clone());
                    break;
                }
                current = parent;
            }
        }
        for t in &themes {
            if skipped.contains(&t.id) { continue }
            let mut depth = 0usize;
            let mut cur = Some(t.id.as_str());
            while let Some(id) = cur {
                depth += 1;
                if depth > 8 {
                    notices.push(format!("theme `{}` skipped: extends chain deeper than 8", t.id));
                    skipped.insert(t.id.clone());
                    break;
                }
                cur = ext_of.get(id).copied().flatten();
            }
        }
        let bases: Vec<(usize, Variant)> = themes.iter().enumerate()
            .filter(|(_, t)| !skipped.contains(&t.id) && t.extends.is_some())
            .map(|(i, t)| (i, chain_base(&t.id, &ext_of, &base_of)))
            .collect();
        for (i, base) in bases {
            themes[i].base = base;
        }
        themes.retain(|t| !skipped.contains(&t.id));
        (Self { themes }, notices)
    }
}

/// Loads one theme's TOML; `shown` names the file or folder in notices.
fn load_theme(id: &str, path: &Path, shown: &str, folder: Option<PathBuf>, fonts: Vec<PathBuf>, notices: &mut Vec<String>) -> Option<UserTheme> {
    if !valid_id(id) {
        notices.push(format!("theme file `{shown}` skipped: id must be lowercase ASCII letters, digits or `-`"));
        return None;
    }
    if THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        notices.push(format!("theme file `{shown}` skipped: id `{id}` clashes with a built-in theme"));
        return None;
    }
    let text = match read_local(path, MAX_THEME_BYTES)
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))) {
        Ok(t) => t,
        Err(e) => {
            notices.push(format!("theme file `{}` unreadable: {e}", path.display()));
            return None;
        }
    };
    let mut table: toml::Table = match toml::from_str(&text) {
        Ok(t) => t,
        Err(e) => {
            notices.push(format!("theme file `{}` has invalid TOML: {e}", path.display()));
            return None;
        }
    };
    let has_base = table.contains_key("base");
    let has_extends = table.contains_key("extends");
    if has_base && has_extends {
        notices.push(format!("theme `{id}` skipped: set `base` or `extends`, not both"));
        return None;
    }
    let extends = if has_extends {
        match table.get("extends").and_then(toml::Value::as_str) {
            Some(parent) => {
                if THEMES.iter().any(|(builtin, ..)| *builtin == parent) {
                    notices.push(format!("theme `{id}` skipped: `extends` cannot name built-in theme `{parent}`"));
                    return None;
                }
                Some(parent.to_owned())
            }
            None => {
                notices.push(format!("theme `{id}` skipped: `extends` must name another user theme"));
                return None;
            }
        }
    } else { None };
    let base = table.get("base").and_then(toml::Value::as_str).and_then(Variant::parse);
    if extends.is_none() && base.is_none() {
        notices.push(format!("theme `{id}` skipped: `base` must be \"dark\" or \"light\", or set `extends`"));
        return None;
    }
    let name = match table.get("name") {
        Some(toml::Value::String(name)) if !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) => name,
        Some(_) => { notices.push(format!("theme `{id}` has an invalid display name; using its id")); id }
        None => id,
    }.to_owned();
    table.remove("name");
    table.remove("base");
    table.remove("extends");
    Some(UserTheme { id: id.to_owned(), name, base: base.unwrap_or(Variant::Dark), table, fonts, folder, extends })
}

/// The declared base variant at the head of `id`'s extends chain (Dark if none can be found).
fn chain_base(id: &str, ext_of: &HashMap<&str, Option<&str>>, base_of: &HashMap<&str, Variant>) -> Variant {
    let mut seen = HashSet::new();
    let mut cur = id;
    while seen.insert(cur) {
        let base = base_of.get(cur).copied().unwrap_or(Variant::Dark);
        match ext_of.get(cur).copied().flatten() {
            Some(p) => cur = p,
            None => return base,
        }
    }
    Variant::Dark
}

/// Sorted regular files with a supported extension, without following links.
pub fn asset_paths(dir: &Path, extensions: &[&str]) -> io::Result<Vec<PathBuf>> {
    Ok(local_paths(dir, MAX_ASSETS)?.into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|ext| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e))))
        .filter(|p| local_is_file(p))
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .collect())
}

fn icon_files(dir: Option<&Path>) -> Result<Vec<PathBuf>> {
    Ok(dir.map(|dir| asset_paths(dir, &["svg"])).transpose()?.unwrap_or_default())
}

/// Writes `table` plus `name` and the base variant unless it extends another theme.
/// With fonts, images or icons, writes the folder form `<id>/theme.toml` and copies them into `<id>/fonts|images|icons/`.
fn write_theme(dir: &Path, id: &str, name: &str, variant: Variant, mut table: toml::Table, fonts: &[PathBuf], images: &[PathBuf], icons: &[PathBuf]) -> Result<()> {
    if !valid_id(id) || THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        return Err(Error::new(Errc::InvalidArgument, format!("bad user theme id `{id}`")));
    }
    if taken(dir, id) { return Err(Error::new(Errc::InvalidArgument, format!("theme `{id}` already exists"))); }
    table.insert("name".into(), toml::Value::String(name.to_owned()));
    if !table.contains_key("extends") {
        table.insert("base".into(), toml::Value::String(variant.as_str().to_owned()));
    }
    let text = toml::to_string(&table).map_err(|e| Error::new(Errc::Parse, e.to_string()))?;
    if text.len() as u64 > MAX_THEME_BYTES { return Err(Error::new(Errc::InvalidArgument, "saved theme is too large")); }
    fs::create_dir_all(dir)?;
    if !local_is_dir(dir) { return Err(Error::new(Errc::InvalidArgument, "unsafe themes directory")); }
    let custom = override_value(&table, "icon.set").and_then(toml::Value::as_str) == Some("custom");
    if fonts.is_empty() && images.is_empty() && icons.is_empty() && !custom {
        let path = dir.join(format!("{id}.toml"));
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path).map_err(|e| e.error).context(path.display())?;
    } else {
        let folder = dir.join(id);
        fs::create_dir(&folder)?;
        let publish = || -> Result<()> {
            for (sub, files) in [("fonts", fonts), ("images", images), ("icons", icons)] {
                if files.is_empty() { continue }
                let sub_dir = folder.join(sub);
                fs::create_dir(&sub_dir)?;
                let mut used = HashSet::new();
                let mut total = 0;
                for (i, src) in files.iter().enumerate() {
                    let Some(file) = src.file_name() else { continue };
                    let mut dest = sub_dir.join(file);
                    if sub == "fonts" && !used.insert(file.to_string_lossy().to_ascii_lowercase()) {
                        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("ttf");
                        dest = sub_dir.join(format!(".font-{i}.{ext}"));
                    }
                    let bytes = read_local(src, MAX_ASSET_BYTES).context(src.display())?;
                    total += bytes.len() as u64;
                    if total > 32 * 1024 * 1024 { return Err(Error::new(Errc::InvalidArgument, format!("theme {sub} exceed 32 MiB"))); }
                    let mut out = fs::OpenOptions::new().create_new(true).write(true).open(dest)?;
                    out.write_all(&bytes)?;
                }
            }
            omgui_util::fs::write_atomic(&folder.join(FOLDER_FILE), text.as_bytes(), None).context(folder.display())?;
            Ok(())
        };
        if let Err(e) = publish() {
            let _ = fs::remove_dir_all(&folder);
            return Err(e);
        }
    }
    Ok(())
}

impl ThemeCatalog {
    /// Saves the current theme plus the look overrides (and, with `include_sizing`, the font and sizing overrides)
    /// as a new user theme; returns its id and the appearance that selects it with the moved overrides removed.
    /// A source theme folder's fonts travel with the save, so the new theme stands alone on a fresh install.
    pub fn save_as_theme(&self, dir: &Path, name: &str, current: &Appearance, variant: Variant, include_sizing: bool, extend: bool) -> Result<(String, Appearance)> {
        let id = slug_free(dir, slugify(name));
        self.save_as_theme_named(dir, &id, name, current, variant, include_sizing, extend).map(|appearance| (id, appearance))
    }

    pub fn save_as_theme_named(&self, dir: &Path, id: &str, name: &str, current: &Appearance, variant: Variant, include_sizing: bool, extend: bool) -> Result<Appearance> {
        let moved = |k: &str| {
            let kind = k.split('.').next().unwrap_or("");
            LOOK_KINDS.contains(&kind) || (include_sizing && SIZING_KINDS.contains(&kind))
        };
        let (final_set, _) = self.resolve(current, variant);
        let chain = self.theme_chain(current.theme.as_str());
        // Built-in layers are copied into standalone themes, never recorded as parents.
        let extend = extend && self.user_theme(current.theme.as_str()).is_some();
        if extend && chain.len() >= 8 { return Err(Error::new(Errc::InvalidArgument, "extends chain would be deeper than 8")); }
        let theme_only = (!chain.is_empty()).then(|| {
            self.resolve(&Appearance { theme: current.theme.clone(), ..Appearance::default() }, variant).0
        });
        let mut table = toml::Table::new();
        if extend {
            table.insert("extends".into(), toml::Value::String(current.theme.as_str().to_owned()));
        } else if !chain.is_empty() {
            for theme in &chain {
                let mut flat = Vec::new();
                flatten("", &theme.table, &mut flat);
                for (k, v) in flat {
                    if k.starts_with("font.") { continue; }
                    if let Some(ground) = k.strip_prefix("ground.") {
                        let canonical = format!("window.ground.{ground}");
                        if override_value(&theme.table, &canonical).is_none() { copy_key(&mut table, &final_set, canonical, v); }
                        continue;
                    }
                    copy_key(&mut table, &final_set, k, v);
                }
            }
            if let Some(image) = final_set.ground.as_ref().and_then(|g| g.image.as_ref()).and_then(|p| p.file_name()) {
                table.insert("window.ground.image".into(), toml::Value::String(format!("images/{}", image.to_string_lossy())));
            }
            if final_set.icon.dir.is_some() {
                table.insert("icon.set".into(), toml::Value::String("custom".into()));
            }
        }
        if !extend && let Some(set) = if include_sizing { Some(&final_set) } else { theme_only.as_ref() } {
            for role in TextRole::ALL {
                table.insert(format!("font.{}", role.as_str()), export_font(set.font(*role)));
            }
        }
        let mut flat = Vec::new();
        flatten("", &current.overrides, &mut flat);
        for (k, v) in flat.into_iter().filter(|(k, _)| moved(k)) {
            if include_sizing && !extend && k.starts_with("font.") { continue }
            copy_key(&mut table, &final_set, k, v);
        }
        let builtin = builtin_tokens(final_set.variant);
        let baseline = if extend { theme_only.as_ref().expect("extends a known theme") } else { &builtin };
        let styles = final_set.export_styles(Some(baseline));
        if !styles.is_empty() { table.insert("style".into(), toml::Value::Table(styles)); }
        let images = (!extend).then(|| final_set.ground.as_ref()?.image.clone()).flatten();
        let icons = if !extend { icon_files(theme_only.as_ref().and_then(|set| set.icon.dir.as_deref()))? } else { Vec::new() };
        let fonts = if extend { &[][..] } else { &final_set.fonts[..] };
        write_theme(dir, id, name, final_set.variant, table, fonts, images.as_slice(), &icons)?;
        let mut appearance = current.clone();
        appearance.theme = ThemeRef(id.to_owned());
        appearance.overrides.retain(|k, _| !moved(k));
        Ok(appearance)
    }
}

/// Writes every resolved token of `set` as a new theme named `name` (based on `set.variant`); returns its id.
/// `set.fonts` (a folder source theme's bundled fonts) are shipped with the new theme, along with its
/// ground image and custom icon files.
pub fn export_theme(dir: &Path, name: &str, set: &TokenSet) -> Result<String> {
    let id = slug_free(dir, slugify(name));
    export_theme_named(dir, &id, name, set).map(|()| id)
}

pub fn export_theme_named(dir: &Path, id: &str, name: &str, set: &TokenSet) -> Result<()> {
    let mut images = Vec::new();
    if let Some(g) = &set.ground {
        if let Some(image) = &g.image { images.push(image.clone()); }
    }
    let icons = icon_files(set.icon.dir.as_deref())?;
    write_theme(dir, id, name, set.variant, set.export_table(), &set.fonts, &images, &icons)
}

/// Flatten colour references at their already-resolved values; moving them between layers must
/// not re-evaluate them against a different palette. Recipes are written from their canonical keys.
fn copy_key(table: &mut toml::Table, set: &TokenSet, key: String, value: &toml::Value) {
    if key.starts_with("style.") { return }
    let key = key.strip_prefix("line.height.").map(|role| format!("line.{role}")).unwrap_or(key);
    let role = key.strip_prefix("color.").and_then(ColorRole::parse);
    let value = role.filter(|r| set.is_explicit(*r)).map_or_else(|| value.clone(), |r| color_value(set.color(r)));
    table.insert(key, value);
}

/// Removes user theme `id`: its `<id>.toml` file, or else its `<id>/` folder.
pub fn delete_theme(dir: &Path, id: &str) -> Result<()> {
    if !valid_id(id) || THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        return Err(Error::new(Errc::InvalidArgument, format!("bad theme id `{id}`")));
    }
    let file = dir.join(format!("{id}.toml"));
    let folder = dir.join(id);
    if !local_is_dir(dir) { return Ok(()); }
    let result = if local_is_file(&file) {
        fs::remove_file(&file)
    } else if local_is_dir(&folder) && local_is_file(&folder.join(FOLDER_FILE)) {
        fs::remove_dir_all(&folder)
    } else {
        Ok(())
    };
    match result {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut dashed = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dashed = false;
        } else if !dashed {
            slug.push('-');
            dashed = true;
        }
        if slug.len() >= 100 { break; }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() { "theme".to_owned() }
    else if valid_id(slug) { slug.to_owned() }
    else { format!("{slug}-theme") }
}

fn taken(dir: &Path, id: &str) -> bool {
    THEMES.iter().any(|(builtin, ..)| *builtin == id)
        || [dir.join(format!("{id}.toml")), dir.join(id)].iter().any(|p| fs::symlink_metadata(p).is_ok())
}

fn slug_free(dir: &Path, slug: String) -> String {
    if !taken(dir, &slug) { return slug }
    for n in 2.. {
        let candidate = format!("{slug}-{n}");
        if !taken(dir, &candidate) { return candidate }
    }
    unreachable!()
}
