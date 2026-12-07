//! Antigravity token usage, read from agy's conversation database.
//!
//! agy writes one SQLite row per step to `<app data>/conversations/<session id>.db`. Verified against agy 1.5.25:
//! a model call's `metadata` blob is a protobuf message whose field 9 is a usage message with varint fields
//! 2 (input tokens that missed the cache), 3 (output tokens, thinking included), 5 (cache-read tokens, absent
//! when zero) and 9 (thinking tokens, a subset of the output). Steps without field 9 are not model calls, and
//! only steps in agy's terminal status count: an in-progress call's counters are picked up once it finishes.
//! Any other version, or a row that doesn't look like that, is left alone: reporting a guessed number is worse
//! than reporting nothing, so the reader is strict instead of lenient.
//!
//! Reading and writing happen on one blocking worker thread per recorder so a turn never waits on agy's
//! database or TokenMunchers' file. The worker remembers the last reported step index per conversation in a
//! small cursor file, so a resumed session doesn't report earlier calls again with a fresh timestamp.

use super::parse_version;
use crate::kit::usage::{self, Call};
use omgui_contracts_harness::{SessionConfig, UsageParent};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

/// The first agy release whose conversation database this reader understands.
pub(crate) const VERIFIED: (u64, u64, u64) = (1, 5, 25);
/// The first release that may have changed the format; from here on nothing is reported.
pub(crate) const UNVERIFIED: (u64, u64, u64) = (1, 6, 0);

/// How long a read waits for agy's write lock before giving up; a turn must not stall on its own usage.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// The `steps.status` value agy writes once a step is finished. The fixture's model calls and tool steps
/// all carry it; any other value means the step is still running and may still change.
const TERMINAL_STATUS: i64 = 3;

/// The per-call counters agy records. `output` already includes `thinking`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Kept for the format fixture and audits; TokenMunchers ignores thinking because it is in `output`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub thinking: u64,
}

impl Tokens {
    /// Whether TokenMunchers would drop this call; avoids summing, which could overflow an untrusted counter.
    fn empty(self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0
    }
}

/// Reports the usage of one Antigravity session's conversation database as it grows.
pub(crate) struct Recorder {
    /// `<agy app data>/conversations`, where agy keeps one database per session id.
    conversations: PathBuf,
    /// The app-owned file holding the last reported step index per conversation.
    cursor: PathBuf,
    /// The OMP agent folder holding TokenMunchers' `tokenmunchers/` folder.
    agent_dir: Option<PathBuf>,
    /// The OMP session that started this one, when it is a delegated child.
    parent: Option<UsageParent>,
    /// The agy version this session runs, filled once `initialize` reports it.
    version: Option<String>,
    /// The worker doing the blocking reads and writes; started with the first finished turn.
    worker: Option<Worker>,
    /// Set when the worker couldn't start, so it isn't retried every turn.
    worker_failed: bool,
    /// Conversations already warned about, so a broken database is reported once instead of every turn.
    warned: HashSet<String>,
}

