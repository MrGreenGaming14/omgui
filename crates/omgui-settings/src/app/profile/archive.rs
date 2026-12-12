//! Portable profile ZIP archives with bounded extraction and atomic staging.
use crate::app::schema::ThemeRef;
use super::{Origin, PROFILE_FILE, Profile, ProfileStore, slug_from_name, walk_files};
use crate::app::invalid;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 500;
const MAX_BYTES: u64 = 50 * 1024 * 1024;
const SCRIPT_EXT: &str = "rhai";
const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc"];
const THEME_EXT: &str = "toml";
const BUILTIN_THEMES: &[&str] = &[ThemeRef::SYSTEM, "dark", "light", ThemeRef::AURORA_GLASS];

fn zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::Io(err) => Error::new(Errc::Io, format!("zip: {err}")),
        other => Error::new(Errc::Corrupt, format!("zip: {other}")),
    }
}

fn io_error(e: std::io::Error) -> Error {
    Error::new(Errc::Io, format!("zip: {e}"))
}

/// Whether `s` is a plain, portable single path component: not empty, no separators
/// or ADS colons, no control characters, no trailing dot/space, and neither a
/// Windows-reserved device name nor one with an extension (`CON.txt`, `nul.rhai` …).
fn plain_component(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or(s);
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':'])
        && !s.ends_with('.')
        && !s.ends_with(' ')
        && s.chars().all(|c| !c.is_control())
        && !super::RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
}

/// Validates an archive entry name and returns its portable relative path, or `None`
/// for a directory entry (name ending in `/`); garbage is an error, not a warning.
fn entry_rel(name: &str) -> Result<Option<PathBuf>> {
    if name.is_empty() {
        return Err(invalid("archive", "an entry name is empty"));
    }
    if name.contains('\\') {
        return Err(invalid("archive", format!("entry `{name}` contains `\\`; portable archives use `/`")));
    }
    let is_dir = name.ends_with('/');
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    let mut rel = PathBuf::new();
    for component in trimmed.split('/') {
        if !plain_component(component) {
            return Err(invalid("archive", format!("entry `{name}` has an unsafe path component `{component}`")));
        }
        rel.push(component);
    }
    Ok((!is_dir).then_some(rel))
}

fn ext_is(path: &Path, want: &str) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case(want))
}

fn collect(root: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk_files(root, |rel, _| {
        if extensions.iter().any(|ext| ext_is(rel, ext)) {
            files.push(rel.to_path_buf());
        }
    });
    files.sort();
    files
}

fn zip_path(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}
/// Adds one entry to `zip`, refusing once the entry/size caps are hit.
fn bundle(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    name: String,
    bytes: &[u8],
    options: zip::write::SimpleFileOptions,
    entries: &mut u64,
    total: &mut u64,
) -> Result<bool> {
    if *entries >= MAX_ENTRIES as u64 || total.saturating_add(bytes.len() as u64) > MAX_BYTES {
        return Ok(false);
    }
    zip.start_file(name, options).map_err(zip_error)?;
    zip.write_all(bytes).map_err(io_error)?;
    *entries += 1;
    *total += bytes.len() as u64;
    Ok(true)
}

