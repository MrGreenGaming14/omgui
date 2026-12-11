use super::HARNESS;
use super::mapper::{NATIVE_BASH, ShellOutput, X_API, message_model, usage};
use super::todo::{self, CurrentTodos};
use crate::kit::{NativeCodec, NativeSession, native};
use omgui_contracts_harness::OmpRewindTodo;
use omgui_core::{CallStatus, Dom, DomWriter, Draft, ElementKind as K, JobStatus, MessageKind, MessageStatus, Node, NodeId, PatchSink, Role, SCHEMA_VERSION, SessionMode, TurnStatus, Value, attr};
use omgui_util::error::{Errc, Error, Result};
use omgui_util::time;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use omgui_core::schema::native_attr::OMP_ENTRY as X_ENTRY;
const X_LINE: &str = "x-omp-line";
pub use omgui_core::schema::native_attr::OMP_SESSION_FILE as X_SESSION_FILE;
const VERSION: u64 = 3;

/// Imported transcripts keep the original JSON entry. Older journals may store just its ID.
pub(super) fn message_entry_id(node: &omgui_core::Node) -> Result<Option<String>> {
    let Some(raw) = node.str_attr(X_ENTRY).filter(|value| !value.is_empty()) else { return Ok(None) };
    if !raw.trim_start().starts_with('{') { return Ok(Some(raw.to_owned())) }
    let entry: serde_json::Value = serde_json::from_str(raw)?;
    entry["id"].as_str().filter(|id| !id.is_empty()).map(|id| Some(id.to_owned()))
        .ok_or_else(|| Error::new(Errc::Parse, "native OMP message has no entry ID"))
}

pub fn import(path: &Path, sink: &dyn PatchSink, node: &str) -> Result<()> {
    import_str(&std::fs::read_to_string(path)?, sink, node)
}

pub struct OmpNative;

impl NativeCodec for OmpNative {
    fn import(path: &Path, sink: &dyn PatchSink) -> Result<()> {
        import(path, sink, "")
    }

    fn export(dom: &Dom, out: &Path) -> Result<()> {
        Ok(std::fs::write(out, export_string(dom)?)?)
    }

    fn discover(home: &Path) -> Vec<NativeSession> {
        let files = native::walk(&home.join(".omp/agent/sessions"), 1, &|name| name.ends_with(".jsonl"));
        files
            .into_iter()
            .filter_map(|path| {
                let head = std::fs::File::open(&path).ok().and_then(|f| super::history::read_header(&f).ok().flatten());
                let title = head.and_then(|(slot, header)| {
                    let text = |map: &Map<String, Json>| map.get("title").and_then(Json::as_str).map(str::to_owned);
                    slot.as_ref().and_then(text).or_else(|| text(&header))
                });
                NativeSession::at(HARNESS, path.clone(), native::parent_name(&path), title)
            })
            .collect()
    }
}

struct Line {
    line: i64,
    raw: String,
    json: Map<String, Json>,
    changed: bool,
    ts: i64,
}

impl Line {
    fn str(&self, key: &str) -> Option<&str> {
        self.json.get(key).and_then(Json::as_str)
    }
}

fn lines(text: &str) -> impl Iterator<Item = Line> + '_ {
    text.lines().filter(|raw| !raw.trim().is_empty()).filter_map(|raw| match serde_json::from_str::<Json>(raw) {
        Ok(Json::Object(json)) => Some((raw, json)),
        _ => None,
    }).enumerate().map(|(index, (raw, json))| Line { line: index as i64, raw: raw.to_owned(), json, changed: false, ts: 0 })
}

pub(super) fn todo_snapshot(text: &str) -> Option<Vec<OmpRewindTodo>> {
    let mut lines = lines(text);
    let mut header = lines.next()?;
    if header.str("type") == Some("title") {
        header = lines.next()?;
    }
    if header.str("type") != Some("session") || header.str("id").is_none() {
        return None;
    }
    let mut entries: Vec<_> = lines.collect();
    migrate(&mut header, &mut entries);
    Some(latest_todos(&entries, &active_path(&entries)))
}

fn latest_todos(entries: &[Line], path: &[usize]) -> Vec<OmpRewindTodo> {
    path.iter().rev().find_map(|&index| todo::entry_snapshot(&entries[index].json)).unwrap_or_default()
}

