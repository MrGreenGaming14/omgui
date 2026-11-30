//! Comment-preserving editor for block-mapping YAML (omp's `config.yml`, `models.yml`, agent frontmatter).
//! An edit rewrites only the touched key's lines, then re-parses the text and refuses any other change.

use std::fmt::Display;
use std::path::Path;

use loa_util::error::{Errc, Error, Result, fail};
use loa_util::fs::Snapshot;
use yaml_rust2::YamlLoader;
use yaml_rust2::yaml::Hash;

pub use yaml_rust2::Yaml;

use super::files::load_snapshot;

fn unsupported(what: &str, reason: impl Display) -> Error {
    Error::new(Errc::Unsupported, format!("cannot edit {what}: {reason}"))
}

/// Loads `path` for editing; a missing file is an empty document.
pub(crate) fn load_doc(path: &Path) -> Result<(Snapshot, YamlDocument)> {
    let (snapshot, text) = load_snapshot(path)?;
    Ok((snapshot, YamlDocument::parse(text.as_deref().unwrap_or(""), &path.display().to_string())?))
}

/// A YAML document whose root is a block mapping (or empty), edited in place.
#[derive(Debug, Clone)]
pub struct YamlDocument {
    text: String,
    root: Yaml,
    what: String,
}

impl YamlDocument {
    /// Parses `text`; `what` names the document in errors.
    pub fn parse(text: &str, what: &str) -> Result<Self> {
        Ok(Self { root: load_root(text, what)?, text: text.to_owned(), what: what.to_owned() })
    }

    pub fn text(&self) -> &str { &self.text }
    /// The value at `path` (a key per mapping level).
    pub fn get(&self, path: &[&str]) -> Option<&Yaml> { get_path(&self.root, path) }

    /// Sets the value at `path`, creating missing parent mappings.
    pub fn set(&mut self, path: &[&str], value: Yaml) -> Result<()> {
        if path.is_empty() {
            return Err(unsupported(&self.what, "empty key path"));
        }
        let mut expected = self.root.clone();
        model_set(&mut expected, path, value, &self.what)?;
        if expected == self.root {
            return Ok(());
        }
        let text = Editor::new(&self.text, &self.what).set(path, &expected)?;
        self.commit(text, expected)
    }

    /// Removes the key at `path` and the parent mappings it leaves empty; returns whether it existed.
    pub fn remove(&mut self, path: &[&str]) -> Result<bool> {
        if get_path(&self.root, path).is_none() {
            return Ok(false);
        }
        let mut expected = self.root.clone();
        let depth = model_remove(&mut expected, path);
        let text = Editor::new(&self.text, &self.what).remove(&path[..=depth])?;
        self.commit(text, expected)?;
        Ok(true)
    }

    /// Sets `path` to `value`, or removes it for `None`.
    pub fn put(&mut self, path: &[&str], value: Option<Yaml>) -> Result<()> {
        match value { Some(value) => self.set(path, value), None => self.remove(path).map(drop) }
    }

    fn commit(&mut self, text: String, expected: Yaml) -> Result<()> {
        match load_root(&text, &self.what) {
            Ok(parsed) if parsed == expected => {
                self.text = text;
                self.root = parsed;
                Ok(())
            }
            _ => fail(Errc::Unsupported, format!("editing {} would change more than the edited key; nothing was written", self.what)),
        }
    }
}

fn load_root(text: &str, what: &str) -> Result<Yaml> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| Error::new(Errc::Parse, format!("{what} does not parse: {e}")))?;
    let mut docs = docs.into_iter();
    match (docs.next(), docs.next()) {
        (None, _) | (Some(Yaml::Null), None) => Ok(Yaml::Hash(Hash::new())),
        (Some(_), Some(_)) => Err(unsupported(what, "it holds several YAML documents")),
        (Some(root @ Yaml::Hash(_)), None) => {
            if text.lines().find(|l| is_content(l) && !is_doc_marker(l)).is_some_and(|l| l.trim_start().starts_with('{')) {
                return Err(unsupported(what, "its root is a flow mapping"));
            }
            Ok(root)
        }
        (Some(_), None) => Err(unsupported(what, "its root is not a mapping")),
    }
}

