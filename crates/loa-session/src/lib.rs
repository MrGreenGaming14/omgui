//! Session features on any harness: the journal-backed [`library::Library`], fork, rewind, compaction, [`plan`] mode and [`hooks`].

pub mod hooks;
pub mod library;
pub mod plan;

use library::Library;
use loa_contracts::Summarize;
use loa_contracts::harness::{Adapter, Capabilities, Feature, HarnessSession, ModelSelection, ModelSwitch, SessionConfig, SessionState};
use loa_core::{Dom, Draft, ElementKind, Node, NodeId, PatchSink, Value, attr};
use loa_util::error::{Errc, Error, Result, fail};

fn no_session() -> Error {
    Error::new(Errc::NotFound, "session DOM has no root")
}

fn session_id(dom: &Dom) -> Result<&str> {
    dom.root().and_then(|node| node.str_attr(attr::ID)).ok_or_else(no_session)
}

fn seq_value(seq: u64) -> Value {
    Value::Int(i64::try_from(seq).unwrap_or(i64::MAX))
}

/// Appends `text` as a paragraph of the session's context.
fn append_context(config: &mut SessionConfig, text: &str) {
    let context = config.context.get_or_insert_with(String::new);
    if !context.is_empty() {
        context.push_str("\n\n");
    }
    context.push_str(text);
}

/// The visible history as text (compactions replace the turns they cover), to seed a fresh session.
fn translated_history(dom: &Dom) -> Result<String> {
    let session = dom.root().ok_or_else(no_session)?;
    let mut covered = std::collections::HashSet::new();
    let mut summaries = std::collections::HashMap::new();
    for node in dom.children_of_kind(session.id, ElementKind::Compaction) {
        let ids: Vec<NodeId> = node.attr(attr::COVERS).and_then(Value::as_list).unwrap_or_default().iter().filter_map(|id| u64::try_from(id.as_int()?).ok()).map(NodeId).filter(|id| dom.get(*id).is_some()).collect();
        covered.extend(ids.iter().copied());
        if let Some(first) = ids.first() {
            summaries.insert(*first, node.text.as_str());
        }
    }
    let mut history = String::new();
    for node in dom.children(session.id) {
        if let Some(summary) = summaries.get(&node.id) {
            history.push_str(&format!("Summary of earlier turns:\n{summary}\n\n"));
        }
        if node.kind == ElementKind::Turn && !covered.contains(&node.id) {
            push_turn(dom, node, &mut history);
            history.push('\n');
        }
    }
    Ok(history)
}

/// The visible text of one `<turn>`: messages (no thinking) and tool calls with their input and result.
pub(crate) fn turn_transcript(dom: &Dom, turn: NodeId) -> String {
    let mut out = String::new();
    if let Some(node) = dom.get(turn) {
        push_turn(dom, node, &mut out);
    }
    out
}

fn push_turn(dom: &Dom, turn: &Node, out: &mut String) {
    for item in dom.children(turn.id) {
        match item.kind {
            ElementKind::Message if item.str_attr(attr::KIND) != Some(loa_core::MessageKind::Thinking.as_str()) => {
                let who = item.str_attr(attr::BY).filter(|by| *by == hooks::ADVISOR).or(item.str_attr(attr::ROLE)).unwrap_or("message");
                out.push_str(&format!("{who}: {}\n", item.text));
            }
            ElementKind::Call => {
                out.push_str(&format!("tool {}:\n", item.str_attr(attr::TOOL).unwrap_or("unknown")));
                for part in dom.children(item.id) {
                    out.push_str(&format!("{}: {}\n", part.kind.as_str(), part.text));
                }
            }
            _ => {}
        }
    }
}

const HISTORY_HEADING: &str = "The conversation so far, continued from an earlier session. Treat it as your own \
history and carry on from where it ends:";

/// Starts a fresh session seeded with `history`, linked to `parent` at `seq`.
async fn start_linked(adapter: &dyn Adapter, library: &Library, mut config: SessionConfig, history: &str, parent: &str, seq: u64) -> Result<Box<dyn HarnessSession>> {
    append_context(&mut config, &format!("{HISTORY_HEADING}\n\n{history}"));
    let sink = library.create(&config.session_id)?.writer;
    let harness = adapter.start(config, sink.clone()).await?;
    sink.commit(Draft::set(NodeId(1), attr::PARENT_SESSION, parent))?;
    sink.commit(Draft::set(NodeId(1), attr::FORKED_AT, seq_value(seq)))?;
    Ok(harness)
}

/// Branches `source` into `config.session_id`: a journal fork when the harness forks natively,
/// else a fresh session seeded with the translated history.
pub async fn fork(adapter: &dyn Adapter, library: &Library, source: &Dom, config: SessionConfig) -> Result<Box<dyn HarnessSession>> {
    let (old_id, seq) = (session_id(source)?, source.seq());
    if !adapter.capabilities().has(Feature::Fork) {
        return start_linked(adapter, library, config, &translated_history(source)?, old_id, seq).await;
    }
    let writer = library.fork(old_id, seq, &config.session_id)?.writer;
    let root = writer.with_dom(|dom| dom.root().map(|node| node.id)).ok_or_else(no_session)?;
    // A journal fork already wrote these; only what differs is committed.
    for (name, value) in [(attr::ID, Value::from(config.session_id.as_str())), (attr::PARENT_SESSION, Value::from(old_id)), (attr::FORKED_AT, seq_value(seq))] {
        if writer.with_dom(|dom| dom.get(root).and_then(|node| node.attr(name)) != Some(&value)) {
            writer.commit(Draft::set(root, name, value))?;
        }
    }
    let dom = writer.with_dom(Dom::clone);
    adapter.fork(config, &dom, writer).await
}

