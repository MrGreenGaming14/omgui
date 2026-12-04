use super::tokens::{TokenSet, color_value, export_font, flatten, override_value};
use super::{ColorRole, THEMES, TextRole, Variant, builtin_tokens, resolve};
use omgui_settings::app::{Appearance, ThemeRef};
use std::collections::{HashMap, HashSet};
use std::fs;
use omgui_util::error::{Context, Errc, Error, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(any(test, feature = "testing"))]
use std::cell::RefCell;
#[cfg(not(any(test, feature = "testing")))]
use std::sync::{LazyLock, RwLock};

/// Override kinds `save_as_theme` always moves into the new theme.
const LOOK_KINDS: &[&str] = &["color", "radius", "alpha", "style"];

/// Override kinds `save_as_theme` moves only when asked to include fonts and sizing.
pub const SIZING_KINDS: &[&str] = &["font", "text", "space", "scale", "layout", "line"];

/// The file inside a theme folder (`<themes>/<id>/theme.toml`).
const FOLDER_FILE: &str = "theme.toml";
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];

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

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static USERS: RefCell<Option<Vec<UserTheme>>> = RefCell::new(None);
}

#[cfg(not(any(test, feature = "testing")))]
static USERS: LazyLock<RwLock<Option<Vec<UserTheme>>>> = LazyLock::new(|| RwLock::new(None));

fn with_users<R>(f: impl FnOnce(&[UserTheme]) -> R) -> R {
    #[cfg(any(test, feature = "testing"))]
    { USERS.with(|u| f(u.borrow().as_deref().unwrap_or_default())) }
    #[cfg(not(any(test, feature = "testing")))]
    { f(USERS.read().unwrap_or_else(|e| e.into_inner()).as_deref().unwrap_or_default()) }
}

fn set_users(v: Option<Vec<UserTheme>>) {
    #[cfg(any(test, feature = "testing"))]
    {
        USERS.with(|u| *u.borrow_mut() = v)
    }
    #[cfg(not(any(test, feature = "testing")))]
    {
        *USERS.write().unwrap_or_else(|e| e.into_inner()) = v
    }
}

pub fn user_themes() -> Vec<UserTheme> { with_users(<[UserTheme]>::to_vec) }

pub(super) fn user_theme(id: &str) -> Option<UserTheme> { with_users(|themes| themes.iter().find(|t| t.id == id).cloned()) }
/// The chain of themes `id` inherits from, root (deepest ancestor) first, active theme last.
pub fn theme_chain(id: &str) -> Vec<UserTheme> {
    with_users(|themes| {
        let ext_of: HashMap<&str, Option<&str>> = themes.iter().map(|t| (t.id.as_str(), t.extends.as_deref())).collect();
        let mut chain: Vec<UserTheme> = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            if !seen.insert(c) { break }
            match themes.iter().find(|t| t.id == c) {
                Some(t) => chain.push(t.clone()),
                None => break,
            }
            cur = ext_of.get(c).copied().flatten();
        }
        chain.reverse();
        chain
    })
}

/// Ids of user themes that extend `id` directly or transitively, sorted.
pub fn theme_children(id: &str) -> Vec<String> {
    with_users(|themes| {
        let mut kids: HashMap<&str, Vec<&str>> = HashMap::new();
        for t in themes {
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
    })
}

pub fn theme_choices() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = THEMES.iter().map(|(id, name, _)| (id.to_string(), name.to_string())).collect();
    with_users(|themes| out.extend(themes.iter().map(|t| (t.id.clone(), t.name.clone()))));
    out
}

/// Every font file the scanned user themes ship.
pub fn theme_font_files() -> Vec<PathBuf> { with_users(|themes| themes.iter().flat_map(|t| &t.fonts).cloned().collect()) }