pub(crate) fn import_str(text: &str, sink: &dyn PatchSink, node: &str) -> Result<()> {
    let mut lines = lines(text);
    let no_header = || Error::new(Errc::Parse, "the file has no session header");
    let mut first = lines.next().ok_or_else(no_header)?;
    let mut title_slot = None;
    if first.str("type") == Some("title") {
        title_slot = Some(first);
        first = lines.next().ok_or_else(no_header)?;
    }
    let mut header = first;
    if header.str("type") != Some("session") || header.str("id").is_none() {
        return Err(Error::new(Errc::Parse, format!("line {} isn't a session header", header.line)));
    }
    let mut entries: Vec<Line> = lines.collect();
    migrate(&mut header, &mut entries);
    for line in std::iter::once(&mut header).chain(entries.iter_mut()).filter(|line| line.changed) {
        line.raw = serde_json::to_string(&line.json)?;
    }
    header.ts = header.str("timestamp").and_then(time::parse_iso_ms).unwrap_or(0);
    let mut previous = header.ts;
    for entry in &mut entries {
        entry.ts = entry.str("timestamp").and_then(time::parse_iso_ms).unwrap_or(previous);
        previous = entry.ts;
    }

    let path = active_path(&entries);
    let title = title_slot.as_ref().and_then(|slot| slot.str("title")).or_else(|| header.str("title"));
    let id = header.str("id").unwrap_or_default();
    let mut attrs: Vec<(&str, Value)> = vec![(attr::ID, id.into()), (attr::HARNESS, HARNESS.into()), (attr::NODE, node.into()), (attr::CREATED, header.ts.into())];
    attrs.extend([(attr::SCHEMA, Value::Int(i64::from(SCHEMA_VERSION))), (attr::NATIVE_ID, id.into())]);
    attrs.extend(header.str("cwd").map(|cwd| (attr::CWD, cwd.into())));
    attrs.extend(title.map(|title| (attr::TITLE, title.into())));
    let changes = path.iter().rev().filter_map(|&index| {
        let entry = &entries[index];
        model_change(entry.str("type"), entry.str("role"), entry.str("model"))
    });
    attrs.extend(resume_selector(changes).map(|model| (attr::MODEL, model.into())));
    attrs.extend([(X_ENTRY, header.raw.as_str().into()), (X_LINE, header.line.into())]);
    let session = sink.commit_at(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), header.ts)?.node;

    let mut importer = Importer { sink, session, turn: None, turns: Vec::new(), starts: HashMap::new() };
    if let Some(slot) = &title_slot {
        importer.insert(session, K::Ext, ext_attrs("title", slot), slot.raw.as_str(), header.ts)?;
    }
    for &index in &path {
        importer.entry(&entries[index])?;
    }
    importer.close_turn()?;
    let ts = path.last().map_or(header.ts, |&i| entries[i].ts);
    CurrentTodos::default().replace(&DomWriter::new(sink).at(ts), session, latest_todos(&entries, &path))?;
    let on_path: HashSet<usize> = path.into_iter().collect();
    for (_, entry) in entries.iter().enumerate().filter(|(index, _)| !on_path.contains(index)) {
        importer.insert(session, K::Ext, ext_attrs("branch", entry), entry.raw.as_str(), entry.ts)?;
    }
    Ok(())
}

fn migrate(header: &mut Line, entries: &mut [Line]) {
    let version = header.json.get("version").and_then(Json::as_f64);
    if version.is_some_and(|v| v >= VERSION as f64) {
        return;
    }
    if version.is_none_or(|v| v < 2.0) {
        let ids: Vec<String> = (1..=entries.len()).map(|i| format!("{i:08x}")).collect();
        let mut parent = Json::Null;
        for (entry, id) in entries.iter_mut().zip(&ids) {
            entry.json.insert("id".to_owned(), Json::String(id.clone()));
            entry.json.insert("parentId".to_owned(), std::mem::replace(&mut parent, Json::String(id.clone())));
            if entry.str("type") == Some("compaction")
                && let Some(index) = entry.json.remove("firstKeptEntryIndex")
                && let Some(kept) = index.as_u64().and_then(|i| usize::try_from(i).ok()?.checked_sub(1)).and_then(|i| ids.get(i))
            {
                entry.json.insert("firstKeptEntryId".to_owned(), Json::String(kept.clone()));
            }
            entry.changed = true;
        }
    }
    for entry in entries.iter_mut().filter(|entry| entry.str("type") == Some("message")) {
        if let Some(Json::Object(message)) = entry.json.get_mut("message")
            && message.get("role").and_then(Json::as_str) == Some("hookMessage")
        {
            message.insert("role".to_owned(), Json::String("custom".to_owned()));
            entry.changed = true;
        }
    }
    header.json.insert("version".to_owned(), Json::from(VERSION));
    header.changed = true;
}

fn active_path(entries: &[Line]) -> Vec<usize> {
    let mut path: Vec<_> = leaf_to_root(entries, |entry| (entry.str("id"), entry.str("parentId"))).collect();
    path.reverse();
    path
}

