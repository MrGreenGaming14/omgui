mod actions;
mod api;
pub mod board;
pub(crate) mod exec;
pub(crate) mod incidents;
mod library;
mod native_board;
pub(crate) mod pings;
pub(crate) mod runner;
mod runs;
mod snapshot;

pub use actions::JamAction;
pub use runner::DoneArgs;
pub use snapshot::JamSnapshot;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, Prompt};
use omgui_contracts_base::tools::{ToolOutput, ToolSpec};
use omgui_core::{Dom, ElementKind, Node, NodeId, TurnStatus, answer, attr};
use omgui_jam::board::{AutoState, Board};
use omgui_jam::run::Resolve;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::delegation::{self as interop, Effects, Runtime, Operation, Reply, Request, sessions::Change};
pub use board::label_slug;
use board::{ChannelArgs, EditArgs, GraphArgs, GraphWriteArgs, PostArgs, ReadArgs, ReplyArgs, StatusArgs, TitlesArgs};

#[derive(Default)]
pub(crate) struct State {
    pings: pings::Queue,
    incidents: incidents::Wakes,
    exec: exec::Programs,
    runs: runner::Runs,
    snapshots: std::sync::Arc<snapshot::RunSnapshots>,
    members: HashMap<String, String>,
    pub(super) digests: HashMap<String, Instant>,
}

#[derive(Clone, Debug)]
pub enum Op {
    Titles(TitlesArgs), Read(ReadArgs), Post(PostArgs), Edit(EditArgs), Reply(ReplyArgs),
    Status(StatusArgs), Channel(ChannelArgs), Done(runner::DoneArgs),
    Graph(GraphArgs), GraphWrite(GraphWriteArgs), Incident(IncidentArgs),
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IncidentArgs {
    run: String,
    incident: u32,
    action: String,
    outcome: Option<String>,
}

fn incident_action(action: &str, outcome: Option<String>) -> Result<Resolve, String> {
    match action {
        "retry" => Ok(Resolve::Retry),
        "skip" => Ok(Resolve::Skip { outcome: outcome.ok_or("Supply an outcome when skipping a node.")? }),
        "fail" => Ok(Resolve::Fail),
        _ => Err("Use action retry, skip or fail.".into()),
    }
}

pub fn specs(send: &mpsc::Sender<Request>) -> Vec<ToolSpec> {
    board_specs(&BoardCaller::Session(send.clone()))
}

#[derive(Clone)]
enum BoardCaller {
    Session(mpsc::Sender<Request>),
    Native { app: std::sync::Weak<crate::Inner>, member: std::sync::Arc<str> },
}

fn board_specs(send: &BoardCaller) -> Vec<ToolSpec> {
    vec![
        spec(send, "board_titles", "Skim visible posts by title, author, reply count, unread and mention flags, plus all member status lines. Optionally filter posts by channel or since (Unix milliseconds). No post or reply content is returned.", Op::Titles),
        spec(send, "board_read", "Open visible threads by post or reply ID, including full post content and every reply. Marks the returned items read.", Op::Read),
        spec(send, "board_post", "Publish a one-line title and Markdown content to the jam board. Omit channel to post to your main channel. Mention another member by @label to ping them.", Op::Post),
        spec(send, "board_edit", "Edit the title or Markdown content of a post you authored, or the content of a reply you authored. Pass only the fields you want to change.", Op::Edit),
        spec(send, "board_reply", "Add a Markdown reply to a thread by post ID. Pings the post author and any @labels you mention.", Op::Reply),
        spec(send, "board_status", "Set your one-line status so other members can skim what you are doing. Use empty text to clear it.", Op::Status),
        spec(send, "board_channel", "Create a private channel or add members to one you can see. Use a #channel name and supply members as @labels from board_titles.", Op::Channel),
        spec(send, "jam_done", "Report your graph node's outcome and summary before ending your turn. Choose one of the outcomes in your opening prompt. Supply items if the graph needs a list for fan-out.", Op::Done),
        spec(send, "jam_graph", "Read a jam run's top-level graph as TOML, plus node states, outcomes, visits, open incidents, and any programs waiting for user approval. Omit run to read the latest run.", Op::Graph),
        spec(send, "jam_graph_write", "Lead only: apply a complete graph in TOML. Agent nodes may specify access: read-only (default), ask, edits, or full. The board and lead both limit access. Pass a run ID to revise a run, or omit it to start a new one when none is live. The paused flag only affects new runs. Use jam_graph to read back the graph and node states.", Op::GraphWrite),
        spec(send, "jam_incident", "Lead only: resolve a held execution incident. Use jam_graph to find its run and incident IDs. Use action retry, skip (with a declared outcome other than failed), or fail.", Op::Incident),
    ]
}

fn spec<A: DeserializeOwned + JsonSchema + Send + 'static>(send: &BoardCaller, name: &'static str, description: &'static str, op: fn(A) -> Op) -> ToolSpec {
    let send = send.clone();
    ToolSpec::typed(name, description, move |ctx, args| {
        let send = send.clone();
        async move {
            let op = op(args);
            let result = match send {
                BoardCaller::Session(send) => match interop::submit(send, ctx.session_id, Operation::Jam(op)).await {
                    Some(Reply::Jam(result)) => result,
                    _ => return Ok(interop::problem("interop_busy")),
                },
                BoardCaller::Native { app, member } => native_board::dispatch(app, &member, op),
            };
            Ok(match result {
                Ok(result) => ToolOutput::text(result), // lint:allow agent tool output
                Err(error) => ToolOutput::error(error),
            })
        }
    }).read_only()
}