fn limit_notice(kind: &str, rel: &Path) -> String {
    format!("{kind} `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024))
}

/// Bundles `rels` (relative to `root`) under `prefix/`, sharing the cap enforcement
/// and skip notices between scripts, fonts, and themes. When `bundled` is supplied,
/// successfully written rels are recorded there.
fn bundle_collected(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    root: &Path,
    prefix: &str,
    kind: &str,
    rels: &[PathBuf],
    options: zip::write::SimpleFileOptions,
    entries: &mut u64,
    total: &mut u64,
    mut bundled: Option<&mut HashSet<PathBuf>>,
    notices: &mut Vec<String>,
) -> Result<()> {
    for rel in rels {
        let path = root.join(rel);
        let Some(len) = std::fs::metadata(&path).ok().map(|m| m.len()) else {
            notices.push(format!("{kind} `{}` could not be read and was skipped", rel.display()));
            continue;
        };
        if *entries >= MAX_ENTRIES as u64 || total.saturating_add(len) > MAX_BYTES {
            notices.push(limit_notice(kind, rel));
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            notices.push(format!("{kind} `{}` could not be read and was skipped", rel.display()));
            continue;
        };
        if !bundle(zip, format!("{prefix}/{}", zip_path(rel)), &bytes, options, entries, total)? {
            notices.push(limit_notice(kind, rel));
            continue;
        }
        if let Some(set) = bundled.as_deref_mut() {
            set.insert(rel.clone());
        }
    }
    Ok(())
}

pub(super) fn export(store: &ProfileStore, slug: &str, profile: &Profile, dest: &Path) -> Result<Vec<String>> {
    let mut notices = Vec::new();
    let dir = store.dir(slug);
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);

    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut out = tempfile::NamedTempFile::new_in(parent).with_context(|| parent.display())?;

    let profile_bytes = ProfileStore::encode(profile)?;
    let mut entries = 1u64;
    let mut total = profile_bytes.len() as u64;
    if total > MAX_BYTES {
        return fail(Errc::Rejected, "profile.toml exceeds the portable archive size limit");
    }

    {
        let mut zip = zip::ZipWriter::new(out.as_file_mut());
        zip.start_file(PROFILE_FILE, options).map_err(zip_error)?;
        zip.write_all(profile_bytes.as_bytes()).map_err(io_error)?;

        let scripts = collect(&dir.join("scripts"), &[SCRIPT_EXT]);
        let mut bundled_scripts = HashSet::new();
        bundle_collected(&mut zip, &dir.join("scripts"), "scripts", "Script", &scripts, options, &mut entries, &mut total, Some(&mut bundled_scripts), &mut notices)?;

        let fonts = collect(&dir.join("fonts"), FONT_EXTS);
        let mut bundled_fonts = HashSet::new();
        bundle_collected(&mut zip, &dir.join("fonts"), "fonts", "Font", &fonts, options, &mut entries, &mut total, Some(&mut bundled_fonts), &mut notices)?;

        for button in &profile.buttons {
            if let Some(file) = &button.file {
                if !bundled_scripts.contains(file) {
                    notices.push(format!("Script `{}` referenced by button `{}` is not bundled", file.display(), button.id));
                }
            }
        }
        for tile in &profile.tiles {
            if !bundled_scripts.contains(&tile.file) {
                notices.push(format!("Script `{}` referenced by tile `{}` is not bundled", tile.file.display(), tile.id));
            }
        }

        let theme_id = profile.appearance.theme.0.as_str();
        if !BUILTIN_THEMES.contains(&theme_id) {
            if super::valid_slug(theme_id) {
                // Keys are lowercased like the importer's case-insensitive collision check.
                let mut taken: HashMap<String, PathBuf> = bundled_fonts.iter()
                    .map(|rel| (zip_path(rel).to_ascii_lowercase(), dir.join("fonts").join(rel)))
                    .collect();
                bundle_theme_chain(&mut zip, store, theme_id, &mut taken, options, &mut entries, &mut total, &mut notices)?;
            } else {
                notices.push(format!("Theme `{theme_id}` is not portable and was skipped"));
            }
        }

        zip.finish().map_err(zip_error)?;
    }
    out.as_file().sync_all().with_context(|| dest.display())?;
    out.persist(dest).map_err(|e| Error::new(Errc::Io, format!("can't write {}: {}", dest.display(), e.error)))?;
    Ok(notices)
}

/// A user theme's file contents, plus its folder when it is a folder theme
/// (`themes/<id>/theme.toml`) that may carry its own fonts.
struct ThemeSource {
    bytes: Vec<u8>,
    folder: Option<PathBuf>,
}

/// Reads the user theme for `id` — the flat `<id>.toml`, or failing that a real
/// `<id>/` folder's `theme.toml` — skipping with a notice when it is missing, not a
/// regular file, or unreadable.
fn read_theme(store: &ProfileStore, id: &str, entries: u64, total: u64, notices: &mut Vec<String>) -> Option<ThemeSource> {
    let themes = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes");
    let flat = themes.join(format!("{id}.toml"));
    let folder = themes.join(id);
    let (path, folder) = match std::fs::symlink_metadata(&flat) {
        Err(err) if err.kind() == io::ErrorKind::NotFound && std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) => {
            (folder.join("theme.toml"), Some(folder))
        }
        _ => (flat, None),
    };
    let reason = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            if entries >= MAX_ENTRIES as u64 || total.saturating_add(meta.len()) > MAX_BYTES {
                notices.push(limit_notice("Theme", Path::new(id)));
                return None;
            }
            match std::fs::read(&path) {
                Ok(bytes) => return Some(ThemeSource { bytes, folder }),
                Err(_) => "could not be read",
            }
        }
        Ok(_) => "is not a regular file",
        Err(err) if err.kind() == io::ErrorKind::NotFound => "is missing",
        Err(_) => "could not be read",
    };
    notices.push(format!("Theme `{id}` {reason} and was skipped"));
    None
}

