use super::*;
use omgui_harness_api::Prompt;
use omgui_core_api::writer::DomWriter;
use omgui_core::MemorySink;
use omgui_harness_runtime::insert_root;
use usage::Recorder;

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(usage) = &self.usage { usage.flush(); }
    }
}

fn usage_recorder(temp: &std::path::Path) -> Recorder {
    let conversations = temp.join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    let connection = rusqlite::Connection::open(conversations.join("native-1.db")).unwrap();
    connection
        .execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB); INSERT INTO steps (idx, status, metadata) VALUES (0, 3, x'4a080805100718034801')")
        .unwrap();
    drop(connection);
    std::fs::create_dir_all(temp.join("agent").join("tokenmunchers")).unwrap();
    let mut recorder = Recorder::at(conversations, temp.join("usage-cursor.json"), Some(temp.join("agent")), None);
    recorder.set_version(Some("1.5.25"));
    recorder
}

fn usage_lines(temp: &std::path::Path) -> Vec<Json> {
    std::fs::read_to_string(temp.join("agent").join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn turn_mapper(temp: &std::path::Path, w: &DomWriter<'_>) -> AcpMapper {
    let root = insert_root(w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let config = SessionConfig { model: Some("gemini-3.1-pro".into()), cwd: temp.into(), ..Default::default() };
    let mut session = Session::start(&config);
    session.usage = Some(usage_recorder(temp));
    let mut mapper = (acp::DIALECT.new_mapper)(root, &config).unwrap().with_agent(&config, session);
    mapper.load("native-1");
    mapper.prompt(w, "p1".into(), &Prompt::default()).unwrap();
    mapper
}

#[test]
fn a_finished_turn_reports_the_usage_its_harness_recorded() {
    let temp = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let mut mapper = turn_mapper(temp.path(), &w);
    mapper.response(&w, "p1", Ok(&json!({ "stopReason": "end_turn" }))).unwrap();
    drop(mapper);

    let written = usage_lines(temp.path());
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["id"], "native-1:0");
    assert_eq!(written[0]["model"], "gemini-3.1-pro");
    assert_eq!((&written[0]["input_tokens"], &written[0]["output_tokens"], &written[0]["cache_read_tokens"]), (&json!(7), &json!(3), &json!(0)));
}

#[test]
fn a_cancelled_turn_still_reports_its_finished_calls() {
    let temp = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let mut mapper = turn_mapper(temp.path(), &w);
    mapper.response(&w, "p1", Ok(&json!({ "stopReason": "cancelled" }))).unwrap();
    drop(mapper);

    let written = usage_lines(temp.path());
    assert_eq!(written.len(), 1, "a cancelled turn's finished model call was still charged");
    assert_eq!(written[0]["id"], "native-1:0");
}
