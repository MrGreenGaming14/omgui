use super::mapper::{UUID_ATTR, confirmed_message};
use omgui_contracts::harness::SessionConfig;
use omgui_core::{Dom, ElementKind, attr};
use serde_json::Value;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use uuid::Uuid;

const TAIL_BYTES: u64 = 2 * 1024 * 1024;
const WIDE_TAIL_BYTES: u64 = 32 * 1024 * 1024;
const STOP: &str = "[Request interrupted by user]";
const TOOL_STOP: &str = "[Request interrupted by user for tool use]";
const DENIAL: &str = "The user doesn't want to proceed with this tool use.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Row {
    Message,
    FailedReply,
    Stop,
    ToolStop,
    ToolDenial,
}

#[derive(Default)]
pub(super) struct Audit {
    anchored: bool,
    pub(super) unseen: bool,
    pub(super) failed_reply: bool,
    pub(super) interrupted: bool,
    pub(super) trim: Option<String>,
}

pub(super) async fn audit(config: &SessionConfig, dom: &Dom, resume_at: Option<&str>) -> Audit {
    let Some(id) = dom
        .root()
        .and_then(|root| root.str_attr(attr::NATIVE_ID))
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Audit::default();
    };
    let Some(path) = native_path(config, id, Artifact::Transcript).await else {
        return Audit::default();
    };
    let known = dom
        .iter()
        .filter(|node| confirmed_message(node))
        .flat_map(|node| match node.kind {
            // Local turns repeat their opening UUID. A pending opening must
            // not become a known native record through its parent.
            ElementKind::Turn if dom.children(node.id).any(|child| child.is_user_message() && child.str_attr(attr::ID) == node.str_attr(attr::ID)
                && !confirmed_message(child)) => [None, None],
            ElementKind::Turn | ElementKind::Message => [node.str_attr(attr::ID), node.str_attr(UUID_ATTR)],
            ElementKind::Call | ElementKind::Result => [node.str_attr(UUID_ATTR), None],
            _ => [None, None],
        })
        .flatten()
        .collect();
    let Some((tail, clipped)) = read_tail(&path, TAIL_BYTES).await else {
        return Audit::default();
    };
    let audit = scan(&tail, clipped, id, &known, resume_at);
    if clipped && !known.is_empty() && !audit.anchored {
        return read_tail(&path, WIDE_TAIL_BYTES)
            .await
            .map_or_else(Audit::default, |(tail, clipped)| scan(&tail, clipped, id, &known, resume_at));
    }
    audit
}

#[derive(Clone, Copy)]
pub(super) enum Artifact {
    Transcript,
    Subagents,
}

impl Artifact {
    pub(super) fn resolve(self, expected: PathBuf) -> Option<PathBuf> {
        let actual = expected.canonicalize().ok()?;
        if actual != expected { return None }
        let metadata = std::fs::symlink_metadata(&actual).ok()?;
        let valid = match self {
            Self::Transcript => metadata.is_file(),
            Self::Subagents => metadata.is_dir(),
        };
        valid.then_some(actual)
    }
}

pub(super) async fn native_path(config: &SessionConfig, id: Uuid, artifact: Artifact) -> Option<PathBuf> {
    let env = |key| {
        config
            .env
            .get(key)
            .map(OsString::from)
            .or_else(|| std::env::var_os(key))
            .filter(|value| !value.is_empty())
    };
    let cwd = tokio::fs::canonicalize(&config.cwd).await.ok()?;
    #[cfg(windows)]
    let cwd = omgui_util::fs::simplify(&cwd);
    let config_dir = env("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| {
        let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = env(home_key).map(PathBuf::from).or_else(omgui_util::fs::home)?;
        Some(home.join(".claude"))
    })?;
    let config_root = cwd.join(config_dir);
    let project: String = cwd
        .to_string_lossy()
        .encode_utf16()
        .map(|ch| u8::try_from(ch).ok().filter(u8::is_ascii_alphanumeric).map_or('-', char::from))
        .collect();
    let relative = match artifact {
        Artifact::Transcript => PathBuf::from(format!("{id}.jsonl")),
        Artifact::Subagents => PathBuf::from(id.to_string()).join("subagents"),
    };
    tokio::task::spawn_blocking(move || {
        // Configured roots may themselves be aliases. All descendants must resolve in place.
        let projects = config_root.join("projects").canonicalize().ok()?;
        let direct = projects.join(project).join(&relative);
        if let Some(path) = artifact.resolve(direct) { return Some(path) }
        let mut found = None;
        for entry in std::fs::read_dir(projects).ok()? {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() { continue }
            if let Some(candidate) = artifact.resolve(entry.path().join(&relative)) {
                if found.is_some() { return None }
                found = Some(candidate);
            }
        }
        found
    }).await.ok()?
}