/// Bundles a folder theme's `fonts/*.{ttf,otf,ttc}` (top level only, no symlinks) as
/// `fonts/<name>` next to the profile's own fonts. `taken` maps lowercased archive
/// font paths to their source files: a clash with identical bytes is skipped
/// silently, a clash with different bytes keeps the profile font's name and ships
/// the theme font under a fresh suffixed name (families come from the font data,
/// so renaming can't change what the theme selects).
fn bundle_theme_fonts(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    fonts_dir: &Path,
    theme_id: &str,
    taken: &mut HashMap<String, PathBuf>,
    options: zip::write::SimpleFileOptions,
    entries: &mut u64,
    total: &mut u64,
    notices: &mut Vec<String>,
) -> Result<()> {
    if !std::fs::symlink_metadata(fonts_dir).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    let Ok(read) = std::fs::read_dir(fonts_dir) else {
        notices.push(format!("Fonts of theme `{theme_id}` could not be read and were skipped"));
        return Ok(());
    };
    let mut names: Vec<_> = read.flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.file_name())
        .filter(|name| FONT_EXTS.iter().any(|ext| ext_is(Path::new(name), ext)))
        .collect();
    names.sort();
    // Original theme font names are reserved, so a rename never steals another
    // theme font's name.
    let mut reserved = HashSet::new();
    for name in &names {
        if let Some(name) = name.to_str() {
            reserved.insert(name.to_ascii_lowercase());
        }
    }
    for name in names {
        let Some(name) = name.to_str().filter(|n| plain_component(n)) else {
            notices.push(format!("Font `{}` of theme `{theme_id}` is not portable and was skipped", name.to_string_lossy()));
            continue;
        };
        let path = fonts_dir.join(name);
        let key = name.to_ascii_lowercase();
        // Identical bytes are deduplicated without loading either file fully.
        if taken.get(&key).is_some_and(|existing| same_file_bytes(&path, existing)) {
            continue;
        }
        // Recognize the archive quota before reading any bytes.
        let Some(len) = std::fs::metadata(&path).ok().map(|m| m.len()) else {
            notices.push(format!("Font `{name}` of theme `{theme_id}` could not be read and was skipped"));
            continue;
        };
        let remaining = MAX_BYTES.saturating_sub(*total);
        if *entries >= MAX_ENTRIES as u64 || len > remaining {
            notices.push(limit_notice("Font", Path::new(name)));
            continue;
        }
        let mut bytes = Vec::new();
        let read_ok = std::fs::File::open(&path)
            .and_then(|file| file.take(remaining + 1).read_to_end(&mut bytes))
            .is_ok();
        if !read_ok || bytes.len() as u64 > remaining {
            if read_ok {
                notices.push(limit_notice("Font", Path::new(name)));
            } else {
                notices.push(format!("Font `{name}` of theme `{theme_id}` could not be read and was skipped"));
            }
            continue;
        }
        let conflict = taken.contains_key(&key);
        let (archived, archived_key) = if conflict {
            // Different bytes under the same basename: keep the other font's name
            // and ship this one under a fresh suffixed name.
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("ttf");
            let mut n = 2u32;
            let (renamed, renamed_key) = loop {
                let candidate = format!("{stem}-{n}.{ext}");
                let candidate_key = candidate.to_ascii_lowercase();
                if !taken.contains_key(&candidate_key) && !reserved.contains(&candidate_key) {
                    break (candidate, candidate_key);
                }
                n += 1;
            };
            (renamed, renamed_key)
        } else {
            (name.to_owned(), key)
        };
        if bundle(zip, format!("fonts/{archived}"), &bytes, options, entries, total)? {
            taken.insert(archived_key, path);
            if conflict {
                notices.push(format!("Font `{name}` of theme `{theme_id}` was renamed to `{archived}`: the archive already has a different font with that name"));
            }
        } else {
            notices.push(limit_notice("Font", Path::new(&archived)));
        }
    }
    Ok(())
}
fn folder_has_media(folder: &Path) -> bool {
    ["images", "icons"].into_iter().any(|sub| {
        let mut found = false;
        walk_files(&folder.join(sub), |_, _| found = true);
        found
    })
}

