//! Model usage for calls that never pass through OMP's provider layer, reported to TokenMunchers.
//!
//! TokenMunchers reads one JSON line per call from `<agent dir>/tokenmunchers/external-usage.jsonl`; it needs the
//! call's source, a stable id (it dedups on it), provider, model, finish time and token counters. The folder
//! belongs to the plugin, so this module writes only when it already exists and never creates it.

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

/// How many times a line is written when TokenMunchers claims the file between our open and our write.
const ATTEMPTS: usize = 3;

/// One model call made outside OMP.
pub(crate) struct Call {
    /// Short lowercase tool name, e.g. `agy`.
    pub source: &'static str,
    /// The call's unique id within `source`; reusing one means the same call.
    pub id: String,
    pub provider: &'static str,
    pub model: String,
    /// Milliseconds since the epoch, when the call finished.
    pub ts: i64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// The OMP session that ran the call, when it belongs to one.
    pub session_id: Option<String>,
    /// That session's OMP session file; TokenMunchers reads it locally and never uploads it.
    pub session_file: Option<PathBuf>,
}

/// The OMP agent folder, honoring the same override as OMP itself.
pub(crate) fn agent_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| omgui_util::fs::home().map(|home| home.join(".omp").join("agent")))
}

/// Appends one line to TokenMunchers' external usage file, if the plugin's folder exists.
/// A call without any tokens is skipped, as TokenMunchers would drop it anyway.
pub(crate) fn append(agent_dir: &Path, call: &Call) -> std::io::Result<()> {
    append_with(agent_dir, call, || {})
}

/// [`append`] with a hook between opening the live file and writing the line, for the claim race.
pub(crate) fn append_with(agent_dir: &Path, call: &Call, mut before_write: impl FnMut()) -> std::io::Result<()> {
    if call.input == 0 && call.output == 0 && call.cache_read == 0 {
        return Ok(());
    }
    let dir = agent_dir.join("tokenmunchers");
    if !dir.is_dir() {
        return Ok(());
    }
    let mut line = json!({
        "v": 1,
        "source": call.source,
        "id": call.id,
        "provider": call.provider,
        "model": call.model,
        "ts": call.ts,
        "input_tokens": call.input,
        "output_tokens": call.output,
        "cache_read_tokens": call.cache_read,
    });
    if let Some(session_id) = &call.session_id {
        line["session_id"] = Value::from(session_id.as_str());
    }
    if let Some(session_file) = &call.session_file {
        line["session_file"] = Value::from(session_file.to_string_lossy().into_owned());
    }
    let mut bytes = serde_json::to_vec(&line).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let path = dir.join("external-usage.jsonl");
    for _ in 0..ATTEMPTS {
        // One append keeps the line whole even with another OMP process writing at the same time.
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(&path)?;
        before_write();
        file.write_all(&bytes)?;
        // TokenMunchers claims the file by renaming it; a line written to the claimed file is still read,
        // but it can lose the race to the claim's delete. Writing to whatever now sits at the path is safe:
        // the plugin dedups on source and id, and ids are stable.
        let written = identity(&file.metadata()?);
        drop(file);
        if std::fs::metadata(&path).ok().map(|meta| identity(&meta)) == Some(written) {
            return Ok(());
        }
    }
    Err(std::io::Error::other("the usage line was not in the live external usage file after writing it"))
}

/// What distinguishes the file we wrote to from a fresh one TokenMunchers created after claiming ours.
#[cfg(unix)]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// Windows file ids need unstable APIs on this toolchain, so size and modification time stand in; a
/// concurrent append between the two reads only costs a harmless duplicate line.
#[cfg(not(unix))]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    let modified = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (meta.len(), modified)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call() -> Call {
        Call { source: "agy", id: "conversation:1".into(), provider: "google-antigravity", model: "gemini".into(), ts: 1_700_000_000_000, input: 10, output: 2, cache_read: 3, session_id: None, session_file: None }
    }

    #[test]
    fn a_missing_tokenmunchers_folder_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), &call()).unwrap();
        assert!(!dir.path().join("tokenmunchers").exists());
    }

    #[test]
    fn a_call_without_tokens_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
        let empty = Call { input: 0, output: 0, cache_read: 0, ..call() };
        append(dir.path(), &empty).unwrap();
        assert!(!dir.path().join("tokenmunchers").join("external-usage.jsonl").exists());
    }

    #[test]
    fn a_file_claimed_between_open_and_write_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("tokenmunchers");
        std::fs::create_dir(&plugin).unwrap();
        let live = plugin.join("external-usage.jsonl");
        let claimed = plugin.join("external-usage.draining");
        let mut renamed = false;
        append_with(dir.path(), &call(), || {
            if !renamed {
                renamed = true;
                std::fs::rename(&live, &claimed).unwrap();
            }
        })
        .unwrap();
        assert!(renamed);
        let line_count = |path: &Path| std::fs::read_to_string(path).unwrap().lines().count();
        assert_eq!(line_count(&live), 1, "the retry writes to the file now at the live path");
        assert_eq!(line_count(&claimed), 1, "the first write went to the claimed file and is still read");
    }

    #[test]
    fn lines_append_and_carry_the_optional_session() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
        append(dir.path(), &call()).unwrap();
        let owned = Call { session_id: Some("session".into()), session_file: Some(PathBuf::from("sessions/one.jsonl")), ..call() };
        append(dir.path(), &owned).unwrap();
        let text = std::fs::read_to_string(dir.path().join("tokenmunchers").join("external-usage.jsonl")).unwrap();
        let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], json!({ "v": 1, "source": "agy", "id": "conversation:1", "provider": "google-antigravity", "model": "gemini", "ts": 1_700_000_000_000_i64, "input_tokens": 10, "output_tokens": 2, "cache_read_tokens": 3 }));
        assert_eq!(lines[1]["session_id"], "session");
        assert_eq!(lines[1]["session_file"], "sessions/one.jsonl");
    }
}