pub(crate) fn handle(app: &mut Runtime, caller: &str, op: Op) -> (Result<String, String>, Effects) {
    let mut task = Effects::none();
    let result = (|| {
        let root = root_of(app, caller).ok_or("This session is not in a jam. The user can start one by sending jammin.")?;
        board::join(app, &root, caller)?;
        let mut result = match op {
            Op::Done(args) => runner::done(app, caller, args),
            Op::GraphWrite(_) if caller != root => Err("Only the jam lead can change the graph. Use jam_graph to read it.".into()),
            Op::GraphWrite(args) => runner::write_graph(app, &root, args.run.as_deref(), &args.toml, args.paused).map(|(text, effects)| {
                task = effects;
                text
            }),
            Op::Incident(_) if caller != root => Err("Only the jam lead can resolve incidents.".into()),
            Op::Incident(args) => incident_action(&args.action, args.outcome).and_then(|action| {
                task = runner::resolve_incident(app, &root, &args.run, args.incident, action, caller)?;
                Ok(format!("Resolved jam incident {}#{}.", args.run, args.incident))
            }),
            op => board::handle(app, &root, caller, op),
        };
        let snapshot = app.services.boards.load(&root).map_err(|error| error.to_string())?;
        let text = match &mut result { Ok(text) | Err(text) => text };
        let _ = write!(text, "\n\n{} unread", unread_count(&snapshot, caller));
        result
    })();
    (result, task)
}

// Counts don't need a sorted digest or copies of the titles and author labels.
fn unread_count(board: &Board, viewer: &str) -> usize {
    board.posts.iter().filter(|post| board.can_see(viewer, &post.channel)).map(|post| {
        usize::from(board.is_unread(viewer, &post.id, &post.author))
            + post.replies.iter().filter(|reply| board.is_unread(viewer, &reply.id, &reply.author)).count()
    }).sum()
}

pub(crate) fn root_of(app: &Runtime, session: &str) -> Option<String> {
    let root = interop::ancestors(app, session).ok()?.pop()?;
    app.services.boards.exists(&root).then_some(root)
}

pub(crate) fn join_as(app: &mut Runtime, root: &str, caller: &str, label: &str) -> Result<(), String> {
    app.services.boards.join(root, caller, label).map_err(|error| error.to_string())?;
    remember(app, root, caller);
    Ok(())
}

fn remember(app: &mut Runtime, root: &str, caller: &str) {
    let members = &mut app.state.jam.members;
    if !members.get(caller).is_some_and(|known| known == root) {
        members.insert(caller.to_owned(), root.to_owned());
    }
}

const INSTRUCTIONS: &str = "This session is in a jam. Skim with board_titles before asking anyone; it lists visible threads, channels and member status. Use board_read to open threads, board_post to share progress or decisions, board_edit to revise your posts, and board_reply to continue a thread. Use @labels to ping members, board_channel for private channels, and board_status to keep your status current. Use jam_graph to inspect a run's graph and progress. If you are running a graph node, call jam_done before ending your turn.";

