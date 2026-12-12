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
        if extensions.is_empty() || extensions.iter().any(|ext| ext_is(rel, ext)) {
            files.push(rel.to_path_buf());
        }
    });
    files.sort_unstable();
    files
}

fn zip_path(rel: &Path) -> String {
    let path = rel.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' { path.into_owned() } else { path.replace(std::path::MAIN_SEPARATOR, "/") }
}

fn limit_notice(kind: &str, rel: &Path) -> String {
    format!("{kind} `{}` was skipped: the archive has reached its {MAX_ENTRIES}-entry / {} MiB limits", rel.display(), MAX_BYTES / (1024 * 1024))
}

/// Optional files must be fully readable before starting a ZIP entry: a
/// partial write cannot be skipped. Reuse the same bounded staging buffer.
struct Bundle {
    zip: zip::ZipWriter<tempfile::NamedTempFile>,
    slots: usize,
    remaining: u64,
    bytes: Vec<u8>,
    notices: Vec<String>,
}

impl Bundle {
    fn write(&mut self, name: String) -> Result<()> {
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        self.zip.start_file(name, options).map_err(zip_error)?;
        self.zip.write_all(&self.bytes).map_err(io_error)?;
        self.slots -= 1;
        self.remaining -= self.bytes.len() as u64;
        Ok(())
    }

    fn read(&mut self, path: &Path, kind: &str, rel: &Path, label: impl std::fmt::Display) -> bool {
        let reason = match std::fs::symlink_metadata(path) {
            Ok(meta) if !meta.is_file() => "is not a regular file",
            Ok(meta) => {
                if self.slots == 0 || meta.len() > self.remaining {
                    self.notices.push(limit_notice(kind, rel));
                    return false;
                }
                self.bytes.clear();
                self.bytes.reserve(meta.len() as usize);
                match std::fs::File::open(path).and_then(|file| file.take(self.remaining + 1).read_to_end(&mut self.bytes)) {
                    Ok(n) if n as u64 <= self.remaining => return true,
                    Ok(_) => {
                        self.notices.push(limit_notice(kind, rel));
                        return false;
                    }
                    Err(_) => "could not be read",
                }
            }
            Err(e) if kind == "Theme" && e.kind() == io::ErrorKind::NotFound => "is missing",
            Err(_) => "could not be read",
        };
        self.notices.push(format!("{kind} {label} {reason} and was skipped"));
        false
    }

    fn profile_files(&mut self, root: &Path, prefix: &str, kind: &str, extensions: &[&str],
        mut included: impl FnMut(PathBuf, PathBuf)) -> Result<()>
    {
        let root = root.join(prefix);
        for rel in collect(&root, extensions) {
            let path = root.join(&rel);
            if self.read(&path, kind, &rel, format_args!("`{}`", rel.display())) {
                self.write(format!("{prefix}/{}", zip_path(&rel)))?;
                included(rel, path);
            }
        }
        Ok(())
    }
}

