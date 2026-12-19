mod actions;
mod board;
mod exec;
mod incidents;
mod library;
mod pings;
mod runner;
mod runs;
mod snapshot;
mod runtime;

use runtime::{Runtime, Effects};
use serde_json::{Value, json};
use omgui_ext_api::{ExtensionCall, ExtensionHandle, EventKind, Host, HostCall, RpcResult, PROTOCOL};
use crate::settings::JamSettings;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::time::{Duration, Instant};
use omgui_bus::SessionId;
use omgui_harness_api::Prompt;
use omgui_ext_api::{Manifest, Tool, ToolCall};
use crate::board::{AutoState, Board};
use crate::run::Resolve;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::sync::LazyLock;

use board::{ChannelArgs, EditArgs, GraphArgs, GraphWriteArgs, PostArgs, ReadArgs, ReplyArgs, StatusArgs, TitlesArgs};

#[derive(Default)]
struct State {
    admission: runtime::Queue,
    pings: pings::Queue,
    incidents: incidents::Wakes,
    exec: exec::Programs,
    runs: runner::Runs,
    snapshots: std::sync::Arc<snapshot::RunSnapshots>,
    members: HashMap<String, String>,
    digests: HashMap<String, Instant>,
}

#[derive(Clone, Debug)]
enum Op {
    Titles(TitlesArgs), Read(ReadArgs), Post(PostArgs), Edit(EditArgs), Reply(ReplyArgs),
    Status(StatusArgs), Channel(ChannelArgs), Done(runner::DoneArgs),
    Graph(GraphArgs), GraphWrite(GraphWriteArgs), Incident(IncidentArgs),
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IncidentArgs {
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

pub fn manifest() -> Manifest {
    let mut manifest: Manifest = serde_json::from_str(include_str!("../../../desktop/features/jam/shared/extension.json"))
        .expect("invalid bundled extension manifest");
    manifest.contributes.tools = board_specs().iter().map(|spec| spec.tool.clone()).collect();
    manifest
}

fn dispatch(app: &mut Runtime, call: ToolCall) -> (Result<String, String>, Effects) {
    let Some(spec) = board_specs().iter().find(|spec| spec.tool.name == call.name) else {
        return (Err("unknown board tool".into()), Effects::none());
    };
    match (spec.parse)(call.args) {
        Ok(op) => handle(app, &call.ctx.session, op),
        Err(error) => (Err(error.to_string()), Effects::none()),
    }
}

struct Definition {
    tool: Tool,
    parse: Box<dyn Fn(serde_json::Value) -> serde_json::Result<Op> + Send + Sync>,
}

fn board_specs() -> &'static [Definition] {
    static TOOLS: LazyLock<Vec<Definition>> = LazyLock::new(|| vec![
        spec("board_titles", "Skim visible posts by title, author, reply count, unread and mention flags, plus all member status lines. Optionally filter posts by channel or since (Unix milliseconds). No post or reply content is returned.", Op::Titles),
        spec("board_read", "Open visible threads by post or reply ID, including full post content and every reply. Marks the returned items read.", Op::Read),
        spec("board_post", "Publish a one-line title and Markdown content to the jam board. Omit channel to post to your main channel. Mention another member by @label to ping them.", Op::Post),
        spec("board_edit", "Edit the title or Markdown content of a post you authored, or the content of a reply you authored. Pass only the fields you want to change.", Op::Edit),
        spec("board_reply", "Add a Markdown reply to a thread by post ID. Pings the post author and any @labels you mention.", Op::Reply),
        spec("board_status", "Set your one-line status so other members can skim what you are doing. Use empty text to clear it.", Op::Status),
        spec("board_channel", "Create a private channel or add members to one you can see. Use a #channel name and supply members as @labels from board_titles.", Op::Channel),
        spec("jam_done", "Report your graph node's outcome and summary before ending your turn. Choose one of the outcomes in your opening prompt. Supply items if the graph needs a list for fan-out.", Op::Done),
        spec("jam_graph", "Read a jam run's top-level graph as TOML, plus node states, outcomes, visits, open incidents, and any programs waiting for user approval. Omit run to read the latest run.", Op::Graph),
        spec("jam_graph_write", "Lead only: apply a complete graph in TOML. Agent nodes may specify access: read-only (default), ask, edits, or full. The board and lead both limit access. Pass a run ID to revise a run, or omit it to start a new one when none is live. The paused flag only affects new runs. Use jam_graph to read back the graph and node states.", Op::GraphWrite),
        spec("jam_incident", "Lead only: resolve a held execution incident. Use jam_graph to find its run and incident IDs. Use action retry, skip (with a declared outcome other than failed), or fail.", Op::Incident),
    ]);
    &TOOLS
}

fn spec<A: DeserializeOwned + JsonSchema + 'static>(name: &str, description: &str, op: fn(A) -> Op) -> Definition {
    Definition {
        tool: Tool { name: name.into(), description: description.into(), input_schema: schemars::schema_for!(A).to_value(),
            read_only: true, destructive: false },
        parse: Box::new(move |args| serde_json::from_value(args).map(op)),
    }
}

