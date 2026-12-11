use omgui_ui_session::sessions::StateAccess as _;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use iced::widget::text::Wrapping;
use iced::widget::{Column, button, container, row, rule, tooltip};
use iced::{Center, Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts_base::agent_run::{RunDetails, transcript_ref};
use omgui_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, Node, NodeId, Op, attr};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, icon};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::text::format_duration;
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use omgui_ui_kit::widgets::{Tab, badge, code, label, plain, scrollable, tab_strip, text_button, tip};
use omgui_ui_session::sessions::{self, Change, Session};

mod details;

const TAIL_LINES: usize = 200;
/// Long commands / preview lines are cut here (≈ a few wrapped lines); the full title stays in a tooltip.
const TITLE_CHARS: usize = 240;
const PREVIEW_CHARS: usize = 200;
const TITLE_LINES: u16 = 3;
const PREVIEW_LINES: u16 = 2;

#[derive(Clone, Debug)]
pub enum Msg { Tick(i64), Toggle(NodeId), ToggleFull(NodeId), ToggleDetails(SessionId, NodeId), Open(NodeId), Transcript(NodeId), Detach(NodeId), Cancel(NodeId), Show(Presence), CopyShellOutput(SessionId, NodeId) }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Default)]
pub struct State {
    expanded: HashSet<NodeId>,
    full: HashSet<NodeId>,
    details: HashMap<SessionId, HashSet<NodeId>>,
    now: i64,
    presence: Presence,
}

/// Live agents run a turn, idle ones finished it but keep their process in memory, asleep ones exist only as a transcript on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence { #[default] Live, Idle, Asleep }

impl Presence {
    const ALL: [Self; 3] = [Self::Live, Self::Idle, Self::Asleep];
    fn label(self) -> &'static str { ["Live", "Idle", "Asleep"][self as usize] }
    fn empty(self) -> &'static str { ["No live agents", "No idle agents", "No asleep agents"][self as usize] }
}

impl State {
    fn toggle_details(&mut self, session: SessionId, job: NodeId) {
        toggle(self.details.entry(session).or_default(), job);
    }
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn jobs(&self) -> &State;
    fn jobs_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn jobs(&self) -> &State { self.state() }
    fn jobs_mut(&mut self) -> &mut State { self.state_mut() }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

pub fn boot(app: &mut App) -> Task<Message> {
    app.jobs_mut().now = omgui_util::time::now_ms();
    Task::none()
}

use omgui_ui_session::sessions::jobs::{can_copy_shell_output, copy_shell_output, job_kind, job_label, job_status};
fn detached(job: &Node) -> bool { job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) }
fn attr_of<'a>(node: &'a Node, name: &str) -> Option<&'a str> { node.str_attr(name).filter(|s| !s.is_empty()) }
fn jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> { dom.iter().filter(move |n| job_kind(n) == Some(kind)) }
/// Jobs of `kind`, newest `started` first; jobs without `started` count as newest, ties in reverse document order.
fn recent(dom: &Dom, kind: JobKind) -> Vec<&Node> { let mut v: Vec<_> = jobs(dom, kind).collect(); v.reverse(); v.sort_by_key(|n| std::cmp::Reverse(n.int_attr(attr::STARTED).unwrap_or(i64::MAX))); v }
fn waiting(dom: &Dom) -> bool {
    dom.iter().any(|n| n.kind == ElementKind::Call && n.str_attr(attr::TOOL) == Some("wait") && matches!(n.str_attr(attr::STATUS).and_then(CallStatus::parse), Some(CallStatus::Pending | CallStatus::Running)))
}

pub fn subagent(app: &App, f: impl Fn(&Node) -> bool) -> Option<&Node> { jobs(&app.sessions().active()?.dom, JobKind::Subagent).filter(|n| f(n)).max_by_key(|n| n.id) }