const LEAD_GRAPH_INSTRUCTIONS: &str = "\
You are the jam lead. You can design a graph for this task and start it with jam_graph_write(toml). \
In TOML, use a [[node]] table per step with a unique id and a list of outcomes. For an agent node, set prompt and optionally agent (an installed agent name). \
Agent nodes default to read-only. Set access to \"ask\" for prompted tools, \"edits\" to allow edits but ask before shell commands, or \"full\" to allow all native tools. \
Ask first allows at most ask, Auto agents allows at most edits, and Full access allows at most full. Requests above either the jam's mode or the lead's access are denied. \
Set isolation = \"worktree\" for a separate Git checkout; this does not sandbox commands. \
To start an agent node in an existing checkout of the lead's repository instead, set cwd to its path (absolute or relative to the lead's folder; templates allowed, e.g. \".claude/worktrees/{{args.issue}}\"). \
Optional fields for any node: after (list of node IDs that must finish first), for_each (\"node.items\" to start one worker per item), and channel (a private board channel). \
Use [[edge]] tables with from, on (an outcome of the source), and to; set max_visits on loop edges. \
Agent nodes call jam_done with their outcome and summary (plus items if needed for fan-out). \
Read the current graph and its run ID with jam_graph, and send revised whole TOML with jam_graph_write and that run ID to change the graph while it runs.\n\n\
A program node runs a deterministic check instead of an agent. Set run to an argv array (each element can use graph templates), or to a shell string (no templates; read values from environment variables). \
Use exit = { \"0\" = \"pass\", \"*\" = \"fail\" } to map exit codes to declared outcomes. By default, zero maps to the first outcome; nonzero to the second, or failed if there is no second. \
Set timeout_ms to override the run's default program timeout. A timeout reports failed. \
Programs run in the lead session's working directory with JAM_RUN, JAM_NODE, JAM_ITEM, JAM_ARG_<NAME>, and JAM_OUT_<NODE>_SUMMARY / JAM_OUT_<NODE>_ITEMS (upper-snake names, items joined by newlines). \
In a graph loaded from a jam folder (<name>/<name>.jam), JAM_DIR is that folder and run = [\"script.py\", ...] runs a file from it (.py, .sh, .ps1 and .js through their interpreter unless executable). \
A JSON object on the last non-empty stdout line can override the exit mapping with a declared outcome, plus an optional summary string and items array of strings. \
While it runs, a program can print status lines such as {\"status\": \"tests\", \"step\": 2, \"steps\": 5} (no outcome key); the graph shows the latest one and a progress bar on its node. \
Unless the board is on Full access, new program commands wait for the user's approval before they run.";

pub(crate) fn first_prompt(app: &Runtime, parent: &str) -> Option<String> {
    let root = root_of(app, parent)?;
    opening_prompt(app, &root, "")
}

pub(crate) fn opening_prompt(app: &Runtime, root: &str, viewer: &str) -> Option<String> {
    let board = app.services.boards.load(root).ok()?;
    let effective = runner::effective_settings(app, root, &board).ok()?;
    let mut text = String::new();
    write_introduction(&mut text, &board, viewer, effective.jam.first_prompt_titles);
    Some(text)
}

fn write_introduction(text: &mut String, board: &Board, viewer: &str, max_titles: usize) {
    text.push_str(INSTRUCTIONS);
    text.push_str("\n\nVisible channels:");
    for channel in board.channels_for(viewer) { let _ = write!(text, " {}", channel.name); }
    let mut titles = board.posts.iter().rev().filter(|post| board.can_see(viewer, &post.channel)).take(max_titles).peekable();
    if titles.peek().is_some() { text.push_str("\n\nCurrent board titles:"); }
    for row in titles {
        let _ = write!(text, "\n- {} {} @{}: {}", row.channel, row.id, board.label(&row.author), row.title);
    }
}

fn keyword(text: &str) -> bool {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '_').any(|word| word.eq_ignore_ascii_case("jammin"))
}

fn invocation(text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let text = text.trim_start();
    let prefix = text.get(.."jammin".len())?;
    if prefix == "jammin" { return omgui_jam::graph::parse_invocation(text); }
    if !prefix.eq_ignore_ascii_case("jammin") || !text[prefix.len()..].starts_with(char::is_whitespace) { return None; }
    omgui_jam::graph::parse_invocation(&format!("jammin{}", &text[prefix.len()..]))
}

