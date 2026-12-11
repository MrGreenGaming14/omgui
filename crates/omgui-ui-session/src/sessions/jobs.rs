//! Job nodes and on-demand copying of retained command output.

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use iced::{Task, clipboard};
use omgui_bus::SessionId;
use omgui_core::{ElementKind, JobKind, JobStatus, Node, NodeId, attr, schema::native_attr};
use omgui_ui_core::app::{App, Message};

use super::{Session, State, StateAccess as _};

pub fn job_kind(node: &Node) -> Option<JobKind> { (node.kind == ElementKind::Job).then(|| node.str_attr(attr::KIND).and_then(JobKind::parse)).flatten() }

pub fn job_status(node: &Node) -> JobStatus { node.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Running) }

pub fn job_label(node: &Node) -> &str {
    [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|a| node.str_attr(a)).unwrap_or_else(|| job_kind(node).map_or("job", JobKind::as_str))
}

enum ShellOutput<'a> {
    Inline(&'a str),
    Artifact(&'a str),
}

fn canonical_spill_id(id: &str) -> bool {
    matches!(id.as_bytes(), [b'0']) || matches!(id.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
}

fn retained_output(node: &Node) -> Result<ShellOutput<'_>, &'static str> {
    if node.kind != ElementKind::Result {
        if job_kind(node) != Some(JobKind::Shell) {
            return Err("This item is not command output");
        }
        if job_status(node) == JobStatus::Running {
            return Err("The command is still running");
        }
    }
    if let Some(value) = node.attr(native_attr::OMP_OUTPUT_ARTIFACT) {
        return value.as_str().filter(|id| canonical_spill_id(id)).map(ShellOutput::Artifact)
            .ok_or("Invalid OMP output artifact ID");
    }
    // Legacy journals recorded result previews and streamed job text without this attribute.
    if !node.text.is_empty() && node.bool_attr(attr::TRUNCATED) == Some(false) {
        Ok(ShellOutput::Inline(&node.text))
    } else {
        Err("Complete command output is unavailable")
    }
}

/// Whether the preview can offer a copy action, without cloning output or touching the filesystem.
pub fn can_copy_shell_output(node: &Node, preview_clipped: bool) -> bool {
    match retained_output(node) {
        Ok(ShellOutput::Artifact(_)) => true,
        Ok(ShellOutput::Inline(_)) => preview_clipped,
        Err(_) => false,
    }
}

fn session_output<'a>(sessions: &'a State, session: &SessionId, node: NodeId) -> Result<(&'a Session, ShellOutput<'a>), &'static str> {
    let session = sessions.get(session.as_str()).ok_or("The session is no longer open")?;
    if !session.is_local() {
        return Err("Full output can only be copied from a local session");
    }
    let node = session.dom.get(node).ok_or("The output is no longer in this session")?;
    Ok((session, retained_output(node)?))
}

/// Copy from the session and node that own the clicked preview, not the currently active session.
pub fn copy_shell_output(app: &mut App, session: &SessionId, node: NodeId) -> Task<Message> {
    let artifact = match session_output(app.sessions(), session, node) {
        Ok((_, ShellOutput::Inline(text))) => return clipboard::write(text.to_owned()),
        Ok((session, ShellOutput::Artifact(id))) => session_artifact(session, id),
        Err(reason) => Err(reason),
    };
    let artifact = match artifact {
        Ok(artifact) => artifact,
        Err(reason) => {
            app.notify(format!("Can't copy full output: {reason}"));
            return Task::none();
        }
    };
    Task::future(async move {
        tokio::task::spawn_blocking(move || artifact.read()).await.map_err(io::Error::other)?
    }).then(|result| match result {
        Ok(text) => clipboard::write(text),
        Err(error) => Task::done(Message::Notice(format!("Can't copy full output: {error}"))),
    })
}

struct Artifact {
    // Resolve the owning directory first; the derived session/local components must not redirect.
    base: PathBuf,
    relative: PathBuf,
}

fn session_artifact(session: &Session, id: &str) -> Result<Artifact, &'static str> {
    let root = session.dom.root().filter(|root| root.str_attr(attr::HARNESS) == Some(omgui_harness::omp::HARNESS))
        .ok_or("Output artifacts are only available in OMP sessions")?;
    let path = root.str_attr(native_attr::OMP_SESSION_FILE).ok_or("This OMP session has no recorded session file")?;
    let session_file = Path::new(path);
    if path.contains('\0') || !absolute_local(session_file) || session_file.extension().is_none_or(|ext| ext != "jsonl") {
        return Err("Invalid OMP session file path");
    }
    let base = session_file.parent().ok_or("Invalid OMP session file path")?.to_owned();
    let relative = Path::new(session_file.file_stem().ok_or("Invalid OMP session file path")?).join("local");
    #[cfg(windows)]
    let (base, relative) = windows_spill_root(base, relative, root)?;
    Ok(Artifact { base, relative: relative.join(format!("{id}.log")) })
}

fn absolute_local(path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let mut components = path.components();
        if !matches!(components.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
            return false;
        }
        return components.all(|part| match part {
            Component::Normal(name) => name.to_str().is_some_and(|name| {
                !name.ends_with(['.', ' ']) && !name.chars().any(|ch| ch.is_control() || r#"<>:"/\|?*"#.contains(ch))
            }),
            Component::RootDir => true,
            _ => false,
        });
    }
    #[cfg(not(windows))]
    true
}

