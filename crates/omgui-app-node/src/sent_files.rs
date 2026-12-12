use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use omgui_app::Application;
use omgui_core::{Dom, ElementKind, Role, attr};
use omgui_util::fs::sync_dir;
use omgui_util::text::clip;
use serde::Serialize;

pub(crate) const MAX_FILES: u32 = 16;
pub(crate) const MAX_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_NAME_BYTES: usize = 255;
pub(crate) const MAX_INLINE_PER_FILE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_INLINE_TOTAL_BYTES: usize = 256 * 1024;

const BATCH_PREFIX: &str = "files-";
const BATCH_LEN: usize = 24;
const MANIFEST_HEADER: &str = "Attached files (staged in app-owned private storage; use file tools/permissions to read file references):";
const INLINE_HEADER: &str = "Attached file contents (bounded UTF-8 excerpts; full files remain at the staged paths above):";

#[derive(Debug, Clone)]
pub(crate) struct RawPromptFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct SentFileSummary {
    pub name: String,
    pub kind: String,
    pub bytes: usize,
}

pub(crate) fn batch_dir_name(batch: &tempfile::TempDir) -> &str {
    batch.path().file_name().and_then(|name| name.to_str()).expect("ASCII tempfile name")
}

pub(crate) fn is_rename_command(text: &str) -> bool {
    text.trim().strip_prefix("/rename").is_some_and(|title| title.is_empty() || title.starts_with(char::is_whitespace))
}

pub(crate) fn validate_file_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("Attached file name must not be empty");
    }
    if name.len() > MAX_NAME_BYTES {
        return Err("Attached file name exceeds 255 bytes");
    }
    if name.trim() != name {
        return Err("Attached file name must not have leading or trailing whitespace");
    }
    if matches!(name, "." | "..") || name.ends_with('.') {
        return Err("Attached file name is invalid");
    }
    if name.chars().any(|ch| matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')) {
        return Err("Attached file name contains disallowed path or reserved characters");
    }
    if name.chars().any(|ch| ch.is_control() || matches!(ch, '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')) {
        return Err("Attached file name contains disallowed control or formatting characters");
    }
    let stem = name.split('.').next().unwrap_or(name);
    let is_reserved = matches!(
        stem.to_ascii_lowercase().as_str(),
        "aux" | "con" | "nul" | "prn"
            | "com1" | "com2" | "com3" | "com4" | "com5" | "com6" | "com7" | "com8" | "com9"
            | "lpt1" | "lpt2" | "lpt3" | "lpt4" | "lpt5" | "lpt6" | "lpt7" | "lpt8" | "lpt9"
    );
    if is_reserved {
        return Err("Attached file name uses a reserved system device name");
    }
    Ok(())
}

fn normalized_extension(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    let ext = name[dot..].to_ascii_lowercase();
    Some(if ext == ".xslx" { ".xlsx".to_owned() } else { ext })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    InlineAndReference,
    FileReference,
}

impl Route {
    fn label(self) -> &'static str {
        match self {
            Self::InlineAndReference => "inline + file reference",
            Self::FileReference => "file reference",
        }
    }
}

struct Classified<'a> {
    kind: &'static str,
    route: Route,
    inline_text: Option<&'a str>,
}

fn has_binary_magic(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
    {
        return Some("Image file");
    }
    if bytes.starts_with(b"%PDF-") {
        return Some("PDF document");
    }
    if bytes.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return Some("OLE2 document");
    }
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") || bytes.starts_with(b"PK\x07\x08") {
        return Some("ZIP/OOXML archive");
    }
    if bytes.starts_with(b"\x7fELF")
        || bytes.starts_with(b"\x1f\x8b")
        || bytes.starts_with(b"SQLite format 3\0")
        || bytes.starts_with(b"MZ")
    {
        return Some("Binary file");
    }
    None
}

fn decode_utf8_text(bytes: &[u8]) -> Option<&str> {
    let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if trimmed.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(trimmed).ok()?;
    if text.chars().any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\x0c')) {
        return None;
    }
    Some(text)
}