fn handle(app: &mut Runtime, caller: &str, op: Op) -> (Result<String, String>, Effects) {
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

fn unread_count(board: &Board, viewer: &str) -> usize {
    board.posts.iter().filter(|post| board.can_see(viewer, &post.channel)).map(|post| {
        usize::from(board.is_unread(viewer, &post.id, &post.author))
            + post.replies.iter().filter(|reply| board.is_unread(viewer, &reply.id, &reply.author)).count()
    }).sum()
}

fn root_of(app: &Runtime, session: &str) -> Option<String> {
    if let Some(root) = runner::native_root(app, session) { return Some(root); }
    let root = app.ancestors(session).ok()?.pop()?;
    app.services.boards.exists(&root).then_some(root)
}

fn join_as(app: &mut Runtime, root: &str, caller: &str, label: &str) -> Result<(), String> {
    app.services.boards.join(root, caller, label).map_err(|error| error.to_string())?;
    remember(app, root, caller);
    Ok(())
}

fn remember(app: &mut Runtime, root: &str, caller: &str) {
    let members = &mut app.state.members;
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

fn first_prompt(app: &Runtime, parent: &str) -> Option<String> {
    let root = root_of(app, parent)?;
    opening_prompt(app, &root, "", None)
}

fn opening_prompt(app: &Runtime, root: &str, viewer: &str, pending: Option<&crate::run::Start>) -> Option<String> {
    let board = app.services.boards.load(root).ok()?;
    let effective = runner::effective_settings(app, root, &board).ok()?;
    let mut text = String::new();
    write_introduction(&mut text, &board, viewer, effective.jam.first_prompt_titles, pending);
    Some(text)
}

fn write_introduction(text: &mut String, board: &Board, viewer: &str, max_titles: usize, pending: Option<&crate::run::Start>) {
    text.push_str(INSTRUCTIONS);
    text.push_str("\n\nVisible channels:");
    for channel in board.channels_for(viewer) { let _ = write!(text, " {}", channel.name); }
    if let Some(start) = pending {
        for name in [Some(start.main.as_str()), start.channel.as_deref().filter(|c| *c != start.main)].into_iter().flatten() {
            if !board.can_see(viewer, name) { let _ = write!(text, " {name}"); }
        }
    }
    let mut titles = board.posts.iter().rev().filter(|post| board.can_see(viewer, &post.channel)).take(max_titles).peekable();
    if titles.peek().is_some() { text.push_str("\n\nCurrent board titles:"); }
    for row in titles {
        let _ = write!(text, "\n- {} {} @{}: {}", row.channel, row.id, board.label(&row.author), row.title);
    }
}

fn invocation(text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let text = text.trim_start();
    let text = text.strip_prefix('/').unwrap_or(text);
    let prefix = text.get(.."jammin".len())?;
    if prefix == "jammin" { return crate::graph::parse_invocation(text); }
    if !prefix.eq_ignore_ascii_case("jammin") || !text[prefix.len()..].starts_with(char::is_whitespace) { return None; }
    crate::graph::parse_invocation(&format!("jammin{}", &text[prefix.len()..]))
}

fn create(app: &mut Runtime, session: &str) -> Result<(String, bool), String> {
    let root = app.ancestors(session)?.pop().ok_or("No session.")?;
    let mode = app.services.settings.permissions.as_str();
    let created = app.services.boards.create(&root, "lead", mode).map_err(|error| error.to_string())?;
    Ok((root, created))
}

fn open(app: &mut Runtime, session: &str) -> Result<String, String> {
    let (root, _) = create(app, session)?;
    Ok(root)
}

fn prepare_send(app: &mut Runtime, session: &SessionId, prompt: &mut Prompt, matched: bool) {
    if prompt.by == "jam" { return; }
    let mut design_graph = false;
    let id = session.as_str();
    let (root, first) = if matched {
        let (root, created) = match create(app, id) {
            Ok(opened) => opened,
            Err(error) => { app.notify(format!("Can't attach the jam board: {error}")); return; }
        };
        if let Some((graph, args)) = invocation(&prompt.text) {
            match runner::start_config(app, &root, &graph, args, false) {
                Ok(tasks) => app.launch(tasks),
                Err(error) => app.notify(error),
            }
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
        let digest = first || app.state.digests.get(id).is_none_or(|last| now.duration_since(*last) >= interval);
        let unread = digest.then(|| board.unread(id));
        let count = unread.as_ref().map_or_else(|| unread_count(&board, id), Vec::len);
        if !first && !design_graph && count == 0 { return; }
        let context = prompt.context.get_or_insert_with(String::new);
        if first {
            if !context.is_empty() { context.push_str("\n\n"); }
            write_introduction(context, &board, id, effective.jam.first_prompt_titles, None);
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
                app.state.digests.insert(root, now);
            } else {
                let _ = write!(context, "Board: {count} unread (board_titles to skim)");
            }
        }
    }
}

fn set_permissions(app: &mut Runtime, root: &str, mode: &str) -> Effects {
    let saved = app.services.boards.set_permissions(root, mode);
    if app.report("Can't save jam permissions", saved).is_none() { return Effects::none(); }
    app.services.settings.permissions = mode.to_owned();
    let settings = json!(app.services.settings);
    app.report("Can't save Jam settings", app.call(HostCall::SaveSettings { settings }));
    permissions_changed(app, root, mode)
}

fn allow_once(app: &Runtime, session: &str, decision: u64) -> Effects {
    app.report("Approve tool", app.call(HostCall::Answer { session: session.into(), decision, answer: json!("allow_once") }));
    Effects::none()
}

fn permissions_changed(app: &mut Runtime, root: &str, mode: &str) -> Effects {
    if !matches!(mode, "tools" | "full") { return Effects::none(); }
    let Ok(board) = app.services.boards.load(root) else { return Effects::none(); };
    let mut tasks = Vec::new();
    for member in &board.members {
        tasks.push(allow_once(app, &member.id, 0));
    }
    if mode == "full" { tasks.push(runner::release_held(app, root)); }
    Effects::batch(tasks)
}

fn changed(app: &mut Runtime, id: &SessionId, change: EventKind) -> Effects {
    let caller = id.as_str();
    let state = match change {
        EventKind::TurnStarted => AutoState::Working,
        EventKind::TurnEnded { ref status, .. } if status == "error" => AutoState::Error,
        EventKind::TurnEnded { .. } => AutoState::Idle,
        EventKind::DecisionWaiting { .. } => AutoState::Waiting,
        EventKind::Closed => AutoState::Done,
        EventKind::Loaded => {
            if let Some(root) = root_of(app, caller) {
                if root == caller { incidents::raise_cards(app, caller); }
                if app.services.boards.load(&root).is_ok_and(|board| board.member(caller).is_some()) {
                    remember(app, &root, caller);
                }
            }
            app.report("Recover graph sessions", app.call(HostCall::Recover { session: caller.into() }));
            return Effects::none();
        }
        EventKind::DecisionAnswered | EventKind::Ready => return ready(app, id),
        EventKind::LaunchSettled { started, .. } => return runner::launch_settled(app, id, started),
        EventKind::Delivered { request, outcome } => {
            let rejected = matches!(outcome, omgui_ext_api::Delivery::Rejected);
            return if request == "incident" { incidents::delivered(app, id, rejected) } else { pings::delivered(app, id, rejected) };
        }
        EventKind::NativeWorker { attempt, status } => return runner::worker_end(app, &attempt, status["error"].as_str()),
    };
    let root = if matches!(change, EventKind::Closed) {
        let cached = app.state.members.remove(caller);
        root_of(app, caller).or(cached).or_else(|| app.services.boards.exists(caller).then(|| caller.to_owned()))
    } else { root_of(app, caller) };
    if let Some(root) = root
        && let Ok(board) = app.services.boards.load(&root)
        && board.member(caller).is_some()
    {
        app.services.boards.set_presence(&root, caller, state);
        if let EventKind::DecisionWaiting { decision } = change
            && matches!(board.permissions.as_deref(), Some("tools" | "full"))
        {
            return allow_once(app, caller, decision);
        }
    }
    match change {
        EventKind::Closed => Effects::batch([runner::ended(app, caller, true), pings::release_blocked(app, id)]),
        EventKind::TurnEnded { .. } => runner::ended(app, caller, false),
        _ => Effects::none(),
    }
}

fn release(app: &mut Runtime, id: &SessionId) -> Effects {
    runner::release(app, id).unwrap_or_else(|| pings::release(app, id))
}

fn ready(app: &mut Runtime, id: &SessionId) -> Effects {
    Effects::batch([incidents::release(app, id), release(app, id), pings::release_blocked(app, id)])
}

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Jam {
    settings: JamSettings,
    active: Option<(runtime::Services, State)>,
}

fn settings(value: Value) -> Result<JamSettings, String> {
    let settings: JamSettings = serde_json::from_value(value).map_err(|e| e.to_string())?;
    settings.validate().map_err(|e| e.to_string())?;
    Ok(settings)
}

impl ExtensionHandle for Jam {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult {
        match call {
            ExtensionCall::Initialize { protocol: PROTOCOL, settings: value, .. } => {
                self.settings = settings(value)?;
                return Ok(json!({"protocol":PROTOCOL}));
            }
            ExtensionCall::Initialize { .. } => return Err("unsupported protocol".into()),
            ExtensionCall::Deactivate {} => { self.active = None; return Ok(Value::Null); }
            ExtensionCall::Activate {} => {
                let services = runtime::Services::open(host, self.settings.clone())?;
                host.call(HostCall::Subscribe { session: None })?;
                self.active = Some((services, State::default()));
            }
            _ => {}
        }
        let (services, state) = self.active.as_mut().ok_or("inactive extension")?;
        let mut app = Runtime { host: std::cell::RefCell::new(host), services, state };
        let result = process(&mut app, call);
        app.flush();
        result
    }
}

fn process(app: &mut Runtime, call: ExtensionCall) -> RpcResult {
    let tasks = match call {
        ExtensionCall::Activate {} => runner::boot(app),
        ExtensionCall::Settings { settings: value } => { app.services.settings = settings(value)?; Effects::none() }
        ExtensionCall::Tool(call) => {
            let (result, effects) = dispatch(app, call);
            app.launch(effects);
            return Ok(json!({"content":[{"type":"text","text":result?}]}));
        }
        ExtensionCall::Command { session, text, origin, .. } => {
            let mut prompt = Prompt { text, by: origin, ..Default::default() };
            prepare_send(app, &SessionId::from(session.as_str()), &mut prompt, true);
            return Ok(json!({"handled":true,"context":prompt.context}));
        }
        ExtensionCall::Session(event) => changed(app, &SessionId::from(event.session.as_str()), event.kind),
        ExtensionCall::Action { action, payload, gesture, .. } => return actions::handle(app, &action, payload, gesture),
        ExtensionCall::Hook { session, event, data } => match event.as_str() {
            "prompt" => {
                let mut prompt = Prompt::default();
                if root_of(app, &session).is_some_and(|root| root != session) { pings::attach_context(app, &session, &mut prompt); }
                else { prepare_send(app, &SessionId::from(session.as_str()), &mut prompt, false); }
                return Ok(json!(prompt.context));
            }
            "joined" => {
                if let Some(root) = root_of(app,&session) && root != session {
                    board::join(app, &root, &session)?;
                }
                return Ok(Value::Null);
            }
            "delegate" => return Ok(json!(first_prompt(app, &session))),
            "admit" => return runtime::admit(app, data),
            "answer" => return incidents::answer_card(app, &session, data),
            "sendFailed" => runner::send_failed(app, &session),
            "worker" => return runner::worker_started(app, data),
            "process" => exec::event(app, data),
            _ => return Err("unknown host event".into()),
        },
        ExtensionCall::Storage { .. } => Effects::none(),
        ExtensionCall::Initialize { .. } | ExtensionCall::Deactivate {} => unreachable!(),
    };
    app.launch(tasks);
    Ok(Value::Null)
}
