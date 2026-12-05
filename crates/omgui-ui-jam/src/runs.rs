use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use iced::widget::{column, container, keyed_column, row};
use iced::{Alignment, Element, Fill, FillPortion, Padding, Vector};
use omgui_jam::board::{Board, RunEntry};
use omgui_jam::graph::{Graph, NodeKind, layout};
use omgui_jam::run::{Control, NodeState, Run, RunStatus};
use omgui_ui_kit::style::{ButtonKind as B, Tone};
use omgui_ui_kit::theme::{SpaceRole as S, TextRole as T, sp};
use omgui_ui_kit::widgets as w;

use super::{Action, BoardUi, canvas::{self, Positions}, editor::{self, Edit, Editor}};

#[derive(Default)]
pub(crate) struct RunUi {
    pub editor: Editor,
    pub pan: Vector,
    pub progress: HashMap<String, Progress>,
    pub positions: Positions,
    pub draft_positions: Positions,
    pub history: bool,
    pub layout_error: Option<String>,
    automatic: Positions,
}

pub(crate) struct Progress {
    pub visit: u32,
    pub state: NodeState,
    pub outcome: Option<String>,
    pub workers: usize,
}

impl RunUi {
    pub fn refresh(&mut self, entry: &RunEntry, old: Option<&RunEntry>, run: &Run, previous: Option<&Run>) {
        if old.is_none_or(|old| old.layout != entry.layout) {
            self.positions = entry.layout.as_deref().and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
        }
        if previous.is_some_and(|old| old.loaded.top() != run.loaded.top()) { self.editor.graph_changed(); }
        if previous.is_none_or(|old| old.loaded.top() != run.loaded.top()) { self.arrange(run.loaded.top()); }
        if previous.is_some_and(|old| old.nodes == run.nodes) { return; }
        self.progress.clear();
        for node in run.nodes.iter().filter(|node| node.instance.is_empty()) {
            let progress = self.progress.entry(node.node.clone()).or_insert(Progress {
                visit: node.visit, state: node.state, outcome: node.outcome.clone(), workers: 0,
            });
            if node.visit > progress.visit {
                *progress = Progress { visit: node.visit, state: node.state, outcome: node.outcome.clone(), workers: 0 };
            }
            if node.visit != progress.visit { continue; }
            progress.workers += usize::from(node.item.is_some());
            if priority(node.state) >= priority(progress.state) {
                progress.state = node.state;
                progress.outcome.clone_from(&node.outcome);
            }
        }
    }

    pub fn arrange(&mut self, saved: &Graph) { self.automatic = layout(self.editor.graph(saved)); }
    pub fn rank(&self, id: &str) -> f32 { self.automatic.get(id).map_or(0.0, |(x, _)| *x) }
    pub fn position(&self, id: &str) -> (f32, f32) {
        self.draft_positions.get(id).or_else(|| self.positions.get(id)).or_else(|| self.automatic.get(id)).copied().unwrap_or_default()
    }
}

fn priority(state: NodeState) -> u8 {
    match state {
        NodeState::Waiting => 0, NodeState::Done => 1, NodeState::Cancelled => 2, NodeState::Failed => 3,
        NodeState::Running => 4, NodeState::Asked => 5, NodeState::Held => 6,
    }
}

pub(crate) fn active(status: &RunStatus) -> bool { matches!(status, RunStatus::Running | RunStatus::Paused) }

pub(crate) fn status(status: &RunStatus) -> &'static str {
    match status {
        RunStatus::Running => "running",
        RunStatus::Paused => "paused",
        RunStatus::Finished { .. } => "finished",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
    }
}

pub(crate) fn state(state: NodeState) -> &'static str {
    match state {
        NodeState::Waiting => "waiting",
        NodeState::Running => "running",
        NodeState::Asked => "asked for outcome",
        NodeState::Held => "approval needed",
        NodeState::Done => "done",
        NodeState::Failed => "failed",
        NodeState::Cancelled => "cancelled",
    }
}

pub(crate) fn view<'a>(board: &'a Board, ui: &'a BoardUi) -> Element<'a, Action> {
    let new_graph = w::text_button("New graph", B::Secondary, Some(Action::NewGraph));
    let error = ui.graph_error.as_ref().map(|err| w::errors(err.lines().map(str::to_owned)));
    let empty = ui.runs.is_empty().then(|| w::label("No runs yet. Make a graph or send jammin <graph>.", T::Body, Tone::Muted));
    let keys = BuildHasherDefault::<DefaultHasher>::default();
    let cards = keyed_column(board.runs.iter().zip(&ui.runs).rev().map(|(entry, run)| {
        let body = match run {
            Ok(run) => run_view(entry, run, &ui.graphs[&entry.id]),
            Err(error) => column![w::label(&entry.graph, T::Title, Tone::Normal), w::label(format!("Can't read this run: {error}"), T::Body, Tone::Muted)].into(),
        };
        (keys.hash_one(&entry.id), w::card(body).width(Fill).into())
    })).spacing(sp(S::M)).width(Fill);
    column![new_graph, error, empty, cards].spacing(sp(S::M)).width(Fill).into()
}

