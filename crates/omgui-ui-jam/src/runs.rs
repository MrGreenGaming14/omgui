use std::collections::HashSet;

use iced::widget::{column, container, row};
use iced::{Alignment, Element, Fill, Padding};
use omgui_jam::board::{Board, RunEntry};
use omgui_jam::run::{Control, NodeState, Run, RunStatus};
use omgui_ui_kit::style::{ButtonKind as B, Tone};
use omgui_ui_kit::theme::{SpaceRole as S, TextRole as T, sp};
use omgui_ui_kit::widgets as w;

use super::Action;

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

fn state(state: NodeState) -> &'static str {
    match state {
        NodeState::Waiting => "waiting",
        NodeState::Running => "running",
        NodeState::Asked => "asked for outcome",
        NodeState::Done => "done",
        NodeState::Failed => "failed",
        NodeState::Cancelled => "cancelled",
    }
}

pub(crate) fn view<'a>(board: &'a Board, runs: &'a [Result<Run, String>]) -> Element<'a, Action> {
    if runs.is_empty() { return w::label("No runs yet. Send jammin <graph> to start one.", T::Body, Tone::Muted).into(); }
    column(board.runs.iter().zip(runs).rev().map(|(entry, run)| {
        let body = match run {
            Ok(run) => run_view(entry, run),
            Err(error) => column![w::label(&entry.graph, T::Title, Tone::Normal), w::label(format!("Can't read this run: {error}"), T::Body, Tone::Muted)].into(),
        };
        w::card(body).width(Fill).into()
    })).spacing(sp(S::M)).into()
}

fn run_view<'a>(entry: &'a RunEntry, run: &'a Run) -> Element<'a, Action> {
    let mut title = format!("{} · {}", entry.graph, status(&run.status));
    if let RunStatus::Finished { outcome: Some(outcome) } = &run.status { title.push_str(" · "); title.push_str(outcome); }
    let header = row![w::label(title, T::Title, Tone::Normal)];
    let header = if active(&run.status) {
        let (label, control) = if run.status == RunStatus::Paused { ("Resume", Control::Resume) } else { ("Pause", Control::Pause) };
        header.push(w::text_button(label, B::Secondary, Some(Action::Control(entry.id.clone(), control))))
            .push(w::text_button("Cancel run", B::Danger, Some(Action::Control(entry.id.clone(), Control::Cancel))))
    } else { header }.spacing(sp(S::S)).align_y(Alignment::Center);
    let mut nodes = column![header].spacing(sp(S::S));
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