fn node(app: &App, n: NodeId) -> Option<&Node> { app.sessions().active().and_then(|s| s.dom.get(n)).filter(|n| job_kind(n).is_some()) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Tick(now) => app.jobs_mut().now = now,
        Msg::Toggle(n) => toggle(&mut app.jobs_mut().expanded, n),
        Msg::ToggleFull(n) => toggle(&mut app.jobs_mut().full, n),
        Msg::ToggleDetails(session, n) => app.jobs_mut().toggle_details(session, n),
        Msg::CopyShellOutput(session, node) => return copy_shell_output(app, &session, node),
        Msg::Open(n) => {
            if let Some(id) = node(app, n).and_then(|n| attr_of(n, attr::ID)).map(str::to_owned) {
                return super::subagents::open_child(app, id);
            }
        }
        Msg::Detach(n) => {
            if let Some(parent) = app.sessions().active.clone()
                && let Some(id) = node(app, n).and_then(|job| attr_of(job, attr::SESSION)).map(str::to_owned)
            {
                return (omgui_ui_session::hooks::delegation(app).detach)(app, parent.as_str(), &id);
            }
        }
        Msg::Transcript(n) => {
            if let Some(reference) = node(app, n).and_then(transcript_ref).map(str::to_owned) {
                return super::subagents::detach(app, reference);
            }
        }
        Msg::Cancel(n) => {
            let Some(job) = node(app, n).filter(|job| !detached(job) && sessions::can_stop_job(job)) else { return Task::none() };
            if job_kind(job) == Some(JobKind::Subagent)
                && let Some(id) = attr_of(job, attr::ID)
            {
                return Task::done(Message::from(super::subagents::Msg::Cancel(id.to_owned())));
            }
            if app.sessions().active().is_some_and(|s| s.harness.is_some()) {
                app.notify("Interrupting the turn that runs this job");
                return app.sessions().active.clone().map_or_else(Task::none, |id| sessions::interrupt(app, &id));
            }
        }
        Msg::Show(presence) => app.jobs_mut().presence = presence,
    }
    Task::none()
}

fn toggle(set: &mut HashSet<NodeId>, n: NodeId) {
    if !set.insert(n) {
        set.remove(&n);
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Closed(id) = change {
        app.jobs_mut().details.remove(id);
    }
    let Change::Patch(id, patch) = change else { return Task::none() };
    if !matches!(patch.op, Op::Insert { kind: ElementKind::Job, .. }) || !app.sessions().is_active(id.as_str()) {
        return Task::none();
    }
    match app.sessions().get(id.as_str()).and_then(|s| s.dom.get(patch.node)).and_then(job_kind) {
        Some(JobKind::Shell) => omgui_ui_core::shell::reveal_tab(app, "jobs"),
        Some(JobKind::Subagent) => {
            app.jobs_mut().presence = Presence::Live;
            omgui_ui_core::shell::reveal_tab(app, "agents")
        }
        None => Task::none(),
    }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let running = app.sessions().active().is_some_and(|s| s.dom.iter().any(|n| job_kind(n).is_some() && !detached(n) && job_status(n) == JobStatus::Running));
    if running { iced::time::every(Duration::from_secs(1)).map(|_| own(Msg::Tick(omgui_util::time::now_ms()))) } else { Subscription::none() }
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    let (kind, empty) = match id {
        "agents" => (JobKind::Subagent, "No subagents"),
        "jobs" => (JobKind::Shell, "No background jobs"),
        _ => return None,
    };
    let Some((parent, session)) = app.sessions().active.as_ref().and_then(|id| Some((id, app.sessions().get(id.as_str())?))) else {
        return Some(container(label(empty, T::Label, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::L)]).into());
    };
    let (dom, state) = (&session.dom, app.jobs());
    let wait = waiting(dom);
    let (header, shown, empty): (Element<'a, Message>, Vec<(&Node, bool)>, _) = if kind == JobKind::Subagent {
        let agents = agents(app, session);
        let count = |p: Presence| agents.iter().filter(|(_, q)| *q == p).count();
        let tabs = Presence::ALL.map(|p| Tab {
            label: p.label(), icon: None, active: state.presence == p, on: own(Msg::Show(p)), id: None,
            trailing: Some(label(count(p).to_string(), T::Caption, Tone::Muted).into()),
        });
        let blocked = (wait && count(Presence::Live) > 0).then(|| badge("wait blocked", Tone::Muted));
        (row![tab_strip(tabs), blocked].spacing(sp(Sp::S)).align_y(Center).into(), listed(&agents, state.presence), state.presence.empty())
    } else {
        let running = sessions::running_jobs(dom, kind).count();
        let blocked = (wait && running > 0).then(|| badge("wait blocked", Tone::Muted));
        let shown = recent(dom, kind).into_iter().map(|job| (job, !detached(job) && job_status(job) == JobStatus::Running)).collect();
        (row![label(format!("{running} running"), T::Caption, Tone::Muted), blocked].spacing(sp(Sp::S)).align_y(Center).into(), shown, empty)
    };
    let none = shown.is_empty().then(|| label(empty, T::Label, Tone::Muted));
    let copy_session = session.is_local().then_some(parent);
    let list = Column::new().push(header).push(none).extend(shown.into_iter().map(|(job, running)| {
        let card = match kind {
            JobKind::Shell => JobCard::Shell { copy_session },
            JobKind::Subagent => {
                let open_local = attr_of(job, attr::SESSION).is_some_and(|id| app.sessions().get(id).is_some_and(Session::is_local));
                JobCard::Subagent { parent, open_local }
            }
        };
        job_view(state, dom, job, running, card, wait)
    }));
    Some(scrollable(list.spacing(sp(Sp::S)).padding([sp(Sp::Xs), sp(Sp::L)])).height(Fill).into())
}