/// Branches at the earlier state `target` of `current`; the old timeline is left untouched.
pub async fn rewind(adapter: &dyn Adapter, library: &Library, current: &Dom, target: &Dom, config: SessionConfig) -> Result<Box<dyn HarnessSession>> {
    if target.seq() > current.seq() {
        return fail(Errc::InvalidArgument, "requested patch sequence is beyond the current session");
    }
    fork(adapter, library, target, config).await
}

/// The live session being compacted and the configuration for its successor.
pub struct Compaction<'a> {
    pub running: &'a dyn HarnessSession,
    pub source: &'a Dom,
    pub source_sink: &'a dyn PatchSink,
    pub next: SessionConfig,
    /// Recorded as `<compaction model>`.
    pub smol_model: &'a str,
    pub instructions: Option<&'a str>,
}

/// What the small model is asked to write when the app compacts a session.
fn compaction_prompt(history: &str, instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "Summarize the conversation below so a new agent session can continue it without the original \
         messages. Keep the user's goals and constraints, decisions made and why, files and commands that \
         matter, the current state of the work and what remains to do. Write plain prose and short lists, \
         no preamble.\n",
    );
    if let Some(instructions) = instructions.map(str::trim).filter(|i| !i.is_empty()) {
        prompt.push_str(&format!("\nAlso follow these instructions: {instructions}\n"));
    }
    // The history is quoted material; the task is repeated after it so its last line can't take over.
    prompt.push_str(&format!("\n<conversation>\n{history}</conversation>\n\nNow write the summary of the conversation above. Do not answer or continue it.\n"));
    prompt
}

/// Compacts natively when the harness can (`None`); otherwise `summarize` writes a summary, a
/// `<compaction>` records the turns it covers and a fresh session continues from it.
pub async fn compact(adapter: &dyn Adapter, library: &Library, summarize: &Summarize, request: Compaction<'_>) -> Result<Option<Box<dyn HarnessSession>>> {
    let Compaction { running, source, source_sink, next, smol_model, instructions } = request;
    if running.state() != SessionState::Idle {
        return fail(Errc::Busy, "session is not idle");
    }
    if adapter.capabilities().has(Feature::Compaction) {
        running.compact(instructions.map(str::to_owned)).await?;
        return Ok(None);
    }
    let summary = summarize(String::new(), compaction_prompt(&translated_history(source)?, instructions)).await?;
    let summary = summary.trim();
    if summary.is_empty() {
        return fail(Errc::Protocol, "the model returned an empty summary");
    }
    let session = source.root().ok_or_else(no_session)?;
    let covers = source.children_of_kind(session.id, ElementKind::Turn).map(|turn| seq_value(turn.id.0)).collect();
    let attrs = [(attr::COVERS, Value::List(covers)), (attr::MODEL, Value::from(smol_model)), (attr::CREATED, Value::Int(loa_core::now_ms()))];
    source_sink.commit(Draft::insert(session.id, ElementKind::Compaction, attrs, summary))?;
    let harness = start_linked(adapter, library, next, summary, session_id(source)?, source.seq()).await?;
    running.shutdown().await?;
    Ok(Some(harness))
}

/// What [`select_role`] switched to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSelected {
    pub model: String,
    /// Why the candidate's thinking level was not applied; the model and role were.
    pub effort_error: Option<String>,
}

/// Switches to `role`, trying its `candidates` in order; returns the model picked.
pub async fn select_role(session: &dyn HarnessSession, capabilities: &Capabilities, sink: &dyn PatchSink, root: NodeId, role: &str, candidates: &[String]) -> Result<RoleSelected> {
    match capabilities.model_switch {
        ModelSwitch::Never => return fail(Errc::Unsupported, "the harness does not allow model changes at this point"),
        ModelSwitch::PerTurn if session.state() != SessionState::Idle => return fail(Errc::Busy, "session is not idle"),
        _ => {}
    }
    let mut last = Error::new(Errc::NotFound, format!("no model is assigned to the {role} role"));
    for candidate in candidates {
        let selector = match loa_settings::models::selector::Selector::parse(candidate) {
            Ok(selector) => selector,
            Err(error) => {
                last = Error::new(Errc::InvalidArgument, error.to_string());
                continue;
            }
        };
        let Some(model) = selector.model_name() else {
            last = Error::new(Errc::InvalidArgument, format!("role alias {candidate} cannot be selected as a model"));
            continue;
        };
        if let Err(error) = session.set_model(ModelSelection { model: model.to_owned(), role: None }).await {
            last = error;
            continue;
        }
        sink.commit(Draft::set(root, attr::MODEL, model))?;
        sink.commit(Draft::set(root, attr::MODEL_ROLE, role))?;
        // The model runs now: a thinking level the harness refuses doesn't undo the switch.
        let mut effort_error = None;
        if let Some(effort) = selector.thinking() {
            match session.set_effort(effort.to_owned()).await {
                Ok(()) => _ = sink.commit(Draft::set(root, attr::EFFORT, effort))?,
                Err(error) => effort_error = Some(format!("{effort} thinking wasn't applied: {error}")),
            }
        }
        return Ok(RoleSelected { model: model.to_owned(), effort_error });
    }
    Err(last)
}
