//! The Agents and Background jobs tabs: the active session's `<job>`s, read from its DOM; a pending or
//! running `<call tool="wait">` awaits every running job.

use std::collections::HashSet;
use std::time::Duration;

use iced::widget::text::Wrapping;
use iced::widget::{Column, button, container, row, scrollable, space, text, tooltip};
use iced::{Center, Element, Fill, Font, Subscription, Task};
use loa_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, Node, NodeId, Op, attr};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::text::format_duration;
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use crate::kit::widgets::{badge, label, text_button};
use crate::live::{self, Change};

/// Output lines a job shows while not in full.
const TAIL_LINES: usize = 200;

/// `Tick` carries unix ms, to advance elapsed times.
#[derive(Clone, Debug)]
pub enum Msg { Tick(i64), Toggle(NodeId), ToggleFull(NodeId), Open(NodeId), Detach(NodeId), Cancel(NodeId) }

#[derive(Default)]
pub struct State { expanded: HashSet<NodeId>, full: HashSet<NodeId>, now: i64 }

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Agents(msg)) }

pub fn boot(app: &mut App) -> Task<Message> {
    app.sessions.agents.now = loa_util::time::now_ms();
    Task::none()
}

/// `<job>` of `kind`.
fn job_kind(node: &Node) -> Option<JobKind> { (node.kind == ElementKind::Job).then(|| node.str_attr(attr::KIND).and_then(JobKind::parse)).flatten() }
fn status(node: &Node) -> JobStatus { node.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Running) }
fn attr_of<'a>(node: &'a Node, name: &str) -> Option<&'a str> { node.str_attr(name).filter(|s| !s.is_empty()) }
/// Title, else agent, else command, else kind.
pub fn job_label(node: &Node) -> &str {
    [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|a| node.str_attr(a)).unwrap_or_else(|| job_kind(node).map_or("job", JobKind::as_str))
}
fn jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> { dom.iter().filter(move |n| job_kind(n) == Some(kind)) }
fn waiting(dom: &Dom) -> bool {
    dom.iter().any(|n| n.kind == ElementKind::Call && n.str_attr(attr::TOOL) == Some("wait") && matches!(n.str_attr(attr::STATUS).and_then(CallStatus::parse), Some(CallStatus::Pending | CallStatus::Running)))
}

/// The active session's first subagent job matching `f`.
pub fn subagent<'a>(app: &'a App, f: impl Fn(&Node) -> bool) -> Option<&'a Node> { jobs(&app.live.active()?.dom, JobKind::Subagent).find(|n| f(n)) }
pub fn job_status(node: &Node) -> JobStatus { status(node) }

fn node(app: &App, n: NodeId) -> Option<&Node> { app.live.active().and_then(|s| s.dom.get(n)).filter(|n| job_kind(n).is_some()) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Tick(now) => app.sessions.agents.now = now,
        Msg::Toggle(n) => toggle(&mut app.sessions.agents.expanded, n),
        Msg::ToggleFull(n) => toggle(&mut app.sessions.agents.full, n),
        Msg::Open(n) => {
            if let Some(id) = node(app, n).and_then(|n| attr_of(n, attr::ID)).map(str::to_owned) {
                return super::subagents::open_child(app, id);
            }
        }
        Msg::Detach(n) => {
            if let Some(reference) = node(app, n).and_then(|n| attr_of(n, attr::SESSION)).map(str::to_owned) {
                return super::subagents::detach(app, reference);
            }
        }
        // Harnesses stop jobs only with the turn that runs them.
        Msg::Cancel(n) => {
            if node(app, n).is_some_and(|n| status(n) == JobStatus::Running) && app.live.active().is_some_and(|s| s.harness.is_some()) {
                app.notify("Interrupting the turn that runs this job");
                return live::interrupt(app);
            }
        }
    }
    Task::none()
}

fn toggle(set: &mut HashSet<NodeId>, n: NodeId) {
    if !set.insert(n) {
        set.remove(&n);
    }
}

/// A new job reveals its tab.
pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let Change::Patch(id, patch) = change else { return Task::none() };
    if !matches!(patch.op, Op::Insert { kind: ElementKind::Job, .. }) || !app.live.is_active(id.as_str()) {
        return Task::none();
    }
    match app.live.get(id.as_str()).and_then(|s| s.dom.get(patch.node)).and_then(job_kind) {
        Some(JobKind::Shell) => crate::shell::reveal_tab(app, "jobs"),
        Some(JobKind::Subagent) => crate::shell::reveal_tab(app, "agents"),
        None => Task::none(),
    }
}