/// Attach a jam board to the session's root, as `jammin` does; `(root, newly created)`.
fn create(app: &mut Runtime, session: &str) -> Result<(String, bool), String> {
    let root = interop::ancestors(app, session).map_err(str::to_owned)?.pop().ok_or("No session.")?;
    let config = app.services.config.load().unwrap_or_default();
    let mode = match config.jam.permissions.as_str() { mode @ ("tools" | "full") => mode, _ => "ask" };
    let created = app.services.boards.create(&root, "lead", mode).map_err(|error| error.to_string())?;
    Ok((root, created))
}

/// Open a jam on the session from the Jam tile, without a prompt; returns its root.
pub(crate) fn open(app: &mut Runtime, session: &str) -> Result<String, String> {
    let (root, _) = create(app, session)?;
    Ok(root)
}

pub(crate) fn prepare_send(app: &mut Runtime, session: &SessionId, prompt: &mut Prompt) {
    if prompt.by == "jam" { return; }
    let mut design_graph = false;
    let id = session.as_str();
    let (root, first) = if (prompt.by.is_empty() || prompt.by == "user") && keyword(&prompt.text) {
        let (root, created) = match create(app, id) {
            Ok(opened) => opened,
            Err(error) => { app.notify(format!("Can't attach the jam board: {error}")); return; }
        };
        if let Some((graph, args)) = invocation(&prompt.text) {
            let root = root.clone();
            app.launch(Effects::job(move |app| async move {
                if let Err(error) = app.start_jam_config(&root, &graph, args, false) { app.orchestration_notice(error); }
            }));
        } else {
            design_graph = true;
        }
        (root, created)
    } else {
        let Some(root) = root_of(app, id) else { return };
        (root, false)
    };
    if root != id { return; }
    if let Ok(board) = app.services.boards.load(&root) {
        let effective = match runner::effective_settings(app, &root, &board) {
            Ok(effective) => effective,
            Err(error) => { app.notify(format!("Can't read jam settings: {error}")); return; }
        };
        let now = Instant::now();
        let interval = Duration::from_secs(effective.jam.digest_interval_secs);
        let digest = first || app.state.jam.digests.get(id).is_none_or(|last| now.duration_since(*last) >= interval);
        let unread = digest.then(|| board.unread(id));
        let count = unread.as_ref().map_or_else(|| unread_count(&board, id), Vec::len);
        if !first && !design_graph && count == 0 { return; }
        let context = prompt.context.get_or_insert_with(String::new);
        if first {
            if !context.is_empty() { context.push_str("\n\n"); }
            write_introduction(context, &board, id, effective.jam.first_prompt_titles);
        }
        if design_graph {
            if !context.is_empty() { context.push_str("\n\n"); }
            context.push_str(LEAD_GRAPH_INSTRUCTIONS);
            let _ = write!(context, "\nThe default program timeout for new runs is {} seconds.", effective.jam.program_timeout_secs);
        }
        if count != 0 {
            if !context.is_empty() { context.push_str("\n\n"); }
            if let Some(unread) = unread {
                pings::digest(context, &unread, effective.jam.digest_items);
                app.state.jam.digests.insert(root, now);
            } else {
                let _ = write!(context, "Board: {count} unread (board_titles to skim)");
            }
        }
    }
}

pub(crate) fn set_permissions(app: &mut Runtime, root: &str, mode: &str) -> Effects {
    let saved = app.services.boards.set_permissions(root, mode);
    if app.report("Can't save jam permissions", saved).is_none() { return Effects::none(); }
    let _ = app.services.config.edit(|config| config.jam.permissions = mode.to_owned());
    permissions_changed(app, root, mode)
}