/// The latest job of each subagent, newest first, with its presence. A resumed agent keeps its ID across job rows.
fn agents<'a>(app: &App, parent: &'a Session) -> Vec<(&'a Node, Presence)> {
    let mut latest: Vec<&Node> = Vec::new();
    for job in recent(&parent.dom, JobKind::Subagent) {
        match attr_of(job, attr::ID).and_then(|id| latest.iter_mut().find(|seen| attr_of(seen, attr::ID) == Some(id))) {
            Some(seen) => *seen = if job.id > seen.id { job } else { seen },
            None => latest.push(job),
        }
    }
    latest.into_iter().map(|job| (job, presence(app, parent, job))).collect()
}

/// The agents under one tab. Running agents lead and live agents blocked on input follow; the stable sort keeps newest first within each group.
fn listed<'a>(agents: &[(&'a Node, Presence)], presence: Presence) -> Vec<(&'a Node, bool)> {
    let mut shown: Vec<_> = agents.iter().filter(|(_, p)| *p == presence).map(|&(job, p)| (job, p == Presence::Live)).collect();
    shown.sort_by_key(|&(job, live)| !live || job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true));
    shown
}

fn presence(app: &App, parent: &Session, job: &Node) -> Presence {
    let running = !detached(job) && job_status(job) == JobStatus::Running;
    // A native subagent lives inside its parent's process; once its run ends only the transcript remains.
    if job.attr(attr::DELEGATED_ACCESS).is_none() {
        let parent_live = parent.live_harness().is_some() || !parent.is_local();
        return if running && parent_live { Presence::Live } else { Presence::Asleep };
    }
    let Some(id) = attr_of(job, attr::SESSION) else { return Presence::Asleep };
    match app.sessions().get(id).filter(|child| child.is_local()) {
        Some(child) if child.busy() => Presence::Live,
        Some(child) if child.live_harness().is_some() => Presence::Idle,
        _ if running && (omgui_ui_session::hooks::delegation(app).starting)(app, id) => Presence::Live,
        _ => Presence::Asleep,
    }
}