/// A 1 s clock while a job of the active session runs.
pub fn subscription(app: &App) -> Subscription<Message> {
    let running = app.live.active().is_some_and(|s| s.dom.iter().any(|n| job_kind(n).is_some() && status(n) == JobStatus::Running));
    if running { iced::time::every(Duration::from_secs(1)).map(|_| own(Msg::Tick(loa_util::time::now_ms()))) } else { Subscription::none() }
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    let (kind, empty) = match id {
        "agents" => (JobKind::Subagent, "No subagents"),
        "jobs" => (JobKind::Shell, "No background jobs"),
        _ => return None,
    };
    let Some(dom) = app.live.active().map(|s| &s.dom) else { return Some(container(label(empty, T::Label, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::L)]).into()) };
    let state = &app.sessions.agents;
    let wait = waiting(dom);
    let running = jobs(dom, kind).filter(|n| status(n) == JobStatus::Running).count();
    let blocked = (wait && running > 0).then(|| badge("wait blocked", Tone::Muted));
    let header = row![label(format!("{running} running"), T::Caption, Tone::Muted), blocked].spacing(sp(Sp::S)).align_y(Center);
    let none = jobs(dom, kind).next().is_none().then(|| label(empty, T::Label, Tone::Muted));
    let list = Column::new().push(header).push(none).extend(jobs(dom, kind).map(|job| job_view(state, job, wait)));
    Some(scrollable(list.spacing(sp(Sp::Xs)).padding([sp(Sp::Xs), sp(Sp::L)])).height(Fill).into())
}

fn job_view<'a>(state: &'a State, job: &'a Node, wait: bool) -> Element<'a, Message> {
    let (n, status, subagent) = (job.id, status(job), job_kind(job) == Some(JobKind::Subagent));
    let running = status == JobStatus::Running;
    let tone = [Tone::Muted, Tone::Ok, Tone::Danger, Tone::Muted][status as usize];
    let exit = job.int_attr(attr::EXIT_CODE).filter(|&c| c != 0 && !running).map(|c| label(format!("exit {c}"), T::Caption, Tone::Danger));
    let elapsed = job.int_attr(attr::STARTED).zip(job.int_attr(attr::ENDED).or(running.then_some(state.now))).map(|(start, end)| (end - start).max(0));
    let can_open = subagent && attr_of(job, attr::ID).is_some();
    let title = row![icon(if subagent { Icon::Cpu } else { Icon::Terminal }, ts(T::Body)), text(job_label(job)).size(ts(T::Body)).wrapping(Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
    let lead: Element<'a, Message> = if can_open { button(title).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::button(ButtonKind::Row { selected: false })).on_press(own(Msg::Open(n))).into() } else { title.into() };
    let action = |s: &'a str, m| text_button(s, ButtonKind::Ghost, Some(own(m)));
    let tip = container(label("Read-only copy in a window", T::Caption, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::container(Surface::Tooltip));
    let expanded = state.expanded.contains(&n);
    let head = row![
        lead,
        label(status.as_str(), T::Caption, tone),
        exit,
        (wait && running).then(|| badge("waiting on", Tone::Muted)),
        elapsed.map(|ms| label(format_duration(ms), T::Caption, Tone::Muted)),
        space().width(Fill),
        can_open.then(|| action("Open", Msg::Open(n))),
        (subagent && attr_of(job, attr::SESSION).is_some()).then(|| tooltip(action("Transcript", Msg::Detach(n)), tip, tooltip::Position::Bottom)),
        running.then(|| action("Cancel", Msg::Cancel(n))),
        (!job.text.is_empty()).then(|| action(if expanded { "Collapse" } else { "Expand" }, Msg::Toggle(n))),
    ];
    let output = job.text.as_str();
    let below: Option<Element<'a, Message>> = if expanded {
        let full = state.full.contains(&n);
        let lines = output.lines().count();
        let body = output.strip_suffix('\n').unwrap_or(output);
        let start = if full { 0 } else { body.rmatch_indices('\n').nth(TAIL_LINES - 1).map_or(0, |(i, _)| i + 1) };
        let shown = &output[start..];
        let toggle = (lines > TAIL_LINES).then(|| {
            let label = if full { format!("Show last {TAIL_LINES} lines") } else { format!("Show all {lines} lines") };
            text_button(label, ButtonKind::Ghost, Some(own(Msg::ToggleFull(n))))
        });
        let body = Column::new().push(text(shown).font(Font::MONOSPACE).size(ts(T::Label))).push(toggle).spacing(sp(Sp::S));
        Some(container(body).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).style(kit::fill(C::Raised, 0.0)).into())
    } else {
        output.rsplit('\n').map(str::trim).find(|l| !l.is_empty()).map(|l| row![space().width(sp(Sp::Xl)), label(l, T::Caption, Tone::Muted).wrapping(Wrapping::None)].into())
    };
    Column::new().push(head.spacing(sp(Sp::S)).align_y(Center)).push(below).into()
}