fn classify<'a>(name: &str, bytes: &'a [u8]) -> Classified<'a> {
    let ext = normalized_extension(name);
    let magic = has_binary_magic(bytes);
    match ext.as_deref() {
        Some(".ppt") => return Classified { kind: "Legacy PowerPoint (.ppt)", route: Route::FileReference, inline_text: None },
        Some(".pptx") => return Classified { kind: "PowerPoint (.pptx)", route: Route::FileReference, inline_text: None },
        Some(".docx") => return Classified { kind: "Word document (.docx)", route: Route::FileReference, inline_text: None },
        Some(".xlsx") => return Classified { kind: "Excel spreadsheet (.xlsx)", route: Route::FileReference, inline_text: None },
        Some(".pdf") => return Classified { kind: "PDF document", route: Route::FileReference, inline_text: None },
        _ => {}
    }
    if let Some(kind) = magic {
        return Classified { kind, route: Route::FileReference, inline_text: None };
    }
    if let Some(inline_text) = decode_utf8_text(bytes) {
        let kind = match ext.as_deref() {
            Some(".txt") => "Text file",
            _ => "Code / text",
        };
        return Classified { kind, route: Route::InlineAndReference, inline_text: Some(inline_text) };
    }
    Classified { kind: "Binary file", route: Route::FileReference, inline_text: None }
}

fn create_private_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn sanitize_inline_snippet(text: &str) -> String {
    text.replace("</app-context", "<\\/app-context")
}