fn get_path<'a>(root: &'a Yaml, path: &[&str]) -> Option<&'a Yaml> {
    path.iter().try_fold(root, |node, key| node.as_hash()?.get(&ystr(*key)))
}

fn model_set(root: &mut Yaml, path: &[&str], value: Yaml, what: &str) -> Result<()> {
    let mut node = root;
    for (depth, key) in path.iter().enumerate() {
        if node.is_null() {
            *node = Yaml::Hash(Hash::new());
        }
        let Yaml::Hash(map) = node else {
            return Err(unsupported(what, format!("`{}` is not a mapping", path[..depth].join("."))));
        };
        let k = ystr(*key);
        if depth + 1 == path.len() {
            map.replace(k, value);
            return Ok(());
        }
        // `entry().or_insert_with` would move an existing key to the back.
        if !map.contains_key(&k) {
            map.replace(k.clone(), Yaml::Hash(Hash::new()));
        }
        node = map.get_mut(&k).expect("parent key was just ensured");
    }
    Ok(())
}

/// Removes `path`, pruning parents left empty; returns the depth of the outermost removed key.
fn model_remove(root: &mut Yaml, path: &[&str]) -> usize {
    fn go(node: &mut Yaml, path: &[&str], depth: usize) -> Option<usize> {
        let map = node.as_mut_hash()?;
        let k = ystr(path[depth]);
        if depth + 1 == path.len() {
            map.remove(&k);
            return Some(depth);
        }
        let child = map.get_mut(&k)?;
        let removed = go(child, path, depth + 1)?;
        if child.as_hash().is_some_and(Hash::is_empty) {
            map.remove(&k);
            return Some(depth);
        }
        Some(removed)
    }
    go(root, path, 0).unwrap_or(path.len() - 1)
}

fn is_content(line: &str) -> bool { !line.trim().is_empty() && !line.trim_start_matches(' ').starts_with('#') }
fn indent_of(line: &str) -> usize { line.len() - line.trim_start_matches(' ').len() }
fn is_doc_marker(line: &str) -> bool { matches!(line.trim_end(), "---" | "...") || line.starts_with("--- #") || line.starts_with("... #") }
fn is_seq_item(line: &str) -> bool { matches!(line.trim_start_matches(' ').trim_end(), "-") || line.trim_start_matches(' ').starts_with("- ") }

/// Byte range of a line's text (no line break) and where the next line starts.
#[derive(Clone, Copy)]
struct Line {
    start: usize,
    end: usize,
    next: usize,
}

/// Lines `start..end` holding one block mapping.
#[derive(Clone, Copy)]
struct Region {
    start: usize,
    end: usize,
}

/// A key line: `head_len` spans indent, key and colon; `inline` is the trimmed value on the key line;
/// the value's lines end before `body_end`.
struct Entry {
    line: usize,
    indent: usize,
    head_len: usize,
    inline: String,
    comment: Option<String>,
    body_end: usize,
}

struct Editor<'a> {
    text: &'a str,
    what: &'a str,
    lines: Vec<Line>,
    newline: &'static str,
    unit: usize,
}

impl<'a> Editor<'a> {
    fn new(text: &'a str, what: &'a str) -> Self {
        let (mut lines, mut start) = (Vec::new(), 0);
        while start < text.len() {
            let (end, next) = match text[start..].find('\n').map(|i| start + i) {
                Some(i) => (if i > start && text.as_bytes()[i - 1] == b'\r' { i - 1 } else { i }, i + 1),
                None => (text.len(), text.len()),
            };
            lines.push(Line { start, end, next });
            start = next;
        }
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut editor = Self { text, what, lines, newline, unit: 2 };
        editor.unit = editor.detect_unit();
        editor
    }

    fn line(&self, i: usize) -> &'a str { &self.text[self.lines[i].start..self.lines[i].end] }

    fn detect_unit(&self) -> usize {
        let mut prev = None;
        for i in 0..self.lines.len() {
            let l = self.line(i);
            if !is_content(l) || is_doc_marker(l) {
                continue;
            }
            let ind = indent_of(l);
            if let Some(p) = prev
                && ind > p
            {
                return ind - p;
            }
            prev = Some(ind);
        }
        2
    }

