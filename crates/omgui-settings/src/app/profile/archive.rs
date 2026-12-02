//! Portable profile ZIP archives with bounded extraction and atomic staging.
use crate::app::schema::ThemeRef;
use super::{Origin, PROFILE_FILE, Profile, ProfileStore, slug_from_name, walk_files};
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
        bundle_collected(&mut zip, &dir.join("fonts"), "fonts", "Font", &fonts, options, &mut entries, &mut total, None, &mut notices)?;

        for button in &profile.buttons {
            if let Some(file) = &button.file {
                if !bundled_scripts.contains(file) {
                    notices.push(format!("Script `{}` referenced by button `{}` is not bundled", file.display(), button.id));
                }
            }
        }

        let theme_id = profile.appearance.theme.0.as_str();
        if !BUILTIN_THEMES.contains(&theme_id) {
            if super::valid_slug(theme_id) {
                if let Some(bytes) = read_theme(store, theme_id, entries, total, &mut notices)
                    && !bundle(&mut zip, format!("themes/{theme_id}.toml"), &bytes, options, &mut entries, &mut total)?
                {
                    notices.push(limit_notice("Theme", Path::new(theme_id)));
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

/// Reads the user theme file for `id`, skipping with a notice when it is missing,
/// not a regular file, or unreadable.
fn read_theme(store: &ProfileStore, id: &str, entries: u64, total: u64, notices: &mut Vec<String>) -> Option<Vec<u8>> {
    let path = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes").join(format!("{id}.toml"));
    let reason = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            if entries >= MAX_ENTRIES as u64 || total.saturating_add(meta.len()) > MAX_BYTES {
                notices.push(limit_notice("Theme", Path::new(id)));
                return None;
            }
            match std::fs::read(&path) {
                Ok(bytes) => return Some(bytes),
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

/// Installs a theme file in `dir` without ever overwriting an existing one: a target
/// that already holds identical bytes is reused, anything else gets a fresh suffixed
/// name, and the write is an exclusive persist (`create_new` semantics) so a
/// concurrent creation can't be clobbered. Returns the id the bytes were installed under.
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

fn same_bytes(path: &Path, want: &[u8]) -> bool {
    std::fs::read(path).is_ok_and(|existing| existing == want)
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
                        Kind::Theme(rest) => {
                            let id = rest.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
                            themes.push((id, bytes));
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

    let Some(bytes) = profile_bytes else {
        return fail(Errc::Parse, "the archive has no profile.toml entry");
    };
    let (mut profile, skipped_controls) = ProfileStore::decode(&bytes)?;
    notices.extend(skipped_controls);
    profile.origin = Origin::Imported;
    let slug = store.free_slug(&slug_from_name(&profile.name));

    // Install only the referenced user theme.
    let theme_id = profile.appearance.theme.0.clone();
    let theme_bytes = if !BUILTIN_THEMES.contains(&theme_id.as_str()) {
        match themes.iter().position(|(id, _)| *id == theme_id) {
            Some(pos) => Some(themes.swap_remove(pos).1),
            None => {
                notices.push(format!("Theme `{theme_id}` is not in the archive; the profile still references it"));
                None
            }
        }
    } else {
        None
    };
    for (id, _) in themes {
        notices.push(format!("Ignored archive theme `{id}`; only the profile's own user theme is imported"));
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

    if let Some(bytes) = theme_bytes {
        let themes_dir = store.root.parent().map(Path::to_path_buf).unwrap_or_default().join("themes");
        let saved = install_theme_exclusive(&themes_dir, &theme_id, &slug, &bytes).and_then(|installed| {
            if installed == theme_id {
                return Ok(());
            }
            profile.appearance.theme = ThemeRef(installed);
            store.save(&slug, &profile)
        });
        if let Err(err) = saved {
            let _ = std::fs::remove_dir_all(&store.dir(&slug));
            return Err(err);
        }
    }
    Ok((slug, notices))
}