impl Recorder {
    /// A recorder for this session, or `None` when there is nowhere to read from.
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, cursor, parent) = match config.delegated_access {
            // A delegated child's launch passes `--gemini-dir <private>/gemini --app-data-dir omgui-delegated`.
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

    /// A recorder over explicit paths, for tests and future harnesses.
    pub(crate) fn at(conversations: PathBuf, cursor: PathBuf, agent_dir: Option<PathBuf>, parent: Option<UsageParent>) -> Self {
        Self { conversations, cursor, agent_dir, parent, version: None, worker: None, worker_failed: false, warned: HashSet::new() }
    }

    /// Records the agy version the session reported during `initialize`.
    pub(crate) fn set_version(&mut self, version: Option<&str>) {
        self.version = version.map(str::to_owned);
    }

    /// Whether this session's agy writes the database format the reader was verified against.
    fn verified(&self) -> bool {
        self.version.as_deref().and_then(parse_version).is_some_and(|version| version >= VERIFIED && version < UNVERIFIED)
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

    /// Snapshots what the worker needs at the end of a turn, of any outcome: a cancelled turn's finished
    /// model calls were still charged. A failure is logged once and never fails the turn.
    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| !id.is_empty()) else { return };
        if !self.verified() {
            self.warn(conversation, "the running agy version's token counters aren't verified, so its usage isn't reported");
            return;
        }
        let Some(agent_dir) = self.agent_dir.clone() else { return };
        // Nothing to report to: don't open the database at all.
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

    /// Waits until the worker has handled every turn queued so far. Tests only.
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

/// The single worker a recorder sends finished turns to, so the mapper never blocks on disk.
struct Worker {
    tx: Sender<Job>,
}

enum Job {
    Turn(Turn),
    /// Lets tests wait until every queued turn has been handled.
    #[cfg_attr(not(test), allow(dead_code))]
    Flush(Sender<()>),
}

/// Everything the worker needs to report one turn without asking the mapper again.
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

/// The worker's own memory: the persisted cursor and the conversations already warned about.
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
            // Steps are ordered; after an unfinished one the rest may still change, so stop and come back.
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
                        // Keep the cursor before this row so the next turn retries it.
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

    /// Saves the cursor only past rows whose lines landed; a save failure only costs a duplicate later.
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

/// One step of a conversation.
struct Step {
    idx: i64,
    status: i64,
    usage: Option<Result<Option<Tokens>, ()>>,
}

/// Reads the steps after `after`, oldest first.
fn steps(path: &Path, after: i64) -> Result<Vec<Step>, ()> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ())?;
    // agy keeps the database open (often in WAL mode); a short wait reads a consistent snapshot while it writes.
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

/// The usage of one step's `metadata` message, or `None` when the step is not a model call.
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

/// The counters inside a usage message; unknown fields are ignored, known ones must be varints.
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

/// A protobuf value this reader understands.
enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

/// Walks one protobuf message's fields. Only varint and length-delimited fields exist in the verified format;
/// anything else, or a truncated field, marks the message unreadable instead of being skipped.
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