    fn unsupported(&self, reason: impl Display) -> Error { unsupported(self.what, reason) }

    fn key_indent(&self, r: Region) -> Option<usize> {
        (r.start..r.end).map(|i| self.line(i)).find(|l| is_content(l) && !is_doc_marker(l)).map(indent_of)
    }

    /// The entries of the mapping in `r`, in order.
    fn entries(&self, r: Region) -> Result<Vec<(String, Entry)>> {
        let Some(key_indent) = self.key_indent(r) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        let mut i = r.start;
        while i < r.end {
            let l = self.line(i);
            if !is_content(l) || is_doc_marker(l) {
                i += 1;
                continue;
            }
            if indent_of(l) != key_indent || is_seq_item(l) {
                return Err(self.unsupported(format!("line {} is not a mapping key", i + 1)));
            }
            let (key, head_len) = parse_key(l, key_indent)
                .ok_or_else(|| self.unsupported(format!("line {} has a key form the editor does not handle", i + 1)))?;
            let (inline, comment) = split_comment(&l[head_len..]);
            let block_scalar = inline.starts_with(['|', '>']);
            let mut body_end = i + 1;
            for j in i + 1..r.end {
                let lj = self.line(j);
                if lj.trim().is_empty() {
                    continue;
                }
                let ind = indent_of(lj);
                let belongs = if block_scalar {
                    ind > key_indent
                } else {
                    is_content(lj) && (ind > key_indent || (ind == key_indent && is_seq_item(lj)))
                };
                if belongs {
                    body_end = j + 1;
                } else if is_content(lj) {
                    break;
                }
            }
            let entry = Entry { line: i, indent: key_indent, head_len, inline: inline.to_owned(), comment: comment.map(str::to_owned), body_end };
            out.push((key, entry));
            i = body_end;
        }
        Ok(out)
    }

    /// The region of the block mapping `entry` holds, if it holds one.
    fn child_mapping(&self, entry: &Entry) -> Option<Region> {
        if !entry.inline.is_empty() || entry.body_end <= entry.line + 1 {
            return None;
        }
        let region = Region { start: entry.line + 1, end: entry.body_end };
        let first = (region.start..region.end).map(|i| self.line(i)).find(|l| is_content(l))?;
        (!is_seq_item(first) && indent_of(first) > entry.indent).then_some(region)
    }

    /// The depth of the requested entry or of the first missing key or non-mapping ancestor.
    fn walk(&self, path: &[&str]) -> Result<(usize, Region, Option<Entry>)> {
        let mut region = Region { start: 0, end: self.lines.len() };
        for (depth, key) in path.iter().enumerate() {
            let entry = self.entries(region)?.into_iter().find(|(k, _)| k == key).map(|(_, e)| e);
            if depth + 1 < path.len()
                && let Some(child) = entry.as_ref().and_then(|e| self.child_mapping(e))
            {
                region = child;
                continue;
            }
            return Ok((depth, region, entry));
        }
        Err(self.unsupported("empty key path"))
    }

    fn set(&self, path: &[&str], expected_root: &Yaml) -> Result<String> {
        let (depth, region, entry) = self.walk(path)?;
        let value = get_path(expected_root, &path[..=depth]).ok_or_else(|| self.unsupported("edited key missing from the result"))?;
        match entry {
            Some(entry) if depth + 1 < path.len() && !entry.inline.is_empty() => Err(self.unsupported(format!(
                "`{}` is written inline (flow style); editing it would reformat its line, so edit it by hand",
                path[..=depth].join(".")
            ))),
            Some(entry) => Ok(self.replace_value(&entry, value)),
            None => self.insert_entry(region, depth == 0, path[depth], value),
        }
    }

    fn remove(&self, path: &[&str]) -> Result<String> {
        let (depth, _, entry) = self.walk(path)?;
        let entry = entry.ok_or_else(|| self.unsupported(format!("`{}` not found in the text", path[..=depth].join("."))))?;
        if depth + 1 != path.len() {
            return Err(self.unsupported(format!("`{}` is not a block mapping", path[..=depth].join("."))));
        }
        Ok(format!("{}{}", &self.text[..self.lines[entry.line].start], &self.text[self.span_end(entry.body_end)..]))
    }

