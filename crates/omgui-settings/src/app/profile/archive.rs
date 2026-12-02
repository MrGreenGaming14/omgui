//! Portable `.omgui-profile` archives (issue #487): zip-based export and
//! import of profiles with their scripts, fonts, and user theme.
//!
//! Archives are `.zip` files (`deflate`) whose entries are:
//! - `profile.toml`
//! - `scripts/*.rhai` — nested relative paths are preserved for portability
//!   (the runtime resolves script files relative to `scripts/`)
//! - `fonts/*.{ttf,otf,ttc}` — nested relative paths are preserved too
//! - `themes/<id>.toml`, only for the user theme the profile names.
//!
//! Import validates every entry name before anything is written: only
//! portable normal path components are accepted (no absolute paths, `..`,
//! backslashes, Windows-reserved names — including device names with an
//! extension — ADS colons, or case-insensitive collisions), symlinked
//! entries are rejected, at most [`MAX_ENTRIES`] entries are allowed, and
//! the uncompressed size is capped at [`MAX_BYTES`] both as advertised in
//! the headers and as actually read; directories and ignored entries count
//! toward both caps and are streamed to a sink instead of buffered. Export
//! never emits an archive import would reject: the same caps are enforced
//! while bundling, missing/unreadable discovered assets and non-bundled
//! referenced scripts become warnings, and the archive is staged in a
//! secure temporary file that atomically replaces the destination only
//! after the ZIP finished writing.
use crate::app::schema::ThemeRef;
use super::{Origin, PROFILE_FILE, Profile, ProfileStore, slug_from_name};
use crate::app::invalid;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use std::collections::HashSet;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 500;
const MAX_BYTES: u64 = 50 * 1024 * 1024;
const SCRIPT_EXT: &str = "rhai";
const FONT_EXTS: &[&str] = &["ttf", "otf", "ttc"];
const THEME_EXT: &str = "toml";
const BUILTIN_THEMES: &[&str] = &["system", "dark", "light"];

fn zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::Io(err) => Error::new(Errc::Io, format!("zip: {err}")),
        other => Error::new(Errc::Corrupt, format!("zip: {other}")),
    }
}

fn io_error(e: std::io::Error) -> Error {
    Error::new(Errc::Io, format!("zip: {e}"))
}

/// Whether `s` is a plain, portable single path component: not empty, no
/// separators or ADS colons, no control characters, no trailing dot/space,
/// and neither a Windows-reserved device name nor one with an extension
/// (`CON.txt`, `nul.rhai` … are all reserved).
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

/// Validates an archive entry name and returns its portable relative path, or
/// `None` when it is a directory entry (name ending in `/`). Every component
/// must be a normal, portable name; garbage is an error, not a warning.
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
    path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() == Some(want)
}

/// Collects regular files under `root` (never following symlinks, including a
/// symlinked root itself) with the given extension, case-insensitively,
/// sorted by relative path.
fn collect(root: &Path, want_ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(meta) = std::fs::symlink_metadata(root) else { return };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push(path);
                continue;
            }
            if !kind.is_file() || !ext_is(&path, want_ext) {
                continue;
            }
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
    out.sort();
}