/// The top-level `extends` id of a theme's bytes, if any. `None` means the chain
/// ends: a missing key, a parse failure, or a non-string value. Nothing is
/// reported — a theme whose bytes aren't valid TOML is still bundled/installed
/// as-is, and the app's theme scanner reports the problem later.
fn theme_extends(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let doc: toml::Table = text.parse().ok()?;
    match doc.get("extends") {
        Some(toml::Value::String(parent)) => Some(parent.clone()),
        _ => None,
    }
}

/// Bundles a folder theme's `images/` or `icons/` tree as
/// `themes/<id>/images|icons/<rel>`: recursive, symlink-free, only portable
/// names, sharing the archive entry/size caps.
fn bundle_theme_assets(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    folder: &Path,
    theme_id: &str,
    sub: &str,
    kind: &str,
    options: zip::write::SimpleFileOptions,
    entries: &mut u64,
    total: &mut u64,
    notices: &mut Vec<String>,
) -> Result<()> {
    let root = folder.join(sub);
    let mut rels = Vec::new();
    walk_files(&root, |rel, _| rels.push(rel.to_path_buf()));
    rels.sort();
    for rel in rels {
        if rel.to_str().is_none() {
            notices.push(format!("{kind} of theme `{theme_id}` in `{sub}/` is not portable and was skipped"));
            continue;
        }
        let archived = zip_path(&rel);
        if !archived.split('/').all(plain_component) {
            notices.push(format!("{kind} `{archived}` of theme `{theme_id}` is not portable and was skipped"));
            continue;
        }
        let path = root.join(&rel);
        let Some(len) = std::fs::metadata(&path).ok().map(|m| m.len()) else {
            notices.push(format!("{kind} `{archived}` of theme `{theme_id}` could not be read and was skipped"));
            continue;
        };
        if *entries >= MAX_ENTRIES as u64 || total.saturating_add(len) > MAX_BYTES {
            notices.push(limit_notice(kind, &rel));
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            notices.push(format!("{kind} `{archived}` of theme `{theme_id}` could not be read and was skipped"));
            continue;
        };
        if !bundle(zip, format!("themes/{theme_id}/{sub}/{archived}"), &bytes, options, entries, total)? {
            notices.push(limit_notice(kind, &rel));
        }
    }
    Ok(())
}

/// Bundles a user theme and every theme in its `extends` chain. Folder themes
/// with media (images/icons) ship as `themes/<id>/theme.toml` plus their
/// `images/`/`icons/` trees; everything else ships as a flat `themes/<id>.toml`
/// (the format older builds import). Fonts of folder themes share the archive's
/// `fonts/` namespace with the profile's own fonts.
fn bundle_theme_chain(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    store: &ProfileStore,
    root_id: &str,
    taken: &mut HashMap<String, PathBuf>,
    options: zip::write::SimpleFileOptions,
    entries: &mut u64,
    total: &mut u64,
    notices: &mut Vec<String>,
) -> Result<()> {
    let mut chain: Vec<String> = Vec::new();
    let mut id = root_id.to_owned();
    let mut depth = 0usize;
    loop {
        if chain.iter().any(|visited| visited == &id) {
            notices.push(format!("Themes `{}` form a cycle in their `extends` chain; the chain was truncated", chain.join(" -> ")));
            return Ok(());
        }
        chain.push(id.clone());
        let Some(theme) = read_theme(store, &id, *entries, *total, notices) else {
            return Ok(());
        };
        let has_media = theme.folder.as_ref().is_some_and(|folder| folder_has_media(folder));
        if has_media {
            if !bundle(zip, format!("themes/{id}/theme.toml"), &theme.bytes, options, entries, total)? {
                notices.push(limit_notice("Theme", Path::new(&format!("{id}/theme.toml"))));
            }
        } else if !bundle(zip, format!("themes/{id}.toml"), &theme.bytes, options, entries, total)? {
            notices.push(limit_notice("Theme", Path::new(&id)));
        }
        if let Some(folder) = &theme.folder {
            if has_media {
                bundle_theme_assets(zip, folder, &id, "images", "Image", options, entries, total, notices)?;
                bundle_theme_assets(zip, folder, &id, "icons", "Icon", options, entries, total, notices)?;
            }
            bundle_theme_fonts(zip, &folder.join("fonts"), &id, taken, options, entries, total, notices)?;
        }
        let Some(parent) = theme_extends(&theme.bytes) else {
            return Ok(());
        };
        if BUILTIN_THEMES.contains(&parent.as_str()) {
            return Ok(());
        }
        depth += 1;
        if depth > 8 {
            notices.push(format!("Theme `{id}`'s `extends` chain is longer than 8 themes; the chain was truncated"));
            return Ok(());
        }
        id = parent;
    }
}