    /// Byte offset where line `i` starts, or the text end.
    fn span_end(&self, i: usize) -> usize { if i == 0 { 0 } else { self.lines[i - 1].next } }

    fn replace_value(&self, entry: &Entry, value: &Yaml) -> String {
        let head = &self.line(entry.line)[..entry.head_len];
        let comment = entry.comment.as_deref().map(|c| format!(" {c}")).unwrap_or_default();
        let mut new_lines = Vec::new();
        render_value(head, &comment, value, entry.indent, self.unit, &mut new_lines);
        let last = self.lines[entry.body_end - 1];
        let mut out = String::with_capacity(self.text.len() + 64);
        out.push_str(&self.text[..self.lines[entry.line].start]);
        for (n, l) in new_lines.iter().enumerate() {
            out.push_str(l);
            if n + 1 < new_lines.len() || last.next > last.end {
                out.push_str(self.newline);
            }
        }
        out.push_str(&self.text[self.span_end(entry.body_end)..]);
        out
    }

    fn insert_entry(&self, region: Region, is_root: bool, key: &str, value: &Yaml) -> Result<String> {
        let indent = self.key_indent(region).unwrap_or(0);
        let mut new_lines = Vec::new();
        render_value(&format!("{}{}:", " ".repeat(indent), render_string(key)), "", value, indent, self.unit, &mut new_lines);
        // After the body of the mapping's last entry, before any trailing comments.
        let at = match self.entries(region)?.last() {
            Some((_, last)) => self.span_end(last.body_end),
            None if is_root => self.text.len(),
            None => self.span_end(region.end),
        };
        let mut out = String::with_capacity(self.text.len() + 64);
        out.push_str(&self.text[..at]);
        if at > 0 && !self.text[..at].ends_with('\n') {
            out.push_str(self.newline);
        }
        for l in &new_lines {
            out.push_str(l);
            out.push_str(self.newline);
        }
        out.push_str(&self.text[at..]);
        Ok(out)
    }
}

/// Parses the mapping key after `indent` spaces; returns it and the byte length through its colon.
fn parse_key(line: &str, indent: usize) -> Option<(String, usize)> {
    let rest = &line[indent..];
    let (key, consumed) = match rest.as_bytes().first()? {
        b'"' => {
            let mut escaped = false;
            let close = rest.char_indices().skip(1).find(|&(_, c)| {
                let end = !escaped && c == '"';
                escaped = !escaped && c == '\\';
                end
            })?.0;
            (serde_json::from_str::<String>(&rest[..=close]).ok()?, close + 1)
        }
        b'\'' => {
            let (mut i, mut key) = (1, String::new());
            loop {
                let c = rest[i..].chars().next()?;
                if c == '\'' {
                    if rest.as_bytes().get(i + 1) != Some(&b'\'') {
                        break;
                    }
                    i += 1;
                }
                key.push(c);
                i += c.len_utf8();
            }
            (key, i + 1)
        }
        b'?' | b'[' | b'{' | b'&' | b'*' | b'!' | b'|' | b'>' | b'%' | b'@' | b'`' => return None,
        b'-' if rest == "-" || rest.starts_with("- ") => return None,
        _ => plain_key(rest)?,
    };
    let after = &rest[consumed..];
    let colon = after.find(|c: char| c != ' ')?;
    let tail = after[colon..].strip_prefix(':')?;
    (tail.is_empty() || tail.starts_with([' ', '\t'])).then_some((key, indent + consumed + colon + 1))
}

fn plain_key(rest: &str) -> Option<(String, usize)> {
    let bytes = rest.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b':' && matches!(bytes.get(i + 1), None | Some(b' ' | b'\t')) {
            let key = rest[..i].trim_end();
            return (!key.is_empty() && !key.contains(" #")).then(|| (key.to_owned(), key.len()));
        }
        if b == b'#' && i > 0 && bytes[i - 1] == b' ' {
            return None;
        }
    }
    None
}

/// Splits the text after a key's colon into the trimmed value and the trailing comment.
fn split_comment(rest: &str) -> (&str, Option<&str>) {
    let bytes = rest.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'"') if b == b'\\' => i += 1,
            Some(q) if b == q => {
                if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 1;
                } else {
                    quote = None;
                }
            }
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) => return (rest[..i].trim(), Some(rest[i..].trim_end())),
            None => {}
        }
        i += 1;
    }
    (rest.trim(), None)
}

