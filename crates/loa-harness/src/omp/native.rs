//! omp's JSONL session files. Import maps the active path (leaf = last entry, walked up by `parentId`) onto the DOM
//! and keeps every entry's exact line (`x-omp-entry`, position in `x-omp-line`), other lines as `<ext harness="omp">`
//! text and entries off the path as `<ext type="branch">`, so export reproduces the file. Old files are migrated to
//! version 3 like omp does; malformed lines are skipped. DOM content added after an import is appended as new entries.

use super::HARNESS;
use super::mapper::{message_model, usage};
use crate::kit::{NativeCodec, NativeSession, native};
use loa_core::{CallStatus, Dom, Draft, ElementKind as K, MessageKind, MessageStatus, Node, NodeId, PatchSink, Role, SCHEMA_VERSION, SessionMode, TurnStatus, Value, attr};
use loa_util::error::{Errc, Error, Result};
use loa_util::time;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The exact JSON line of the entry an element stands for.
const X_ENTRY: &str = "x-omp-entry";
/// The position of that line among the file's non-blank, valid lines.
const X_LINE: &str = "x-omp-line";
/// Root attribute naming the native file a session resumes from.
pub const X_SESSION_FILE: &str = "x-omp-session-file";
/// Session file version this module reads and writes.
const VERSION: u64 = 3;

/// Reads an omp session file into the empty `sink`; `node` owns the session.
pub fn import(path: &Path, sink: &dyn PatchSink, node: &str) -> Result<()> {
    import_str(&std::fs::read_to_string(path)?, sink, node)
}

/// The omp [`NativeCodec`]; imports are owned by the local node (`""`).
pub struct OmpNative;

impl NativeCodec for OmpNative {
    fn import(path: &Path, sink: &dyn PatchSink) -> Result<()> {
        import(path, sink, "")
    }

    fn export(dom: &Dom, out: &Path) -> Result<()> {
        Ok(std::fs::write(out, export_string(dom)?)?)
    }

    /// `~/.omp/agent/sessions/<project>/<name>.jsonl`, titled by their `title` line.
    fn discover(home: &Path) -> Vec<NativeSession> {
        let files = native::walk(&home.join(".omp/agent/sessions"), 1, &|name| name.ends_with(".jsonl"));
        files
            .into_iter()
            .filter_map(|path| {
                let first = std::fs::File::open(&path).ok().and_then(|f| std::io::BufRead::lines(std::io::BufReader::new(f)).next()?.ok());
                let first = first.and_then(|line| serde_json::from_str::<Json>(&line).ok()).filter(|line| line["type"] == "title");
                let title = first.and_then(|line| line["title"].as_str().map(str::to_owned));
                NativeSession::at(HARNESS, path.clone(), native::parent_name(&path), title)
            })
            .collect()
    }
}

/// One non-blank, valid JSON object line of the file.
struct Line {
    /// Position among the file's valid lines.
    line: i64,
    /// The line as it goes back out: verbatim, or re-serialized after a migration.
    raw: String,
    json: Map<String, Json>,
    changed: bool,
    /// Unix milliseconds of the entry.
    ts: i64,
}

impl Line {
    fn str(&self, key: &str) -> Option<&str> {
        self.json.get(key).and_then(Json::as_str)
    }
}

pub(crate) fn import_str(text: &str, sink: &dyn PatchSink, node: &str) -> Result<()> {
    let lines = text.lines().filter(|raw| !raw.trim().is_empty()).filter_map(|raw| match serde_json::from_str::<Json>(raw) {
        Ok(Json::Object(json)) => Some((raw, json)),
        _ => None,
    });
    let mut lines = lines.enumerate().map(|(index, (raw, json))| Line { line: index as i64, raw: raw.to_owned(), json, changed: false, ts: 0 });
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

    let title = title_slot.as_ref().and_then(|slot| slot.str("title")).or_else(|| header.str("title"));
    let id = header.str("id").unwrap_or_default();
    let mut attrs: Vec<(&str, Value)> = vec![(attr::ID, id.into()), (attr::HARNESS, HARNESS.into()), (attr::NODE, node.into()), (attr::CREATED, header.ts.into())];
    attrs.extend([(attr::SCHEMA, Value::Int(i64::from(SCHEMA_VERSION))), (attr::NATIVE_ID, id.into())]);
    attrs.extend(header.str("cwd").map(|cwd| (attr::CWD, cwd.into())));
    attrs.extend(title.map(|title| (attr::TITLE, title.into())));
    attrs.extend([(X_ENTRY, header.raw.as_str().into()), (X_LINE, header.line.into())]);
    let session = sink.commit_at(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), header.ts)?.node;

    let mut importer = Importer { sink, session, turn: None, turns: Vec::new() };
    if let Some(slot) = &title_slot {
        importer.insert(session, K::Ext, ext_attrs("title", slot), slot.raw.as_str(), header.ts)?;
    }
    let path = active_path(&entries);
    for &index in &path {
        importer.entry(&entries[index])?;
    }
    importer.close_turn()?;
    let on_path: HashSet<usize> = path.into_iter().collect();
    for (_, entry) in entries.iter().enumerate().filter(|(index, _)| !on_path.contains(index)) {
        importer.insert(session, K::Ext, ext_attrs("branch", entry), entry.raw.as_str(), entry.ts)?;
    }
    Ok(())
}