fn zip_path(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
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
    let bundle = |zip: &mut zip::ZipWriter<&mut std::fs::File>, name: String, bytes: &[u8], entries: &mut u64, total: &mut u64| -> Result<bool> {
        if *entries >= MAX_ENTRIES as u64 || total.saturating_add(bytes.len() as u64) > MAX_BYTES {
            return Ok(false);
        }
        zip.start_file(name, options).map_err(zip_error)?;
        zip.write_all(bytes).map_err(io_error)?;
        *entries += 1;
        *total += bytes.len() as u64;
        Ok(true)
    };

    {
        let mut zip = zip::ZipWriter::new(out.as_file_mut());
        zip.start_file(PROFILE_FILE, options).map_err(zip_error)?;
        zip.write_all(profile_bytes.as_bytes()).map_err(io_error)?;

        let mut scripts = Vec::new();
        collect(&dir.join("scripts"), SCRIPT_EXT, &mut scripts);
        let mut fonts = Vec::new();
        for ext in FONT_EXTS {
            collect(&dir.join("fonts"), ext, &mut fonts);
        }
        fonts.sort();
        fonts.dedup();

        let mut bundled_scripts = HashSet::new();
        for rel in &scripts {
            let path = dir.join("scripts").join(rel);
            let Some(len) = std::fs::metadata(&path).ok().map(|m| m.len()) else {
                notices.push(format!("Script `{}` could not be read and was skipped", rel.display()));
                continue;
            };
            if entries >= MAX_ENTRIES as u64 || total.saturating_add(len) > MAX_BYTES {
                notices.push(format!("Script `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024)));
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                notices.push(format!("Script `{}` could not be read and was skipped", rel.display()));
                continue;
            };
            if bundle(&mut zip, format!("scripts/{}", zip_path(rel)), &bytes, &mut entries, &mut total)? {
                bundled_scripts.insert(rel.clone());
            } else {
                notices.push(format!("Script `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024)));
            }
        }
        for rel in &fonts {
            let path = dir.join("fonts").join(rel);
            let Some(len) = std::fs::metadata(&path).ok().map(|m| m.len()) else {
                notices.push(format!("Font `{}` could not be read and was skipped", rel.display()));
                continue;
            };
            if entries >= MAX_ENTRIES as u64 || total.saturating_add(len) > MAX_BYTES {
                notices.push(format!("Font `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024)));
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                notices.push(format!("Font `{}` could not be read and was skipped", rel.display()));
                continue;
            };
            if !bundle(&mut zip, format!("fonts/{}", zip_path(rel)), &bytes, &mut entries, &mut total)? {
                notices.push(format!("Font `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024)));
            }
        }

        for button in &profile.buttons {
            if let Some(file) = &button.file {
                if !bundled_scripts.contains(file) {
                    notices.push(format!("Script `{}` referenced by button `{}` is not bundled", file.display(), button.id));
                }
            }
        }

        let theme_id = profile.appearance.theme.0.as_str();
        if !BUILTIN_THEMES.contains(&theme_id) {
            let portable = !theme_id.is_empty()
                && theme_id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if portable {
                let theme_path = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes").join(format!("{theme_id}.toml"));
                match std::fs::symlink_metadata(&theme_path) {
                    Ok(meta) if meta.file_type().is_file() => {
                        match std::fs::read(&theme_path) {
                            Ok(bytes) => {
                                if !bundle(&mut zip, format!("themes/{theme_id}.toml"), &bytes, &mut entries, &mut total)? {
                                    notices.push(format!("Theme `{theme_id}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", MAX_BYTES / (1024 * 1024)));
                                }
                            }
                            Err(_) => notices.push(format!("Theme `{theme_id}` could not be read and was skipped")),
                        }
                    }
                    Ok(_) => notices.push(format!("Theme `{theme_id}` is not a regular file and was skipped")),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => notices.push(format!("Theme `{theme_id}` is missing and was skipped")),
                    Err(_) => notices.push(format!("Theme `{theme_id}` could not be read and was skipped")),
                }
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

fn free_theme_id(dir: &Path, id: &str, slug: &str) -> String {
    let base = format!("{id}-{slug}");
    let free = |candidate: &str| std::fs::symlink_metadata(dir.join(format!("{candidate}.toml"))).is_err();
    if free(&base) {
        return base;
    }
    (2u32..).find_map(|n| {
        let candidate = format!("{base}-{n}");
        free(&candidate).then_some(candidate)
    }).expect("free theme file name")
}

/// Installs a theme file in `dir` without ever overwriting an existing one:
/// a target that already holds identical bytes is reused, anything else is a
/// collision that gets a fresh suffixed name, and the write itself is an
/// exclusive persist (`create_new` semantics) so a concurrent creation can't
/// be clobbered. Returns the id the bytes were actually installed under.
fn install_theme_exclusive(dir: &Path, id: &str, slug: &str, bytes: &[u8]) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| dir.display())?;
    let mut candidate = dir.join(format!("{id}.toml"));
    for _ in 0..100 {
        let reuse = || std::fs::read(&candidate).is_ok_and(|existing| existing == bytes);
        if std::fs::symlink_metadata(&candidate).is_ok() {
            if reuse() {
                return Ok(candidate.file_stem().and_then(|s| s.to_str()).unwrap_or(id).to_owned());
            }
            candidate = dir.join(format!("{}.toml", free_theme_id(dir, id, slug)));
            continue;
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir).with_context(|| dir.display())?;
        tmp.write_all(bytes).map_err(|e| Error::new(Errc::Io, format!("can't write {}: {e}", candidate.display())))?;
        tmp.as_file().sync_all().map_err(|e| Error::new(Errc::Io, format!("can't write {}: {e}", candidate.display())))?;
        match tmp.persist_noclobber(&candidate) {
            Ok(_) => {
                return Ok(candidate.file_stem().and_then(|s| s.to_str()).unwrap_or(id).to_owned());
            }
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if reuse() {
                    return Ok(candidate.file_stem().and_then(|s| s.to_str()).unwrap_or(id).to_owned());
                }
                candidate = dir.join(format!("{}.toml", free_theme_id(dir, id, slug)));
            }
            Err(e) => return Err(io_error(e.error)),
        }
    }
    fail(Errc::Io, format!("can't find a free theme file name in {}", dir.display()))
}

enum Kind {
    Profile,
    Script(PathBuf),
    Font(PathBuf),
    Theme(PathBuf),
    Ignored,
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
        return if rest.components().count() == 1 && ext_is(rest, THEME_EXT) { Kind::Theme(rest.to_path_buf()) } else { Kind::Ignored };
    }
    Kind::Ignored
}

/// Writes `bytes` to a brand-new file at `path` (`create_new`, never
/// replacing), so a path that already exists — including one that only
/// differs by case or Unicode normalization on Windows — fails instead of
/// silently overwriting.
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
    let mut scripts: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut fonts: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut themes: Vec<(String, Vec<u8>)> = Vec::new();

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
        let Some(rel) = entry_rel(&name)? else {
            // Directory entry: count its advertised size and stream its payload.
            let n = io::copy(&mut entry.by_ref().take(remaining + 1), &mut io::sink())
                .map_err(|e| Error::new(Errc::Io, format!("can't read archive entry `{name}`: {e}")))?;
            if n > remaining {
                return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
            }
            read_total += n;
            if !matches!(name.split('/').next(), Some("scripts" | "fonts" | "themes")) {
                notices.push(format!("Ignored archive entry `{name}`"));
            }
            continue;
        };
        match classify(&rel) {
            Kind::Ignored => {
                let n = io::copy(&mut entry.by_ref().take(remaining + 1), &mut io::sink())
                    .map_err(|e| Error::new(Errc::Io, format!("can't read archive entry `{name}`: {e}")))?;
                if n > remaining {
                    return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
                }
                read_total += n;
                notices.push(format!("Ignored archive entry `{name}`"));
            }
            kind => {
                let mut bytes = Vec::new();
                entry.by_ref().take(remaining + 1).read_to_end(&mut bytes)
                    .map_err(|e| Error::new(Errc::Io, format!("can't read archive entry `{name}`: {e}")))?;
                if bytes.len() as u64 > remaining {
                    return fail(Errc::Rejected, format!("the uncompressed archive exceeds the {} MiB limit", MAX_BYTES / (1024 * 1024)));
                }
                read_total += bytes.len() as u64;
                match kind {
                    Kind::Profile => {
                        if profile_bytes.is_some() {
                            return Err(invalid("archive", "more than one profile.toml entry"));
                        }
                        profile_bytes = Some(bytes);
                    }
                    Kind::Script(rest) => scripts.push((PathBuf::from("scripts").join(rest), bytes)),
                    Kind::Font(rest) => fonts.push((PathBuf::from("fonts").join(rest), bytes)),
                    Kind::Theme(rest) => {
                        let id = rest.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
                        themes.push((id, bytes));
                    }
                    Kind::Ignored => unreachable!(),
                }
            }
        }
    }

    let Some(bytes) = profile_bytes else {
        return fail(Errc::Parse, "the archive has no profile.toml entry");
    };
    let (mut profile, skipped_controls) = ProfileStore::decode(&bytes)?;
    notices.extend(skipped_controls);
    profile.origin = Origin::Imported;
    let slug = store.free_slug(&slug_from_name(&profile.name));

    let theme_id = profile.appearance.theme.0.clone();
    let mut theme_install: Option<(String, Vec<u8>)> = None;
    if !BUILTIN_THEMES.contains(&theme_id.as_str()) {
        if let Some(pos) = themes.iter().position(|(id, _)| *id == theme_id) {
            let (_, bytes) = themes.swap_remove(pos);
            let themes_dir = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes");
            let dest = themes_dir.join(format!("{theme_id}.toml"));
            match std::fs::symlink_metadata(&dest) {
                Ok(meta) if meta.file_type().is_file() => {
                    match std::fs::read(&dest) {
                        Ok(existing) if existing == bytes => {}
                        _ => {
                            let new_id = free_theme_id(&themes_dir, &theme_id, &slug);
                            profile.appearance.theme = ThemeRef(new_id.clone());
                            theme_install = Some((new_id, bytes));
                        }
                    }
                }
                Ok(_) => {
                    let new_id = free_theme_id(&themes_dir, &theme_id, &slug);
                    profile.appearance.theme = ThemeRef(new_id.clone());
                    theme_install = Some((new_id, bytes));
                }
                Err(_) => theme_install = Some((theme_id.clone(), bytes)),
            }
        } else {
            notices.push(format!("Theme `{theme_id}` is not in the archive; the profile still references it"));
        }
    }
    for (id, _) in &themes {
        if id != &theme_id || BUILTIN_THEMES.contains(&id.as_str()) {
            notices.push(format!("Ignored archive theme `{id}`; only the profile's own user theme is imported"));
        }
    }

    std::fs::create_dir_all(&store.root).with_context(|| store.root.display())?;

    let staging = tempfile::Builder::new()
        .prefix(&format!(".import-{slug}-"))
        .tempdir_in(&store.root)
        .with_context(|| store.root.display())?;
    let placed = (|| -> Result<()> {
        write_new(&staging.path().join(PROFILE_FILE), ProfileStore::encode(&profile)?.as_bytes())
            .with_context(|| staging.path().display())?;
        for (rel, bytes) in scripts.iter().chain(fonts.iter()) {
            let path = staging.path().join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| parent.display())?;
            }
            write_new(&path, bytes).with_context(|| path.display())?;
        }
        Ok(())
    })();
    if let Err(err) = placed {
        return Err(err);
    }
    if let Err(err) = std::fs::rename(staging.path(), &store.dir(&slug)) {
        return Err(Error::new(Errc::Io, format!("can't move {} into place: {err}", staging.path().display())));
    }
    let _ = staging.keep();

    if let Some((planned_id, bytes)) = theme_install {
        let themes_dir = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes");
        match install_theme_exclusive(&themes_dir, &planned_id, &slug, &bytes) {
            Ok(installed) if installed == planned_id => {}
            Ok(installed) => {
                profile.appearance.theme = ThemeRef(installed.clone());
                if let Err(err) = store.save(&slug, &profile) {
                    let _ = std::fs::remove_dir_all(&store.dir(&slug));
                    return Err(err);
                }
            }
            Err(err) => {
                let _ = std::fs::remove_dir_all(&store.dir(&slug));
                return Err(err);
            }
        }
    }
    Ok((slug, notices))
}