fn leaf_to_root<T>(entries: &[T], links: impl Fn(&T) -> (Option<&str>, Option<&str>)) -> impl Iterator<Item = usize> {
    let by_id: HashMap<_, _> = entries.iter().enumerate().filter_map(|(i, entry)| Some((links(entry).0?, i))).collect();
    let mut seen = HashSet::new();
    let mut current = entries.len().checked_sub(1);
    std::iter::from_fn(move || {
        let index = current.take()?;
        let (id, parent) = links(&entries[index]);
        if id.is_some_and(|id| !seen.insert(id)) {
            return None;
        }
        current = parent.and_then(|parent| by_id.get(parent).copied());
        Some(index)
    })
}

fn qualified_selector(model: &str) -> bool {
    model.split_once('/').is_some_and(|(provider, id)| !provider.is_empty() && !id.is_empty())
}

fn model_change<'a>(kind: Option<&str>, role: Option<&'a str>, model: Option<&'a str>) -> Option<(Option<&'a str>, &'a str)> {
    if kind != Some("model_change") { return None }
    Some((role, model.filter(|model| qualified_selector(model))?))
}

// omp tries the last selected role's model first, except for ephemeral retry
// fallbacks, which restore the default. Import has no model registry to resolve
// availability, so project the recorded first choice.
fn resume_selector<'a>(mut changes: impl Iterator<Item = (Option<&'a str>, &'a str)>) -> Option<&'a str> {
    match changes.next()? {
        (Some("fallback"), _) => changes.find_map(|(role, model)| matches!(role, None | Some("default")).then_some(model)),
        (_, model) => Some(model),
    }
}

struct OpenTurn {
    node: NodeId,
    last_ts: i64,
    status: TurnStatus,
    calls: HashMap<String, OpenCall>,
}

#[derive(Clone, Copy)]
struct OpenCall {
    node: NodeId,
    started: i64,
    bash: bool,
}

struct Importer<'a> {
    sink: &'a dyn PatchSink,
    session: NodeId,
    turn: Option<OpenTurn>,
    turns: Vec<NodeId>,
    /// `tool_execution_start` times seen before their call's assistant entry, keyed by tool call id.
    starts: HashMap<String, i64>,
}