/// The value user theme `id` sets for the dotted `key`, if it sets one.
pub fn theme_value(id: &str, key: &str) -> Option<toml::Value> {
    with_users(|themes| themes.iter().find(|t| t.id == id).and_then(|t| override_value(&t.table, key).cloned()))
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

fn valid_id(id: &str) -> bool { !id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') }

pub fn scan_themes(dir: &Path) -> Vec<String> {
    let mut notices = Vec::new();
    let mut themes = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        let files: Vec<&Path> = entries.iter().map(PathBuf::as_path).filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("toml")).collect();
        let folders: Vec<&Path> = entries.iter().map(PathBuf::as_path).filter(|p| p.is_dir() && p.join(FOLDER_FILE).is_file()).collect();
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
            themes.extend(load_theme(id, &folder.join(FOLDER_FILE), &shown, Some(abs), font_files(folder), &mut notices));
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
        if let Some(p) = ext_of.get(t.id.as_str()).copied().flatten() {
            if !base_of.contains_key(p) || skipped.contains(p) {
                notices.push(format!("theme `{}` skipped: extends `{p}` not found", t.id));
                skipped.insert(t.id.clone());
            }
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
    let themes: Vec<UserTheme> = themes.into_iter().filter(|t| !skipped.contains(&t.id)).collect();
    set_users(Some(themes));
    notices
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
    let text = match fs::read_to_string(path) {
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
    let name = table.get("name").and_then(toml::Value::as_str).unwrap_or(id).to_owned();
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

/// `<folder>/fonts/*.{ttf,otf,ttc}` (any case), absolute and sorted.
fn font_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder.join("fonts")) else { return Vec::new() };
    let mut fonts: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|ext| FONT_EXTENSIONS.iter().any(|f| ext.eq_ignore_ascii_case(f))))
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .collect();
    fonts.sort();
    fonts
}
/// Every `*.svg` in `dir` (absolute, sorted); empty when absent.
fn icon_files(dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = dir else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("svg")))
        .collect();
    files.sort();
    files
}

/// Writes `table` plus `name`/`base` as a new theme named after `name`, rescans, and returns its id.
/// With fonts, images or icons, writes the folder form `<id>/theme.toml` and copies them into `<id>/fonts|images|icons/`.
fn write_theme(dir: &Path, name: &str, variant: Variant, mut table: toml::Table, fonts: &[PathBuf], images: &[PathBuf], icons: &[PathBuf]) -> Result<String> {
    let id = slug_free(dir, slugify(name));
    table.insert("name".into(), toml::Value::String(name.to_owned()));
    if !table.contains_key("extends") {
        table.insert("base".into(), toml::Value::String(variant.as_str().to_owned()));
    }
    let text = toml::to_string(&table).map_err(|e| Error::new(Errc::Parse, e.to_string()))?;
    if fonts.is_empty() && images.is_empty() && icons.is_empty() {
        let path = dir.join(format!("{id}.toml"));
        omgui_util::fs::write_atomic(&path, text.as_bytes(), None).context(path.display())?;
    } else {
        let folder = dir.join(&id);
        fs::create_dir_all(&folder)?;
        omgui_util::fs::write_atomic(&folder.join(FOLDER_FILE), text.as_bytes(), None).context(folder.display())?;
        for (sub, files) in [("fonts", fonts), ("images", images), ("icons", icons)] {
            if files.is_empty() { continue }
            let sub_dir = folder.join(sub);
            fs::create_dir_all(&sub_dir)?;
            for src in files {
                if let Some(file) = src.file_name() {
                    fs::copy(src, sub_dir.join(file))?;
                }
            }
        }
    }
    scan_themes(dir);
    Ok(id)
}