/// One field off the front of `bytes`.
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
        // The tenth byte carries the top bit only.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.5.25-cache.db");
    const CONVERSATION: &str = "54f831b2-c638-4fd8-9257-fcbd71252257";

    fn keys(bytes: &[u8]) -> Vec<(u64, u8)> {
        let mut fields = Fields::new(bytes);
        let mut found = Vec::new();
        while let Some((number, value)) = fields.next() {
            found.push((number, if matches!(value, Value::Varint(_)) { 0 } else { 2 }));
        }
        found
    }

    #[test]
    fn varints_are_little_endian_and_bounded() {
        let mut bytes = &[0xac, 0x02][..];
        assert_eq!(varint(&mut bytes), Ok(300));
        assert!(bytes.is_empty());
        // Truncated: the continuation bit promises another byte.
        assert_eq!(varint(&mut &[0x80][..]), Err(()));
        // Ten continuation bytes are more than a u64.
        assert_eq!(varint(&mut &[0xff; 10][..]), Err(()));
        // The tenth byte may only carry the top bit.
        assert_eq!(varint(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02][..]), Err(()));
        assert_eq!(varint(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01][..]), Ok(u64::MAX));
    }

    #[test]
    fn only_varint_and_length_delimited_fields_are_understood() {
        assert_eq!(keys(&[0x08, 0x01, 0x12, 0x01, 0x00]), [(1, 0), (2, 2)]);
        // Fixed32 (wire type 5), fixed64 (1) and a group (3) are not in the verified format.
        assert_eq!(fields_bad(&[0x0d, 0, 0, 0, 0]), true);
        assert_eq!(fields_bad(&[0x09, 0, 0, 0, 0, 0, 0, 0, 0]), true);
        assert_eq!(fields_bad(&[0x0b]), true);
        // Field number zero is invalid.
        assert_eq!(fields_bad(&[0x00]), true);
    }

    fn fields_bad(bytes: &[u8]) -> bool {
        let mut fields = Fields::new(bytes);
        while fields.next().is_some() {}
        fields.bad
    }

    #[test]
    fn an_oversized_length_is_rejected_not_allocated() {
        // Field 9, length-delimited, claiming 127 bytes with only one present.
        let mut fields = Fields::new(&[0x4a, 0x7f, 0x08, 0x01]);
        assert!(fields.next().is_none());
        assert!(fields.bad);
        // A length varint that doesn't fit a usize.
        let mut fields = Fields::new(&[0x4a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]);
        assert!(fields.next().is_none());
        assert!(fields.bad);
    }

    #[test]
    fn a_truncated_usage_message_is_rejected() {
        // Field 9 says two bytes but the varint key alone needs one more.
        assert_eq!(parse_usage(&[0x4a, 0x02, 0x08]), Err(()));
        // Field 9 is present but is a varint, not a message.
        assert_eq!(parse_usage(&[0x48, 0x01]), Err(()));
    }

    #[test]
    fn a_known_counter_with_the_wrong_wire_type_is_unreadable() {
        // Field 2 (input) as length-delimited inside the usage message.
        assert_eq!(parse_usage(&[0x4a, 0x03, 0x12, 0x01, 0x00]), Err(()));
        // An unknown length-delimited field is still fine.
        assert_eq!(parse_usage(&[0x4a, 0x03, 0x3a, 0x01, 0x00]), Ok(Some(Tokens::default())));
    }

    #[test]
    fn steps_without_field_nine_are_not_model_calls() {
        assert_eq!(parse_usage(&[0x18, 0x04]), Ok(None));
        assert_eq!(parse_usage(&[0x4a, 0x00]), Ok(Some(Tokens::default())));
    }

    #[test]
    fn the_fixture_reports_exactly_its_two_model_calls() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = dir.path().join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        let db = conversations.join(format!("{CONVERSATION}.db"));
        std::fs::copy(FIXTURE, &db).unwrap();
        let found = steps(&db, -1).unwrap();
        let read: Vec<_> = found.iter().map(|step| (step.idx, step.status, step.usage.clone().unwrap().unwrap())).collect();
        assert_eq!(
            read,
            [
                (0, 3, None),
                (1, 3, Some(Tokens { input: 10653, output: 58, cache_read: 0, thinking: 56 })),
                (2, 3, None),
                (3, 3, Some(Tokens { input: 2977, output: 28, cache_read: 8604, thinking: 26 })),
            ]
        );
        assert_eq!(steps(&db, 1).unwrap().iter().map(|step| step.idx).collect::<Vec<_>>(), [2, 3]);
    }

    fn reported(dir: &Path, parent: Option<UsageParent>) -> Recorder {
        let conversations = dir.join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        std::fs::create_dir_all(dir.join("agent").join("tokenmunchers")).unwrap();
        std::fs::copy(FIXTURE, conversations.join(format!("{CONVERSATION}.db"))).unwrap();
        let mut recorder = Recorder::at(conversations, dir.join("usage-cursor.json"), Some(dir.join("agent")), parent);
        recorder.set_version(Some("1.5.25"));
        recorder
    }

    fn lines(dir: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(dir.join("agent").join("tokenmunchers").join("external-usage.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn a_delegated_session_reads_its_private_app_data() {
        let private = PathBuf::from("private");
        let parent = UsageParent { session_id: "omp-session".into(), session_file: None };
        let config = SessionConfig {
            delegated_access: Some(omgui_contracts_base::delegation::AccessLevel::Ask),
            private_dir: Some(private.clone()),
            usage_parent: Some(parent.clone()),
            ..SessionConfig::default()
        };
        let recorder = Recorder::for_config(&config).unwrap();
        assert_eq!(recorder.conversations, private.join("gemini").join("omgui-delegated").join("conversations"));
        assert_eq!(recorder.cursor, private.join("usage-cursor.json"));
        assert_eq!(recorder.parent, Some(parent));
    }

    #[test]
    fn a_turn_reports_each_new_model_call_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
        recorder.flush();
        let written = lines(dir.path());
        assert_eq!(written.len(), 2);
        assert_eq!(written[0]["id"], format!("{CONVERSATION}:1"));
        assert_eq!(written[0]["v"], 1);
        assert_eq!(written[0]["source"], "agy");
        assert_eq!(written[0]["provider"], "google-antigravity");
        assert_eq!(written[0]["model"], "gemini-3.1-pro");
        assert_eq!((&written[0]["input_tokens"], &written[0]["output_tokens"], &written[0]["cache_read_tokens"]), (&json!(10653), &json!(58), &json!(0)));
        assert!(written[0]["ts"].as_i64().is_some_and(|ts| ts > 1_500_000_000_000), "{written:?}");
        assert_eq!(written[1]["id"], format!("{CONVERSATION}:3"));
        assert_eq!((&written[1]["input_tokens"], &written[1]["output_tokens"], &written[1]["cache_read_tokens"]), (&json!(2977), &json!(28), &json!(8604)));
        assert!(written.iter().all(|line| line.get("session_id").is_none() && line.get("session_file").is_none()), "a non-delegated session has no parent");

        recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
        recorder.flush();
        assert_eq!(lines(dir.path()).len(), 2, "a second turn must not report the same steps again");
    }

    #[test]
    fn a_restarted_app_does_not_report_earlier_calls_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = reported(dir.path(), None);
        first.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
        first.flush();
        assert_eq!(lines(dir.path()).len(), 2);
        let cursor: HashMap<String, i64> = serde_json::from_slice(&std::fs::read(dir.path().join("usage-cursor.json")).unwrap()).unwrap();
        assert_eq!(cursor.get(CONVERSATION).copied(), Some(3));
        drop(first);

        let mut restarted = reported(dir.path(), None);
        restarted.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
        restarted.flush();
        assert_eq!(lines(dir.path()).len(), 2, "the persisted cursor keeps earlier calls from being reported again");
    }

    #[test]
    fn an_unfinished_row_is_reported_once_it_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
        std::fs::remove_file(&db).unwrap();
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)").unwrap();
        // idx 0 finished, idx 1 still running with the same counters as step 1 of the fixture.
        connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, x'4a080805100718034801')", []).unwrap();
        connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (2, 1, x'4a080805100718034801')", []).unwrap();
        drop(connection);

        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert_eq!(lines(dir.path()).len(), 1, "an unfinished step must not be reported");
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection.execute("UPDATE steps SET status = 3 WHERE idx = 2", []).unwrap();
        drop(connection);
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        let written = lines(dir.path());
        assert_eq!(written.iter().map(|line| line["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), [format!("{CONVERSATION}:1"), format!("{CONVERSATION}:2")]);
    }

    #[test]
    fn a_delegated_session_attributes_its_usage_to_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = UsageParent { session_id: "omp-session".into(), session_file: Some(PathBuf::from("sessions/omp.jsonl")) };
        let mut recorder = reported(dir.path(), Some(parent));
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        let written = lines(dir.path());
        assert_eq!(written.len(), 2);
        assert_eq!(written[0]["model"], "antigravity");
        assert_eq!(written[0]["session_id"], "omp-session");
        assert_eq!(written[0]["session_file"], "sessions/omp.jsonl");
    }

    #[test]
    fn an_unverified_version_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        for version in ["1.6.0", "1.5.24", "not a version", ""] {
            recorder.set_version(Some(version));
            recorder.turn_end(Some(CONVERSATION), None);
            recorder.flush();
            assert!(lines(dir.path()).is_empty(), "{version} must report nothing");
        }
    }

    #[test]
    fn a_database_that_isnt_agy_format_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::write(dir.path().join("conversations").join(format!("{CONVERSATION}.db")), "not a database").unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert!(lines(dir.path()).is_empty());

        // A database of the right shape but with an unreadable step reports nothing for any step.
        let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
        std::fs::remove_file(&db).unwrap();
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)", []).unwrap();
        connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (0, 3, x'4a01')", []).unwrap();
        connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, NULL)", []).unwrap();
        drop(connection);
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert!(lines(dir.path()).is_empty());
    }

    #[test]
    fn a_missing_tokenmunchers_folder_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::remove_dir(dir.path().join("agent").join("tokenmunchers")).unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert!(!dir.path().join("agent").join("tokenmunchers").exists());
        assert!(recorder.worker.is_none(), "no worker is started when there is nowhere to report to");
    }

    #[test]
    fn a_missing_conversation_database_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::remove_file(dir.path().join("conversations").join(format!("{CONVERSATION}.db"))).unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert!(lines(dir.path()).is_empty());
        recorder.turn_end(None, None);
        recorder.flush();
        assert!(lines(dir.path()).is_empty());
    }
}