impl Importer<'_> {
    fn insert(&self, parent: NodeId, kind: K, attrs: Vec<(&str, Value)>, text: impl Into<String>, ts: i64) -> Result<NodeId> {
        Ok(self.sink.commit_at(Draft::insert(parent, kind, attrs, text), ts)?.node)
    }

    fn set(&self, node: NodeId, name: &str, value: impl Into<Value>, ts: i64) -> Result<()> {
        self.sink.commit_at(Draft::set(node, name, value), ts).map(drop)
    }

    fn entry(&mut self, entry: &Line) -> Result<()> {
        let (session, ts) = (self.session, entry.ts);
        let kind = entry.str("type").unwrap_or_default();
        if kind == "custom" && entry.str("customType") == Some("tool_execution_start") {
            self.tool_start(entry)?;
        }
        match kind {
            "message" => return self.message(entry),
            "compaction" => {
                let mut attrs: Vec<(&str, Value)> = vec![(attr::COVERS, Value::List(self.turns.iter().map(|t| Value::from(*t)).collect()))];
                attrs.extend(entry.json.get("tokensBefore").and_then(Json::as_i64).map(|tokens| (attr::TOKENS_BEFORE, tokens.into())));
                attrs.push((attr::CREATED, ts.into()));
                mark(&mut attrs, entry);
                return self.insert(session, K::Compaction, attrs, entry.str("summary").unwrap_or_default(), ts).map(drop);
            }
            "thinking_level_change" => entry.str("thinkingLevel").map(|level| self.set(session, attr::EFFORT, level, ts)),
            "mode_change" => Some(self.set(session, attr::MODE, if entry.str("mode") == Some("plan") { SessionMode::Plan } else { SessionMode::Normal }, ts)),
            "title_change" => entry.str("title").map(|title| self.set(session, attr::TITLE, title, ts)),
            _ => None,
        }
        .transpose()?;
        match entry.str("customType").filter(|_| kind == "custom") {
            Some(custom) => self.ext(entry, &format!("custom:{custom}")),
            None => self.ext(entry, kind),
        }
    }

    fn message(&mut self, entry: &Line) -> Result<()> {
        let Some(message @ Json::Object(fields)) = entry.json.get("message") else {
            return self.ext(entry, "message");
        };
        match fields.get("role").and_then(Json::as_str).unwrap_or_default() {
            "user" if message["synthetic"] != true && message["attribution"] != "agent" => self.user(entry, message),
            "assistant" => self.assistant(entry, message),
            "toolResult" => self.tool_result(entry, message),
            role => self.ext(entry, &format!("message:{role}")),
        }
    }

    fn user(&mut self, entry: &Line, message: &Json) -> Result<()> {
        self.close_turn()?;
        let ts = entry.ts;
        let id = entry.str("id");
        let mut attrs: Vec<(&str, Value)> = id.map(|id| (attr::ID, id.into())).into_iter().collect();
        attrs.extend([(attr::STATUS, TurnStatus::Running.into()), (attr::STARTED, ts.into())]);
        let turn = self.open(attrs, ts)?;
        let mut attrs: Vec<(&str, Value)> = vec![(attr::ROLE, Role::User.into()), (attr::STATUS, MessageStatus::Done.into())];
        attrs.extend(id.map(|id| (attr::ID, id.into())));
        mark(&mut attrs, entry);
        self.insert(turn, K::Message, attrs, content_text(message.get("content")), ts).map(drop)
    }

    fn assistant(&mut self, entry: &Line, message: &Json) -> Result<()> {
        let ts = entry.ts;
        let turn = match &self.turn {
            Some(open) => open.node,
            None => self.open(vec![(attr::STATUS, TurnStatus::Running.into()), (attr::STARTED, ts.into())], ts)?,
        };
        let model = message_model(message);
        let mut marked = false;
        let mut mark_first = |attrs: &mut Vec<(&str, Value)>| {
            if !std::mem::replace(&mut marked, true) {
                mark(attrs, entry);
            }
        };
        let mut last_message = None;
        for block in message["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some(kind @ ("text" | "thinking")) => {
                    let mut attrs: Vec<(&str, Value)> = vec![(attr::ROLE, Role::Assistant.into()), (attr::STATUS, MessageStatus::Done.into())];
                    if kind == "thinking" {
                        attrs.push((attr::KIND, MessageKind::Thinking.into()));
                    }
                    attrs.extend(model.as_deref().map(|model| (attr::MODEL, model.into())));
                    mark_first(&mut attrs);
                    last_message = Some(self.insert(turn, K::Message, attrs, block[kind].as_str().unwrap_or_default(), ts)?);
                }
                Some("toolCall") => {
                    let call_id = block["id"].as_str();
                    let at = |key: &str| message[key].as_i64();
                    let started = call_id.and_then(|id| self.starts.remove(id)).or_else(|| at("completedAt")).or_else(|| Some(at("timestamp")? + at("duration")?)).unwrap_or(ts);
                    let tool = block["name"].as_str().unwrap_or_default();
                    let mut attrs: Vec<(&str, Value)> = vec![(attr::TOOL, tool.into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, started.into())];
                    attrs.extend(call_id.map(|id| (attr::CALL_ID, id.into())));
                    attrs.extend(block["intent"].as_str().map(|intent| (attr::TITLE, intent.into())));
                    mark_first(&mut attrs);
                    let call = self.insert(turn, K::Call, attrs, "", ts)?;
                    let input = block.get("arguments").map_or_else(|| Ok("{}".to_owned()), serde_json::to_string)?;
                    self.insert(call, K::Input, vec![(attr::FORMAT, "json".into())], input, ts)?;
                    if let (Some(call_id), Some(open)) = (call_id, self.turn.as_mut()) {
                        open.calls.insert(call_id.to_owned(), OpenCall { node: call, started, bash: tool == NATIVE_BASH });
                    }
                }
                _ => {}
            }
        }
        if !marked {
            self.ext(entry, "message")?;
        }
        if let Some(attrs) = usage(message) {
            self.insert(last_message.unwrap_or(turn), K::Usage, attrs, "", ts)?;
        }
        if let Some(open) = self.turn.as_mut() {
            open.last_ts = ts;
            open.status = match message["stopReason"].as_str() {
                Some("error") => TurnStatus::Error,
                Some("aborted") => TurnStatus::Cancelled,
                _ => TurnStatus::Done,
            };
        }
        Ok(())
    }

    fn tool_result(&mut self, entry: &Line, message: &Json) -> Result<()> {
        let call = self.turn.as_ref().zip(message["toolCallId"].as_str()).and_then(|(open, id)| open.calls.get(id).copied());
        let Some(OpenCall { node: call, started, bash }) = call else {
            return self.ext(entry, "message");
        };
        let ts = entry.ts;
        let is_error = message["isError"].as_bool().unwrap_or(false);
        let content = message.get("content");
        let mut attrs: Vec<(&str, Value)> = vec![(attr::IS_ERROR, is_error.into())];
        if bash {
            let mut output = ShellOutput::tool_result(message);
            output.truncated = output.truncated || persistence_truncated(content);
            attrs.extend(output.attrs());
        }
        mark(&mut attrs, entry);
        self.insert(call, K::Result, attrs, content_text(content), ts)?;
        self.set(call, attr::STATUS, if is_error { CallStatus::Error } else { CallStatus::Done }, ts)?;
        self.set(call, attr::ENDED, message["timestamp"].as_i64().unwrap_or(ts).max(started), ts)?;
        if let Some(open) = self.turn.as_mut() {
            open.last_ts = ts;
        }
        Ok(())
    }

    /// omp records when a tool really started in a `tool_execution_start` custom entry, before or after the assistant entry holding the call.
    fn tool_start(&mut self, entry: &Line) -> Result<()> {
        let data = entry.json.get("data");
        let Some(id) = data.and_then(|data| data["toolCallId"].as_str()) else { return Ok(()) };
        let Some(started) = data.and_then(|data| data["startedAt"].as_str().and_then(time::parse_iso_ms).or_else(|| data["startedAt"].as_i64())) else { return Ok(()) };
        match self.turn.as_mut().and_then(|open| open.calls.get_mut(id)) {
            Some(call) => {
                call.started = started;
                let node = call.node;
                self.set(node, attr::STARTED, started, entry.ts)
            }
            None => {
                self.starts.insert(id.to_owned(), started);
                Ok(())
            }
        }
    }

    fn ext(&mut self, entry: &Line, kind: &str) -> Result<()> {
        let parent = match self.turn.as_mut() {
            Some(open) => {
                open.last_ts = entry.ts;
                open.node
            }
            None => self.session,
        };
        self.insert(parent, K::Ext, ext_attrs(kind, entry), entry.raw.as_str(), entry.ts).map(drop)
    }

    fn open(&mut self, attrs: Vec<(&str, Value)>, ts: i64) -> Result<NodeId> {
        let turn = self.insert(self.session, K::Turn, attrs, "", ts)?;
        self.turns.push(turn);
        self.turn = Some(OpenTurn { node: turn, last_ts: ts, status: TurnStatus::Done, calls: HashMap::new() });
        Ok(turn)
    }

    fn close_turn(&mut self) -> Result<()> {
        if let Some(open) = self.turn.take() {
            self.set(open.node, attr::STATUS, open.status, open.last_ts)?;
            self.set(open.node, attr::ENDED, open.last_ts, open.last_ts)?;
        }
        Ok(())
    }
}

