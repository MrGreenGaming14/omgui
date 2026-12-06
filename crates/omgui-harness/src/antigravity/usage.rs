//! Antigravity token usage, read from agy's conversation database.
//!
//! agy writes one SQLite row per step to `<app data>/conversations/<session id>.db`. Verified against agy 1.5.25:
//! a model call's `metadata` blob is a protobuf message whose field 9 is a usage message with varint fields
//! 2 (input tokens that missed the cache), 3 (output tokens, thinking included), 5 (cache-read tokens, absent
//! when zero) and 9 (thinking tokens, a subset of the output). Steps without field 9 are not model calls.
//! Any other version, or a row that doesn't look like that, is left alone: reporting a guessed number is worse
//! than reporting nothing, so the reader is strict instead of lenient.

use super::parse_version;
use crate::kit::usage::{self, Call};
use omgui_contracts_harness::{SessionConfig, UsageParent};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The first agy release whose conversation database this reader understands.
pub(crate) const VERIFIED: (u64, u64, u64) = (1, 5, 25);
/// The first release that may have changed the format; from here on nothing is reported.
pub(crate) const UNVERIFIED: (u64, u64, u64) = (1, 6, 0);

/// How long a read waits for agy's write lock before giving up; a turn must not stall on its own usage.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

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

/// Reports the usage of one Antigravity session's conversation database as it grows.
pub(crate) struct Recorder {
    /// `<agy app data>/conversations`, where agy keeps one database per session id.
    conversations: PathBuf,
    /// The OMP agent folder holding TokenMunchers' `tokenmunchers/` folder.
    agent_dir: Option<PathBuf>,
    /// The OMP session that started this one, when it is a delegated child.
    parent: Option<UsageParent>,
    /// The agy version this session runs, filled once `initialize` reports it.
    version: Option<String>,
    /// The last step index already reported per conversation.
    next: HashMap<String, i64>,
    /// Conversations already warned about, so a broken database is reported once instead of every turn.
    warned: HashSet<String>,
}

impl Recorder {
    /// A recorder for this session, or `None` when there is nowhere to read from.
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, parent) = match config.delegated_access {
            // A delegated child's launch passes `--gemini-dir <private>/gemini --app-data-dir omgui-delegated`.
            Some(_) => (config.private_dir.as_ref()?.join("gemini").join(super::SETTINGS_FOLDER), config.usage_parent.clone()),
            None => (omgui_util::fs::home()?.join(".gemini").join("antigravity-cli"), None),
        };
        Some(Self::at(app_data.join("conversations"), usage::agent_dir(), parent))
    }

    /// A recorder over an explicit folder pair, for tests and future harnesses.
    pub(crate) fn at(conversations: PathBuf, agent_dir: Option<PathBuf>, parent: Option<UsageParent>) -> Self {
        Self { conversations, agent_dir, parent, version: None, next: HashMap::new(), warned: HashSet::new() }
    }

    /// Records the agy version the session reported during `initialize`.
    pub(crate) fn set_version(&mut self, version: Option<&str>) {
        self.version = version.map(str::to_owned);
    }

    /// Whether this session's agy writes the database format the reader was verified against.
    fn verified(&self) -> bool {
        self.version.as_deref().and_then(parse_version).is_some_and(|version| version >= VERIFIED && version < UNVERIFIED)
    }

    /// Reports every model call the conversation recorded since the last turn.
    ///
    /// A turn ends with its tokens already spent, so a failure here must never fail the turn: it logs one
    /// warning per conversation and reports nothing for it.
    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| !id.is_empty()) else { return };
        if !self.verified() {
            self.warn(conversation, "the running agy version's token counters aren't verified, so its usage isn't reported");
            return;
        }
        let Some(agent_dir) = self.agent_dir.clone() else { return };
        let path = self.conversations.join(format!("{conversation}.db"));
        if !path.is_file() {
            return;
        }
        let after = self.next.get(conversation).copied().unwrap_or(-1);
        let steps = match steps(&path, after) {
            Ok(steps) => steps,
            Err(()) => {
                self.warn(conversation, "its conversation database doesn't look like agy 1.5.25's, so its usage isn't reported");
                return;
            }
        };
        let ts = omgui_util::time::now_ms();
        let model = model.unwrap_or("antigravity");
        let mut last = after;
        let mut failed = false;
        for (idx, tokens) in steps {
            last = last.max(idx);
            let call = Call {
                source: "agy",
                id: format!("{conversation}:{idx}"),
                provider: "google-antigravity",
                model: model.to_owned(),
                ts,
                input: tokens.input,
                output: tokens.output,
                cache_read: tokens.cache_read,
                session_id: self.parent.as_ref().map(|parent| parent.session_id.clone()),
                session_file: self.parent.as_ref().and_then(|parent| parent.session_file.clone()),
            };
            failed |= usage::append(&agent_dir, &call).is_err();
        }
        // Advance even past steps that didn't report anything, so later turns don't reread them.
        self.next.insert(conversation.to_owned(), last);
        if failed {
            self.warn(conversation, "its usage couldn't be written to TokenMunchers' external usage file");
        }
    }

    fn warn(&mut self, conversation: &str, reason: &str) {
        if self.warned.insert(conversation.to_owned()) {
            tracing::warn!(conversation, "Antigravity usage: {reason}");
        }
    }
}