/// A value that fits on the key line, or `None` for a block value.
fn render_inline(value: &Yaml) -> Option<String> {
    Some(match value {
        Yaml::String(s) => render_string(s),
        Yaml::Integer(n) => n.to_string(),
        Yaml::Real(r) => r.clone(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => "null".into(),
        Yaml::Array(a) if a.is_empty() => "[]".into(),
        Yaml::Hash(h) if h.is_empty() => "{}".into(),
        Yaml::Array(_) | Yaml::Hash(_) => return None,
    })
}

fn render_key(key: &Yaml) -> String { render_inline(key).unwrap_or_else(|| "null".into()) }

fn render_value(head: &str, comment: &str, value: &Yaml, indent: usize, unit: usize, out: &mut Vec<String>) {
    match render_inline(value) {
        Some(value) => out.push(format!("{head} {value}{comment}")),
        None => {
            out.push(format!("{head}{comment}"));
            render_block(value, indent + unit, unit, out);
        }
    }
}

/// Renders a mapping or sequence as block lines at `indent`.
fn render_block(value: &Yaml, indent: usize, unit: usize, out: &mut Vec<String>) {
    let pad = " ".repeat(indent);
    match value {
        Yaml::Hash(map) => {
            for (k, v) in map {
                render_value(&format!("{pad}{}:", render_key(k)), "", v, indent, unit, out);
            }
        }
        Yaml::Array(items) => {
            for item in items {
                match render_inline(item) {
                    Some(s) => out.push(format!("{pad}- {s}")),
                    None => {
                        let mut inner = Vec::new();
                        render_block(item, indent + 2, unit, &mut inner);
                        let mut iter = inner.into_iter();
                        if let Some(first) = iter.next() {
                            out.push(format!("{pad}- {}", &first[indent + 2..]));
                        }
                        out.extend(iter);
                    }
                }
            }
        }
        other => out.extend(render_inline(other).map(|s| format!("{pad}{s}"))),
    }
}

/// A plain scalar when that reads back as the same string, otherwise a double-quoted (JSON) one.
fn render_string(s: &str) -> String {
    if plain_safe(s) { s.to_owned() } else { serde_json::Value::String(s.to_owned()).to_string() }
}

fn plain_safe(s: &str) -> bool {
    let Some(first) = s.chars().next() else { return false };
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_-./@+$~:() *,".contains(c);
    if !(first.is_ascii_alphanumeric() || "_./$~".contains(first))
        || s.ends_with([':', ' '])
        || s.contains(": ")
        || s.contains(" #")
        || s.contains("  ")
        || !s.chars().all(allowed)
        || matches!(s.to_ascii_lowercase().as_str(), "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null" | "~")
    {
        return false;
    }
    matches!(
        YamlLoader::load_from_str(&format!("k: {s}\n")).ok().and_then(|d| d.into_iter().next()),
        Some(Yaml::Hash(h)) if h.get(&ystr("k")) == Some(&ystr(s))
    )
}

pub fn ystr(s: impl Into<String>) -> Yaml { Yaml::String(s.into()) }
pub fn ystrs<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Yaml { Yaml::Array(items.into_iter().map(ystr).collect()) }

/// A mapping of `pairs`, in order.
pub fn ymap<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Yaml)>) -> Yaml {
    let mut map = Hash::new();
    for (k, v) in pairs {
        map.replace(ystr(k), v);
    }
    Yaml::Hash(map)
}