/// Saves the current theme plus the look overrides (and, with `include_sizing`, the font and sizing overrides)
/// as a new user theme; returns its id and the appearance that selects it with the moved overrides removed.
/// A source theme folder's fonts travel with the save, so the new theme stands alone on a fresh install.
pub fn save_as_theme(dir: &Path, name: &str, current: &Appearance, variant: Variant, include_sizing: bool, extend: bool) -> Result<(String, Appearance)> {
    let moved = |k: &str| {
        let kind = k.split('.').next().unwrap_or("");
        LOOK_KINDS.contains(&kind) || (include_sizing && SIZING_KINDS.contains(&kind))
    };
    let (final_set, _) = resolve(current, variant);
    let extend = extend && user_theme(current.theme.as_str()).is_some();
    let mut table = toml::Table::new();
    if extend {
        table.insert("extends".into(), toml::Value::String(current.theme.as_str().to_owned()));
    } else if let Some(theme) = user_theme(current.theme.as_str()) {
        let mut flat = Vec::new();
        flatten("", &theme.table, &mut flat);
        for (k, v) in flat {
            if include_sizing && k.starts_with("font.") { continue }
            copy_key(&mut table, &final_set, k, v);
        }
    }
    if include_sizing {
        // The profile's `font.ui` wins over the theme's role-specific families, so a plain copy
        // would flip that precedence. Write the resolved font per role instead.
        for role in TextRole::ALL {
            table.insert(format!("font.{}", role.as_str()), export_font(final_set.font(*role)));
        }
    }
    let mut flat = Vec::new();
    flatten("", &current.overrides, &mut flat);
    for (k, v) in flat.into_iter().filter(|(k, _)| moved(k)) {
        if include_sizing && k.starts_with("font.") { continue }
        copy_key(&mut table, &final_set, k, v);
    }
    let styles = final_set.export_styles(Some(&builtin_tokens(final_set.variant)));
    if !styles.is_empty() { table.insert("style".into(), toml::Value::Table(styles)); }
    let mut images = Vec::new();
    if override_value(&table, "window.ground.image").is_some() {
        if let Some(g) = &final_set.ground {
            if let Some(image) = &g.image { images.push(image.clone()); }
        }
    }
    let icons = if override_value(&table, "icon.set").and_then(toml::Value::as_str) == Some("custom") { icon_files(final_set.icon.dir.as_deref()) } else { Vec::new() };
    let id = write_theme(dir, name, final_set.variant, table, &final_set.fonts, &images, &icons)?;
    let mut appearance = current.clone();
    appearance.theme = ThemeRef(id.clone());
    appearance.overrides.retain(|k, _| !moved(k));
    Ok((id, appearance))
}

/// Writes every resolved token of `set` as a new theme named `name` (based on `set.variant`); returns its id.
/// `set.fonts` (a folder source theme's bundled fonts) are shipped with the new theme, along with its
/// ground image and custom icon files.
pub fn export_theme(dir: &Path, name: &str, set: &TokenSet) -> Result<String> {
    let mut images = Vec::new();
    if let Some(g) = &set.ground {
        if let Some(image) = &g.image { images.push(image.clone()); }
    }
    let icons = icon_files(set.icon.dir.as_deref());
    write_theme(dir, name, set.variant, set.export_table(), &set.fonts, &images, &icons)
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
    if !valid_id(id) {
        return Err(Error::new(Errc::InvalidArgument, format!("bad theme id `{id}`")));
    }
    let file = dir.join(format!("{id}.toml"));
    let folder = dir.join(id);
    let result = if file.is_file() {
        fs::remove_file(&file)
    } else if folder.is_dir() {
        fs::remove_dir_all(&folder)
    } else {
        Ok(())
    };
    match result {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    scan_themes(dir);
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
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() { "theme".to_owned() } else { slug.to_owned() }
}

fn slug_free(dir: &Path, slug: String) -> String {
    let taken = |s: &str| THEMES.iter().any(|(id, ..)| *id == s) || dir.join(format!("{s}.toml")).exists() || dir.join(s).exists();
    if !taken(&slug) { return slug }
    for n in 2.. {
        let candidate = format!("{slug}-{n}");
        if !taken(&candidate) { return candidate }
    }
    unreachable!()
}