pub(super) fn export(store: &ProfileStore, slug: &str, profile: &Profile, dest: &Path) -> Result<Vec<String>> {
    let dir = store.dir(slug);

    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let out = tempfile::NamedTempFile::new_in(parent).with_context(|| parent.display())?;

    let bytes = ProfileStore::encode(profile)?.into_bytes();
    if bytes.len() as u64 > MAX_BYTES {
        return fail(Errc::Rejected, "profile.toml exceeds the portable archive size limit");
    }

    let mut bundle = Bundle {
        zip: zip::ZipWriter::new(out), slots: MAX_ENTRIES, remaining: MAX_BYTES, bytes, notices: Vec::new(),
    };
    bundle.write(PROFILE_FILE.to_owned())?;
    let mut scripts = HashSet::new();
    bundle.profile_files(&dir, "scripts", "Script", &[SCRIPT_EXT], |rel, _| { scripts.insert(rel); })?;
    let theme_id = profile.appearance.theme.0.as_str();
    let custom = !BUILTIN_THEMES.contains(&theme_id);
    let mut fonts = HashMap::new();
    bundle.profile_files(&dir, "fonts", "Font", FONT_EXTS, |rel, path| {
        if custom { fonts.insert(zip_path(&rel).to_ascii_lowercase(), path); }
    })?;

    for button in &profile.buttons {
        if let Some(file) = &button.file && !scripts.contains(file) {
            bundle.notices.push(format!("Script `{}` referenced by button `{}` is not bundled", file.display(), button.id));
        }
    }
    for tile in &profile.tiles {
        if !scripts.contains(&tile.file) {
            bundle.notices.push(format!("Script `{}` referenced by tile `{}` is not bundled", tile.file.display(), tile.id));
        }
    }
    if custom {
        if super::valid_slug(theme_id) {
            bundle.theme_chain(store, theme_id, fonts)?;
        } else {
            bundle.notices.push(format!("Theme `{theme_id}` is not portable and was skipped"));
        }
    }
    let out = bundle.zip.finish().map_err(zip_error)?;
    out.as_file().sync_all().with_context(|| dest.display())?;
    out.persist(dest).map_err(|e| Error::new(Errc::Io, format!("can't write {}: {}", dest.display(), e.error)))?;
    Ok(bundle.notices)
}

/// Prefer a flat theme. Only an absent file permits a real folder fallback.
fn theme_path(themes: &Path, id: &str) -> (PathBuf, Option<PathBuf>) {
    let flat = themes.join(format!("{id}.toml"));
    let folder = themes.join(id);
    match std::fs::symlink_metadata(&flat) {
        Err(err) if err.kind() == io::ErrorKind::NotFound && std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) => {
            (folder.join("theme.toml"), Some(folder))
        }
        _ => (flat, None),
    }
}