async fn read_tail(path: &Path, limit: u64) -> Option<(Vec<u8>, bool)> {
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let before = file.metadata().await.ok()?;
    if !before.is_file() {
        return None;
    }
    let length = before.len().min(limit);
    let offset = before.len() - length;
    // Retain the first line when the byte limit happens to fall on a line boundary.
    let start = offset.saturating_sub(1);
    file.seek(std::io::SeekFrom::Start(start)).await.ok()?;
    let mut tail = vec![0; (before.len() - start) as usize];
    file.read_exact(&mut tail).await.ok()?;
    let after = tokio::fs::metadata(path).await.ok()?;
    if !same_snapshot(&before, &after) {
        return None;
    }
    Some((tail, offset > 0))
}

fn same_snapshot(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino(), before.ctime(), before.ctime_nsec()) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()) {
            return false;
        }
    }
    before.len() == after.len() && before.modified().ok().zip(after.modified().ok()).is_some_and(|(a, b)| a == b)
}

fn scan(tail: &[u8], clipped: bool, id: Uuid, known: &HashSet<&str>, mut resume_at: Option<&str>) -> Audit {
    let mut audit = Audit::default();
    if !tail.ends_with(b"\n") {
        return audit;
    }
    // A byte-limited read can start midway through a native record.
    let lines = if clipped {
        tail.splitn(2, |&byte| byte == b'\n').nth(1).unwrap_or_default()
    } else {
        tail
    };
    let mut trailing = true;
    let mut tool_stop = false;
    let mut trimmed = false;
    let mut unseen = false;
    for row in lines
        .rsplit(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
    {
        if row["isSidechain"] == true
            || row["isMeta"] == true
            || row["isCompactSummary"] == true
            || row["sessionId"].as_str().is_some_and(|session| Uuid::parse_str(session).ok() != Some(id))
        {
            continue;
        }
        // Rewind leaves its discarded branch in the native JSONL. Claude's cutoff
        // defines the history to audit, even when newer rows belong to the old branch.
        if let Some(cursor) = resume_at {
            if row["uuid"] != cursor {
                continue;
            }
            resume_at = None;
        }
        let Some((uuid, kind)) = row["uuid"].as_str().zip(classify(&row)) else {
            continue;
        };
        if trailing {
            match kind {
                Row::Stop | Row::ToolStop => {
                    audit.interrupted = true;
                    tool_stop |= kind == Row::ToolStop;
                    trimmed = true;
                    continue;
                }
                Row::ToolDenial if tool_stop => {
                    trimmed = true;
                    continue;
                }
                _ => {
                    audit.failed_reply = kind == Row::FailedReply && !audit.interrupted;
                    audit.trim = (kind == Row::Message && trimmed).then(|| uuid.to_string());
                    trailing = false;
                }
            }
        }
        if matches!(kind, Row::FailedReply | Row::Stop | Row::ToolStop) {
            continue;
        }
        if known.contains(uuid) {
            audit.anchored = true;
            audit.unseen = unseen;
            break;
        }
        unseen = true;
    }
    audit
}

fn stop_kind(text: &str) -> Option<Row> {
    match text {
        STOP => Some(Row::Stop),
        TOOL_STOP => Some(Row::ToolStop),
        _ => None,
    }
}

fn classify(row: &Value) -> Option<Row> {
    let message = &row["message"];
    let content = &message["content"];
    match row["type"].as_str()? {
        "assistant" if message["model"] == "<synthetic>" => Some(Row::FailedReply),
        "assistant" if !content.is_null() => Some(Row::Message),
        "user" if content.is_string() => Some(content.as_str().and_then(stop_kind).unwrap_or(Row::Message)),
        "user" => {
            let blocks = content.as_array()?;
            let stop_block = |block: &Value| {
                if block["type"] == "text" {
                    block["text"].as_str().and_then(stop_kind)
                } else {
                    None
                }
            };
            if !blocks.is_empty() && blocks.iter().all(|block| stop_block(block).is_some()) {
                let tool_stop = blocks.iter().any(|block| stop_block(block) == Some(Row::ToolStop));
                return Some(if tool_stop { Row::ToolStop } else { Row::Stop });
            }
            let denial = !blocks.is_empty()
                && blocks.iter().all(|block| {
                    block["type"] == "tool_result" && block["is_error"] == true && block["content"].as_str().is_some_and(|text| text.starts_with(DENIAL))
                });
            Some(if denial { Row::ToolDenial } else { Row::Message })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn configured_root_alias_allows_unique_native_project_and_skips_linked_projects() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let mut config = SessionConfig { cwd: cwd.clone(), ..Default::default() };
        config.env.insert("CLAUDE_CONFIG_DIR".into(), "alias".into());
        let projects = cwd.join("relocated-projects");
        std::fs::create_dir(&projects).unwrap();
        std::fs::create_dir(cwd.join("config")).unwrap();
        symlink(&projects, cwd.join("config/projects")).unwrap();
        symlink(cwd.join("config"), cwd.join("alias")).unwrap();
        let id = Uuid::new_v4();
        let file = format!("{id}.jsonl");
        let other = cwd.join("outside");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join(&file), "").unwrap();
        symlink(other, projects.join("linked")).unwrap();
        assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
        let project = projects.join("long-name-alias");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join(&file), "").unwrap();
        assert_eq!(native_path(&config, id, Artifact::Transcript).await, Some(project.join(&file)));
        let duplicate = projects.join("second-alias");
        std::fs::create_dir(&duplicate).unwrap();
        std::fs::write(duplicate.join(file), "").unwrap();
        assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
    }

    #[tokio::test]
    async fn resume_audit_accepts_a_line_at_the_read_boundary_and_skips_a_partial_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript.jsonl");
        let earlier = b"{\"type\":\"summary\"}\n";
        let recent = b"{\"type\":\"user\",\"uuid\":\"known\",\"message\":{\"content\":\"hi\"}}\n\
                       {\"type\":\"assistant\",\"uuid\":\"extra\",\"message\":{\"content\":\"reply\"}}\n";
        let id = Uuid::new_v4();
        let known = HashSet::from(["known"]);
        let content = [earlier.as_slice(), recent.as_slice()].concat();
        tokio::fs::write(&path, &content).await.unwrap();
        for length in [recent.len(), recent.len() + 1] {
            let (tail, clipped) = read_tail(&path, length as u64).await.unwrap();
            let audit = scan(&tail, clipped, id, &known, None);
            assert!(audit.anchored && audit.unseen);
        }

        let (tail, clipped) = read_tail(&path, (recent.len() - 1) as u64).await.unwrap();
        let audit = scan(&tail, clipped, id, &known, None);
        assert!(!audit.anchored && !audit.unseen);

        let incomplete = [content.as_slice(), b"{\"type\":\"user\""].concat();
        tokio::fs::write(&path, incomplete).await.unwrap();
        let (tail, clipped) = read_tail(&path, TAIL_BYTES).await.unwrap();
        assert!(!scan(&tail, clipped, id, &known, None).unseen);
    }

    #[test]
    fn trailing_aborts_resume_at_the_last_kept_message() {
        use serde_json::json;
        let id = Uuid::new_v4();
        let session = id.to_string();
        let message = |uuid: &str| json!({"type":"user","uuid":uuid,"sessionId":session,"message":{"content":"hi"}});
        let stop = |kind: &str, uuid: &str| json!({"type":"user","uuid":uuid,"sessionId":session,"message":{"content":kind}});
        let denial = json!({"type":"user","uuid":"denial","sessionId":session,"message":{"content":[
            {"type":"tool_result","is_error":true,"content":DENIAL}
        ]}});
        let synthetic = json!({"type":"assistant","uuid":"failed","sessionId":session,"message":{"model":"<synthetic>","content":[]}});
        let known = HashSet::new();
        let trim = |rows: &[&Value]| {
            let tail: String = rows.iter().map(|row| format!("{row}\n")).collect();
            scan(tail.as_bytes(), false, id, &known, None).trim
        };
        assert_eq!(trim(&[&message("kept"), &stop(STOP, "stop")]).as_deref(), Some("kept"));
        assert_eq!(trim(&[&message("kept"), &denial, &stop(TOOL_STOP, "stop")]).as_deref(), Some("kept"));
        assert_eq!(trim(&[&stop(STOP, "stop")]), None);
        assert_eq!(trim(&[&message("kept"), &denial]), None);
        assert_eq!(trim(&[&message("kept"), &synthetic]), None);
    }
}