/// Reads `(step idx, tokens)` for each model-call step after `after`, oldest first.
fn steps(path: &Path, after: i64) -> Result<Vec<(i64, Tokens)>, ()> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ())?;
    // agy keeps the database open (often in WAL mode); a short wait reads a consistent snapshot while it writes.
    connection.busy_timeout(BUSY_TIMEOUT).map_err(|_| ())?;
    let mut statement = connection.prepare("SELECT idx, metadata FROM steps WHERE idx > ?1 ORDER BY idx").map_err(|_| ())?;
    let rows = statement.query_map([after], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<Vec<u8>>>(1)?))).map_err(|_| ())?;
    let mut found = Vec::new();
    for row in rows {
        let (idx, metadata) = row.map_err(|_| ())?;
        match metadata.as_deref().map(parse_usage) {
            None | Some(Ok(None)) => {}
            Some(Ok(Some(tokens))) => found.push((idx, tokens)),
            Some(Err(())) => return Err(()),
        }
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

/// The counters inside a usage message; unknown fields are ignored.
fn tokens(message: &[u8]) -> Result<Tokens, ()> {
    let mut tokens = Tokens::default();
    let mut fields = Fields::new(message);
    while let Some((number, value)) = fields.next() {
        let Value::Varint(value) = value else { continue };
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
        assert_eq!(
            steps(&db, -1).unwrap(),
            [(1, Tokens { input: 10653, output: 58, cache_read: 0, thinking: 56 }), (3, Tokens { input: 2977, output: 28, cache_read: 8604, thinking: 26 })]
        );
        assert!(steps(&db, 1).unwrap().iter().map(|(idx, _)| *idx).eq([3]));
    }

    fn reported(dir: &Path, parent: Option<UsageParent>) -> Recorder {
        let conversations = dir.join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        std::fs::create_dir_all(dir.join("agent").join("tokenmunchers")).unwrap();
        std::fs::copy(FIXTURE, conversations.join(format!("{CONVERSATION}.db"))).unwrap();
        let mut recorder = Recorder::at(conversations, Some(dir.join("agent")), parent);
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
        assert_eq!(recorder.parent, Some(parent));
    }

    #[test]
    fn a_turn_reports_each_new_model_call_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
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
        assert_eq!(lines(dir.path()).len(), 2, "a second turn must not report the same steps again");
    }

    #[test]
    fn a_delegated_session_attributes_its_usage_to_the_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = UsageParent { session_id: "omp-session".into(), session_file: Some(PathBuf::from("sessions/omp.jsonl")) };
        let mut recorder = reported(dir.path(), Some(parent));
        recorder.turn_end(Some(CONVERSATION), None);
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
            assert!(lines(dir.path()).is_empty(), "{version} must report nothing");
        }
    }

    #[test]
    fn a_database_that_isnt_agy_format_reports_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::write(dir.path().join("conversations").join(format!("{CONVERSATION}.db")), "not a database").unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        assert!(lines(dir.path()).is_empty());

        // A database of the right shape but with an unreadable step reports nothing for any step.
        let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
        std::fs::remove_file(&db).unwrap();
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB)", []).unwrap();
        connection.execute("INSERT INTO steps (idx, metadata) VALUES (0, x'4a01')", []).unwrap();
        connection.execute("INSERT INTO steps (idx, metadata) VALUES (1, NULL)", []).unwrap();
        drop(connection);
        recorder.turn_end(Some(CONVERSATION), None);
        assert!(lines(dir.path()).is_empty());
    }

    #[test]
    fn a_missing_tokenmunchers_folder_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::remove_dir(dir.path().join("agent").join("tokenmunchers")).unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        assert!(!dir.path().join("agent").join("tokenmunchers").exists());
    }

    #[test]
    fn a_missing_conversation_database_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        std::fs::remove_file(dir.path().join("conversations").join(format!("{CONVERSATION}.db"))).unwrap();
        recorder.turn_end(Some(CONVERSATION), None);
        assert!(lines(dir.path()).is_empty());
        recorder.turn_end(None, None);
        assert!(lines(dir.path()).is_empty());
    }
}