fn ext_attrs(kind: &str, line: &Line) -> Vec<(&'static str, Value)> {
    vec![(attr::HARNESS, HARNESS.into()), (attr::TYPE, kind.into()), (X_LINE, line.line.into())]
}

fn mark(attrs: &mut Vec<(&str, Value)>, entry: &Line) {
    attrs.extend([(X_ENTRY, entry.raw.as_str().into()), (X_LINE, entry.line.into())]);
}

pub(crate) fn content_text(content: Option<&Json>) -> String {
    match content {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(blocks)) => blocks.iter().filter(|block| block["type"] == "text").filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn persistence_truncated(content: Option<&Json>) -> bool {
    // OMP caps persisted strings at 500,000 UTF-16 units, dropping one
    // extra unit if the cut would split a surrogate pair.
    let truncated = |text: &str| text.len() >= 499_999 && text.ends_with("\n\n[Session persistence truncated large content]");
    match content {
        Some(Json::String(text)) => truncated(text),
        Some(Json::Array(blocks)) => blocks.iter().filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str()).any(truncated),
        _ => false,
    }
}

// Export needs the native links and selectors, not a second copy of the messages.
#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ArchivedEntry {
    #[serde(rename = "type")]
    kind: Json,
    id: Json,
    parent_id: Json,
    model: Json,
    role: Json,
    timestamp: Json,
}

impl ArchivedEntry {
    fn model_change(&self) -> Option<(Option<&str>, &str)> {
        model_change(self.kind.as_str(), self.role.as_str(), self.model.as_str())
    }
}

