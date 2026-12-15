use crate::kit::usage::{self, Call};
use omgui_contracts_harness::{SessionConfig, UsageParent};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

const TERMINAL_STATUS: i64 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    pub thinking: u64,
}

impl Tokens {
    fn empty(self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0
    }
}

pub(crate) struct Recorder {
    conversations: PathBuf,
    cursor: PathBuf,
    agent_dir: Option<PathBuf>,
    parent: Option<UsageParent>,
    version: Option<String>,
    worker: Option<Worker>,
    worker_failed: bool,
    warned: HashSet<String>,
}

impl Recorder {
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, cursor, parent) = match config.delegated_access {
            Some(_) => {
                let private = config.private_dir.as_ref()?;
                (private.join("gemini").join(super::SETTINGS_FOLDER), private.join("usage-cursor.json"), config.usage_parent.clone())
            }
            None => (
                omgui_util::fs::home()?.join(".gemini").join("antigravity-cli"),
                omgui_util::fs::data_dir("omgui")?.join("antigravity-usage-cursor.json"),
                None,
            ),
        };
        Some(Self::at(app_data.join("conversations"), cursor, usage::agent_dir(), parent))
    }

    pub(crate) fn at(conversations: PathBuf, cursor: PathBuf, agent_dir: Option<PathBuf>, parent: Option<UsageParent>) -> Self {
        Self { conversations, cursor, agent_dir, parent, version: None, worker: None, worker_failed: false, warned: HashSet::new() }
    }

    pub(crate) fn set_version(&mut self, version: Option<&str>) {
        self.version = version.map(str::to_owned);
    }

    fn verified(&self) -> bool {
        self.version.as_deref().is_some_and(super::usage_verified)
    }

    fn worker(&mut self) -> Option<&Worker> {
        if self.worker.is_none() && !self.worker_failed {
            match Worker::start(self.cursor.clone()) {
                Some(worker) => self.worker = Some(worker),
                None => {
                    self.worker_failed = true;
                    tracing::warn!("Antigravity usage: couldn't start the usage worker, so its usage isn't reported");
                }
            }
        }
        self.worker.as_ref()
    }

    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| !id.is_empty()) else { return };
        if !self.verified() {
            self.warn(conversation, "the running agy version's token counters aren't verified, so its usage isn't reported");
            return;
        }
        let Some(agent_dir) = self.agent_dir.clone() else { return };
        if !agent_dir.join("tokenmunchers").is_dir() {
            return;
        }
        let db = self.conversations.join(format!("{conversation}.db"));
        if !db.is_file() {
            return;
        }
        let parent = self.parent.clone();
        let model = model.unwrap_or("antigravity").to_owned();
        let job = Job::Turn(Turn { conversation: conversation.to_owned(), db, agent_dir, model, ts: omgui_util::time::now_ms(), parent });
        let sent = self.worker().map(|worker| worker.tx.send(job));
        if matches!(sent, Some(Err(_))) {
            self.worker = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let Some(worker) = self.worker.as_ref() else { return };
        let (done, waited) = mpsc::channel();
        if worker.tx.send(Job::Flush(done)).is_ok() {
            let _ = waited.recv();
        }
    }

    fn warn(&mut self, conversation: &str, reason: &str) {
        if self.warned.insert(conversation.to_owned()) {
            tracing::warn!(conversation, "Antigravity usage: {reason}");
        }
    }
}

struct Worker {
    tx: Sender<Job>,
}

enum Job {
    Turn(Turn),
    #[cfg_attr(not(test), allow(dead_code))]
    Flush(Sender<()>),
}

struct Turn {
    conversation: String,
    db: PathBuf,
    agent_dir: PathBuf,
    model: String,
    ts: i64,
    parent: Option<UsageParent>,
}

