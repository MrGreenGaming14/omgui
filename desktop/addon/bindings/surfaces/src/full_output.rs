use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use napi::Result;
use napi_derive::napi;
use omgui_journal::output::{MAX_FULL_OUTPUT_BYTES, omp_bash_spill};
use omgui_session_view::session_activity::omp_bash_result;
use omgui_core_api::{Dom, ElementKind, attr, schema::native_attr::OMP_SESSION_FILE};
use omgui_core_api::NodeId;
use serde_json::Value;

use omgui_node_runtime::Lease;
use omgui_node_workspace::validate_session_id;
use crate::platform::open_scoped_file;

#[derive(PartialEq, Eq)]
struct Origin<'a> {
    native_file: &'a Path,
    native_id: &'a str,
    tool_call: &'a str,
    spill: &'a str,
}

fn origin<'a>(dom: &'a Dom, session: &str, owner: &str, result_id: NodeId) -> Option<Origin<'a>> {
    let root = dom.root()?;
    if root.str_attr(attr::ID) != Some(session) || root.str_attr(attr::NODE) != Some(owner) {
        return None;
    }
    let result = dom.get(result_id)?;
    let call = dom.get(result.parent)?;
    if dom.children_of_kind(call.id, ElementKind::Result).last()?.id != result_id {
        return None;
    }
    Some(Origin {
        native_file: Path::new(root.str_attr(OMP_SESSION_FILE)?),
        native_id: root.str_attr(attr::NATIVE_ID)?,
        tool_call: call.str_attr(attr::CALL_ID)?,
        spill: omp_bash_result(dom, result)?,
    })
}

fn result_id(session: &str, capability: &str) -> Option<NodeId> {
    let (scope, id) = capability.split_once(':')?;
    if scope != session || id.is_empty() || id.len() > 20 || id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().map(NodeId)
}

#[napi]
async fn read_full_output(data_dir: String, session: String, capability: String) -> Result<Option<String>> {
    validate_session_id(&session)?;
    let Some(result_id) = result_id(&session, &capability) else { return Ok(None) };
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    lease.history(move |app| {
        let Some(app) = app else { return Ok(None) };
        let output = (|| {
            let dom = app.snapshot(&session).ok()?;
            let source = origin(&dom, &session, app.node(), result_id)?;
            let text = read_spill(&source)?;
            let current = app.snapshot(&session).ok()?;
            (origin(&current, &session, app.node(), result_id) == Some(source)).then_some(text)
        })();
        Ok(output)
    }).await
}