fn run_view<'a>(entry: &'a RunEntry, run: &'a Run, ui: &'a RunUi) -> Element<'a, Action> {
    let id = entry.id.as_str();
    let mut title = format!("{} · {}", entry.graph, status(&run.status));
    if let RunStatus::Finished { outcome: Some(outcome) } = &run.status { title.push_str(" · "); title.push_str(outcome); }
    let header = row![w::label(title, T::Title, Tone::Normal)];
    let header = if active(&run.status) {
        let (label, control) = if run.status == RunStatus::Paused { ("Resume", Control::Resume) } else { ("Pause", Control::Pause) };
        header.push(w::text_button(label, B::Secondary, Some(Action::Control(entry.id.clone(), control))))
            .push(w::text_button("Cancel run", B::Danger, Some(Action::Control(entry.id.clone(), Control::Cancel))))
    } else { header }.spacing(sp(S::S)).wrap();
    let graph = ui.editor.graph(run.loaded.top());
    let editable = run.status != RunStatus::Cancelled;
    let dirty = ui.editor.dirty();
    let tools = row![
        editable.then(|| editor::button(id, "Add node", B::Secondary, Some(Edit::AddNode))),
        editable.then(|| editor::button(id, "Add edge", B::Secondary, (!graph.nodes.is_empty()).then_some(Edit::AddEdge))),
        editable.then(|| editor::button(id, "Apply", B::Primary, (dirty && !ui.editor.conflict).then_some(Edit::Apply))),
        dirty.then(|| editor::button(id, "Discard", B::Ghost, Some(Edit::Discard))),
        dirty.then(|| w::label("Unsaved changes", T::Caption, Tone::Warn)),
    ].spacing(sp(S::S)).wrap();
    let consent = (editable && dirty && graph.nodes.iter().any(|node| matches!(&node.kind, NodeKind::Program(_))))
        .then(|| w::label("Applying approves the program commands in this graph.", T::Caption, Tone::Warn));
    let hint = if graph.nodes.is_empty() { "Add a node to start designing this graph." }
        else { "Click to inspect · Drag a node to place it · Drag the background to pan" };
    let surface = column![canvas::view(id, graph, ui), w::label(hint, T::Caption, Tone::Muted)].spacing(sp(S::Xs));
    let content = match ui.editor.pane(id, graph, run, editable) {
        Some(pane) => row![surface.width(FillPortion(2)), container(pane).width(FillPortion(1))].spacing(sp(S::S)).into(),
        None => Element::from(surface),
    };
    let edges = (editable && !graph.edges.is_empty()).then(|| column(graph.edges.iter().enumerate().map(|(i, edge)| {
        let label = w::label(format!("{} → {} · {}", edge.from, edge.to, edge.on), T::Body, Tone::Normal);
        w::row_button(label, false, editor::action(id, Edit::EditEdge(i))).into()
    })).spacing(sp(S::Xs)));
    let error = ui.editor.error.as_deref().into_iter().chain(ui.layout_error.as_deref())
        .chain(ui.editor.conflict.then_some("The lead changed this graph while you were editing. Discard your draft to see the saved graph."));
    let mut error = error.flat_map(str::lines).map(str::to_owned).peekable();
    let errors = error.peek().is_some().then(|| w::errors(error));
    let history = (!run.nodes.is_empty()).then(|| w::collapsible("Run history", ui.history, Action::History(entry.id.clone()), || history(run)));
    column![header, tools, consent, errors, approvals(id, run), content, edges, history].spacing(sp(S::S)).width(Fill).into()
}

fn approvals<'a>(id: &'a str, run: &'a Run) -> Option<Element<'a, Action>> {
    let mut held = run.nodes.iter().filter_map(|node| run.held_exec(&node.path)).peekable();
    held.peek()?;
    Some(column(held.map(|exec| {
        let name = w::label(format!("{} · approval needed", exec.path), T::Label, Tone::Warn);
        let command = w::label(editor::command(exec.argv.as_deref(), exec.shell.as_deref()), T::Mono, Tone::Normal);
        let decide = row![
            w::text_button("Approve", B::Secondary, Some(Action::Approve(id.to_owned(), exec.path.clone(), true))),
            w::text_button("Deny", B::Danger, Some(Action::Approve(id.to_owned(), exec.path.clone(), false))),
        ].spacing(sp(S::S)).align_y(Alignment::Center);
        w::card(column![name, command, decide].spacing(sp(S::Xs))).width(Fill).into()
    })).spacing(sp(S::S)).into())
}

fn history(run: &Run) -> Element<'_, Action> {
    let mut nodes = column![].spacing(sp(S::Xs));
    let mut groups = HashSet::new();
    for node in &run.nodes {
        let mut depth = node.path.bytes().filter(|&c| c == b'/').count();
        if node.item.is_some() {
            if groups.insert((&node.instance, &node.node, node.visit)) {
                let name = if node.instance.is_empty() { node.node.clone() } else { format!("{}/{}", node.instance, node.node) };
                let label = format!("{name} · fan-out · visit {}", node.visit);
                nodes = nodes.push(indent(depth, w::label(label, T::Label, Tone::Muted)));
            }
            depth += 1;
        }
        let mut label = format!("{} · {} · visit {}", node.path, state(node.state), node.visit);
        if let Some(outcome) = &node.outcome { label.push_str(" · "); label.push_str(outcome); }
        let line = w::label(label, T::Body, Tone::Normal);
        let line = match &node.session {
            Some(id) => w::row_button(line, false, Action::Session(id.clone())),
            None => line.into(),
        };
        nodes = nodes.push(indent(depth, line));
    }
    nodes.into()
}

fn indent<'a>(depth: usize, line: impl Into<Element<'a, Action>>) -> Element<'a, Action> {
    container(line).padding(Padding::ZERO.left(sp(S::M) * depth as f32)).into()
}