/// Brings a file to version 3 like omp's migrations: v1 entries get ids from their position (first entry
/// `00000001`), a linear parent chain and `firstKeptEntryId` for compaction's `firstKeptEntryIndex` (which counts
/// the header); v2 `hookMessage` roles become `custom`.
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

/// Indices of the entries from the root to the leaf (the last entry), following `parentId`, stopping on a repeated id.
fn active_path(entries: &[Line]) -> Vec<usize> {
    let by_id: HashMap<&str, usize> = entries.iter().enumerate().filter_map(|(index, entry)| Some((entry.str("id")?, index))).collect();
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let mut current = entries.len().checked_sub(1);
    while let Some(index) = current {
        let entry = &entries[index];
        if entry.str("id").is_some_and(|id| !seen.insert(id)) {
            break;
        }
        path.push(index);
        current = entry.str("parentId").and_then(|parent| by_id.get(parent).copied());
    }
    path.reverse();
    path
}

/// The turn entries are currently added to.
struct OpenTurn {
    node: NodeId,
    /// Timestamp of the last entry placed in the turn: its `ended`.
    last_ts: i64,
    /// Status set at close, from the last assistant `stopReason`.
    status: TurnStatus,
    /// `<call>` nodes by tool call id.
    calls: HashMap<String, NodeId>,
}

struct Importer<'a> {
    sink: &'a dyn PatchSink,
    session: NodeId,
    turn: Option<OpenTurn>,
    turns: Vec<NodeId>,
}