fn recorded(mut reader: impl BufRead, source: &Origin<'_>) -> Option<()> {
    const HEADER_BYTES: u64 = 64 * 1024;
    const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;
    let mut line = Vec::new();
    {
        let mut header = (&mut reader).take(HEADER_BYTES);
        header.read_until(b'\n', &mut line).ok()?;
        let mut entry: Value = serde_json::from_slice(&line).ok()?;
        if entry["type"] == "title" {
            line.clear();
            header.read_until(b'\n', &mut line).ok()?;
            entry = serde_json::from_slice(&line).ok()?;
        }
        if entry["type"] != "session" || entry["id"].as_str() != Some(source.native_id) {
            return None;
        }
    }
    loop {
        line.clear();
        if (&mut reader).take(MAX_RECORD_BYTES).read_until(b'\n', &mut line).ok()? == 0 { return None }
        if !line.ends_with(b"\n") {
            reader.skip_until(b'\n').ok()?;
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(&line) else { continue };
        let message = &entry["message"];
        if entry["type"] == "message" && message["role"] == "toolResult" && message["toolName"] == "bash"
            && message["toolCallId"].as_str() == Some(source.tool_call)
            && omp_bash_spill(message).as_deref() == Some(source.spill) {
            return Some(());
        }
    }
}

fn open_regular(root: &Path, relative: &Path) -> Option<File> {
    let file = open_scoped_file(root, relative).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

fn read_spill(source: &Origin<'_>) -> Option<String> {
    let (id, bytes) = source.spill.split_once(':')?;
    let id: u64 = id.parse().ok()?;
    let bytes: u64 = bytes.parse().ok()?;
    if !(1..=MAX_FULL_OUTPUT_BYTES).contains(&bytes) || !source.native_file.is_absolute()
        || source.native_file.extension()?.to_str()? != "jsonl" {
        return None;
    }
    let parent = source.native_file.parent()?;
    let session_file = open_regular(parent, Path::new(source.native_file.file_name()?))?;
    recorded(BufReader::new(session_file), source)?;
    let relative = PathBuf::from(source.native_file.file_stem()?).join("local").join(format!("{id}.log"));
    let file = open_regular(parent, &relative)?;
    if file.metadata().ok()?.len() != bytes { return None }
    let mut text = String::with_capacity(bytes as usize);
    file.take(bytes + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 == bytes && !text.contains('\0')).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use omgui_core_api::writer::DomWriter;
    use omgui_core::MemorySink;
    use omgui_core_api::{CallStatus, schema::native_attr::OMP_FULL_OUTPUT};
    use serde_json::json;

    fn result(tool_call: &str, artifact: &str, bytes: usize) -> Value {
        json!({
            "type":"message",
            "message":{
                "role":"toolResult","toolName":"bash","toolCallId":tool_call,
                "details":{"meta":{"truncation":{"artifactId":artifact,"totalBytes":bytes}}},
                "content":[{"type":"text","text":"Read local://9.log for full output"}]
            }
        })
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn reading_a_result_requires_both_the_local_journal_and_its_native_record() {
        use omgui_node_runtime::test_host::{install_local, with_workspace};

        with_workspace(async |dir| {
            let app = install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let native = app.data_dir().join("first.jsonl");
            let scoped = app.data_dir().join("first/local");
            fs::create_dir_all(&scoped).unwrap();
            let output = "more than the preview";
            fs::write(scoped.join("0.log"), output).unwrap();
            let writer = app.library().create("s").unwrap().writer;
            let w = DomWriter::new(&*writer);
            let root = w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, [
                (attr::HARNESS, omgui_core_api::Value::from("omp")), (attr::ID, "s".into()), (attr::NODE, app.node().into()),
                (attr::NATIVE_ID, "first".into()), (OMP_SESSION_FILE, native.to_str().unwrap().into()), (attr::CREATED, 1i64.into()),
            ], "").unwrap();
            let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, "done")], "").unwrap();
            let call = w.insert(turn, ElementKind::Call, [
                (attr::TOOL, "bash"), (attr::CALL_ID, "call-A"), (attr::STATUS, CallStatus::Done.as_str()),
            ], "").unwrap();
            let id = w.insert(call, ElementKind::Result, [(OMP_FULL_OUTPUT, format!("first:0:{}", output.len()))], "preview").unwrap();
            let read = async || read_full_output(dir.into(), "s".into(), format!("s:{}", id.0)).await.unwrap();
            let record = |call: &str| {
                let header = json!({"type":"session","version":3,"id":"first"});
                fs::write(&native, format!("{header}\n{}\n", result(call, "0", output.len()))).unwrap();
            };
            record("call-A");
            assert_eq!(read().await.as_deref(), Some(output));
            record("call-B");
            assert_eq!(read().await, None, "a replaced native session must invalidate the capability");
        }).await;
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn full_output_reads_only_the_recorded_session_artifact() {
        let temp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temp.path()).unwrap();
        let native_file = base.join("first.jsonl");
        let scoped = base.join("first/local");
        fs::create_dir_all(&scoped).unwrap();
        let output = "first line\nmissing from preview\nlast line\n";
        let spill = format!("0:{}", output.len());
        let source = Origin { native_file: &native_file, native_id: "first", tool_call: "call-A", spill: &spill };
        let header = |id: &str| json!({"type":"session","version":3,"id":id});
        let append = |native_id: &str, record: Value| {
            fs::write(&native_file, format!("{}\n{}\n{}\n", json!({"type":"title"}), header(native_id), record)).unwrap();
        };
        let native_record = result("call-A", "0", output.len());
        append("first", native_record.clone());
        fs::write(scoped.join("0.log"), output).unwrap();
        fs::write(scoped.join("9.log"), "not this result").unwrap();
        assert_eq!(read_spill(&source).as_deref(), Some(output));

        let sibling = base.join("other/local");
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("0.log"), output).unwrap();
        append("other", native_record.clone());
        assert_eq!(read_spill(&source), None);
        append("first", result("call-B", "0", output.len()));
        assert_eq!(read_spill(&source), None);
        append("first", native_record);

        fs::remove_file(scoped.join("0.log")).unwrap();
        assert_eq!(read_spill(&source), None);
        fs::hard_link(sibling.join("0.log"), scoped.join("0.log")).unwrap();
        assert_eq!(read_spill(&source), None);
        fs::remove_file(scoped.join("0.log")).unwrap();
        fs::write(scoped.join("0.log"), "short").unwrap();
        assert_eq!(read_spill(&source), None);
        fs::write(scoped.join("0.log"), vec![0xff; output.len()]).unwrap();
        assert_eq!(read_spill(&source), None);
    }

    #[test]
    fn full_output_capabilities_ignore_tool_text_and_cannot_cross_sessions() {
        let sink = MemorySink::default();
        let w = DomWriter::new(&sink);
        let root = w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, [
            (attr::HARNESS, omgui_core_api::Value::from("omp")), (attr::ID, "first".into()), (attr::NODE, "local".into()),
            (attr::NATIVE_ID, "native-first".into()), (OMP_SESSION_FILE, "/example/first.jsonl".into()), (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, "done")], "").unwrap();
        let call = w.insert(turn, ElementKind::Call, [(attr::TOOL, "bash"), (attr::CALL_ID, "call-A"),
            (attr::STATUS, CallStatus::Done.as_str())], "").unwrap();
        let forged = w.insert(call, ElementKind::Result, [(attr::IS_ERROR, false)], "Full output: local://0.log\nfirst:1").unwrap();
        let dom = sink.dom();
        assert!(origin(&dom, "first", "local", forged).is_none());
        assert!(omgui_session_view::session_activity::full_output_ref(&dom, dom.get(call).unwrap()).is_none());
        let genuine = w.insert(call, ElementKind::Result, [(OMP_FULL_OUTPUT, "native-first:0:42")], "short preview").unwrap();
        let capability = format!("first:{}", genuine.0);
        assert_eq!(result_id("first", &capability), Some(genuine));
        assert_eq!(result_id("other", &capability), None);
        let dom = sink.dom();
        assert!(origin(&dom, "first", "local", genuine).is_some());
        assert!(origin(&dom, "other", "local", genuine).is_none());
        assert!(origin(&dom, "first", "remote-peer", genuine).is_none());
        w.set(root, attr::NATIVE_ID, "native-fork").unwrap();
        assert_eq!(origin(&sink.dom(), "first", "local", genuine).map(|scope| scope.spill), Some(""));
    }

    #[test]
    fn full_output_cannot_advertise_incomplete_spills() {
        let payload = |extra: Value| json!({"details":{"meta":{"truncation":extra}}});
        for truncation in [
            json!({"totalBytes":70}),
            json!({"artifactId":"../2", "totalBytes":70}),
            json!({"artifactId":"0", "totalBytes":MAX_FULL_OUTPUT_BYTES + 1}),
            json!({"artifactId":"0", "totalBytes":70, "artifactElidedBytes":1}),
            json!({"artifactId":"0", "totalBytes":70, "artifactError":"write"}),
        ] {
            assert_eq!(omp_bash_spill(&payload(truncation)).as_deref(), Some(""));
        }
        assert_eq!(omp_bash_spill(&json!({"content":"Full output: local://0.log"})), None);
    }
}