fn free_theme_id(dir: &Path, id: &str, slug: &str) -> String {
    let base = format!("{id}-{slug}");
    let free = |candidate: &str| {
        std::fs::symlink_metadata(dir.join(format!("{candidate}.toml"))).is_err()
            && std::fs::symlink_metadata(dir.join(candidate)).is_err()
    };
    if free(&base) {
        return base;
    }
    (2u32..).find_map(|n| {
        let candidate = format!("{base}-{n}");
        free(&candidate).then_some(candidate)
    }).expect("free theme file name")
}

/// Installs a theme file in `dir` without ever overwriting an existing one: a target
/// that already holds identical bytes is reused, anything else gets a fresh suffixed
/// name, and the write is an exclusive persist (`create_new` semantics) so a
/// concurrent creation can't be clobbered. A folder theme occupying the id counts as
/// an existing target: writing the flat file would silently shadow its fonts.
/// Returns the id the bytes were installed under.
fn install_theme_exclusive(dir: &Path, id: &str, slug: &str, bytes: &[u8]) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| dir.display())?;
    let mut candidate = dir.join(format!("{id}.toml"));
    for _ in 0..100 {
        let installed = || candidate.file_stem().and_then(|s| s.to_str()).unwrap_or(id).to_owned();
        if std::fs::symlink_metadata(&candidate).is_ok() {
            if same_bytes(&candidate, bytes) {
                return Ok(installed());
            }
            candidate = dir.join(format!("{}.toml", free_theme_id(dir, id, slug)));
            continue;
        }
        if std::fs::symlink_metadata(&dir.join(installed())).is_ok() {
            candidate = dir.join(format!("{}.toml", free_theme_id(dir, id, slug)));
            continue;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir).with_context(|| dir.display())?;
        tmp.write_all(bytes).map_err(|e| Error::new(Errc::Io, format!("can't write {}: {e}", candidate.display())))?;
        tmp.as_file().sync_all().map_err(|e| Error::new(Errc::Io, format!("can't write {}: {e}", candidate.display())))?;
        match tmp.persist_noclobber(&candidate) {
            Ok(_) => return Ok(installed()),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if same_bytes(&candidate, bytes) {
                    return Ok(installed());
                }
                candidate = dir.join(format!("{}.toml", free_theme_id(dir, id, slug)));
            }
            Err(e) => return Err(io_error(e.error)),
        }
    }
    fail(Errc::Io, format!("can't find a free theme file name in {}", dir.display()))
}
fn folder_contents_identical(
    dir: &Path,
    toml: &[u8],
    images: &[(PathBuf, Vec<u8>)],
    icons: &[(PathBuf, Vec<u8>)],
) -> bool {
    if !same_bytes(&dir.join("theme.toml"), toml) {
        return false;
    }
    for (rel, bytes) in images {
        if !same_bytes(&dir.join("images").join(rel), bytes) {
            return false;
        }
    }
    for (rel, bytes) in icons {
        if !same_bytes(&dir.join("icons").join(rel), bytes) {
            return false;
        }
    }
    true
}

/// Installs a folder theme (`<dir>/<id>/theme.toml` + `images/`/`icons/`) without
/// ever overwriting an existing theme: an identical existing folder is reused, a
/// different theme holding the id (flat or folder) moves the newcomer to a fresh
/// suffixed id, and every file write is exclusive (`create_new`).
fn install_theme_folder_exclusive(
    dir: &Path,
    id: &str,
    slug: &str,
    toml: &[u8],
    images: &[(PathBuf, Vec<u8>)],
    icons: &[(PathBuf, Vec<u8>)],
) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| dir.display())?;
    let occupied = |candidate: &str| {
        std::fs::symlink_metadata(dir.join(format!("{candidate}.toml"))).is_ok()
            || std::fs::symlink_metadata(dir.join(candidate)).is_ok()
    };
    let identical = occupied(id) && folder_contents_identical(&dir.join(id), toml, images, icons);
    let installed = if identical || !occupied(id) {
        id.to_owned()
    } else {
        free_theme_id(dir, id, slug)
    };
    if !identical {
        let target = dir.join(&installed);
        std::fs::create_dir_all(&target).with_context(|| target.display())?;
        let file = target.join("theme.toml");
        write_new(&file, toml).with_context(|| file.display())?;
        for (rel, bytes) in images {
            let path = target.join("images").join(rel);
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).with_context(|| parent.display())?;
            write_new(&path, bytes).with_context(|| path.display())?;
        }
        for (rel, bytes) in icons {
            let path = target.join("icons").join(rel);
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).with_context(|| parent.display())?;
            write_new(&path, bytes).with_context(|| path.display())?;
        }
    }
    Ok(installed)
}

