use super::tokens::{TokenSet, color_value, export_font, flatten, override_value};
use super::{ColorRole, THEMES, TextRole, Variant, builtin_tokens, resolve};
use omgui_settings::app::{Appearance, ThemeRef};
use std::fs;
use omgui_util::error::{Context, Errc, Error, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(test)]
use std::cell::RefCell;
#[cfg(not(test))]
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
}

#[cfg(test)]
thread_local! {
    static USERS: RefCell<Option<Vec<UserTheme>>> = RefCell::new(None);
}

#[cfg(not(test))]
static USERS: LazyLock<RwLock<Option<Vec<UserTheme>>>> = LazyLock::new(|| RwLock::new(None));

fn with_users<R>(f: impl FnOnce(&[UserTheme]) -> R) -> R {
    #[cfg(test)]
    { USERS.with(|u| f(u.borrow().as_deref().unwrap_or_default())) }
    #[cfg(not(test))]
    { f(USERS.read().unwrap_or_else(|e| e.into_inner()).as_deref().unwrap_or_default()) }
}

fn set_users(v: Option<Vec<UserTheme>>) {
    #[cfg(test)]
    {
        USERS.with(|u| *u.borrow_mut() = v)
    }
    #[cfg(not(test))]
    {
        *USERS.write().unwrap_or_else(|e| e.into_inner()) = v
    }
}

pub fn user_themes() -> Vec<UserTheme> { with_users(<[UserTheme]>::to_vec) }

pub(super) fn user_theme(id: &str) -> Option<UserTheme> { with_users(|themes| themes.iter().find(|t| t.id == id).cloned()) }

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

/// The newest modification time of the themes folder, its entries, and each theme folder's `theme.toml` and `fonts/`.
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
            let fonts = path.join("fonts");
            bump(&fonts);
            if let Ok(files) = fs::read_dir(&fonts) {
                for file in files.filter_map(|e| e.ok()) {
                    bump(&file.path());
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
            themes.extend(load_theme(stem, path, &path.display().to_string(), Vec::new(), &mut notices));
        }
        for folder in folders {
            let Some(id) = folder.file_name().and_then(|s| s.to_str()) else { continue };
            let shown = folder.display().to_string();
            if file_ids.contains(&id) {
                notices.push(format!("theme folder `{shown}` skipped: theme file `{id}.toml` already uses id `{id}`"));
                continue;
            }
            themes.extend(load_theme(id, &folder.join(FOLDER_FILE), &shown, font_files(folder), &mut notices));
        }
        themes.sort_by(|a, b| a.id.cmp(&b.id));
    }
    set_users(Some(themes));
    notices
}

/// Loads one theme's TOML; `shown` names the file or folder in notices.
fn load_theme(id: &str, path: &Path, shown: &str, fonts: Vec<PathBuf>, notices: &mut Vec<String>) -> Option<UserTheme> {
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
    let Some(base) = table.get("base").and_then(toml::Value::as_str).and_then(Variant::parse) else {
        notices.push(format!("theme `{id}` skipped: `base` must be \"dark\" or \"light\""));
        return None;
    };
    let name = table.get("name").and_then(toml::Value::as_str).unwrap_or(id).to_owned();
    table.remove("name");
    table.remove("base");
    Some(UserTheme { id: id.to_owned(), name, base, table, fonts })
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

/// Writes `table` plus `name`/`base` as a new theme named after `name`, rescans, and returns its id.
/// With font files, writes the folder form `<id>/theme.toml` and copies them into `<id>/fonts/`.
fn write_theme(dir: &Path, name: &str, variant: Variant, mut table: toml::Table, fonts: &[PathBuf]) -> Result<String> {
    let id = slug_free(dir, slugify(name));
    table.insert("name".into(), toml::Value::String(name.to_owned()));
    table.insert("base".into(), toml::Value::String(variant.as_str().to_owned()));
    let text = toml::to_string(&table).map_err(|e| Error::new(Errc::Parse, e.to_string()))?;
    if fonts.is_empty() {
        let path = dir.join(format!("{id}.toml"));
        omgui_util::fs::write_atomic(&path, text.as_bytes(), None).context(path.display())?;
    } else {
        let folder = dir.join(&id);
        fs::create_dir_all(&folder)?;
        omgui_util::fs::write_atomic(&folder.join(FOLDER_FILE), text.as_bytes(), None).context(folder.display())?;
        let fonts_dir = folder.join("fonts");
        fs::create_dir_all(&fonts_dir)?;
        for src in fonts {
            if let Some(file) = src.file_name() {
                fs::copy(src, fonts_dir.join(file))?;
            }
        }
    }
    scan_themes(dir);
    Ok(id)
}

/// Saves the current theme plus the look overrides (and, with `include_sizing`, the font and sizing overrides)
/// as a new user theme; returns its id and the appearance that selects it with the moved overrides removed.
/// A source theme folder's fonts travel with the save, so the new theme stands alone on a fresh install.
pub fn save_as_theme(dir: &Path, name: &str, current: &Appearance, variant: Variant, include_sizing: bool) -> Result<(String, Appearance)> {
    let moved = |k: &str| {
        let kind = k.split('.').next().unwrap_or("");
        LOOK_KINDS.contains(&kind) || (include_sizing && SIZING_KINDS.contains(&kind))
    };
    let (final_set, _) = resolve(current, variant);
    let mut table = toml::Table::new();
    if let Some(theme) = user_theme(current.theme.as_str()) {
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
    let id = write_theme(dir, name, final_set.variant, table, &final_set.fonts)?;
    let mut appearance = current.clone();
    appearance.theme = ThemeRef(id.clone());
    appearance.overrides.retain(|k, _| !moved(k));
    Ok((id, appearance))
}

/// Writes every resolved token of `set` as a new theme named `name` (based on `set.variant`); returns its id.
/// `set.fonts` (a folder source theme's bundled fonts) are shipped with the new theme.
pub fn export_theme(dir: &Path, name: &str, set: &TokenSet) -> Result<String> { write_theme(dir, name, set.variant, set.export_table(), &set.fonts) }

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
