use crate::kit::usage::{Record, Reporter, Tokens};
use omgui_util::time::parse_iso_ms;
use serde_json::Value as Json;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

// Rollouts can contain large tool results and attachments. Usage and terminal
// records are small; do not buffer arbitrary transcript payloads.
const MAX_LINE: usize = 64 * 1024;
const FLUSH_POLL: Duration = Duration::from_millis(50);
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

pub(super) struct Rollout {
    reporter: Reporter,
    thread: String,
    provider: String,
    path: PathBuf,
    reader: Option<BufReader<File>>,
    line: Vec<u8>,
    discarding: bool,
}

impl Rollout {
    pub fn attach(reporter: Reporter, opened: &Json, thread: &str, fresh: bool) -> Option<Self> {
        let provider = opened.get("modelProvider")?.as_str()?;
        // Munch already records the model responses for its managed provider.
        if provider == "munch_chatgpt" { return None }
        let path = Path::new(opened.pointer("/thread/path")?.as_str()?);
        if !path.is_absolute() || path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") { return None }
        let reader = match open(path, true) {
            Ok(reader) => Some(reader),
            // A newly created thread can defer creating the rollout to the first prompt.
            Err(error) if fresh && error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        Some(Self { reporter, thread: thread.to_owned(), provider: provider.to_owned(), path: path.to_path_buf(),
            reader, line: Vec::new(), discarding: false })
    }

    pub fn follow(mut self) -> mpsc::UnboundedSender<String> {
        let (send, mut turns) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(turn) = turns.recv().await {
                // Core flushes the rollout at terminal delivery, but a success
                // notification can race the writer. The terminal row is the barrier.
                let until = tokio::time::Instant::now() + FLUSH_LIMIT;
                loop {
                    match self.scan(&turn) {
                        Ok(true) => break,
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(%error, "could not read live Codex usage");
                            return;
                        }
                    }
                    if tokio::time::Instant::now() >= until { break }
                    tokio::time::sleep(FLUSH_POLL).await;
                }
            }
        });
        send
    }

    fn scan(&mut self, turn: &str) -> io::Result<bool> {
        if self.reader.is_none() {
            match open(&self.path, false) {
                Ok(reader) => self.reader = Some(reader),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        let reader = self.reader.as_mut().expect("rollout reader was opened above");
        while next_line(reader, &mut self.line, &mut self.discarding)? {
            let line = std::str::from_utf8(&self.line).unwrap_or_default();
            let is_usage = line.contains("\"token_usage_record\"");
            let is_terminal = line.contains("\"task_complete\"") || line.contains("\"turn_complete\"") || line.contains("\"turn_aborted\"");
            let row = (is_usage || is_terminal).then(|| serde_json::from_str::<Json>(line).ok()).flatten();
            self.line.clear();
            let Some(row) = row else { continue };
            let payload = &row["payload"];
            match row["type"].as_str() {
                Some("token_usage_record") if payload["thread_id"] == self.thread.as_str() && payload["turn_id"] == turn => {
                    if let Some(record) = response(&row, &self.provider) { self.reporter.record(record); }
                }
                Some("event_msg") if is_terminal && payload["turn_id"] == turn
                    && matches!(payload["type"].as_str(), Some("task_complete" | "turn_complete" | "turn_aborted")) => return Ok(true),
                _ => {}
            }
        }
        Ok(false)
    }
}

fn open(path: &Path, from_end: bool) -> io::Result<BufReader<File>> {
    if !fs::metadata(path)?.is_file() { return Err(io::Error::other("the Codex rollout is not a regular file")) }
    let mut file = File::open(path)?;
    if from_end { file.seek(SeekFrom::End(0))?; }
    Ok(BufReader::new(file))
}

fn next_line(reader: &mut impl BufRead, line: &mut Vec<u8>, discarding: &mut bool) -> io::Result<bool> {
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() { return Ok(false) }
        let eol = buf.iter().position(|&byte| byte == b'\n');
        let end = eol.map_or(buf.len(), |pos| pos + 1);
        if !*discarding {
            if line.len() + end <= MAX_LINE {
                line.extend_from_slice(&buf[..end]);
            } else {
                line.clear();
                *discarding = true;
            }
        }
        reader.consume(end);
        if eol.is_some() && !std::mem::take(discarding) { return Ok(true) }
    }
}

fn response<'a>(row: &'a Json, provider: &'a str) -> Option<Record<'a>> {
    // token_usage_record.usage is exactly one provider response. Do not use
    // turn_token_usage / thread_token_usage or thread/tokenUsage/updated.
    let payload = &row["payload"];
    let usage = &payload["usage"];
    let cache_read = usage["cached_input_tokens"].as_u64()?;
    let cache_write = usage.get("cache_write_input_tokens").map_or(Some(0), Json::as_u64)?;
    Some(Record {
        id: payload["response_id"].as_str()?, provider, model: payload["model"].as_str()?,
        ts: parse_iso_ms(row["timestamp"].as_str()?)?,
        tokens: Tokens {
            input: usage["input_tokens"].as_u64()?.checked_sub(cache_read)?.checked_sub(cache_write)?,
            output: usage["output_tokens"].as_u64()?, cache_read, cache_write,
        },
    })
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