fn same_bytes(path: &Path, want: &[u8]) -> bool {
    std::fs::read(path).is_ok_and(|existing| existing == want)
}
/// Whether two files hold identical bytes, compared in bounded chunks without
/// loading either fully.
fn same_file_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let mut aa = [0u8; 8192];
    let mut bb = [0u8; 8192];
    loop {
        let Ok(na) = fa.read(&mut aa) else { return false };
        let Ok(nb) = fb.read(&mut bb) else { return false };
        if na != nb || aa[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// A theme found in an archive: either a flat `themes/<id>.toml` file or a
/// folder `themes/<id>/` with a `theme.toml` and media trees.
#[derive(Default)]
struct ArchivedTheme {
    flat: Option<Vec<u8>>,
    toml: Option<Vec<u8>>,
    images: Vec<(PathBuf, Vec<u8>)>,
    icons: Vec<(PathBuf, Vec<u8>)>,
}

/// Rewrites top-level `extends = "<id>"` string values whose id was installed
/// under a new name, preserving everything else in the file (comments,
/// formatting, other keys). Unknown or malformed values are left untouched.
fn rewrite_extends(bytes: &[u8], mapping: &HashMap<String, String>) -> Vec<u8> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return bytes.to_vec(),
    };
    let mut out = String::with_capacity(text.len());
    for orig in text.split_inclusive('\n') {
        let eol = if orig.ends_with("\r\n") {
            "\r\n"
        } else if orig.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let body = orig.strip_suffix(eol).unwrap_or(orig);
        let Some(after) = body.strip_prefix("extends") else {
            out.push_str(orig);
            continue;
        };
        if !after.starts_with(' ') && !after.starts_with('\t') && !after.starts_with('=') {
            out.push_str(orig);
            continue;
        }
        let Some(rest) = after.trim_start().strip_prefix('=') else {
            out.push_str(orig);
            continue;
        };
        let rest = rest.trim_start();
        let Some(quote) = rest.chars().next() else {
            out.push_str(orig);
            continue;
        };
        if quote != '"' && quote != '\'' {
            out.push_str(orig);
            continue;
        }
        let raw = &rest[1..];
        let mut close = None;
        let mut escaped = false;
        for (i, ch) in raw.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && quote == '"' {
                escaped = true;
                continue;
            }
            if ch == quote {
                close = Some(i);
                break;
            }
        }
        let Some(close) = close else {
            out.push_str(orig);
            continue;
        };
        let Some(replacement) = mapping.get(&raw[..close]) else {
            out.push_str(orig);
            continue;
        };
        out.push_str(&body[..body.len() - rest.len()]);
        out.push(quote);
        out.push_str(replacement);
        out.push(quote);
        out.push_str(&raw[close + 1..]);
        out.push_str(eol);
    }
    out.into_bytes()
}

enum Kind {
    Profile,
    Script(PathBuf),
    Font(PathBuf),
    ThemeFlat(String),
    ThemeFolder { id: String, part: FolderPart },
    Ignored,
}

enum FolderPart {
    Toml,
    Image(PathBuf),
    Icon(PathBuf),
}