impl Bundle {
    /// Theme fonts share the profile namespace. Compare before admission so
    /// identical duplicates stay silent even when the archive is full.
    fn theme_fonts(&mut self, fonts_dir: &Path, theme_id: &str, taken: &mut HashMap<String, PathBuf>) -> Result<()> {
        if !std::fs::symlink_metadata(fonts_dir).is_ok_and(|meta| meta.is_dir()) {
            return Ok(());
        }
        let Ok(read) = std::fs::read_dir(fonts_dir) else {
            self.notices.push(format!("Fonts of theme `{theme_id}` could not be read and were skipped"));
            return Ok(());
        };
        let mut names: Vec<_> = read.flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| entry.file_name())
            .filter(|name| FONT_EXTS.iter().any(|ext| ext_is(Path::new(name), ext)))
            .collect();
        names.sort_unstable();
        // A clash must not steal an original name later in this folder.
        let reserved: HashSet<_> = names.iter().filter_map(|name| name.to_str()).map(str::to_ascii_lowercase).collect();
        for name in names {
            let Some(name) = name.to_str().filter(|n| plain_component(n)) else {
                self.notices.push(format!("Font `{}` of theme `{theme_id}` is not portable and was skipped", name.to_string_lossy()));
                continue;
            };
            let path = fonts_dir.join(name);
            let key = name.to_ascii_lowercase();
            let existing = taken.get(&key);
            if existing.is_some_and(|other| same_file_bytes(&path, other)) { continue; }
            if !self.read(&path, "Font", Path::new(name), format_args!("`{name}` of theme `{theme_id}`")) { continue; }
            let (archived, key) = if existing.is_some() {
                let (stem, ext) = name.rsplit_once('.').expect("filtered font extension");
                let (renamed, key) = (2u32..).find_map(|n| {
                    let candidate = format!("{stem}-{n}.{ext}");
                    let key = candidate.to_ascii_lowercase();
                    (!taken.contains_key(&key) && !reserved.contains(&key)).then_some((candidate, key))
                }).expect("free font name");
                self.notices.push(format!("Font `{name}` of theme `{theme_id}` was renamed to `{renamed}`: the archive already has a different font with that name"));
                (renamed, key)
            } else {
                (name.to_owned(), key)
            };
            self.write(format!("fonts/{archived}"))?;
            taken.insert(key, path);
        }
        Ok(())
    }

    fn media(&mut self, folder: &Path, id: &str, sub: &str, kind: &str, files: Vec<PathBuf>) -> Result<()> {
        let root = folder.join(sub);
        for rel in files {
            if rel.to_str().is_none() {
                self.notices.push(format!("{kind} of theme `{id}` in `{sub}/` is not portable and was skipped"));
                continue;
            }
            let archived = zip_path(&rel);
            if !archived.split('/').all(plain_component) {
                self.notices.push(format!("{kind} `{archived}` of theme `{id}` is not portable and was skipped"));
                continue;
            }
            if self.read(&root.join(&rel), kind, &rel, format_args!("`{archived}` of theme `{id}`")) {
                self.write(format!("themes/{id}/{sub}/{archived}"))?;
            }
        }
        Ok(())
    }
    fn theme_chain(&mut self, store: &ProfileStore, root_id: &str, mut fonts: HashMap<String, PathBuf>) -> Result<()> {
        let themes = store.root.parent().unwrap_or(Path::new("")).join("themes");
        let mut chain = Vec::new();
        let mut id = root_id.to_owned();
        loop {
            if chain.contains(&id) {
                self.notices.push(format!("Themes `{}` form a cycle in their `extends` chain; the chain was truncated", chain.join(" -> ")));
                break;
            }
            let (path, folder) = theme_path(&themes, &id);
            if !self.read(&path, "Theme", Path::new(&id), format_args!("`{id}`")) { break; }
            let parent = theme_extends(&self.bytes);
            // Older importers expect flat TOML unless media requires a folder.
            // Discover each subtree once, in archive order, before writing TOML.
            let [images, icons] = ["images", "icons"].map(|sub| {
                folder.as_ref().map_or_else(Vec::new, |dir| collect(&dir.join(sub), &[]))
            });
            let name = if images.is_empty() && icons.is_empty() { format!("themes/{id}.toml") } else { format!("themes/{id}/theme.toml") };
            self.write(name)?;
            if let Some(folder) = folder {
                self.media(&folder, &id, "images", "Image", images)?;
                self.media(&folder, &id, "icons", "Icon", icons)?;
                self.theme_fonts(&folder.join("fonts"), &id, &mut fonts)?;
            }
            let Some(parent) = parent.map(toml::Spanned::into_inner) else { break };
            if BUILTIN_THEMES.contains(&parent.as_str()) { break; }
            if chain.len() == 8 {
                self.notices.push(format!("Theme `{id}`'s `extends` chain is longer than 8 themes; the chain was truncated"));
                break;
            }
            chain.push(id);
            id = parent;
        }
        Ok(())
    }
}