/// Converts YAML to JSON, for comparing with omp's JSON output.
pub fn to_json(value: &Yaml) -> serde_json::Value {
    use serde_json::Value as J;
    match value {
        Yaml::String(s) => J::String(s.clone()),
        Yaml::Integer(n) => J::from(*n),
        Yaml::Real(r) => r.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(J::Null, J::Number),
        Yaml::Boolean(b) => J::Bool(*b),
        Yaml::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Yaml::Hash(h) => J::Object(h.iter().map(|(k, v)| (k.as_str().map_or_else(|| render_key(k), str::to_owned), to_json(v))).collect()),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => J::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "# omp settings\ntheme:\n  dark: titanium   # favourite\n\nmodelRoles:\n  default: anthropic/a # main model\n  # smol: openai/b\n  slow: \"anthropic/c:high\"\n\nenabledModels:\n  - a\n  - path: ~/work\n    models:\n      - anthropic/c\n\n# trailing note\n";

    #[test]
    fn edits_preserve_layout() {
        let cases: Vec<(&str, &[&str], Option<Yaml>, String)> = vec![
            (CONFIG, &["modelRoles", "default"], Some(ystr("openai/g")), CONFIG.replace("default: anthropic/a #", "default: openai/g #")),
            (CONFIG, &["modelRoles", "plan"], Some(ystr("@slow")), CONFIG.replace(":high\"\n", ":high\"\n  plan: \"@slow\"\n")),
            (CONFIG, &["enabledModels"], Some(ystrs(["g"])), CONFIG.replace("  - a\n  - path: ~/work\n    models:\n      - anthropic/c\n", "  - g\n")),
            (CONFIG, &["retry", "chains", "default"], Some(ystrs(["x", "@smol"])), CONFIG.replace("\n# trailing", "retry:\n  chains:\n    default:\n      - x\n      - \"@smol\"\n\n# trailing")),
            (CONFIG, &["modelRoles", "slow"], None, CONFIG.replace("  slow: \"anthropic/c:high\"\n", "")),
            ("a: 1\nretry:\n  chains:\n    smol: [x]\nb: 2\n", &["retry", "chains", "smol"], None, "a: 1\nb: 2\n".into()),
            ("providers:\n   gw:\n      baseUrl: http://x\n", &["providers", "gw", "mo", "m1", "name"], Some(ystr("M One")), "providers:\n   gw:\n      baseUrl: http://x\n      mo:\n         m1:\n            name: M One\n".into()),
            ("modelRoles:\nother: 1\n", &["modelRoles", "default"], Some(ystr("a/b")), "modelRoles:\n  default: a/b\nother: 1\n".into()),
            ("# nothing yet", &["a"], Some(ystr("b")), "# nothing yet\na: b\n".into()),
            ("a: 1\r\nb:\r\n  c: 2\r\n", &["b", "d"], Some(ystr("x")), "a: 1\r\nb:\r\n  c: 2\r\n  d: x\r\n".into()),
            ("note: |\n  # not a comment\n  text\nkeep: 1\n", &["note"], Some(ystr("short")), "note: short\nkeep: 1\n".into()),
            ("a:\n  b: 1", &["a", "b"], Some(Yaml::Integer(2)), "a:\n  b: 2".into()),
            ("mo:\n  \"q:8b\":\n    name: Q\n  'it''s': 1\n", &["mo", "it's"], Some(Yaml::Integer(2)), "mo:\n  \"q:8b\":\n    name: Q\n  'it''s': 2\n".into()),
            ("", &["e"], Some(Yaml::Array(vec![ystr("x"), ymap([("path", ystr("~/w")), ("models", ystrs(["a/b"]))])])), "e:\n  - x\n  - path: ~/w\n    models:\n      - a/b\n".into()),
        ];
        for (input, path, value, expected) in cases {
            let mut d = YamlDocument::parse(input, "x").unwrap();
            d.put(path, value.clone()).unwrap();
            assert_eq!(d.text(), expected, "{path:?}");
            assert_eq!(d.get(path), value.as_ref());
        }
    }

    #[test]
    fn misreadable_values_are_quoted_and_odd_files_refused() {
        let mut d = YamlDocument::parse("", "x").unwrap();
        for (k, v) in [("a", "yes"), ("b", "1.5"), ("c", "@smol"), ("d", "x: y"), ("e", "!op read")] {
            d.set(&[k], ystr(v)).unwrap();
            assert_eq!(d.get(&[k]), Some(&ystr(v)));
        }
        assert!(d.text().contains("e: \"!op read\""));
        for (text, code) in [("{a: 1}", Errc::Unsupported), ("a: 1\n---\nb: 2\n", Errc::Unsupported), ("a: [1", Errc::Parse)] {
            assert_eq!(YamlDocument::parse(text, "x").unwrap_err().code, code, "{text}");
        }
    }
}