pub(crate) fn export_string(dom: &Dom) -> Result<String> {
    let session = dom.root().filter(|node| node.kind == K::Session).ok_or_else(|| Error::new(Errc::Parse, "the DOM has no <session> root"))?;
    let mut raws: Vec<(i64, &str)> = Vec::new();
    for node in dom.iter() {
        let Some(line) = node.int_attr(X_LINE) else { continue };
        let raw = match node.kind {
            K::Ext => Some(node.text.as_str()),
            _ => node.str_attr(X_ENTRY),
        };
        raws.push((line, raw.ok_or_else(|| Error::new(Errc::Parse, format!("<{}> {} has {X_LINE} but no {X_ENTRY}", node.kind, node.id)))?));
    }
    raws.sort_by_key(|(line, _)| *line);

    let mut out = String::new();
    let mut writer = Writer { parent: Json::Null, used: HashSet::new(), first_kept: Vec::new(), entries: Vec::new() };
    let header_line = session.int_attr(X_LINE);
    let mut archive = Vec::new();
    for (line, raw) in &raws {
        out.push_str(raw);
        out.push('\n');
        let entry: ArchivedEntry = serde_json::from_str(raw).unwrap_or_default();
        if let Some(id) = entry.id.as_str() {
            writer.used.insert(id.to_owned());
        }
        if header_line.is_some_and(|header| *line > header) {
            archive.push(entry);
        }
    }
    if raws.is_empty() {
        let id = session.str_attr(attr::NATIVE_ID).or_else(|| session.str_attr(attr::ID)).unwrap_or_default();
        let created = time::format_iso_ms(session.int_attr(attr::CREATED).unwrap_or(0));
        let mut header = json!({"type": "session", "version": 3, "id": id, "timestamp": created, "cwd": session.str_attr(attr::CWD).unwrap_or_default()});
        if let Some(title) = session.str_attr(attr::TITLE) {
            header["title"] = title.into();
        }
        out.push_str(&header.to_string());
        out.push('\n');
    } else if let Some(id) = archive.last().filter(|leaf| leaf.kind.as_str().is_some_and(|kind| kind != "title" && kind != "session")).and_then(|leaf| leaf.id.as_str()) {
        writer.parent = id.into();
    }
    let mut generated = dom.children(session.id).filter(|child| match child.kind {
        K::Turn => !dom.descendants(child.id).any(|node| node.attrs.contains_key(X_LINE)),
        K::Compaction => !child.attrs.contains_key(X_LINE) && child.str_attr(attr::STATUS).is_none_or(|s| s == JobStatus::Done.as_str()) && !child.text.is_empty(),
        _ => false,
    }).peekable();
    // Record a selection even if no turn followed the switch, but don't rewrite
    // an unchanged native archive or infer a selector from a response model.
    if let Some(model) = session.str_attr(attr::MODEL).filter(|model| qualified_selector(model)) {
        let changes = leaf_to_root(&archive, |entry| (entry.id.as_str(), entry.parent_id.as_str())).filter_map(|i| archive[i].model_change());
        let native = resume_selector(changes);
        if native != Some(model) {
            let ts = generated.peek().and_then(|child| child.int_attr(attr::STARTED).or_else(|| child.int_attr(attr::CREATED)))
                .or_else(|| archive.last()?.timestamp.as_str().and_then(time::parse_iso_ms))
                .unwrap_or_else(|| session.int_attr(attr::CREATED).unwrap_or(0));
            writer.emit(session.id, ts, json!({"type": "model_change", "model": model, "resolvedModelIsFallback": false}));
        }
    }
    for child in generated {
        match child.kind {
            K::Turn => writer.turn(dom, child),
            K::Compaction => {
                if child.text == super::session::CONTEXT_CLEARED {
                    writer.emit(child.id, child.int_attr(attr::CREATED).unwrap_or(0), json!({"type": "reset_boundary"}));
                } else {
                    writer.emit(child.id, child.int_attr(attr::CREATED).unwrap_or(0), json!({"type": "compaction", "summary": child.text, "tokensBefore": child.int_attr(attr::TOKENS_BEFORE).unwrap_or(0)}));
                    writer.first_kept.push(writer.entries.len() - 1);
                }
            }
            _ => {}
        }
    }
    for entry in &writer.entries {
        out.push_str(&serde_json::to_string(entry)?);
        out.push('\n');
    }
    Ok(out)
}

struct Writer {
    parent: Json,
    used: HashSet<String>,
    first_kept: Vec<usize>,
    entries: Vec<Map<String, Json>>,
}

impl Writer {
    fn emit(&mut self, node: NodeId, ts: i64, fields: Json) {
        let base = format!("{:08x}", node.0);
        let mut id = base.clone();
        for suffix in 1.. {
            if self.used.insert(id.clone()) {
                break;
            }
            id = format!("{base}-{suffix}");
        }
        for index in self.first_kept.drain(..) {
            self.entries[index].insert("firstKeptEntryId".to_owned(), Json::String(id.clone()));
        }
        let Json::Object(fields) = fields else { return };
        let mut entry = Map::new();
        entry.insert("type".to_owned(), fields["type"].clone());
        entry.insert("id".to_owned(), Json::String(id.clone()));
        entry.insert("parentId".to_owned(), std::mem::replace(&mut self.parent, Json::String(id)));
        entry.insert("timestamp".to_owned(), Json::String(time::format_iso_ms(ts)));
        entry.extend(fields.into_iter().filter(|(name, _)| name != "type"));
        self.entries.push(entry);
    }

