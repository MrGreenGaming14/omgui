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
mod tests {
    use super::*;
    use iced::widget::span;

    fn texts_and_links(spans: &[Span<'_, Uri>]) -> Vec<(String, bool)> {
        spans.iter().map(|span| (span.text.to_string(), span.link.is_some())).collect()
    }

    #[test]
    fn only_existing_files_inside_the_folder_link() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "x").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("escape.txt")).unwrap();
        let outside_path = outside.path().join("secret.txt").display().to_string();
        let text = format!("See src/main.rs:12:3, missing.rs, src, escape.txt and {outside_path}.");
        let spans = link_spans(&[span(text.clone())], root, Color::BLACK); // lint:allow
        assert_eq!(texts_and_links(&spans), [
            ("See ".to_owned(), false),
            ("src/main.rs:12:3".to_owned(), true),
            (format!(", missing.rs, src, escape.txt and {outside_path}."), false),
        ]);
        let file = super::file(spans[1].link.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(file, FileRef { path: omgui_util::fs::canonicalize(root.join("src/main.rs")).unwrap(), line: Some(12), column: Some(3) });
    }

    #[test]
    fn markdown_destinations_resolve_against_the_clicked_sessions_folder() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for folder in [&dir, &other] {
            std::fs::write(folder.path().join("release notes"), "x").unwrap();
        }
        let uri = "release%20notes:12:3";
        let open = |root| destination(uri, root).unwrap();
        for folder in [&dir, &other] {
            let path = omgui_util::fs::canonicalize(folder.path().join("release notes")).unwrap();
            assert_eq!(open(Some(folder.path())).unwrap(), (FileRef { path, line: Some(12), column: Some(3) }, true));
        }
        let inside = dir.path().join("release notes");
        let absolute = inside.to_str().unwrap();
        let slash_path = absolute.replace('\\', "/");
        let url = format!("file://{}{slash_path}", if cfg!(windows) { "/" } else { "" }).replace(' ', "%20");
        for link in [absolute, url.as_str()] {
            assert!(destination(link, Some(dir.path())).unwrap().unwrap().1, "{link}");
            assert!(!destination(link, Some(other.path())).unwrap().unwrap().1, "external explicit links are in-app only");
        }
        #[cfg(windows)]
        {
            // A different directory spelling exercises the same containment
            // check as an 8.3 alias, without relying on short-name generation.
            let root = omgui_util::fs::canonicalize(dir.path()).unwrap();
            let name = root.file_name().unwrap().to_str().unwrap();
            let alias = root.with_file_name(name.to_ascii_uppercase()).join("release notes");
            let canonical = omgui_util::fs::canonicalize(&inside).unwrap();
            assert_eq!(
                destination(alias.to_str().unwrap(), Some(dir.path())).unwrap().unwrap(),
                (FileRef { path: canonical, line: None, column: None }, true)
            );
        }
        assert!(open(None).is_err());
        assert!(destination("../release%20notes", Some(dir.path())).unwrap().is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(other.path().join("release notes"), dir.path().join("escape")).unwrap();
            assert!(destination("escape", Some(dir.path())).unwrap().is_err());
            std::fs::create_dir_all(dir.path().join("nested/child")).unwrap();
            std::fs::write(dir.path().join("nested/release notes"), "nested").unwrap();
            std::os::unix::fs::symlink(dir.path().join("nested/child"), dir.path().join("alias")).unwrap();
            assert_eq!(destination("alias/../release%20notes", Some(dir.path())).unwrap().unwrap().0.path,
                omgui_util::fs::canonicalize(dir.path().join("nested/release notes")).unwrap());
        }
        for link in ["https://example.com", "file://example.com/share/file", "//host/share/file", "#section"] {
            assert!(destination(link, Some(dir.path())).is_none(), "{link}");
        }
        let forged = format!("{SCHEME}{:016x}/0", table().nonce.wrapping_add(1));
        assert!(destination(&forged, Some(dir.path())).is_none());
        std::fs::remove_file(inside).unwrap();
        assert!(open(Some(dir.path())).is_err());
    }

    #[test]
    fn explicit_file_links_name_absolute_local_paths_only() {
        let file = |path: String, line, column| Some(FileRef { path: path.into(), line, column });
        // `/x` is absolute on Unix only; Windows needs a drive.
        let (root, url_root) = if cfg!(windows) { ("C:/", "/C:/") } else { ("/", "/") };
        assert_eq!(explicit_file(&format!("file://{url_root}home/me/new%20findings.pptx")), file(format!("{root}home/me/new findings.pptx"), None, None));
        assert_eq!(explicit_file(&format!("file://localhost{url_root}srv/a.rs:3:2")), file(format!("{root}srv/a.rs"), Some(3), Some(2)));
        assert_eq!(explicit_file(&format!("{root}etc/hosts")), file(format!("{root}etc/hosts"), None, None));
        for refused in ["notes.md", "file:////host/share/a.txt", "//host/share/a.txt", "https://example.com/a.txt", "file:///bad%zz"] {
            assert_eq!(explicit_file(refused), None, "{refused}");
        }
    }
}
