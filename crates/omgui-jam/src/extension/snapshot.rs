use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::sync::{Arc, LazyLock, Mutex};

use crate::USER;
use crate::board::{AutoState, Board, BoardSnapshot, Boards, Post};
use crate::graph::Edge;
use crate::run::{FaultKind, Incident, NodeState, Resolution, Run, RunStatus, RunStore};
use omgui_util_api::LockExt;
use serde::{Deserialize, Serialize};

use super::Runtime;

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
    definition: Option<Arc<DefinitionSnapshot>>,
    runtime: Option<Arc<RuntimeSnapshot>>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum DefinitionSnapshot {
    Agent { agent: Option<String>, harness: Option<String>, prompt: String, description: Option<String> },
    Program { argv: Option<Vec<String>>, shell: Option<String>, description: Option<String> },
    Graph { graph: String, description: Option<String> },
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
enum RuntimeSnapshot {
    Agent(AgentStartRecord),
    Program {
        #[serde(flatten)]
        exec: ProgramExecRecord,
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
    runtime: Option<Arc<RuntimeSnapshot>>,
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

#[derive(Deserialize, Serialize)]
struct AgentStartRecord {
    agent: Option<String>,
    harness: String,
    prompt: String,
}

#[derive(Deserialize)]
struct ProgramRecord {
    exec: ProgramExecRecord,
}

#[derive(Default, Deserialize, Serialize)]
struct ProgramExecRecord {
    argv: Option<Vec<String>>,
    shell: Option<String>,
}

#[derive(Deserialize)]
struct CommandRecord {
    command: String,
}

impl NodeRecord {
    fn take_runtime(&mut self, agent: Option<AgentRecord>, program: Option<ProgramRecord>) -> Option<RuntimeSnapshot> {
        if let Some(agent) = agent { return Some(RuntimeSnapshot::Agent(agent.start)); }
        let command = self.pending.take().map(|record| (record.command, CommandState::Pending))
            .or_else(|| self.invocation.take().map(|record| (record.command, CommandState::Dispatched)));
        if program.is_none() && command.is_none() { return None; }
        let exec = program.map(|record| record.exec).unwrap_or_default();
        let (command, command_state) = command.unzip();
        Some(RuntimeSnapshot::Program { exec, command, command_state })
    }
}

pub(super) fn session_board_root(runtime: &Runtime<'_>, session_id: &str) -> Result<Option<String>, String> {
    match runtime.ancestors(session_id) {
        Ok(mut ancestors) => Ok(ancestors.pop()),
        Err(error) if error == "parent_not_active" => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn review_token(root: &str, run: &Run, node: &crate::run::NodeRun) -> Option<String> {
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

struct History<'a> {
    boards: &'a Boards,
    run_store: &'a RunStore,
    snapshots: &'a RunSnapshots,
}

impl super::Jam {
    pub fn history(
        source: Option<(String, Boards, RunStore)>, known: Option<&str>, detail: Option<&str>, reviews_only: bool,
    ) -> Result<Option<String>, String> {
        let Some((root, boards, run_store)) = source else {
            return if reviews_only { Ok(empty_reviews(known)) } else { encode(empty_snapshot(known)) };
        };
        let history = History { boards: &boards, run_store: &run_store, snapshots: &RunSnapshots::default() };
        if reviews_only { history.reviews(root, known, None) } else { encode(history.snapshot(root, known, detail)?) }
    }
}

fn encode(snapshot: Option<JamSnapshot>) -> Result<Option<String>, String> {
    snapshot.map(|value| serde_json::to_string(&value)).transpose().map_err(|e| e.to_string())
}

fn empty_reviews(known: Option<&str>) -> Option<String> {
    (known != Some("")).then(|| r#"{"revision":"","programs":[]}"#.to_owned())
}

fn empty_snapshot(known: Option<&str>) -> Option<JamSnapshot> {
    (known != Some("")).then(JamSnapshot::default)
}

impl Runtime<'_> {
    fn history(&self) -> History<'_> {
        History { boards: &self.services.boards, run_store: &self.services.run_store, snapshots: &self.state.snapshots }
    }

    pub fn session_jam_reviews_since(&self, session: &str, known: Option<&str>) -> Result<Option<String>, String> {
        let Some(root) = session_board_root(self, session)? else { return Ok(empty_reviews(known)) };
        self.history().reviews(root, known, Some(self))
    }

    pub fn session_jam_snapshot_since(
        &self, session_id: &str, known: Option<&str>, detail: Option<&str>,
    ) -> Result<Option<JamSnapshot>, String> {
        let Some(root) = session_board_root(self, session_id)? else { return Ok(empty_snapshot(known)) };
        self.history().snapshot(root, known, detail)
    }
}

impl History<'_> {
    fn reviews(&self, root: String, known: Option<&str>, live: Option<&Runtime>) -> Result<Option<String>, String> {
        let empty = || empty_reviews(known);
        let seq = self.run_store.revision(&root);
        if seq == 0 { return Ok(empty()); }
        let revision = format!("{root}:{seq}");
        if Some(revision.as_str()) == known { return Ok(None); }
        if let Some(app) = live
            && let Some(run) = runner::keys(app, &root).iter().find_map(|key| runner::run(app, key))
        {
            return Ok(Some(program_reviews(&root, &revision, run)));
        }
        let Some(board) = self.boards.snapshot(&root).map_err(|error| error.to_string())? else { return Ok(empty()) };
        let Some(entry) = board.runs.last() else { return Ok(empty()) };
        let run = self.run_store.load(&root, &entry.id).map_err(|error| error.to_string())?;
        Ok(Some(program_reviews(&root, &revision, &run)))
    }

    fn snapshot(&self, root: String, known: Option<&str>, detail: Option<&str>) -> Result<Option<JamSnapshot>, String> {
        let boards = self.boards;
        let run_store = self.run_store;
        let snapshots = self.snapshots;
        let run_revision = run_store.revision(&root);
        let presence = boards.presence(&root);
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
            BoardSnapshot::Missing => return Ok(empty_snapshot(known)),
            BoardSnapshot::Unchanged => return Ok(None),
            BoardSnapshot::Changed { revision, board } => (revision, board),
        };

        let channels = board.channels.iter().map(|channel| ChannelSnapshot {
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
        let label = board.label(USER);
        let posts = board.posts.iter().rev().map(|post| post_snapshot(&board, post, label)).collect();
        let runs = run_snapshots(run_store, &board, detail, snapshots, (seq, run_revision))?;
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
    let (mut live, mut history) = (None, None);
    for entry in board.runs.iter().rev() {
        let Some((status, open_incidents)) = run_store.summary(&board.root, &entry.id).map_err(|error| error.to_string())? else {
            continue;
        };
        if live.is_none() && matches!(status, RunStatus::Running | RunStatus::Paused) { live = Some(runs.len()); }
        if requested == Some(entry.id.as_str()) { history = Some(runs.len()); }
        let state = status.as_str();
        let outcome = match status { RunStatus::Finished { outcome } => outcome, _ => None };
        runs.push(RunSnapshot {
            id: entry.id.clone(), title: entry.graph.clone(), state, outcome, open_incidents, detailed: false, detail: None,
        });
    }
    let primary = live.unwrap_or(0);
    let history = history.filter(|&index| index != primary);
    for (index, slot) in [(Some(primary), &snapshots.primary), (history, &snapshots.history)] {
        let Some(run) = index.and_then(|index| runs.get_mut(index)) else { continue };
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
        nodes: Vec::with_capacity(recorded.len()),
        edges: Vec::new(),
    };
    for (index, row) in recorded.iter_mut().enumerate() {
        row.runtime = row.take_runtime(agents.remove(&index), programs.remove(&index)).map(Arc::new);
        graph.rows.entry(&row.instance).or_default().entry(&row.node).or_default().push(row);
    }
    graph.scope(&loaded.root, "");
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
            let definition = Arc::new(node.definition());
            let (label, detail) = if workers > 0 {
                (format!("{id}[×{workers}]"), format!("{done}/{workers} done"))
            } else {
                (id.clone(), self.detail(Some(&definition), latest))
            };
            self.nodes.push(NodeSnapshot {
                id: id.clone(), label, state: node_state(state), detail, definition: Some(Arc::clone(&definition)),
                runtime: latest.filter(|_| workers == 0).and_then(|row| row.runtime.clone()),
            });
            for row in rows.iter().filter(|row| row.path != id) {
                self.recorded_node(Some(&definition), row);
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

    fn recorded_node(&mut self, definition: Option<&Arc<DefinitionSnapshot>>, row: &NodeRecord) {
        let detail = self.detail(definition.map(Arc::as_ref), Some(row));
        self.nodes.push(NodeSnapshot {
            id: row.path.clone(), label: row.path.clone(), state: node_state(row.state), detail,
            definition: definition.cloned(), runtime: row.runtime.clone(),
        });
    }

    fn detail(&self, definition: Option<&DefinitionSnapshot>, row: Option<&NodeRecord>) -> String {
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
                    if matches!(definition, Some(DefinitionSnapshot::Graph { .. }))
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
