//! File references in transcript text become links. A reference counts when it
//! resolves (symlinks followed) to an existing file inside the session's
//! working folder. The link carries an opaque id, never the path: markdown
//! links are model-written, so a path in the URI could point anywhere. Ids are
//! only minted here, after the check, and the click checks the file again.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use iced::Color;
use iced::widget::{markdown::Uri, text::Span};

use omgui_ui_session::hooks::FileRef;

const SCHEME: &str = "omgui-file:";
/// Longest token worth a filesystem lookup.
const MAX_TOKEN: usize = 512;
/// A token that resolved to nothing is looked up again after this long, so files created later get linked.
const RETRY_MISSING: Duration = Duration::from_secs(5);
const MAX_CACHED: usize = 20_000;

struct Target {
    root: PathBuf,
    file: FileRef,
}

struct Table {
    /// Per-process secret in every URI, so model text can't name an id.
    nonce: u64,
    targets: Vec<Target>,
    ids: HashMap<(PathBuf, FileRef), usize>,
    roots: HashMap<PathBuf, (Option<PathBuf>, Instant)>,
    resolved: HashMap<(PathBuf, String), (Option<String>, Instant)>,
}

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(|| {
    use std::hash::BuildHasher;
    let nonce = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    Mutex::new(Table { nonce, targets: Vec::new(), ids: HashMap::new(), roots: HashMap::new(), resolved: HashMap::new() })
});

fn table() -> MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Splits `path:line[:col]` into the path and its 1-based position.
fn split_position(token: &str) -> (&str, Option<usize>, Option<usize>) {
    let number = |s: &str| (!s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten();
    let Some((head, last)) = token.rsplit_once(':') else { return (token, None, None) };
    let Some(last) = number(last) else { return (token, None, None) };
    match head.rsplit_once(':') {
        Some((path, line)) if !path.is_empty() && number(line).is_some() => (path, number(line), Some(last)),
        _ if !head.is_empty() => (head, Some(last), None),
        _ => (token, None, None),
    }
}

/// Whether a token is worth a lookup: path-shaped, not a URL.
fn candidate(path: &str) -> bool {
    !path.is_empty() && path.len() <= MAX_TOKEN && !path.contains("://") && (path.contains('/') || path.contains('\\') || path.contains('.'))
        && path.chars().any(char::is_alphabetic)
}

/// Lexical preflight for inferred or relative links, before filesystem lookup.
fn inside(root: &Path, joined: &Path) -> bool {
    use std::path::Component;
    let mut folded = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => { folded.pop(); }
            other => folded.push(other),
        }
    }
    folded.starts_with(root)
}

fn check(root: &Path, path: &Path) -> Option<PathBuf> {
    let joined = root.join(path);
    if !inside(root, &joined) { return None }
    canonical_file_in(root, &joined)
}