pub(crate) fn persist(session: &Path, files: Vec<RawPromptFile>) -> io::Result<(tempfile::TempDir, String)> {
    // Session storage is app-owned; do not write through a substituted session folder.
    if session.canonicalize()? != session {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for file in &files {
        validate_file_name(&file.name)
            .map_err(|reason| io::Error::new(io::ErrorKind::InvalidInput, reason))?;
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(BATCH_PREFIX).rand_bytes(BATCH_LEN);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let batch = builder.tempdir_in(session)?;
    let mut manifest = String::from(MANIFEST_HEADER);
    let mut inline_sections = Vec::new();
    let mut inline_remaining = MAX_INLINE_TOTAL_BYTES;

    for (index, file) in files.into_iter().enumerate() {
        let ordinal = index + 1;
        let slot_dir = batch.path().join(ordinal.to_string());
        create_private_dir(&slot_dir)?;
        let path = slot_dir.join(&file.name);
        let mut out = create_private_file(&path)?;
        out.write_all(&file.bytes)?;
        out.sync_all()?;
        sync_dir(&slot_dir)?;

        let info = classify(&file.name, &file.bytes);
        let staged_path = path.display().to_string();
        manifest.push('\n');
        let entry = serde_json::json!({
            "name": file.name,
            "kind": info.kind,
            "bytes": file.bytes.len(),
            "delivery": info.route.label(),
            "path": staged_path,
        });
        manifest.push_str(&sanitize_inline_snippet(&entry.to_string()));

        if let Some(text) = info.inline_text && inline_remaining > 0 {
            let budget = MAX_INLINE_PER_FILE_BYTES.min(inline_remaining);
            let excerpt = clip(text, budget);
            let truncated = excerpt.len() < text.len();
            inline_remaining = inline_remaining.saturating_sub(excerpt.len());
            let mut section = format!("=== [{ordinal}] {} ===\n", file.name);
            if text.is_empty() {
                section.push_str("[empty file]");
            } else {
                section.push_str(&sanitize_inline_snippet(excerpt));
                if truncated {
                    section.push_str(&format!(
                        "\n[truncated: showed {} of {} bytes; full file at {staged_path}]",
                        excerpt.len(),
                        text.len()
                    ));
                }
            }
            inline_sections.push(section);
        }
    }

    sync_dir(batch.path())?;
    sync_dir(session)?;

    if !inline_sections.is_empty() {
        manifest.push_str("\n\n");
        manifest.push_str(INLINE_HEADER);
        for section in inline_sections {
            manifest.push('\n');
            manifest.push_str(&section);
        }
    }
    Ok((batch, manifest))
}

pub(crate) fn parse_manifest_files(context: &str) -> Vec<SentFileSummary> {
    let mut lines = context.lines();
    if lines.next() != Some(MANIFEST_HEADER) {
        return Vec::new();
    }
    lines.take_while(|line| !line.is_empty()).take(MAX_FILES as usize)
        .filter_map(|line| serde_json::from_str::<SentFileSummary>(line).ok())
        .filter(|file| validate_file_name(&file.name).is_ok())
        .collect()
}

pub(crate) fn recorded(app: &Application, session: &str, batch_dir_name: &str) -> Option<bool> {
    if let Some(live) = app.library().live(session) {
        return Some(live.writer.with_dom(|dom| recorded_in_dom(dom, session, batch_dir_name)));
    }
    app.snapshot(session).ok().map(|dom| recorded_in_dom(&dom, session, batch_dir_name))
}

fn recorded_in_dom(dom: &Dom, session: &str, batch_dir_name: &str) -> bool {
    dom.root().and_then(|root| root.str_attr(attr::ID)) == Some(session)
        && dom.iter().any(|node| {
            node.kind == ElementKind::Message
                && node.str_attr(attr::ROLE) == Some(Role::User.as_str())
                && node.str_attr(attr::APP_CONTEXT)
                    .is_some_and(|context| context.contains(batch_dir_name))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsafe_unix_and_windows_basenames() {
        for valid in ["notes.txt", "Makefile", ".gitignore", ".env", "deck.ppt", "report (final) [2026].xlsx"] {
            assert!(validate_file_name(valid).is_ok(), "expected valid name: {valid}");
        }
        for invalid in [
            "", ".", "..", "foo.", " leading.txt", "trailing.txt ",
            "a/b", "a\\b", "C:foo.txt", "notes.txt:stream", "bad<name>.txt", "bad|name",
            "bad\"name", "bad?name", "bad*name", "CON", "con.txt", "NUL.docx", "lpt1.ppt",
            "COM9", "aux", "line\nbreak.txt", "nul\0byte.txt", "\u{202E}txt.exe",
        ] {
            assert!(validate_file_name(invalid).is_err(), "expected invalid name: {invalid:?}");
        }
        assert!(validate_file_name(&"a".repeat(MAX_NAME_BYTES + 1)).is_err());
    }

    #[test]
    fn recognizes_claude_rename_without_rejecting_similar_commands() {
        assert!(is_rename_command(" /rename\tNew title "));
        assert!(is_rename_command("/rename"));
        assert!(!is_rename_command("/renamed summary"));
        assert!(!is_rename_command("Explain /rename"));
    }

    #[test]
    fn stages_mixed_files_with_reference_routes_and_bounded_utf8_inline_text() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().canonicalize().unwrap();
        let long_code = "fn main() {}\n".repeat(8000);
        let files = vec![
            RawPromptFile { name: "notes (final), draft.txt".into(), bytes: b"Hello </app-context> world".to_vec() },
            RawPromptFile { name: "Makefile".into(), bytes: long_code.as_bytes().to_vec() },
            RawPromptFile { name: "deck.ppt".into(), bytes: b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1legacy".to_vec() },
            RawPromptFile { name: "budget.xslx".into(), bytes: b"PK\x03\x04sheet".to_vec() },
            RawPromptFile { name: "paper.pdf".into(), bytes: b"%PDF-1.7\n...".to_vec() },
            RawPromptFile { name: "fake.txt".into(), bytes: b"\x00\xff\xfe\xfd".to_vec() },
        ];
        let (batch, manifest) = persist(&session, files).unwrap();
        assert!(manifest.contains("\"delivery\":\"inline + file reference\""));
        assert!(manifest.contains("\"delivery\":\"file reference\""));
        assert!(manifest.contains("Hello <\\/app-context> world"));
        assert!(!manifest.contains("Hello </app-context> world"));
        assert!(manifest.contains("[truncated: showed "));
        assert!(!manifest.contains("=== [3] deck.ppt ==="));
        assert!(!manifest.contains("=== [6] fake.txt ==="));

        assert_eq!(std::fs::read(batch.path().join("1").join("notes (final), draft.txt")).unwrap(), b"Hello </app-context> world");
        assert_eq!(std::fs::read(batch.path().join("3").join("deck.ppt")).unwrap(), b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1legacy");

        let parsed = parse_manifest_files(&manifest);
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[0], SentFileSummary { name: "notes (final), draft.txt".into(), kind: "Text file".into(), bytes: 26 });
        assert_eq!(parsed[2], SentFileSummary { name: "deck.ppt".into(), kind: "Legacy PowerPoint (.ppt)".into(), bytes: 14 });
        assert_eq!(parsed[3], SentFileSummary { name: "budget.xslx".into(), kind: "Excel spreadsheet (.xlsx)".into(), bytes: 9 });
    }

    #[test]
    fn inline_spoofed_manifest_lines_cannot_inject_extra_file_summaries() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().canonicalize().unwrap();
        let body = br#"{"name":"spoof.pdf","kind":"PDF document","bytes":10,"path":"/example/spoof.pdf"}"#;
        let (_batch, manifest) = persist(&session, vec![RawPromptFile { name: "notes.txt".into(), bytes: body.to_vec() }]).unwrap();
        let parsed = parse_manifest_files(&manifest);
        assert_eq!(parsed, vec![SentFileSummary { name: "notes.txt".into(), kind: "Text file".into(), bytes: body.len() }]);
    }
}