fn classify(rel: &Path) -> Kind {
    if rel == Path::new(PROFILE_FILE) {
        return Kind::Profile;
    }
    if let Ok(rest) = rel.strip_prefix("scripts") {
        return if ext_is(rest, SCRIPT_EXT) { Kind::Script(rest.to_path_buf()) } else { Kind::Ignored };
    }
    if let Ok(rest) = rel.strip_prefix("fonts") {
        return if FONT_EXTS.iter().any(|ext| ext_is(rest, ext)) { Kind::Font(rest.to_path_buf()) } else { Kind::Ignored };
    }
    if let Ok(rest) = rel.strip_prefix("themes") {
        let mut comps = rest.components();
        let Some(first) = comps.next() else { return Kind::Ignored };
        let Some(first) = first.as_os_str().to_str() else { return Kind::Ignored };
        let parts: Vec<&str> = comps.map(|c| c.as_os_str().to_str().unwrap_or_default()).collect();
        return match parts.as_slice() {
            [] => {
                if ext_is(rest, THEME_EXT) {
                    if let Some(id) = rest.file_stem().and_then(|s| s.to_str()) {
                        return Kind::ThemeFlat(id.to_owned());
                    }
                }
                Kind::Ignored
            }
            [tail] if tail.eq_ignore_ascii_case("theme.toml") => {
                Kind::ThemeFolder { id: first.to_owned(), part: FolderPart::Toml }
            }
            [sub, ..] if *sub == "images" => {
                Kind::ThemeFolder { id: first.to_owned(), part: FolderPart::Image(parts[1..].iter().collect::<PathBuf>()) }
            }
            [sub, ..] if *sub == "icons" => {
                Kind::ThemeFolder { id: first.to_owned(), part: FolderPart::Icon(parts[1..].iter().collect::<PathBuf>()) }
            }
            _ => Kind::Ignored,
        };
    }
    Kind::Ignored
}

/// Writes `bytes` to a brand-new file at `path` (`create_new`, never replacing), so a
/// path that already exists — including one that only differs by case or Unicode
/// normalization on Windows — fails instead of silently overwriting.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)
}

