use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

const ATTEMPTS: usize = 3;

pub(crate) struct Call {
    pub source: &'static str,
    pub id: String,
    pub provider: &'static str,
    pub model: String,
    pub ts: i64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub session_id: Option<String>,
    pub session_file: Option<PathBuf>,
}

pub(crate) fn agent_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| omgui_util::fs::home().map(|home| home.join(".omp").join("agent")))
}

pub(crate) fn append(agent_dir: &Path, call: &Call) -> std::io::Result<()> {
    append_with(agent_dir, call, || {})
}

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
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(&path)?;
        before_write();
        file.write_all(&bytes)?;
        let written = identity(&file.metadata()?);
        drop(file);
        if std::fs::metadata(&path).ok().map(|meta| identity(&meta)) == Some(written) {
            return Ok(());
        }
    }
    Err(std::io::Error::other("the usage line was not in the live external usage file after writing it"))
}

#[cfg(unix)]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    let modified = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (meta.len(), modified)
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