    fn turn(&mut self, dom: &Dom, turn: &Node) {
        let ts = turn.int_attr(attr::STARTED).unwrap_or(0);
        let mut group: Vec<&Node> = Vec::new();
        for item in dom.children(turn.id) {
            match (item.kind, item.str_attr(attr::ROLE).and_then(Role::parse)) {
                (K::Message, Some(Role::User)) => {
                    self.assistant(dom, turn.id, &mut group, ts);
                    let message = json!({"role": "user", "content": [{"type": "text", "text": item.text}], "timestamp": ts});
                    self.emit(item.id, ts, json!({"type": "message", "message": message}));
                }
                (K::Message, Some(Role::Assistant)) => group.push(item),
                // A streamed draft can be discarded without ever running. It
                // is transcript UI state, not a replayable native invocation.
                (K::Call, _) if item.int_attr(attr::STARTED).is_some()
                    || !matches!(item.str_attr(attr::STATUS), Some("pending" | "cancelled" | "error"))
                    || dom.children_of_kind(item.id, K::Result).next().is_some() => group.push(item),
                _ => {}
            }
        }
        self.assistant(dom, turn.id, &mut group, ts);
    }

    fn assistant(&mut self, dom: &Dom, turn: NodeId, group: &mut Vec<&Node>, ts: i64) {
        let Some(first) = group.first().map(|node| node.id) else { return };
        let mut model = None;
        let has_call = group.iter().any(|item| item.kind == K::Call);
        let content: Vec<Json> = group
            .iter()
            .map(|item| {
                if item.kind == K::Call {
                    let input = dom.children_of_kind(item.id, K::Input).next();
                    let arguments = input.and_then(|input| serde_json::from_str::<Json>(&input.text).ok()).filter(Json::is_object).unwrap_or_else(|| json!({}));
                    let mut block = json!({"type": "toolCall", "id": item.str_attr(attr::CALL_ID).unwrap_or_default(), "name": item.str_attr(attr::TOOL).unwrap_or_default(), "arguments": arguments});
                    if let Some(intent) = item.str_attr(attr::TITLE) {
                        block["intent"] = intent.into();
                    }
                    return block;
                }
                model = model.or(item.str_attr(attr::MODEL));
                match item.str_attr(attr::KIND).and_then(MessageKind::parse) {
                    Some(MessageKind::Thinking) => json!({"type": "thinking", "thinking": item.text}),
                    _ => json!({"type": "text", "text": item.text}),
                }
            })
            .collect();
        // Live OMP text blocks omit the assistant metadata; message_end projects it into Usage.
        let usage = group.iter().filter(|item| item.kind == K::Message).find_map(|item| dom.children_of_kind(item.id, K::Usage).next());
        let usage = usage.or_else(|| dom.children_of_kind(turn, K::Usage).next());
        let model = model.or_else(|| usage.and_then(|usage| usage.str_attr(attr::MODEL)));
        let (provider, model) = model.and_then(|model| model.split_once('/')).unwrap_or(("unknown", model.unwrap_or("unknown")));
        let api = usage.and_then(|usage| usage.str_attr(X_API)).unwrap_or("unknown");
        let count = |name| usage.and_then(|usage| usage.int_attr(name)).unwrap_or(0);
        let cost = usage.and_then(|usage| usage.attr(attr::COST)).and_then(Value::as_float).unwrap_or(0.0);
        let stop_reason = match dom.get(turn).and_then(|turn| turn.str_attr(attr::STATUS)) {
            _ if has_call => "toolUse",
            Some("error") => "error",
            Some("cancelled") => "aborted",
            _ => "stop",
        };
        let (input, output) = (count(attr::INPUT_TOKENS), count(attr::OUTPUT_TOKENS));
        let usage = json!({"input": input, "output": output, "cacheRead": count(attr::CACHE_READ_TOKENS), "cacheWrite": count(attr::CACHE_WRITE_TOKENS), "totalTokens": input + output,
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": cost}});
        let message = json!({"role": "assistant", "content": content, "api": api, "provider": provider, "model": model, "usage": usage, "stopReason": stop_reason, "timestamp": ts});
        self.emit(first, ts, json!({"type": "message", "message": message}));
        for call in group.drain(..).filter(|item| item.kind == K::Call) {
            let id = call.str_attr(attr::CALL_ID).unwrap_or_default();
            let started = call.int_attr(attr::STARTED).unwrap_or(ts);
            self.emit(call.id, started, json!({"type": "custom", "customType": "tool_execution_start", "data": {"toolCallId": id, "startedAt": time::format_iso_ms(started)}}));
            let Some(result) = dom.children_of_kind(call.id, K::Result).next() else { continue };
            let ended = call.int_attr(attr::ENDED).unwrap_or(started).max(started);
            let message = json!({"role": "toolResult", "toolCallId": id, "toolName": call.str_attr(attr::TOOL).unwrap_or_default(),
                "content": [{"type": "text", "text": result.text}], "isError": result.bool_attr(attr::IS_ERROR).unwrap_or(false), "timestamp": ended});
            self.emit(result.id, ended, json!({"type": "message", "message": message}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{MemorySink, schema::native_attr::OMP_OUTPUT_ARTIFACT};

    #[test]
    fn shell_output_native_import() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("saved.jsonl");
        let mut data = String::from(concat!(
            "{\"type\":\"session\",\"version\":3,\"id\":\"saved\"}\n",
            "{\"type\":\"message\",\"id\":\"a\",\"message\":{\"role\":\"assistant\",\"content\":[",
            "{\"type\":\"toolCall\",\"name\":\"bash\",\"id\":\"raw\"},",
            "{\"type\":\"toolCall\",\"name\":\"bash\",\"id\":\"capped\"},",
            "{\"type\":\"toolCall\",\"name\":\"bash\",\"id\":\"inline\"},",
            "{\"type\":\"toolCall\",\"name\":\"bash\",\"id\":\"persisted\"},",
            "{\"type\":\"toolCall\",\"name\":\"read\",\"id\":\"unrelated\"}]}}\n",
            "{\"type\":\"message\",\"id\":\"b\",\"parentId\":\"a\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"raw\",\"toolName\":\"bash\",\"content\":[{\"type\":\"text\",\"text\":\"minimized view\"}],\"details\":{\"meta\":{\"minimized\":{\"filter\":\"test\",\"inputBytes\":10000,\"outputBytes\":14,\"artifactId\":\"0\"}}}}}\n",
            "{\"type\":\"message\",\"id\":\"c\",\"parentId\":\"b\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"capped\",\"toolName\":\"bash\",\"content\":[{\"type\":\"text\",\"text\":\"capped view\"}],\"details\":{\"meta\":{\"truncation\":{\"direction\":\"tail\",\"artifactId\":\"1\",\"artifactElidedBytes\":5000}}}}}\n",
            "{\"type\":\"message\",\"id\":\"d\",\"parentId\":\"c\",\"message\":{\"role\":\"toolResult\",\"toolCallId\":\"unrelated\",\"toolName\":\"bash\",\"content\":[{\"type\":\"text\",\"text\":\"unrelated payload\"}],\"details\":{\"meta\":{\"truncation\":{\"direction\":\"tail\",\"artifactId\":\"2\"}}}}}\n",
        ));
        let inline = "complete output";
        // A capped text block can end one unit early to avoid splitting a surrogate pair.
        let persisted = format!("{}\n\n[Session persistence truncated large content]", "x".repeat(499_999));
        for (id, parent_id, call_id, text) in [("e", "d", "inline", inline), ("f", "e", "persisted", persisted.as_str())] {
            let entry = json!({
                "type": "message", "id": id, "parentId": parent_id,
                "message": {"role": "toolResult", "toolCallId": call_id, "toolName": NATIVE_BASH,
                    "content": [{"type": "text", "text": text}]},
            });
            data.push_str(&entry.to_string());
            data.push('\n');
        }
        std::fs::write(&path, data).unwrap();
        let sink = MemorySink::new();
        OmpNative::import(&path, &sink).unwrap();

        let dom = sink.dom();
        assert_eq!(dom.root().unwrap().str_attr(X_SESSION_FILE), None);
        for (text, artifact, truncated) in [
            ("minimized view", Some("0"), Some(true)),
            ("capped view", None, Some(true)),
            ("unrelated payload", None, None),
            (inline, None, Some(false)),
            (persisted.as_str(), None, Some(true)),
        ] {
            let result = dom.iter().find(|node| node.kind == K::Result && node.text == text).unwrap();
            assert_eq!(result.str_attr(OMP_OUTPUT_ARTIFACT), artifact);
            assert_eq!(result.bool_attr(attr::TRUNCATED), truncated);
        }
    }
}