/// Invalid theme bytes are still portable; only a parsed string extends the chain.
fn theme_extends(bytes: &[u8]) -> Option<toml::Spanned<String>> {
    #[derive(serde::Deserialize)]
    struct Theme {
        extends: Option<toml::Spanned<String>>,
    }
    toml::from_str::<Theme>(std::str::from_utf8(bytes).ok()?).ok()?.extends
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
    let original = dir.join(id);
    let media = [("images", images), ("icons", icons)];
    let occupied = std::fs::symlink_metadata(dir.join(format!("{id}.toml"))).is_ok()
        || std::fs::symlink_metadata(&original).is_ok();
    if occupied && same_bytes(&original.join("theme.toml"), toml)
        && media.iter().all(|(sub, files)| files.iter().all(|(rel, bytes)| same_bytes(&original.join(sub).join(rel), bytes)))
    {
        return Ok(id.to_owned());
    }
    let installed = if occupied { free_theme_id(dir, id, slug) } else { id.to_owned() };
    let target = dir.join(&installed);
    std::fs::create_dir_all(&target).with_context(|| target.display())?;
    let file = target.join("theme.toml");
    write_new(&file, toml).with_context(|| file.display())?;
    for (sub, files) in media {
        let root = target.join(sub);
        for (rel, bytes) in files {
            let path = root.join(rel);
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

/// Collision names only append a portable slug and possibly a number. Insert
/// that suffix inside the parsed string, keeping even the original escapes.
fn append_theme_suffix(bytes: &mut Vec<u8>, span: std::ops::Range<usize>, suffix: &str) {
    let value = &bytes[span.clone()];
    let delimiter = if value.starts_with(b"\"\"\"") || value.starts_with(b"'''") { 3 } else { 1 };
    let end = span.end - delimiter;
    bytes.splice(end..end, suffix.bytes());
}

enum Kind {
    Profile,
    Asset,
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
        return if ext_is(rest, SCRIPT_EXT) { Kind::Asset } else { Kind::Ignored };
    }
    if let Ok(rest) = rel.strip_prefix("fonts") {
        return if FONT_EXTS.iter().any(|ext| ext_is(rest, ext)) { Kind::Asset } else { Kind::Ignored };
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
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    Ok(file)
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
                        Kind::Asset => assets.push((rel, bytes)),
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
    let theme_id = &profile.appearance.theme.0;
    let mut retargeted = false;
    if !BUILTIN_THEMES.contains(&theme_id.as_str()) {
        if !themes.contains_key(theme_id) {
            notices.push(format!("Theme `{theme_id}` is not in the archive; the profile still references it"));
        } else {
            let mut chain = Vec::new();
            let mut id = theme_id.clone();
            while let Some(theme) = themes.get(&id) {
                let Some(bytes) = theme.toml.as_deref().or(theme.flat.as_deref()) else { break };
                let parent = theme_extends(bytes);
                chain.push((id, parent.as_ref().map(|p| p.span())));
                let Some(parent) = parent else { break };
                id = parent.into_inner();
                if chain.iter().any(|(visited, _)| visited == &id) {
                    let ids = chain.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>();
                    notices.push(format!("Themes `{}` form a cycle in their `extends` chain; the import truncated it", ids.join(" -> ")));
                    break;
                }
            }
            let mut parent_suffix = String::new();
            for (id, span) in chain.into_iter().rev() {
                let mut theme = themes.remove(&id).unwrap();
                let folder = theme.toml.is_some();
                let bytes = theme.toml.as_mut().or(theme.flat.as_mut()).unwrap();
                if let Some(span) = span && !parent_suffix.is_empty() {
                    append_theme_suffix(bytes, span, &parent_suffix);
                }
                let installed = if folder {
                    install_theme_folder_exclusive(&themes_dir, &id, &slug, bytes, &theme.images, &theme.icons)?
                } else {
                    install_theme_exclusive(&themes_dir, &id, &slug, bytes)?
                };
                if id == profile.appearance.theme.0 {
                    retargeted = installed != id;
                    profile.appearance.theme = ThemeRef(installed);
                } else {
                    parent_suffix.clear();
                    parent_suffix.push_str(&installed[id.len()..]);
                }
            }
        }
    }
    for id in themes.keys() {
        notices.push(format!("Ignored archive theme `{id}`; only the profile's theme and its `extends` chain are imported"));
    }

    store.stage(&slug, |staging| {
        let file = write_new(&staging.join(PROFILE_FILE), ProfileStore::encode(&profile)?.as_bytes())
            .with_context(|| staging.display())?;
        for (rel, bytes) in assets {
            let path = staging.join(rel);
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).with_context(|| parent.display())?;
            write_new(&path, &bytes).with_context(|| path.display())?;
        }
        // Keep the durability of the former post-import save without ever
        // publishing a profile pointed at the wrong theme.
        if retargeted {
            file.sync_all().and_then(|()| omgui_util::fs::sync_dir(staging)).with_context(|| staging.display())?;
        }
        Ok(())
    })?;

    Ok((slug, notices))
}
