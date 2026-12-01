use super::tokens::flatten;
use super::{THEMES, Variant};
use omgui_settings::app::{Appearance, ThemeRef};
use std::fs;
use omgui_util::error::{Context, Errc, Error, Result};
use std::path::Path;
use std::time::SystemTime;

#[cfg(test)]
use std::cell::RefCell;
#[cfg(not(test))]
use std::sync::{LazyLock, RwLock};

#[derive(Clone, Debug, PartialEq)]
pub struct UserTheme {
    pub id: String,
    pub name: String,
    pub base: Variant,
    pub table: toml::Table,
}

#[cfg(test)]
thread_local! {
    static USERS: RefCell<Option<Vec<UserTheme>>> = RefCell::new(None);
}

#[cfg(not(test))]
static USERS: LazyLock<RwLock<Option<Vec<UserTheme>>>> = LazyLock::new(|| RwLock::new(None));

fn users() -> Option<Vec<UserTheme>> {
    #[cfg(test)]
    {
        USERS.with(|u| u.borrow().clone())
    }
    #[cfg(not(test))]
    {
        USERS.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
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

pub fn user_themes() -> Vec<UserTheme> { users().unwrap_or_default() }

pub fn is_user_theme(id: &str) -> bool { user_themes().iter().any(|t| t.id == id) }

pub fn theme_choices() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = THEMES.iter().map(|(id, name, _)| (id.to_string(), name.to_string())).collect();
    out.extend(user_themes().into_iter().map(|t| (t.id, t.name)));
    out
}

pub fn themes_stamp(dir: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(dir).ok()?;
    let mut stamp = meta.modified().ok()?;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            if let Ok(m) = entry.metadata().and_then(|m| m.modified()) {
                stamp = stamp.max(m);
            }
        }
    }
    Some(stamp)
}

pub fn scan_themes(dir: &Path) -> Vec<String> {
    let mut notices = Vec::new();
    let mut themes = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        let mut files: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        files.sort_by_key(|e| e.file_name());
        for entry in files {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") { continue }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if !stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
                notices.push(format!("theme file `{}` skipped: id must be lowercase ASCII letters, digits or `-`", path.display()));
                continue;
            }
            if THEMES.iter().any(|(id, ..)| *id == stem) {
                notices.push(format!("theme file `{}` skipped: id `{stem}` clashes with a built-in theme", path.display()));
                continue;
            }
            let text = match fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => { notices.push(format!("theme file `{}` unreadable: {e}", path.display())); continue }
            };
            let mut table: toml::Table = match toml::from_str(&text) {
                Ok(t) => t,
                Err(e) => { notices.push(format!("theme file `{}` has invalid TOML: {e}", path.display())); continue }
            };
            let Some(base) = table.get("base").and_then(toml::Value::as_str).and_then(Variant::parse) else {
                notices.push(format!("theme `{stem}` skipped: `base` must be \"dark\" or \"light\""));
                continue;
            };
            let name = table.get("name").and_then(toml::Value::as_str).unwrap_or(stem).to_owned();
            table.remove("name");
            table.remove("base");
            themes.push(UserTheme { id: stem.to_owned(), name, base, table });
        }
    }
    set_users(Some(themes));
    notices
}

pub fn save_as_theme(dir: &Path, name: &str, current: &Appearance, variant: Variant) -> Result<(String, Appearance)> {
    let id = slug_free(dir, slugify(name));
    let mut table = toml::Table::new();
    if let Some(theme) = user_themes().into_iter().find(|t| t.id == current.theme.as_str()) {
        let mut flat = Vec::new();
        flatten("", &theme.table, &mut flat);
        for (k, v) in flat {
            table.insert(k, v.clone());
        }
    }
    table.insert("name".into(), toml::Value::String(name.to_owned()));
    table.insert("base".into(), toml::Value::String(variant.as_str().to_owned()));
    let mut flat = Vec::new();
    flatten("", &current.overrides, &mut flat);
    for (k, v) in flat {
        let kind = k.split('.').next().unwrap_or("");
        if matches!(kind, "color" | "radius" | "alpha" | "style") {
            table.insert(k, v.clone());
        }
    }
    let path = dir.join(format!("{id}.toml"));
    let text = toml::to_string(&table).map_err(|e| Error::new(Errc::Parse, e.to_string()))?;
    omgui_util::fs::write_atomic(&path, text.as_bytes(), None).context(path.display())?;
    scan_themes(dir);
    let mut appearance = current.clone();
    appearance.theme = ThemeRef(id.clone());
    strip_kinds(&mut appearance.overrides);
    Ok((id, appearance))
}

pub fn delete_theme(dir: &Path, id: &str) -> Result<()> {
    let path = dir.join(format!("{id}.toml"));
    match fs::remove_file(&path) {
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
    let taken = |s: &str| THEMES.iter().any(|(id, ..)| *id == s) || dir.join(format!("{s}.toml")).exists();
    if !taken(&slug) { return slug }
    for n in 2.. {
        let candidate = format!("{slug}-{n}");
        if !taken(&candidate) { return candidate }
    }
    unreachable!()
}

fn strip_kinds(t: &mut toml::Table) {
    let heads = ["color", "radius", "alpha", "style"];
    t.retain(|k, _| !heads.contains(&k.split('.').next().unwrap_or("")));
}