pub(super) fn import(store: &ProfileStore, src: &Path) -> Result<(String, Vec<String>)> {
    let file = std::fs::File::open(src).with_context(|| format!("can't open {}", src.display()))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(zip_error)?;
    let count = archive.len();
    if count > MAX_ENTRIES {
        return fail(Errc::Rejected, format!("the archive has {count} entries; at most {MAX_ENTRIES} are allowed"));
    }

    let mut notices = Vec::new();
    let mut seen = HashSet::new();
    let mut advertised = 0u64;
    let mut read_total = 0u64;
    let mut profile_bytes: Option<Vec<u8>> = None;
    let mut assets = Vec::new();
    let mut themes: HashMap<String, ArchivedTheme> = HashMap::new();

    for index in 0..count {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?.into_owned();
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(invalid("archive", format!("two entries collide case-insensitively: `{name}`")));
        }
        if entry.enclosed_name().is_none() {
            return Err(invalid("archive", format!("entry `{name}` is not a safe enclosed path")));
        }
        if entry.is_symlink() {
            return Err(invalid("archive", format!("entry `{name}` is a symlink; symlinks are not imported")));
        }
        advertised = advertised.checked_add(entry.size()).ok_or_else(|| invalid("archive", "total size overflows"))?;
        if advertised > MAX_BYTES {
            return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
        }
        let remaining = MAX_BYTES.saturating_sub(read_total);
        // A `None` rel means a directory entry; both directory entries and
        // `Kind::Ignored` files are streamed to a sink under the size cap.
        let notice = match entry_rel(&name)? {
            Some(rel) => match classify(&rel) {
                Kind::Ignored => true,
                kind => {
                    let mut bytes = Vec::new();
                    entry.by_ref().take(remaining + 1).read_to_end(&mut bytes)
                        .map_err(|e| Error::new(Errc::Io, format!("can't read archive entry `{name}`: {e}")))?;
                    if bytes.len() as u64 > remaining {
                        return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
                    }
                    read_total += bytes.len() as u64;
                    match kind {
                        Kind::Profile => profile_bytes = Some(bytes),
                        Kind::Script(rest) => assets.push((PathBuf::from("scripts").join(rest), bytes)),
                        Kind::Font(rest) => assets.push((PathBuf::from("fonts").join(rest), bytes)),
                        Kind::ThemeFlat(id) => {
                            themes.entry(id).or_default().flat = Some(bytes);
                        }
                        Kind::ThemeFolder { id, part } => {
                            let theme = themes.entry(id).or_default();
                            match part {
                                FolderPart::Toml => theme.toml = Some(bytes),
                                FolderPart::Image(rel) => theme.images.push((rel, bytes)),
                                FolderPart::Icon(rel) => theme.icons.push((rel, bytes)),
                            }
                        }
                        Kind::Ignored => unreachable!(),
                    }
                    continue;
                }
            },
            None => !matches!(name.split('/').next(), Some("scripts" | "fonts" | "themes")),
        };
        let n = io::copy(&mut entry.by_ref().take(remaining + 1), &mut io::sink())
            .map_err(|e| Error::new(Errc::Io, format!("can't read archive entry `{name}`: {e}")))?;
        if n > remaining {
            return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
        }
        read_total += n;
        if notice {
            notices.push(format!("Ignored archive entry `{name}`"));
        }
    }

    for (id, theme) in &mut themes {
        if theme.flat.is_some() && (theme.toml.is_some() || !theme.images.is_empty() || !theme.icons.is_empty()) {
            return Err(invalid("archive", format!("theme `{id}` is archived both as a flat file and a folder")));
        }
        if theme.toml.is_none() && (!theme.images.is_empty() || !theme.icons.is_empty()) {
            notices.push(format!("Theme `{id}` has `images/` or `icons/` entries but no `theme.toml`; they were ignored"));
        }
        theme.images.sort_by(|a, b| a.0.cmp(&b.0));
        theme.icons.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let Some(bytes) = profile_bytes else {
        return fail(Errc::Parse, "the archive has no profile.toml entry");
    };
    let (mut profile, skipped_controls) = ProfileStore::decode(&bytes)?;
    notices.extend(skipped_controls);
    profile.origin = Origin::Imported;
    let slug = store.free_slug(&slug_from_name(&profile.name));

    // Install the profile's user theme and every theme in its `extends` chain
    // (deepest first, so a rewritten `extends` reference always sees its parent's
    // installed id). A different theme already holding an id moves the newcomer
    // to a fresh suffixed id; identical themes are reused under their own id.
    let themes_dir = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes");
    let theme_id = profile.appearance.theme.0.clone();
    let mut mapping: HashMap<String, String> = HashMap::new();
    let mut installed_theme_ids = Vec::new();
    let mut root_installed: Option<String> = None;
    if !BUILTIN_THEMES.contains(&theme_id.as_str()) {
        let mut chain = Vec::new();
        if !themes.contains_key(&theme_id) {
            notices.push(format!("Theme `{theme_id}` is not in the archive; the profile still references it"));
        } else {
            let mut seen = HashSet::new();
            chain.push(theme_id.clone());
            seen.insert(theme_id.clone());
            let mut i = 0;
            while i < chain.len() {
                let id = &chain[i];
                i += 1;
                let Some(theme) = themes.get(id) else { continue };
                let Some(bytes) = theme.toml.as_deref().or(theme.flat.as_deref()) else { continue };
                let Some(parent) = theme_extends(bytes) else { continue };
                if !seen.insert(parent.clone()) {
                    notices.push(format!("Themes `{}` form a cycle in their `extends` chain; the import truncated it", chain.join(" -> ")));
                    break;
                }
                chain.push(parent);
            }
            for id in chain.iter().rev() {
                let Some(theme) = themes.get(id) else { continue };
                let Some(bytes) = theme.toml.as_deref().or(theme.flat.as_deref()) else { continue };
                let rewritten = rewrite_extends(bytes, &mapping);
                let installed = if theme.toml.is_some() {
                    install_theme_folder_exclusive(&themes_dir, id, &slug, &rewritten, &theme.images, &theme.icons)?
                } else {
                    install_theme_exclusive(&themes_dir, id, &slug, &rewritten)?
                };
                mapping.insert(id.clone(), installed.clone());
                installed_theme_ids.push(id.clone());
                if id == &theme_id {
                    root_installed = Some(installed);
                }
            }
        }
    }
    for (id, _) in &themes {
        if !installed_theme_ids.contains(id) {
            notices.push(format!("Ignored archive theme `{id}`; only the profile's theme and its `extends` chain are imported"));
        }
    }

    store.stage(&slug, |staging| {
        write_new(&staging.join(PROFILE_FILE), ProfileStore::encode(&profile)?.as_bytes())
            .with_context(|| staging.display())?;
        for (rel, bytes) in assets {
            let path = staging.join(rel);
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).with_context(|| parent.display())?;
            write_new(&path, &bytes).with_context(|| path.display())?;
        }
        Ok(())
    })?;

    if root_installed.as_deref() != Some(theme_id.as_str()) {
        if let Some(installed) = root_installed {
            profile.appearance.theme = ThemeRef(installed);
            if let Err(err) = store.save(&slug, &profile) {
                let _ = std::fs::remove_dir_all(&store.dir(&slug));
                return Err(err);
            }
        }
    }
    Ok((slug, notices))
}