impl Importer<'_> {
    fn insert(&self, parent: NodeId, kind: K, attrs: Vec<(&str, Value)>, text: impl Into<String>, ts: i64) -> Result<NodeId> {
        Ok(self.sink.commit_at(Draft::insert(parent, kind, attrs, text), ts)?.node)
    }

    fn set(&self, node: NodeId, name: &str, value: impl Into<Value>, ts: i64) -> Result<()> {
        self.sink.commit_at(Draft::set(node, name, value), ts).map(drop)
    }

    /// Maps one entry of the active path.
    fn entry(&mut self, entry: &Line) -> Result<()> {
        let (session, ts) = (self.session, entry.ts);
        let kind = entry.str("type").unwrap_or_default();
        match kind {
            "message" => return self.message(entry),
            "compaction" => {
                let mut attrs: Vec<(&str, Value)> = vec![(attr::COVERS, Value::List(self.turns.iter().map(|t| Value::from(*t)).collect()))];
                attrs.extend(entry.json.get("tokensBefore").and_then(Json::as_i64).map(|tokens| (attr::TOKENS_BEFORE, tokens.into())));
                attrs.push((attr::CREATED, ts.into()));
                mark(&mut attrs, entry);
                return self.insert(session, K::Compaction, attrs, entry.str("summary").unwrap_or_default(), ts).map(drop);
            }
            "model_change" if matches!(entry.str("role"), None | Some("default")) => entry.str("model").map(|m| self.set(session, attr::MODEL, m, ts)),
            "thinking_level_change" => entry.str("thinkingLevel").map(|level| self.set(session, attr::EFFORT, level, ts)),
            "mode_change" => Some(self.set(session, attr::MODE, if entry.str("mode") == Some("plan") { SessionMode::Plan } else { SessionMode::Normal }, ts)),
            "title_change" => entry.str("title").map(|title| self.set(session, attr::TITLE, title, ts)),
            _ => None,
        }
        .transpose()?;
        self.ext(entry, kind)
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
                    let mut attrs: Vec<(&str, Value)> = vec![(attr::TOOL, block["name"].as_str().unwrap_or_default().into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, ts.into())];
                    attrs.extend(call_id.map(|id| (attr::CALL_ID, id.into())));
                    attrs.extend(block["intent"].as_str().map(|intent| (attr::TITLE, intent.into())));
                    mark_first(&mut attrs);
                    let call = self.insert(turn, K::Call, attrs, "", ts)?;
                    let input = block.get("arguments").map_or_else(|| Ok("{}".to_owned()), serde_json::to_string)?;
                    self.insert(call, K::Input, vec![(attr::FORMAT, "json".into())], input, ts)?;
                    if let (Some(call_id), Some(open)) = (call_id, self.turn.as_mut()) {
                        open.calls.insert(call_id.to_owned(), call);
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
        let Some(call) = call else {
            return self.ext(entry, "message");
        };
        let ts = entry.ts;
        let is_error = message["isError"].as_bool().unwrap_or(false);
        let mut attrs: Vec<(&str, Value)> = vec![(attr::IS_ERROR, is_error.into())];
        mark(&mut attrs, entry);
        self.insert(call, K::Result, attrs, content_text(message.get("content")), ts)?;
        self.set(call, attr::STATUS, if is_error { CallStatus::Error } else { CallStatus::Done }, ts)?;
        self.set(call, attr::ENDED, ts, ts)?;
        if let Some(open) = self.turn.as_mut() {
            open.last_ts = ts;
        }
        Ok(())
    }

    /// Keeps an entry as `<ext type>` under the open turn, or the session.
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

/// Attributes of an `<ext>` that keeps `line` as its text.
fn ext_attrs(kind: &str, line: &Line) -> Vec<(&'static str, Value)> {
    vec![(attr::HARNESS, HARNESS.into()), (attr::TYPE, kind.into()), (X_LINE, line.line.into())]
}

/// Adds the entry's raw line and position to an element's attributes.
fn mark(attrs: &mut Vec<(&str, Value)>, entry: &Line) {
    attrs.extend([(X_ENTRY, entry.raw.as_str().into()), (X_LINE, entry.line.into())]);
}

/// Text of a message `content`: the string, or the text blocks joined by newlines.
pub(crate) fn content_text(content: Option<&Json>) -> String {
    match content {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(blocks)) => blocks.iter().filter(|block| block["type"] == "text").filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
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
    let mut last = None;
    for (_, raw) in &raws {
        out.push_str(raw);
        out.push('\n');
        last = serde_json::from_str::<Json>(raw).ok();
        if let Some(id) = last.as_ref().and_then(|entry| entry["id"].as_str()) {
            writer.used.insert(id.to_owned());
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
    } else if let Some(leaf) = last.filter(|leaf| leaf["type"].as_str().is_some_and(|kind| kind != "title" && kind != "session") && leaf["id"].is_string()) {
        // The last entry in the file is the leaf of the imported active path.
        writer.parent = leaf["id"].clone();
    }
    for child in dom.children(session.id) {
        match child.kind {
            K::Turn if !dom.descendants(child.id).any(|node| node.attrs.contains_key(X_LINE)) => writer.turn(dom, child),
            K::Compaction if !child.attrs.contains_key(X_LINE) => {
                writer.emit(child.id, child.int_attr(attr::CREATED).unwrap_or(0), json!({"type": "compaction", "summary": child.text, "tokensBefore": child.int_attr(attr::TOKENS_BEFORE).unwrap_or(0)}));
                writer.first_kept.push(writer.entries.len() - 1);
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

/// Builds entries for DOM content that has no raw line.
struct Writer {
    /// Id of the last entry written, the parent of the next one.
    parent: Json,
    /// Entry ids already in the file.
    used: HashSet<String>,
    /// Indices of synthesized compactions waiting for the next entry's id.
    first_kept: Vec<usize>,
    entries: Vec<Map<String, Json>>,
}

impl Writer {
    /// Appends `fields` (with its `type`) as an entry linked to the previous one.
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

    /// Writes a live turn: user messages, then each run of assistant messages and calls as one assistant message
    /// followed by the calls' results.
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
                (K::Message, Some(Role::Assistant)) | (K::Call, _) => group.push(item),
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
        let (provider, model) = model.and_then(|model| model.split_once('/')).unwrap_or(("unknown", model.unwrap_or("unknown")));
        let usage = group.iter().filter(|item| item.kind == K::Message).find_map(|item| dom.children_of_kind(item.id, K::Usage).next());
        let usage = usage.or_else(|| dom.children_of_kind(turn, K::Usage).next());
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
        let message = json!({"role": "assistant", "content": content, "api": "unknown", "provider": provider, "model": model, "usage": usage, "stopReason": stop_reason, "timestamp": ts});
        self.emit(first, ts, json!({"type": "message", "message": message}));
        for call in group.drain(..).filter(|item| item.kind == K::Call) {
            let Some(result) = dom.children_of_kind(call.id, K::Result).next() else { continue };
            let message = json!({"role": "toolResult", "toolCallId": call.str_attr(attr::CALL_ID).unwrap_or_default(), "toolName": call.str_attr(attr::TOOL).unwrap_or_default(),
                "content": [{"type": "text", "text": result.text}], "isError": result.bool_attr(attr::IS_ERROR).unwrap_or(false), "timestamp": ts});
            self.emit(result.id, ts, json!({"type": "message", "message": message}));
        }
    }
}