fn canonical_file_in(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = omgui_util::fs::canonicalize(path).ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

/// The link URI for `token` when it names a file inside `root`.
fn resolve(root: &Path, token: &str) -> Option<String> {
    let (path, line, column) = split_position(token);
    if !candidate(path) { return None }
    let mut table = table();
    let canonical = match table.roots.get(root) {
        Some((canonical, at)) if canonical.is_some() || at.elapsed() < RETRY_MISSING => canonical.clone(),
        _ => {
            let canonical = omgui_util::fs::canonicalize(root).ok();
            table.roots.insert(root.to_path_buf(), (canonical.clone(), Instant::now()));
            canonical
        }
    }?;
    let key = (canonical.clone(), token.to_owned());
    if let Some((uri, at)) = table.resolved.get(&key) && (uri.is_some() || at.elapsed() < RETRY_MISSING) {
        return uri.clone();
    }
    let uri = check(&canonical, Path::new(path)).map(|path| {
        let file = FileRef { path, line, column };
        let next = table.targets.len();
        let id = *table.ids.entry((canonical.clone(), file.clone())).or_insert(next);
        if id == next { table.targets.push(Target { root: canonical.clone(), file }) }
        format!("{SCHEME}{:016x}/{id}", table.nonce)
    });
    if table.resolved.len() >= MAX_CACHED { table.resolved.clear() }
    table.resolved.insert(key, (uri.clone(), Instant::now()));
    uri
}

/// The file behind a link minted here, checked again: `None` for any other
/// URI, an error when the file is gone or now resolves outside its folder.
pub fn file(uri: &str) -> Option<Result<FileRef, String>> {
    let rest = uri.strip_prefix(SCHEME)?;
    let table = table();
    let (nonce, id) = rest.split_once('/')?;
    if u64::from_str_radix(nonce, 16).ok()? != table.nonce { return None }
    let target = table.targets.get(id.parse::<usize>().ok()?)?;
    Some(match check(&target.root, &target.file.path) {
        Some(path) => Ok(FileRef { path, ..target.file.clone() }),
        None => Err(format!("{} is no longer a file in {}", target.file.path.display(), target.root.display())),
    })
}

/// `%XX` escapes in a `file://` URL decoded; `None` when malformed or not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => u8::from_str_radix(std::str::from_utf8(&[rest.next()?, rest.next()?]).ok()?, 16).ok()?,
            byte => byte,
        });
    }
    String::from_utf8(bytes).ok()
}

/// The file a model-written markdown link names explicitly: a `file://` URL
/// or an absolute path, with an optional `:line[:col]`. Unlike bare paths in
/// text it may sit outside the session folder, since the user clicked it;
/// callers open it inside the app only. Network paths are refused, as opening
/// one would reach out to another host.
pub fn explicit_file(uri: &str) -> Option<FileRef> {
    let text = match uri.strip_prefix("file://") {
        Some(rest) => {
            let path = rest.strip_prefix("localhost").filter(|path| path.starts_with('/')).unwrap_or(rest);
            if !path.starts_with('/') { return None }
            percent_decode(path)?
        }
        None => uri.to_owned(),
    };
    // `file:///C:/x` carries a slash before the drive letter.
    let text = match text.as_bytes() {
        [b'/', drive, b':', ..] if cfg!(windows) && drive.is_ascii_alphabetic() => text[1..].to_owned(),
        _ => text,
    };
    let (path, line, column) = split_position(&text);
    let path = PathBuf::from(path);
    let network = text.starts_with("//") || text.starts_with("\\\\") || path.components().any(|part| matches!(part, std::path::Component::Prefix(prefix)
        if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..) | std::path::Prefix::DeviceNS(..))));
    (path.is_absolute() && !network && !text.contains('\0')).then_some(FileRef { path, line, column })
}

/// Path-shaped words of `text`, trimmed of surrounding punctuation.
fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    text.split_whitespace().filter_map(move |word| {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        let trimmed = word.trim_start_matches(['"', '\'', '(', '[', '<', '{', '`']);
        let trimmed = trimmed.trim_end_matches(['"', '\'', ')', ']', '>', '}', ',', '.', ';', ':', '!', '?', '`']);
        if trimmed.is_empty() { return None }
        let from = start + (trimmed.as_ptr() as usize - word.as_ptr() as usize);
        Some(from..from + trimmed.len())
    })
}

/// Resolve a Markdown destination at click time. Absolute links outside the
/// session remain in-app only; relative links may not escape the session.
pub(super) fn destination(uri: &str, root: Option<&Path>) -> Option<Result<(FileRef, bool), String>> {
    if let Some(minted) = file(uri) { return Some(minted.map(|file| (file, true))) }
    let root = root.filter(|path| path.is_absolute());
    let canonical_root = || root.and_then(|path| omgui_util::fs::canonicalize(path).ok());
    if let Some(file) = explicit_file(uri) {
        // Explicit local absolute paths already support in-app opens anywhere.
        // Compare their canonical paths before granting access to the OS opener:
        // Windows short names and other aliases can spell the same folder differently.
        return Some(Ok(match canonical_root().and_then(|root| canonical_file_in(&root, &file.path)) {
            Some(path) => (FileRef { path, ..file }, true),
            None => (file, false),
        }));
    }
    let (path, line, column) = split_position(uri);
    if path.is_empty() || path.starts_with('#') || path.contains(':') || path.starts_with(['/', '\\']) { return None }
    let path = if path.contains('%') { Cow::Owned(percent_decode(path)?) } else { Cow::Borrowed(path) };
    if path.contains(['\0', ':']) || path.starts_with(['/', '\\']) { return None }
    let file = FileRef { path: PathBuf::from(path.as_ref()), line, column };
    let resolved = canonical_root().and_then(|root| check(&root, &file.path)).map(|path| FileRef { path, ..file.clone() });
    Some(resolved.map(|file| (file, true)).ok_or_else(|| format!("{} is not a file in the session folder", file.path.display())))
}