#[cfg(windows)]
fn windows_spill_root(base: PathBuf, relative: PathBuf, root: &Node) -> Result<(PathBuf, PathBuf), &'static str> {
    use std::os::windows::ffi::OsStrExt as _;

    // OMP's resolveLocalRoot measures UTF-16 code units before shortening the path.
    let candidate = base.join(&relative);
    if !absolute_local(&candidate) {
        return Err("Invalid OMP artifact directory");
    }
    if candidate.as_os_str().encode_wide().count() < 180 {
        return Ok((base, relative));
    }
    // Use OMP's native ID, not the GUI's session ID. Do not guess the shared "session" fallback
    // or alias malformed IDs by replacing their unsafe characters.
    let id = root.str_attr(attr::NATIVE_ID).filter(|id| {
        !id.is_empty() && !id.ends_with('.') && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    }).ok_or("Invalid OMP native session ID for the Windows output directory")?;
    let temp = ["TEMP", "TMP"].into_iter().find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
        .map(PathBuf::from).or_else(|| ["SystemRoot", "windir"].into_iter()
            .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
            .map(|root| PathBuf::from(root).join("temp")));
    let temp = temp.filter(|path| absolute_local(path)).ok_or("Invalid Windows temporary directory for OMP output")?;
    Ok((temp, Path::new("omp-local").join(id)))
}

impl Artifact {
    fn read(self) -> io::Result<String> {
        let base = fs::canonicalize(self.base)?;
        let path = base.join(self.relative);
        let entry = fs::symlink_metadata(&path)?;
        if !entry.is_file() || fs::canonicalize(&path)? != path {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Expected a regular OMP spill file inside its session directory"));
        }

        let mut file = fs::File::open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "OMP spill is not a regular file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            if (opened.dev(), opened.ino()) != (entry.dev(), entry.ino()) || opened.nlink() != 1 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "OMP spill file was replaced or links to another file"));
            }
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Source;
    use omgui_core::{DomWriter, MemorySink, Value};

    fn output_session(id: &str, file: &Path, artifact: Option<&str>, text: &str) -> (Session, NodeId) {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from(id)), (attr::HARNESS, omgui_harness::omp::HARNESS.into()), (attr::NODE, "local".into()),
            (attr::CREATED, 1i64.into()), (native_attr::OMP_SESSION_FILE, file.to_str().unwrap().into()),
        ], "").unwrap();
        let mut attrs = vec![(attr::KIND, Value::from(JobKind::Shell)), (attr::STATUS, JobStatus::Done.into())];
        if let Some(id) = artifact {
            attrs.extend([(native_attr::OMP_OUTPUT_ARTIFACT, id.into()), (attr::TRUNCATED, true.into())]);
        } else {
            attrs.push((attr::TRUNCATED, false.into()));
        }
        let node = writer.insert(root, ElementKind::Job, attrs, text).unwrap();
        (Session::new(Source::Local, None, sink.dom()), node)
    }

    #[test]
    fn only_canonical_spills_offer_artifact_copy() {
        for id in ["0", "1", "4294967296"] {
            let (session, node) = output_session("s", Path::new("session.jsonl"), Some(id), "preview");
            assert!(can_copy_shell_output(session.dom.get(node).unwrap(), false), "{id}");
        }
        for id in ["", "00", "01", "-1", "+1", " 1", "../1", "１", "1.log", "local://1.log"] {
            let (session, node) = output_session("s", Path::new("session.jsonl"), Some(id), "preview");
            assert!(!can_copy_shell_output(session.dom.get(node).unwrap(), true), "{id}");
            assert!(retained_output(session.dom.get(node).unwrap()).is_err(), "{id}");
        }
    }

    #[test]
    fn copy_uses_requested_session_instead_of_active_session_with_same_node_id() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("one.jsonl");
        let text = "\nhead\t\r\ntail\n \n";
        let (one, node) = output_session("one", &file, Some("0"), "partial preview");
        let (two, other_node) = output_session("two", &temp.path().join("two.jsonl"), None, text);
        assert_eq!(node, other_node);
        let mut state = State::default();
        state.open.insert(SessionId::from("one"), one);
        state.open.insert(SessionId::from("two"), two);
        state.active = Some(SessionId::from("two"));

        let (session, ShellOutput::Artifact(id)) = session_output(&state, &SessionId::from("one"), node).unwrap() else { panic!("expected the spill"); };
        let artifact = || session_artifact(session, id).unwrap();
        assert_eq!(artifact().read().unwrap_err().kind(), io::ErrorKind::NotFound);
        let dir = temp.path().join("one").join("local");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("0.log"), text).unwrap();
        assert_eq!(artifact().read().unwrap(), text);
        let (_, ShellOutput::Inline(inline)) = session_output(&state, &SessionId::from("two"), node).unwrap() else { panic!("expected retained inline output"); };
        assert_eq!(inline, text);
        assert!(session_output(&state, &SessionId::from("missing"), node).is_err());

        state.get_mut("two").unwrap().source = Source::Copy { title: None };
        assert!(session_output(&state, &SessionId::from("two"), node).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn spill_rejects_symlinked_file_and_root_and_non_regular_file() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let (session, _) = output_session("s", &temp.path().join("session.jsonl"), Some("0"), "partial preview");
        let root = temp.path().join("session").join("local");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("0.log"), "outside").unwrap();
        let spill = root.join("0.log");
        let read = || session_artifact(&session, "0").unwrap().read();

        fs::create_dir(&spill).unwrap();
        assert_eq!(read().unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::remove_dir(&spill).unwrap();
        symlink(outside.join("0.log"), &spill).unwrap();
        assert_eq!(read().unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::remove_file(&spill).unwrap();
        fs::remove_dir(&root).unwrap();
        symlink(&outside, &root).unwrap();
        assert_eq!(read().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
