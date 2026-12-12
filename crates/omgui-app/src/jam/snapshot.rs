use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::sync::{Arc, LazyLock, Mutex};

use omgui_jam::USER;
use omgui_jam::board::{AutoState, Board, BoardSnapshot, Post};
use omgui_jam::graph::Edge;
use omgui_jam::run::{FaultKind, Incident, NodeState, Resolution, Run, RunStatus, RunStore};
use omgui_util::LockExt;
use serde::{Deserialize, Serialize};

use crate::{Application, delegation::{self, Runtime}};

use super::{incidents, runner};

#[derive(Default, Serialize)]
pub struct JamSnapshot {
    root: Option<String>,
    revision: String,
    channels: Vec<ChannelSnapshot>,
    members: Vec<MemberSnapshot>,
    posts: Vec<PostSnapshot>,
    runs: Vec<RunSnapshot>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChannelSnapshot {
    name: String,
    private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    member_ids: Option<Vec<String>>,
}

#[derive(Serialize)]
struct MemberSnapshot {
    id: String,
    label: String,
    state: &'static str,
    status: String,
    updated: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PostSnapshot {
    id: String,
    channel: String,
    title: String,
    body: String,
    author: String,
    created: i64,
    unread: bool,
    mentioned: bool,
    unread_count: usize,
    mention_count: usize,
    replies: Vec<ReplySnapshot>,
}

#[derive(Serialize)]
struct ReplySnapshot {
    id: String,
    author: String,
    body: String,
    created: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunSnapshot {
    id: String,
    title: String,
    state: &'static str,
    outcome: Option<String>,
    open_incidents: usize,
    detailed: bool,
    #[serde(flatten)]
    detail: Option<Arc<RunDetail>>,
}

#[derive(Serialize)]
struct RunDetail {
    nodes: Vec<NodeSnapshot>,
    edges: Vec<EdgeSnapshot>,
    positions: BTreeMap<String, (f32, f32)>,
    activity: Vec<ActivitySnapshot>,
    incidents: Vec<IncidentSnapshot>,
}

// Share only the rendered details, never the source JSON or scheduler data.
// A separate history slot keeps the primary hot when the selection changes.
#[derive(Default)]
pub(super) struct RunSnapshots {
    primary: Mutex<Option<CachedDetail>>,
    history: Mutex<Option<CachedDetail>>,
}

struct CachedDetail {
    root: String,
    id: String,
    revisions: (u64, u64),
    detail: Arc<RunDetail>,
}

#[derive(Serialize)]
struct IncidentSnapshot {
    id: u32,
    path: String,
    kind: FaultKind,
    detail: String,
    at: i64,
    resolved: Option<&'static str>,
    options: Vec<String>,
}

#[derive(Serialize)]
struct NodeSnapshot {
    id: String,
    label: String,
    state: &'static str,
    detail: String,
    definition: Option<DefinitionSnapshot>,
    runtime: Option<RuntimeSnapshot>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum DefinitionSnapshot {
    Agent { agent: Option<String>, harness: Option<String>, prompt: String, description: Option<String> },
    Program { argv: Option<Vec<String>>, shell: Option<String>, description: Option<String> },
    Graph { graph: String, description: Option<String> },
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
enum RuntimeSnapshot {
    Agent { agent: Option<String>, harness: String, prompt: String },
    Program {
        argv: Option<Vec<String>>,
        shell: Option<String>,
        command: Option<String>,
        command_state: Option<CommandState>,
    },
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum CommandState { Pending, Dispatched }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EdgeSnapshot {
    from: String,
    to: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_visits: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct ActivitySnapshot {
    at: i64,
    text: String,
}

// Read only the declarations and execution fields needed by the desktop, not
// the rest of the stored graph or scheduler state (including environment variables and outputs).
#[derive(Deserialize)]
struct RunState {
    #[serde(default)]
    graph_revision: u32,
    status: RunStatus,
    nodes: Vec<NodeRecord>,
    #[serde(default)]
    scopes: Vec<ScopeRecord>,
    #[serde(default)]
    activity: Vec<ActivitySnapshot>,
    #[serde(default)]
    agents: BTreeMap<usize, AgentRecord>,
    #[serde(default)]
    programs: BTreeMap<usize, ProgramRecord>,
    #[serde(default)]
    incidents: Vec<Incident>,
}

#[derive(Deserialize)]
struct GraphIndex {
    root: String,
    graphs: BTreeMap<String, GraphRecord>,
    #[serde(default)]
    targets: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct GraphRecord {
    nodes: Vec<DeclaredNode>,
    edges: Vec<Edge>,
}

#[derive(Deserialize)]
struct DeclaredNode {
    id: String,
    kind: KindRecord,
    after: Vec<String>,
    for_each: Option<String>,
    description: Option<String>,
}

impl DeclaredNode {
    fn definition(&self) -> DefinitionSnapshot {
        let description = self.description.clone();
        match &self.kind {
            KindRecord::Agent { agent, harness, prompt } => DefinitionSnapshot::Agent {
                agent: agent.clone(), harness: harness.clone(), prompt: prompt.clone(), description,
            },
            KindRecord::Program { argv, shell } => DefinitionSnapshot::Program {
                argv: argv.clone(), shell: shell.clone(), description,
            },
            KindRecord::Graph { graph } => DefinitionSnapshot::Graph { graph: graph.clone(), description },
        }
    }
}

#[derive(Deserialize)]
enum KindRecord {
    Agent { agent: Option<String>, harness: Option<String>, prompt: String },
    Program { argv: Option<Vec<String>>, shell: Option<String> },
    Graph { graph: String },
}

#[derive(Deserialize)]
struct ScopeRecord {
    prefix: String,
    graph: String,
}

#[derive(Deserialize)]
struct NodeRecord {
    path: String,
    instance: String,
    node: String,
    visit: u32,
    item: Option<String>,
    state: NodeState,
    outcome: Option<String>,
    summary: Option<String>,
    waiting: Option<String>,
    session: Option<String>,
    pending: Option<CommandRecord>,
    invocation: Option<CommandRecord>,
    #[serde(skip)]
    runtime: Option<RuntimeSnapshot>,
    #[serde(default)]
    visits: Vec<VisitRecord>,
}

#[derive(Deserialize)]
struct VisitRecord {
    exit: Option<i32>,
}

#[derive(Deserialize)]
struct AgentRecord {
    start: AgentStartRecord,
}

#[derive(Deserialize)]
struct AgentStartRecord {
    agent: Option<String>,
    harness: String,
    prompt: String,
}

#[derive(Deserialize)]
struct ProgramRecord {
    exec: ProgramExecRecord,
}

#[derive(Default, Deserialize)]
struct ProgramExecRecord {
    argv: Option<Vec<String>>,
    shell: Option<String>,
}

#[derive(Deserialize)]
struct CommandRecord {
    command: String,
}

impl NodeRecord {
    fn set_runtime(&mut self, agent: Option<AgentRecord>, program: Option<ProgramRecord>) {
        self.runtime = if let Some(AgentRecord { start: AgentStartRecord { agent, harness, prompt } }) = agent {
            Some(RuntimeSnapshot::Agent { agent, harness, prompt })
        } else {
            // The live Exec retains the rendered arguments. Once it retires, only
            // the display command saved for dispatch (or still pending) is known.
            let command = self.pending.take().map(|record| (record.command, CommandState::Pending))
                .or_else(|| self.invocation.take().map(|record| (record.command, CommandState::Dispatched)));
            if program.is_none() && command.is_none() { return; }
            let ProgramExecRecord { argv, shell } = program.map(|record| record.exec).unwrap_or_default();
            let (command, command_state) = command.map_or((None, None), |(text, state)| (Some(text), Some(state)));
            Some(RuntimeSnapshot::Program { argv, shell, command, command_state })
        };
    }
}

/// Desktop calls use the local human viewer, but only on this session's
/// delegation root. Ancestor lookup also follows lineage in local journals.
pub(super) fn session_board_root(runtime: &Runtime<'_>, session_id: &str) -> Result<Option<String>, String> {
    match delegation::ancestors(runtime, session_id) {
        Ok(mut ancestors) => Ok(ancestors.pop()),
        Err("parent_not_active") => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// The scheduler's exact approval key includes environment data. Only send
// a process-local fingerprint to the renderer, never the key itself.
pub(super) fn review_token(root: &str, run: &Run, node: &omgui_jam::run::NodeRun) -> Option<String> {
    static KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    let key = node.pending.as_ref()?.reviewed_key()?;
    let token = KEYS.hash_one((root, &run.id, run.graph_revision, &node.path, node.visit, key));
    Some(format!("{token:016x}"))
}

#[derive(Serialize)]
struct ProgramReview<'a> {
    path: &'a str,
    visit: u32,
    command: Option<&'a str>,
    cwd: Option<&'a str>,
    token: Option<String>,
    state: &'static str,
    outcome: Option<&'a str>,
    exit: Option<i32>,
    output: Option<&'a str>,
}

#[derive(Serialize)]
struct ReviewSnapshot<'a> {
    revision: &'a str,
    run: &'a str,
    title: &'a str,
    paused: bool,
    programs: Vec<ProgramReview<'a>>,
}

fn program_reviews(root: &str, revision: &str, run: &Run) -> String {
    let live = matches!(run.status, RunStatus::Running | RunStatus::Paused);
    let programs: Vec<_> = run.nodes.iter().filter_map(|node| {
        let invocation = node.pending.as_ref().or(node.invocation.as_ref());
        if invocation.is_none() && node.outcome.as_deref() != Some("denied") { return None; }
        let held = live && node.state == NodeState::Held;
        let visit = node.visits.last();
        Some(ProgramReview {
            path: &node.path, visit: node.visit,
            command: invocation.map(|item| item.command.as_str()), cwd: invocation.map(|item| item.cwd.as_str()),
            token: if held { review_token(root, run, node) } else { None },
            state: node_state(node.state), outcome: node.outcome.as_deref(),
            exit: visit.and_then(|visit| visit.exit),
            output: visit.and_then(|visit| visit.output.as_deref()).or(node.summary.as_deref()),
        })
    }).collect();
    serde_json::to_string(&ReviewSnapshot {
        revision, run: &run.id, title: &run.loaded.top().name, paused: matches!(run.status, RunStatus::Paused), programs,
    }).expect("program reviews contain only JSON values")
}

impl Application {
    /// Chat and Decisions follow run changes without projecting the board,
    /// graph, or agent prompts. Reading an archived hold must not boot a run.
    pub fn session_jam_reviews_since(&self, session: &str, known: Option<&str>) -> Result<Option<String>, String> {
        let empty = || (known != Some("")).then(|| r#"{"revision":"","programs":[]}"#.to_owned());
        let Some(root) = self.try_orchestration(|runtime| session_board_root(runtime, session))?? else { return Ok(empty()) };
        let services = self.orchestration_services()?;
        let seq = services.run_store.revision(&root);
        if seq == 0 { return Ok(empty()); }
        let revision = format!("{root}:{seq}");
        if Some(revision.as_str()) == known { return Ok(None); }
        let live = self.try_orchestration(|runtime| {
            runner::keys(runtime, &root).iter().find_map(|key| runner::run(runtime, key))
                .map(|run| program_reviews(&root, &revision, run))
        })?;
        if live.is_some() { return Ok(live); }
        // Never deserialize an archived graph under the orchestration lock.
        let board = services.boards.load(&root).map_err(|error| error.to_string())?;
        let Some(entry) = board.runs.last() else { return Ok(empty()) };
        let run = services.run_store.load(&root, &entry.id).map_err(|error| error.to_string())?;
        Ok(Some(program_reviews(&root, &revision, &run)))
    }

    /// Read the local human's Jam Board without joining or marking anything read.
    pub fn session_jam_snapshot(&self, session_id: &str) -> Result<JamSnapshot, String> {
        Ok(self.session_jam_snapshot_since(session_id, None, None)?.expect("no revision was supplied"))
    }

    /// A matching revision means the caller can keep its current view. Pass
    /// no known revision when requesting details for a different run.
    pub fn session_jam_snapshot_since(
        &self, session_id: &str, known: Option<&str>, detail: Option<&str>,
    ) -> Result<Option<JamSnapshot>, String> {
        let context = self.try_orchestration(|runtime| {
            session_board_root(runtime, session_id).map(|root| root.map(|root| {
                (root, runtime.services.boards.clone(), runtime.services.run_store.clone(), runtime.state.jam.snapshots.clone())
            }))
        })??;
        let empty = || (known != Some("")).then(JamSnapshot::default);
        let Some((root, boards, run_store, snapshots)) = context else { return Ok(empty()); };
        // Capture these before reading run data so a concurrent write cannot
        // be acknowledged by a revision whose data the caller has not seen.
        let run_revision = run_store.revision(&root);
        let presence = boards.presence(&root);
        // Presence is ephemeral and has no journal entry. Fold it into the
        // board component while keeping the run-store revision independent.
        let presence_offset = presence.iter().filter(|(_, state)| **state != AutoState::Idle)
            .fold(0u64, |revision, (member, state)| {
                let mut hash = DefaultHasher::new();
                (member, state.as_str()).hash(&mut hash);
                revision.wrapping_add(hash.finish())
            });
        let known_seq = known.and_then(|known| {
            let mut parts = known.splitn(3, ':');
            if parts.next()? != root { return None; }
            let board_seq = parts.next()?.parse::<u64>().ok()?;
            if parts.next()?.parse::<u64>().ok()? != run_revision { return None; }
            Some(board_seq.wrapping_sub(presence_offset))
        });
        let (seq, board) = match boards.snapshot_since(&root, known_seq).map_err(|error| error.to_string())? {
            BoardSnapshot::Missing => return Ok(empty()),
            BoardSnapshot::Unchanged => return Ok(None),
            BoardSnapshot::Changed { revision, board } => (revision, board),
        };

        let channels = board.channels_for(USER).into_iter().map(|channel| ChannelSnapshot {
            name: channel.name.clone(),
            private: channel.members.is_some(),
            member_ids: channel.members.clone(),
        }).collect();
        let members = board.members.iter().map(|member| MemberSnapshot {
            id: member.id.clone(),
            label: member.label.clone(),
            state: presence.get(&member.id).copied().unwrap_or(AutoState::Idle).as_str(),
            status: member.status.clone().unwrap_or_default(),
            updated: member.updated,
        }).collect();
        // The human viewer sees every channel, including agent-only channels.
        let label = board.label(USER);
        let posts = board.posts.iter().rev().map(|post| post_snapshot(&board, post, label)).collect();
        // A running node may show its member's journaled status, but never
        // ephemeral presence. Key details on the unmodified board sequence.
        let runs = run_snapshots(&run_store, &board, detail, &snapshots, (seq, run_revision))?;
        let revision = format!("{root}:{}:{run_revision}", seq.wrapping_add(presence_offset));
        Ok(Some(JamSnapshot { revision, root: Some(root), channels, members, posts, runs }))
    }
}

fn post_snapshot(board: &Board, post: &Post, label: &str) -> PostSnapshot {
    let (mut unread_count, mut mention_count, mut mentioned) = (0, 0, false);
    let mut count = |id: &str, author: &str, mentions: &[String]| {
        let mentions_me = mentions.iter().any(|mention| mention == label);
        let unread = board.is_unread(USER, id, author);
        unread_count += usize::from(unread);
        mention_count += usize::from(unread && mentions_me);
        mentioned |= mentions_me;
    };
    count(&post.id, &post.author, &post.mentions);
    let replies = post.replies.iter().map(|reply| {
        count(&reply.id, &reply.author, &reply.mentions);
        ReplySnapshot {
            id: reply.id.clone(),
            author: board.label(&reply.author).to_owned(),
            body: reply.content.clone(),
            created: reply.created,
        }
    }).collect();
    PostSnapshot {
        id: post.id.clone(),
        channel: post.channel.clone(),
        title: post.title.clone(),
        body: post.content.clone(),
        author: board.label(&post.author).to_owned(),
        created: post.created,
        unread: unread_count > 0,
        mentioned,
        unread_count,
        mention_count,
        replies,
    }
}

fn run_snapshots(
    run_store: &RunStore, board: &Board, requested: Option<&str>, snapshots: &RunSnapshots, revisions: (u64, u64),
) -> Result<Vec<RunSnapshot>, String> {
    let mut runs = Vec::with_capacity(board.runs.len());
    let mut live = None;
    for entry in board.runs.iter().rev() {
        let Some((status, open_incidents)) = run_store.summary(&board.root, &entry.id).map_err(|error| error.to_string())? else {
            continue;
        };
        if live.is_none() && matches!(&status, RunStatus::Running | RunStatus::Paused) {
            live = Some(runs.len());
        }
        let state = status.as_str();
        let outcome = match status { RunStatus::Finished { outcome } => outcome, _ => None };
        runs.push(RunSnapshot {
            id: entry.id.clone(), title: entry.graph.clone(), state, outcome, open_incidents, detailed: false, detail: None,
        });
    }
    // Only the primary run and the requested history entry need graph data.
    let primary = live.unwrap_or(0);
    for (index, run) in runs.iter_mut().enumerate() {
        let slot = if index == primary { &snapshots.primary }
            else if requested == Some(run.id.as_str()) { &snapshots.history }
            else { continue };
        run.detail = slot.locked().as_ref()
            .filter(|cached| cached.revisions == revisions && cached.root == board.root && cached.id == run.id)
            .map(|cached| Arc::clone(&cached.detail));
        if run.detail.is_none() && let Some(detail) = run_detail(run_store, board, &run.id)? {
            let detail = Arc::new(detail);
            *slot.locked() = Some(CachedDetail {
                root: board.root.clone(), id: run.id.clone(), revisions, detail: Arc::clone(&detail),
            });
            run.detail = Some(detail);
        }
        run.detailed = run.detail.is_some();
    }
    Ok(runs)
}

fn run_detail(run_store: &RunStore, board: &Board, id: &str) -> Result<Option<RunDetail>, String> {
    let root = &board.root;
    let Some(state_json) = run_store.read_state(root, id).map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    let RunState { graph_revision, status, nodes: mut recorded, scopes, activity, mut agents, mut programs, incidents } =
        serde_json::from_str(&state_json).map_err(|error| format!("Read jam run {id}: {error}"))?;
    let graph_json = run_store.read_graph(root, id, graph_revision).map_err(|error| error.to_string())?;
    let incidents = incident_snapshots(id, incidents, &state_json, &graph_json)?;
    let loaded: GraphIndex = serde_json::from_str(&graph_json)
        .map_err(|error| format!("Read graph for jam run {id}: {error}"))?;
    if !loaded.graphs.contains_key(&loaded.root) {
        return Err(format!("Jam run {id} has no root graph"));
    }
    let pending = if matches!(status, RunStatus::Cancelled | RunStatus::Failed) { NodeState::Cancelled } else { NodeState::Waiting };
    let mut graph = GraphProjection {
        board,
        loaded: &loaded,
        opened: scopes.iter().filter(|scope| !scope.prefix.is_empty())
            .map(|scope| (scope.prefix.as_str(), scope.graph.as_str())).collect(),
        rows: BTreeMap::new(),
        pending,
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    // The scheduler keys live launch data by index into the saved node rows.
    for (index, row) in recorded.iter_mut().enumerate() {
        row.set_runtime(agents.remove(&index), programs.remove(&index));
    }
    for row in &recorded {
        graph.rows.entry(&row.instance).or_default().entry(&row.node).or_default().push(row);
    }
    graph.scope(&loaded.root, "");
    // A graph edit can remove an instance or node that still has run history.
    while let Some((prefix, key)) = graph.opened.pop_first() { graph.scope(key, prefix); }
    for row in std::mem::take(&mut graph.rows).into_values().flat_map(BTreeMap::into_values).flatten() {
        graph.recorded_node(None, row);
    }
    let layout = run_store.layout(root, id).map_err(|error| error.to_string())?;
    let mut positions: BTreeMap<String, (f32, f32)> = layout.as_deref()
        .and_then(|layout| serde_json::from_str(layout).ok()).unwrap_or_default();
    positions.retain(|_, (x, y)| x.is_finite() && y.is_finite());
    Ok(Some(RunDetail { nodes: graph.nodes, edges: graph.edges, positions, activity, incidents }))
}

fn incident_snapshots(id: &str, incidents: Vec<Incident>, state: &str, graph: &str) -> Result<Vec<IncidentSnapshot>, String> {
    // Only open incidents need scheduler data to resolve the allowed outcomes.
    let run = if incidents.iter().any(|incident| incident.resolution.is_none()) {
        let loaded = serde_json::from_str(graph).map_err(|error| format!("Read graph for jam run {id}: {error}"))?;
        Some(Run::from_parts(state, loaded).map_err(|error| format!("Read jam run {id}: {error}"))?)
    } else {
        None
    };
    Ok(incidents.into_iter().map(|incident| IncidentSnapshot {
        id: incident.id, path: incident.path, kind: incident.kind, detail: incident.detail, at: incident.at,
        resolved: incident.resolution.as_ref().map(|resolution| match resolution {
            Resolution::Graph => "graph",
            Resolution::Retried { .. } => "retried",
            Resolution::Skipped { .. } => "skipped",
            Resolution::Failed { .. } => "failed",
            Resolution::Cancelled { .. } => "cancelled",
        }),
        options: run.as_ref().filter(|_| incident.resolution.is_none())
            .map_or_else(Vec::new, |run| incidents::options(run, incident.id)),
    }).collect())
}

struct GraphProjection<'a> {
    board: &'a Board,
    loaded: &'a GraphIndex,
    opened: BTreeMap<&'a str, &'a str>,
    rows: BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a NodeRecord>>>,
    pending: NodeState,
    nodes: Vec<NodeSnapshot>,
    edges: Vec<EdgeSnapshot>,
}

impl GraphProjection<'_> {
    fn scope(&mut self, key: &str, scope: &str) {
        let Some(graph) = self.loaded.graphs.get(key) else { return; };
        let targets = self.loaded.targets.get(key);
        let mut recorded = self.rows.remove(scope).unwrap_or_default();
        for node in &graph.nodes {
            let id = qualify(scope, &node.id);
            let rows = recorded.remove(node.id.as_str()).unwrap_or_default();
            let latest = rows.iter().copied().max_by_key(|row| (row.visit, priority(row.state)));
            let state = latest.map_or(self.pending, |row| row.state);
            let (mut workers, mut done) = (0, 0);
            if let Some(latest) = latest.filter(|row| row.item.is_some()) {
                for row in rows.iter().filter(|row| row.visit == latest.visit) {
                    workers += 1;
                    done += usize::from(matches!(row.state, NodeState::Done | NodeState::Failed | NodeState::Cancelled));
                }
            }
            let (label, detail) = if workers > 0 {
                (format!("{id}[×{workers}]"), format!("{done}/{workers} done"))
            } else {
                (id.clone(), self.detail(Some(node), latest))
            };
            self.nodes.push(NodeSnapshot {
                id: id.clone(), label, state: node_state(state), detail, definition: Some(node.definition()),
                runtime: latest.filter(|_| workers == 0).and_then(|row| row.runtime.clone()),
            });
            for row in rows.iter().filter(|row| row.path != id) {
                self.recorded_node(Some(node), row);
            }
            self.edges.extend(node.after.iter().map(|from| EdgeSnapshot {
                from: qualify(scope, from), to: id.clone(), label: "after".into(), max_visits: None,
            }));
            if let Some(from) = node.for_each.as_deref().and_then(|each| each.strip_suffix(".items")) {
                self.edges.push(EdgeSnapshot {
                    from: qualify(scope, from), to: id.clone(), label: "for each".into(), max_visits: None,
                });
            }
            if let KindRecord::Graph { graph } = &node.kind {
                let mut opened = false;
                for row in &rows {
                    if let Some(actual) = self.opened.remove(row.path.as_str()) {
                        self.scope(actual, &row.path);
                        opened = true;
                    }
                }
                if !opened {
                    // Older records used the declared graph names as their keys.
                    let target = targets.and_then(|targets| targets.get(&node.id)).unwrap_or(graph);
                    self.scope(target, &id);
                }
            }
        }
        for row in recorded.into_values().flatten() { self.recorded_node(None, row); }
        self.edges.extend(graph.edges.iter().map(|edge| EdgeSnapshot {
            from: qualify(scope, &edge.from), to: qualify(scope, &edge.to), label: edge.on.clone(), max_visits: edge.max_visits,
        }));
    }

    fn recorded_node(&mut self, node: Option<&DeclaredNode>, row: &NodeRecord) {
        let detail = self.detail(node, Some(row));
        self.nodes.push(NodeSnapshot {
            id: row.path.clone(), label: row.path.clone(), state: node_state(row.state), detail,
            definition: node.map(DeclaredNode::definition), runtime: row.runtime.clone(),
        });
    }

    fn detail(&self, node: Option<&DeclaredNode>, row: Option<&NodeRecord>) -> String {
        if let Some(row) = row {
            if row.waiting.as_deref() == Some("host capacity") {
                return "Waiting for host capacity".into();
            }
            match row.state {
                NodeState::Held => return "approval needed".into(),
                NodeState::Asked => return "asked for outcome".into(),
                NodeState::Running => {
                    if let Some(text) = row.session.as_deref().and_then(|id| self.board.member(id)?.status.as_deref()) {
                        return text.to_owned();
                    }
                    if node.is_some_and(|node| matches!(node.kind, KindRecord::Graph { .. }))
                        && let Some(children) = self.rows.get(row.path.as_str())
                    {
                        let (done, total) = children.values().flatten().fold((0, 0), |(done, total), row|
                            (done + usize::from(row.state == NodeState::Done), total + 1));
                        return format!("graph  {done}/{total} done");
                    }
                }
                _ => {}
            }
            if let Some(outcome) = &row.outcome {
                let mut detail = outcome.clone();
                if let Some(exit) = row.visits.last().and_then(|visit| visit.exit) { let _ = write!(detail, " (exit {exit})"); }
                if let Some(summary) = row.summary.as_deref().filter(|text| !text.is_empty()) {
                    let _ = write!(detail, " — {summary}");
                }
                return detail;
            }
            if let Some(text) = row.summary.as_ref().or(row.item.as_ref()).filter(|text| !text.is_empty()) { return text.clone(); }
        }
        String::new()
    }
}

fn qualify(scope: &str, id: &str) -> String {
    if scope.is_empty() { id.to_owned() } else { format!("{scope}/{id}") }
}

fn node_state(state: NodeState) -> &'static str {
    match state {
        NodeState::Waiting => "waiting",
        NodeState::Running => "running",
        NodeState::Asked => "asked",
        NodeState::Held => "held",
        NodeState::Done => "done",
        NodeState::Failed => "failed",
        NodeState::Faulted => "faulted",
        NodeState::Cancelled => "cancelled",
    }
}

fn priority(state: NodeState) -> u8 {
    match state {
        NodeState::Waiting => 0,
        NodeState::Done => 1,
        NodeState::Cancelled => 2,
        NodeState::Failed | NodeState::Faulted => 3,
        NodeState::Running => 4,
        NodeState::Asked => 5,
        NodeState::Held => 6,
    }
}
