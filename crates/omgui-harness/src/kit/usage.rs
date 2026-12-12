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
pub(crate) fn append_with(agent_dir: &Path, call: &Call, before_write: impl FnMut()) -> std::io::Result<()> {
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
    write_line(&dir, &line, before_write)
}

fn write_line(dir: &Path, line: &impl serde::Serialize, mut before_write: impl FnMut()) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(line).map_err(std::io::Error::other)?;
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

/// The spool uses the tool name as its source and deduplication namespace. This
/// does not implement munch's proposed generic ingest (tokenmunchers#18).
#[cfg(any(feature = "claude", feature = "codex", feature = "opencode"))]
pub(crate) struct Reporter {
    dir: PathBuf,
    source: &'static str,
    seen: std::collections::HashSet<String>,
}

#[cfg(any(feature = "claude", feature = "codex", feature = "opencode"))]
#[derive(Clone, Copy, serde::Serialize)]
pub(crate) struct Tokens {
    #[serde(rename = "input_tokens")]
    pub input: u64,
    #[serde(rename = "output_tokens")]
    pub output: u64,
    #[serde(rename = "cache_read_tokens")]
    pub cache_read: u64,
    #[serde(rename = "cache_write_tokens")]
    pub cache_write: u64,
}

#[cfg(any(feature = "claude", feature = "codex", feature = "opencode"))]
#[derive(serde::Serialize)]
pub(crate) struct Record<'a> {
    pub id: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub ts: i64,
    #[serde(flatten)]
    pub tokens: Tokens,
}

#[cfg(any(feature = "claude", feature = "codex", feature = "opencode"))]
impl Reporter {
    pub fn detect(enabled: bool, source: &'static str) -> Option<Self> {
        if !enabled { return None }
        Self::in_agent_dir(&agent_dir()?, source)
    }

    pub(crate) fn in_agent_dir(agent_dir: &Path, source: &'static str) -> Option<Self> {
        let dir = agent_dir.join("tokenmunchers");
        dir.is_dir().then(|| Self { dir, source, seen: Default::default() })
    }

    pub fn record(&mut self, record: Record<'_>) {
        let Tokens { input, output, cache_read, cache_write } = record.tokens;
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0
            || record.ts <= 0 || !label(record.id, 128, false) || !label(record.provider, 64, false)
            || !label(record.model, 128, true) || self.seen.contains(record.id)
        {
            return;
        }
        #[derive(serde::Serialize)]
        struct Line<'a> {
            v: u8,
            source: &'static str,
            #[serde(flatten)]
            record: &'a Record<'a>,
        }
        match write_line(&self.dir, &Line { v: 1, source: self.source, record: &record }, || {}) {
            Ok(()) => { self.seen.insert(record.id.to_owned()); }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(harness = self.source, %error, "could not append TokenMunchers usage"),
        }
    }
}

#[cfg(any(feature = "claude", feature = "codex", feature = "opencode"))]
fn label(value: &str, max_len: usize, model: bool) -> bool {
    value.len() <= max_len && value.as_bytes().get(1..3) != Some(b":/") && value.split('/').all(|part| {
        let start = if model { part.strip_prefix('@').unwrap_or(part) } else { part };
        start.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c) || model && b":@+".contains(&c))
    }) && (model || !value.contains('/'))
}

/// Munch's terminal routing points the provider's base URL at `/_tm/<capability>/<route>`.
/// Do not report these calls a second time, or log/serialize the capability.
#[cfg(any(feature = "claude", feature = "codex"))]
pub(crate) fn munch_route(env: &std::collections::BTreeMap<String, String>, key: &str) -> bool {
    fn is_route(value: &str) -> bool {
        value.split_once("://").and_then(|(_, url)| url.split_once('/')).is_some_and(|(_, path)| path.starts_with("_tm/"))
    }
    env.get(key).map_or_else(|| std::env::var(key).is_ok_and(|url| is_route(&url)), |url| is_route(url))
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
#[path = "usage_tests.rs"]
mod tests;