impl Worker {
    fn start(cursor: PathBuf) -> Option<Self> {
        let (tx, jobs) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("omgui-antigravity-usage".into()).spawn(move || {
            let mut state = State { cursor_path: cursor, next: HashMap::new(), loaded: false, warned: HashSet::new() };
            while let Ok(job) = jobs.recv() {
                match job {
                    Job::Turn(turn) => state.report(turn),
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        spawned.ok().map(|_| Self { tx })
    }
}

struct State {
    cursor_path: PathBuf,
    next: HashMap<String, i64>,
    loaded: bool,
    warned: HashSet<String>,
}

impl State {
    fn report(&mut self, turn: Turn) {
        let after = self.cursor(&turn.conversation);
        let steps = match steps(&turn.db, after) {
            Ok(steps) => steps,
            Err(()) => {
                self.warn(&turn.conversation, "its conversation database doesn't look like agy 1.5.25's, so its usage isn't reported");
                return;
            }
        };
        let mut cursor = after;
        for step in steps {
            if step.status != TERMINAL_STATUS {
                break;
            }
            match step.usage {
                None | Some(Ok(None)) => cursor = step.idx,
                Some(Ok(Some(tokens))) if tokens.empty() => cursor = step.idx,
                Some(Ok(Some(tokens))) => {
                    let call = Call {
                        source: "agy",
                        id: format!("{}:{}", turn.conversation, step.idx),
                        provider: "google-antigravity",
                        model: turn.model.clone(),
                        ts: turn.ts,
                        input: tokens.input,
                        output: tokens.output,
                        cache_read: tokens.cache_read,
                        session_id: turn.parent.as_ref().map(|parent| parent.session_id.clone()),
                        session_file: turn.parent.as_ref().and_then(|parent| parent.session_file.clone()),
                    };
                    if usage::append(&turn.agent_dir, &call).is_err() {
                        self.warn(&turn.conversation, "its usage couldn't be written to TokenMunchers' external usage file");
                        self.persist(&turn.conversation, after, cursor);
                        return;
                    }
                    cursor = step.idx;
                }
                Some(Err(())) => {
                    self.warn(&turn.conversation, "its conversation database doesn't look like agy 1.5.25's, so its usage isn't reported");
                    self.persist(&turn.conversation, after, cursor);
                    return;
                }
            }
        }
        self.persist(&turn.conversation, after, cursor);
    }

    fn cursor(&mut self, conversation: &str) -> i64 {
        if !self.loaded {
            self.load();
        }
        self.next.get(conversation).copied().unwrap_or(-1)
    }

    fn load(&mut self) {
        self.loaded = true;
        let Ok(bytes) = std::fs::read(&self.cursor_path) else { return };
        if let Ok(cursor) = serde_json::from_slice::<HashMap<String, i64>>(&bytes) {
            self.next = cursor;
        }
    }

    fn persist(&mut self, conversation: &str, after: i64, cursor: i64) {
        if cursor <= after {
            return;
        }
        self.next.insert(conversation.to_owned(), cursor);
        let Ok(bytes) = serde_json::to_vec(&self.next) else { return };
        if omgui_util::fs::write_atomic(&self.cursor_path, &bytes, None).is_err() {
            self.warn(conversation, "its usage cursor couldn't be saved, so calls may be reported again");
        }
    }

    fn warn(&mut self, conversation: &str, reason: &str) {
        if self.warned.insert(conversation.to_owned()) {
            tracing::warn!(conversation, "Antigravity usage: {reason}");
        }
    }
}

struct Step {
    idx: i64,
    status: i64,
    usage: Option<Result<Option<Tokens>, ()>>,
}

fn steps(path: &Path, after: i64) -> Result<Vec<Step>, ()> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ())?;
    connection.busy_timeout(BUSY_TIMEOUT).map_err(|_| ())?;
    let mut statement = connection.prepare("SELECT idx, status, metadata FROM steps WHERE idx > ?1 ORDER BY idx").map_err(|_| ())?;
    let rows = statement
        .query_map([after], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<Vec<u8>>>(2)?)))
        .map_err(|_| ())?;
    let mut found = Vec::new();
    for row in rows {
        let (idx, status, metadata) = row.map_err(|_| ())?;
        found.push(Step { idx, status, usage: metadata.as_deref().map(parse_usage) });
    }
    Ok(found)
}

fn parse_usage(metadata: &[u8]) -> Result<Option<Tokens>, ()> {
    let mut usage = None;
    let mut fields = Fields::new(metadata);
    while let Some((number, value)) = fields.next() {
        if number != 9 {
            continue;
        }
        let Value::Bytes(message) = value else { return Err(()) };
        usage = Some(tokens(message)?);
    }
    if fields.bad {
        return Err(());
    }
    Ok(usage)
}

fn tokens(message: &[u8]) -> Result<Tokens, ()> {
    let mut tokens = Tokens::default();
    let mut fields = Fields::new(message);
    while let Some((number, value)) = fields.next() {
        let known = matches!(number, 2 | 3 | 5 | 9);
        let Value::Varint(value) = value else {
            if known {
                return Err(());
            }
            continue;
        };
        match number {
            2 => tokens.input = value,
            3 => tokens.output = value,
            5 => tokens.cache_read = value,
            9 => tokens.thinking = value,
            _ => {}
        }
    }
    if fields.bad {
        return Err(());
    }
    Ok(tokens)
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

struct Fields<'a> {
    rest: &'a [u8],
    bad: bool,
}

impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes, bad: false }
    }

    fn next(&mut self) -> Option<(u64, Value<'a>)> {
        if self.rest.is_empty() {
            return None;
        }
        match field(&mut self.rest) {
            Ok(field) => Some(field),
            Err(()) => {
                self.bad = true;
                self.rest = &[];
                None
            }
        }
    }
}

fn field<'a>(bytes: &mut &'a [u8]) -> Result<(u64, Value<'a>), ()> {
    let key = varint(bytes)?;
    let number = key >> 3;
    if number == 0 {
        return Err(());
    }
    match key & 7 {
        0 => Ok((number, Value::Varint(varint(bytes)?))),
        2 => {
            let length = usize::try_from(varint(bytes)?).map_err(|_| ())?;
            if length > bytes.len() {
                return Err(());
            }
            let (value, rest) = bytes.split_at(length);
            *bytes = rest;
            Ok((number, Value::Bytes(value)))
        }
        _ => Err(()),
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64, ()> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or(())?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            return Err(());
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(())
}

const LIVE_USAGE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaLimit {
    pub label: String,
    pub window: &'static str,
    pub fraction: f32,
    pub resets_at: Option<i64>,
}

fn parse_live(json: &str) -> Option<Vec<QuotaLimit>> {
    let root = serde_json::from_str::<serde_json::Value>(json).ok()?;
    if root.get("status").is_some_and(|status| status.as_str() != Some("SUCCESS")) {
        return None;
    }
    let command = root.get("command")?.as_object()?;
    if command.get("name").is_some_and(|name| name.as_str() != Some("usage")) {
        return None;
    }
    let groups = command.get("data")?.get("groups")?.as_array()?;
    let mut limits = Vec::new();
    for group in groups {
        let group = group.as_object()?;
        let buckets = group.get("buckets")?.as_array()?;
        let group_name = group.get("name").and_then(serde_json::Value::as_str).and_then(clean_label);
        for bucket in buckets {
            let bucket = bucket.as_object()?;
            let Some(window) = map_window(bucket.get("window")?.as_str()?) else { continue };
            let remaining = bucket.get("remaining_fraction")?.as_f64().filter(|v| v.is_finite())?;
            let fraction = (1.0 - remaining).clamp(0.0, 1.0) as f32;
            let resets_at = bucket.get("reset_time").and_then(serde_json::Value::as_str).and_then(|s| omgui_util::time::parse_iso_ms(s.trim()));
            let label = match group_name {
                Some(name) => format!("{name} · {window}"),
                None => window.to_owned(),
            };
            limits.push(QuotaLimit { label, window, fraction, resets_at });
        }
    }
    Some(limits)
}

fn clean_label(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty() && !trimmed.contains('@') && !trimmed.chars().any(char::is_control)).then_some(trimmed)
}

fn map_window(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "5h" => Some("5h"),
        "weekly" => Some("7d"),
        _ => None,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LiveUsageError {
    #[error("Reading usage from agy timed out.")]
    Timeout,
    #[error("Could not read usage from agy: {0}")]
    Read(String),
}

pub async fn fetch_live(program: &Path) -> Result<Vec<QuotaLimit>, LiveUsageError> {
    fetch_live_with_timeout(program, LIVE_USAGE_TIMEOUT).await
}

async fn fetch_live_with_timeout(program: &Path, timeout: Duration) -> Result<Vec<QuotaLimit>, LiveUsageError> {
    let args = ["usage".to_owned(), "--json".to_owned()];
    let env = [("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned())];
    let command = omgui_util::exec::command(program, &args, &env, None);
    let mut command = omgui_util::workload::track_tokio(command, omgui_util::workload::Owner::Job("Antigravity usage".into()))
        .map_err(|err| LiveUsageError::Read(format!("could not track command ({})", err.kind())))?;
    let output = tokio::time::timeout(timeout, omgui_util::exec::output(&mut command))
        .await
        .map_err(|_| LiveUsageError::Timeout)?
        .map_err(|err| LiveUsageError::Read(format!("command failed ({})", err.kind())))?;
    if !output.status.success() {
        return Err(LiveUsageError::Read(output.status.to_string()));
    }
    std::str::from_utf8(&output.stdout).ok().and_then(parse_live)
        .ok_or_else(|| LiveUsageError::Read("invalid usage response".into()))
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