fn raster(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ["png", "jpg", "jpeg", "gif", "webp", "bmp"].iter().any(|kind| ext.eq_ignore_ascii_case(kind)))
}

fn network_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    bytes.starts_with(b"//") || bytes.starts_with(b"\\\\")
        || cfg!(windows) && (bytes.starts_with(b"/\\") || bytes.starts_with(b"\\/"))
}

/// Image destinations are paths, not link URIs or line/column references.
pub(super) fn image_path(uri: &str) -> Option<Cow<'_, Path>> {
    if uri.is_empty() || uri.len() > MAX_TOKEN || uri.starts_with('#') { return None }
    let path = if uri.contains('%') { Cow::Owned(PathBuf::from(percent_decode(uri)?)) } else { Cow::Borrowed(Path::new(uri)) };
    let text = path.to_str()?;
    let drive = cfg!(windows) && path.is_absolute() && text.as_bytes().get(1) == Some(&b':');
    let tail = if drive { &text[2..] } else { text };
    (!network_path(&path) && !tail.contains([':', '\0']) && !text.starts_with('\\')
        && (!path.has_root() || path.is_absolute()) && raster(&path)).then_some(path)
}

pub(super) fn image_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut chars = name.chars().filter(|&ch| !ch.is_control() && !matches!(ch, '\u{061C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'));
    let mut label: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() { label.push('…'); }
    label
}

/// Check metadata only. The in-app opener owns reading and decoding, after an
/// intentional click. In contrast to ordinary links, an image cannot open an
/// external absolute path or an alias to a disallowed file type.
pub(super) fn image_file(root: &Path, path: &Path) -> Option<FileRef> {
    if !root.is_absolute() || network_path(root) { return None }
    let canonical = omgui_util::fs::canonicalize(root).ok()?;
    if network_path(&canonical) { return None }
    let path = check(&canonical, path.strip_prefix(root).unwrap_or(path))?;
    raster(&path).then_some(FileRef { path, line: None, column: None })
}

/// Links bare references in `spans`. Inline code links as a whole, prose
/// links word by word, and Markdown destinations are resolved when clicked.
pub fn link_spans<'a>(spans: &[Span<'a, Uri>], root: &Path, link_color: Color) -> Vec<Span<'a, Uri>> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if span.link.is_some() {
            out.push(span.clone());
            continue;
        }
        if span.highlight.is_some() {
            let math = span.text.starts_with(super::math::INLINE_SENTINEL);
            let uri = (!math).then(|| resolve(root, span.text.trim())).flatten();
            out.push(Span { link: uri, ..span.clone() });
            continue;
        }
        let text: &str = &span.text;
        let mut done = 0;
        for range in words(text) {
            let Some(uri) = resolve(root, &text[range.clone()]) else { continue };
            if range.start > done { out.push(Span { text: Cow::Owned(text[done..range.start].to_owned()), ..span.clone() }) }
            out.push(Span { text: Cow::Owned(text[range.clone()].to_owned()), link: Some(uri), color: Some(link_color), ..span.clone() });
            done = range.end;
        }
        match done {
            0 => out.push(span.clone()),
            _ if done < text.len() => out.push(Span { text: Cow::Owned(text[done..].to_owned()), ..span.clone() }),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests;