fn app_approval(dom: &Dom, decision: &Node) -> bool {
    if !decision.is_waiting_approval() { return false; }
    let parent = dom.get(decision.parent);
    let named = decision.int_attr(attr::CALL).and_then(|id| dom.get(NodeId(u64::try_from(id).ok()?)))
        .filter(|call| call.kind == ElementKind::Call && call.parent == decision.parent);
    let Some(tool) = named.or(parent).filter(|call| call.kind == ElementKind::Call)
        .and_then(|call| call.str_attr(attr::TOOL)) else { return false };
    let tool = interop::interop_tool(tool);
    if tool == Some("subagent") {
        return dom.root().and_then(|root| root.str_attr(attr::HARNESS))
            .is_some_and(omgui_contracts_base::tools::supports_session_subagent);
    }
    matches!(tool, Some(
        "delegate" | "task_cancel" | "task_answer" | "task_question" | "session_send" | "session_interrupt"
        | "board_post" | "board_edit" | "board_reply" | "board_status" | "board_channel" | "jam_done" | "jam_graph_write" | "jam_incident"))
}

fn allow_once(app: &mut Runtime, session: &str, binding: &std::sync::Arc<dyn omgui_contracts_harness::HarnessSession>, decision: NodeId) -> Effects {
    let answer = app.handle.answer_bound(session, binding, decision, Answer {
        values: vec![answer::ALLOW_ONCE.into()], by: "jam".into(), ..Default::default()
    });
    Effects::job(move |app| async move {
        if let Err(error) = answer.await {
            app.orchestration_notice(error.to_string());
        }
    })
}

fn permissions_changed(app: &mut Runtime, root: &str, mode: &str) -> Effects {
    if !matches!(mode, "tools" | "full") { return Effects::none(); }
    let Ok(board) = app.services.boards.load(root) else { return Effects::none(); };
    let mut tasks = Vec::new();
    for member in &board.members {
        let Some(open) = app.sessions().get(&member.id) else { continue };
        let Some(binding) = open.live_harness() else { continue };
        let decisions = open.with_journal(|dom| dom.iter().filter(|node| app_approval(dom, node)).map(|node| node.id).collect::<Vec<_>>());
        tasks.extend(decisions.into_iter().map(|decision| allow_once(app, &member.id, &binding, decision)));
    }
    if mode == "full" { tasks.push(runner::release_held(app, root)); }
    Effects::batch(tasks)
}

pub(crate) fn changed(app: &mut Runtime, id: &SessionId, change: Change) -> Effects {
    let caller = id.as_str();
    let state = match change {
        Change::TurnStarted => AutoState::Working,
        Change::TurnEnded { status: TurnStatus::Error, .. } => AutoState::Error,
        Change::TurnEnded { .. } => AutoState::Idle,
        Change::DecisionWaiting(_) => AutoState::Waiting,
        Change::Closed => AutoState::Done,
        Change::Loaded => {
            if let Some(root) = root_of(app, caller) {
                if root == caller { incidents::raise_cards(app, caller); }
                if app.services.boards.load(&root).is_ok_and(|board| board.member(caller).is_some()) {
                    remember(app, &root, caller);
                }
            }
            interop::recover_graph_jobs(app, caller);
            return Effects::none();
        }
        Change::DecisionAnswered => return Effects::none(),
    };
    let root = if matches!(change, Change::Closed) {
        let cached = app.state.jam.members.remove(caller);
        root_of(app, caller).or(cached).or_else(|| app.services.boards.exists(caller).then(|| caller.to_owned()))
    } else { root_of(app, caller) };
    if let Some(root) = root
        && let Ok(board) = app.services.boards.load(&root)
        && board.member(caller).is_some()
    {
        app.services.boards.set_presence(&root, caller, state);
        if let Change::DecisionWaiting(decision) = change
            && matches!(board.permissions.as_deref(), Some("tools" | "full"))
            && let Some(open) = app.sessions().get(caller)
            && let Some(binding) = open.live_harness()
            && open.with_journal(|dom| dom.get(decision).is_some_and(|node| app_approval(dom, node)))
        {
            return allow_once(app, caller, &binding, decision);
        }
    }
    match change {
        Change::Closed => Effects::batch([runner::ended(app, caller, true), pings::release_blocked(app, id)]),
        Change::TurnEnded { .. } => runner::ended(app, caller, false),
        _ => Effects::none(),
    }
}

pub(crate) fn release(app: &mut Runtime, id: &SessionId) -> Effects {
    runner::release(app, id).unwrap_or_else(|| pings::release(app, id))
}

pub(crate) fn shutdown(app: &mut Runtime) { app.state.jam = State::default(); }

#[cfg(test)]
mod tests;