enum JobCard<'a> {
    Shell { copy_session: Option<&'a SessionId> },
    Subagent { parent: &'a SessionId, open_local: bool },
}

/// `running` is the caller's verdict: a follow-up can run a finished job's agent again, and a stale running row can outlive its process.
fn job_view<'a>(state: &'a State, dom: &'a Dom, job: &'a Node, running: bool, card: JobCard<'_>, wait: bool) -> Element<'a, Message> {
    let (parent, open_local, copy_session) = match card {
        JobCard::Shell { copy_session } => (None, false, copy_session),
        JobCard::Subagent { parent, open_local } => (Some(parent), open_local, None),
    };
    let (n, subagent) = (job.id, parent.is_some());
    let status = match job_status(job) {
        _ if running => JobStatus::Running,
        JobStatus::Running => JobStatus::Cancelled,
        status => status,
    };
    let details = subagent.then(|| RunDetails::from_job(job)).flatten();
    let run = subagent.then(|| details::Card::new(dom, job, details.as_ref()));
    let waiting = running && job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true);
    let (state_label, tone) = match status {
        JobStatus::Running if running && details.as_ref().and_then(|d| d.pending) == Some(true) => ("Pending", Tone::Muted),
        JobStatus::Running => ("Running", Tone::Accent),
        JobStatus::Cancelled => ("Stopped", Tone::Muted),
        JobStatus::Error => ("Failed", Tone::Danger),
        JobStatus::Done => ("Done", Tone::Ok),
    };
    let exit = job.int_attr(attr::EXIT_CODE).filter(|&c| c != 0 && !running).map(|c| label(format!("exit {c}"), T::Caption, Tone::Danger));
    let elapsed = run.as_ref().filter(|_| status != JobStatus::Running).and_then(details::Card::runtime).or_else(|| {
        job.int_attr(attr::STARTED).zip(job.int_attr(attr::ENDED).or(running.then_some(state.now))).map(|(start, end)| (end - start).max(0))
    });
    let can_open = subagent && attr_of(job, attr::ID).is_some();
    let full_title = run.as_ref().and_then(details::Card::title).unwrap_or_else(|| job_label(job));
    let short = clip(full_title, TITLE_CHARS);
    let name = lines(plain(short.clone().unwrap_or_else(|| full_title.to_owned()), T::Body).wrapping(Wrapping::WordOrGlyph).width(Fill), T::Body, TITLE_LINES);
    let title = row![icon(if subagent { Icon::Cpu } else { Icon::Terminal }, ts(T::Body)), name].spacing(sp(Sp::S)).align_y(Center);
    let lead: Element<'a, Message> = if can_open { button(title).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::button(ButtonKind::Row { selected: false })).on_press(own(Msg::Open(n))).into() } else { title.into() };
    let lead = if short.is_some() { tip(lead, full_title.to_owned(), tooltip::Position::Bottom) } else { lead };
    let action = |s: &'a str, m| text_button(s, ButtonKind::Ghost, Some(own(m)));
    let expanded = state.expanded.contains(&n);
    let status = row![
        label(state_label, T::Caption, tone),
        exit,
        elapsed.map(|ms| label(format_duration(ms), T::Caption, Tone::Muted)),
        job.str_attr(attr::DELEGATED_ACCESS).map(|access| badge(access, Tone::Muted)),
        detached(job).then(|| badge("Detached", Tone::Muted)),
        waiting.then(|| badge("Waiting for input", Tone::Warn)),
        (wait && running).then(|| badge("waiting on", Tone::Muted)),
    ];
    let actions = row![
        can_open.then(|| action("Open", Msg::Open(n))),
        (subagent && transcript_ref(job).is_some()).then(|| tip(action("Transcript", Msg::Transcript(n)), "Read-only copy in a window", tooltip::Position::Bottom)),
        (open_local && subagent && job.attr(attr::DELEGATED_ACCESS).is_some() && !detached(job))
            .then(|| tip(action("Detach", Msg::Detach(n)), "Keep this session open when its parent closes", tooltip::Position::Bottom)),
        (!detached(job) && sessions::can_stop_job(job)).then(|| action(if subagent { "Stop" } else { "Cancel" }, Msg::Cancel(n))),
        (!job.text.is_empty()).then(|| action(if expanded { "Collapse" } else { "Expand" }, Msg::Toggle(n))),
    ];
    let status = status.spacing(sp(Sp::S)).align_y(Center).width(Fill).wrap();
    let actions = actions.spacing(sp(Sp::Xs)).align_y(Center).wrap();
    let footer: Element<'a, Message> = if subagent {
        Column::new().push(status).push(actions).spacing(sp(Sp::Xs)).into()
    } else {
        row![status, actions].spacing(sp(Sp::S)).align_y(Center).into()
    };
    let output = job.text.as_str();
    let (body, preview_clipped): (Option<Element<'a, Message>>, _) = if expanded {
        let full = state.full.contains(&n);
        let lines = output.lines().count();
        let body = output.strip_suffix('\n').unwrap_or(output);
        let start = if full { 0 } else { body.rmatch_indices('\n').nth(TAIL_LINES - 1).map_or(0, |(i, _)| i + 1) };
        let shown = &output[start..];
        let toggle = (lines > TAIL_LINES).then(|| {
            let label = if full { format!("Show last {TAIL_LINES} lines") } else { format!("Show all {lines} lines") };
            text_button(label, ButtonKind::Ghost, Some(own(Msg::ToggleFull(n))))
        });
        let body = Column::new().push(code(shown, T::Label).wrapping(Wrapping::WordOrGlyph)).push(toggle).spacing(sp(Sp::S));
        (Some(container(body).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).style(kit::fill(C::Raised, 0.0)).into()), start > 0)
    } else {
        let output = output.trim();
        let (earlier, last) = output.rsplit_once('\n').unwrap_or(("", output));
        let last = last.trim_start();
        let shorter = clip(last, PREVIEW_CHARS);
        let preview_clipped = !earlier.is_empty() || shorter.is_some();
        let preview = (!last.is_empty()).then(|| {
            let text = match shorter {
                Some(shorter) => label(shorter, T::Caption, Tone::Muted),
                None => label(last, T::Caption, Tone::Muted),
            };
            lines(text.wrapping(Wrapping::WordOrGlyph).width(Fill), T::Caption, PREVIEW_LINES)
        });
        (preview, preview_clipped)
    };
    let copy = copy_session.filter(|_| can_copy_shell_output(job, preview_clipped))
        .map(|id| action("Copy full output", Msg::CopyShellOutput(id.clone(), n)));
    let (summary, details_view) = parent.zip(run).map(|(parent, run)| {
        let summary = run.summary(running, waiting);
        let view = run.has_details().then(|| {
            let open = state.details.get(parent).is_some_and(|jobs| jobs.contains(&n));
            omgui_ui_kit::widgets::collapsible("Details", open, own(Msg::ToggleDetails(parent.clone(), n)), || run.view(running, state.now))
        });
        (summary, view)
    }).unwrap_or_default();
    let card = Column::new().push(lead).push(summary).push(copy).push(body).push(rule::horizontal(1).style(kit::rule)).push(footer).push(details_view).spacing(sp(Sp::S)).width(Fill);
    container(card).padding(kit::surface_padding(Surface::Card, sp(Sp::M))).width(Fill).style(kit::container(Surface::Card)).into()
}

/// Wrapped text clipped to at most `n` lines of role `r`.
fn lines<'a>(t: iced::widget::Text<'a>, r: T, n: u16) -> Element<'a, Message> { container(t).max_height(ts(r) * tokens().line_height * f32::from(n)).clip(true).into() }

/// `s` cut to `max` chars plus an ellipsis, or `None` when it already fits.
fn clip(s: &str, max: usize) -> Option<String> { s.char_indices().nth(max).map(|(i, _)| format!("{}…", &s[..i])) }

#[cfg(test)]
mod tests;
