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
pub enum Msg { Tick(i64), Toggle(NodeId), ToggleFull(NodeId), ToggleDetails(SessionId, NodeId), Open(NodeId), Transcript(NodeId), Detach(NodeId), Cancel(NodeId), Show(Presence) }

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

use omgui_ui_session::sessions::jobs::{job_label, job_status};
use omgui_ui_session::sessions::jobs::job_kind;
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
        Msg::Open(n) => {
            if let Some(id) = node(app, n).and_then(|n| attr_of(n, attr::ID)).map(str::to_owned) {
                return super::subagents::open_child(app, id);
            }
        }
        Msg::Detach(n) => {
            if let Some(parent) = app.sessions().active.clone()
                && let Some(id) = node(app, n).and_then(|job| attr_of(job, attr::SESSION)).map(str::to_owned)
            {
                return omgui_ui_session::hooks::detach_delegation(app, parent.as_str(), &id);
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
    let list = Column::new().push(header).push(none).extend(shown.into_iter().map(|(job, running)| {
        let open_local = attr_of(job, attr::SESSION).is_some_and(|id| app.sessions().get(id).is_some_and(Session::is_local));
        job_view(state, dom, job, running, (kind == JobKind::Subagent).then_some(parent), wait, open_local)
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
        _ if running && omgui_ui_session::hooks::starting_delegation(app, id) => Presence::Live,
        _ => Presence::Asleep,
    }
}


/// `running` is the caller's verdict: a follow-up can run a finished job's agent again, and a stale running row can outlive its process.
fn job_view<'a>(state: &'a State, dom: &'a Dom, job: &'a Node, running: bool, parent: Option<&SessionId>, wait: bool, open_local: bool) -> Element<'a, Message> {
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
    let body: Option<Element<'a, Message>> = if expanded {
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
        Some(container(body).padding([sp(Sp::S), sp(Sp::M)]).width(Fill).style(kit::fill(C::Raised, 0.0)).into())
    } else {
        output.rsplit('\n').map(str::trim).find(|l| !l.is_empty()).map(|l| lines(label(clip(l, PREVIEW_CHARS).unwrap_or_else(|| l.to_owned()), T::Caption, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill), T::Caption, PREVIEW_LINES))
    };
    let (summary, details_view) = parent.zip(run).map(|(parent, run)| {
        let summary = run.summary(running, waiting);
        let view = run.has_details().then(|| {
            let open = state.details.get(parent).is_some_and(|jobs| jobs.contains(&n));
            omgui_ui_kit::widgets::collapsible("Details", open, own(Msg::ToggleDetails(parent.clone(), n)), || run.view(running, state.now))
        });
        (summary, view)
    }).unwrap_or_default();
    let card = Column::new().push(lead).push(summary).push(body).push(rule::horizontal(1).style(kit::rule)).push(footer).push(details_view).spacing(sp(Sp::S)).width(Fill);
    container(card).padding(kit::surface_padding(Surface::Card, sp(Sp::M))).width(Fill).style(kit::container(Surface::Card)).into()
}

/// Wrapped text clipped to at most `n` lines of role `r`.
fn lines<'a>(t: iced::widget::Text<'a>, r: T, n: u16) -> Element<'a, Message> { container(t).max_height(ts(r) * tokens().line_height * f32::from(n)).clip(true).into() }

/// `s` cut to `max` chars plus an ellipsis, or `None` when it already fits.
fn clip(s: &str, max: usize) -> Option<String> { s.char_indices().nth(max).map(|(i, _)| format!("{}…", &s[..i])) }

#[cfg(test)]
mod tests {
    use omgui_core::{Dom, ElementKind, Node, NodeId, Value, attr};

    use super::{State, job_view, recent};

    fn job(id: u64, status: &str, command: &str, exit: Option<i64>, text: &str) -> Node {
        let mut node = Node { id: NodeId(id), kind: ElementKind::Job, parent: NodeId::DOCUMENT, children: Vec::new(), attrs: Default::default(), text: text.into(), created: 0 };
        for (k, v) in [(attr::KIND, "shell"), (attr::STATUS, status), (attr::COMMAND, command)] { node.attrs.insert(k.into(), Value::Str(v.into())); }
        node.attrs.insert(attr::STARTED.into(), Value::Int(1_000));
        if status != "running" { node.attrs.insert(attr::ENDED.into(), Value::Int(66_000)); }
        if let Some(c) = exit { node.attrs.insert(attr::EXIT_CODE.into(), Value::Int(c)); }
        node
    }

    fn jobs() -> Vec<Node> {
        let long = "cargo test --workspace --all-targets -- --nocapture --test-threads=1 ".repeat(6);
        let path = format!("/home/user/{}/target/debug/build/output.log", "very-long-directory-name-without-any-spaces".repeat(4));
        vec![job(1, "running", &long, None, &path), job(2, "cancelled", "sleep 600", None, "tick"), job(3, "error", "make lint", Some(2), "error: lint failed"), job(4, "done", "npm run build", Some(0), "built in 3.2s")]
    }

    #[test]
    fn footer_names_each_job_state() {
        let (state, dom, jobs) = (State::default(), Dom::new(), jobs());
        let list = iced::widget::Column::with_children(jobs.iter().map(|j| job_view(&state, &dom, j, j.str_attr(attr::STATUS) == Some("running"), None, false, false)));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 900.0), list);
        for word in ["Running", "Stopped", "Failed", "exit 2", "Done"] { assert!(ui.find(word).is_ok(), "{word}"); }
    }

    #[test]
    fn details_without_output_wrap_and_follow_the_parent_session() {
        use iced_test::selector::Candidate;
        use omgui_bus::SessionId;
        use omgui_contracts_base::agent_run::RunDetails;

        let mut state = State::default();
        let dom = Dom::new();
        let first = SessionId::from("first-parent");
        let second = SessionId::from("second-parent");
        let mut agent = job(10, "running", "Inspect files", None, "");
        agent.attrs.insert(attr::KIND.into(), Value::from("subagent"));
        let description = "Describe reproducible observations without requiring a child transcript. ".repeat(4);
        let snapshot = RunDetails { description: Some(description.trim_end().into()), requests: Some(0), ..Default::default() };
        agent.attrs.insert(attr::RUN_DETAILS.into(), Value::from(snapshot.encode()));
        fn render<'a>(state: &'a State, dom: &'a Dom, agent: &'a Node, parent: &SessionId) -> iced_test::Simulator<'a, omgui_ui_core::app::Message> {
            iced_test::Simulator::with_size(
                iced::Settings::default(), iced::Size::new(230.0, 650.0), job_view(state, dom, agent, true, Some(parent), false, false),
            )
        }

        let mut ui = render(&state, &dom, &agent, &first);
        assert!(ui.find("Expand").is_err(), "no output control for an empty job");
        assert!(ui.find("Requests: 0").is_err(), "details begin collapsed");
        ui.click("Details").unwrap();
        let message = ui.into_messages().next().unwrap();
        let super::Msg::ToggleDetails(parent, node) = message.into_feature().unwrap() else { panic!("expected a Details action") };
        state.toggle_details(parent, node);

        let mut view = render(&state, &dom, &agent, &second);
        assert!(view.find("Requests: 0").is_err(), "same node number in another session is still collapsed");
        drop(view);
        let mut view = render(&state, &dom, &agent, &first);
        assert!(view.find("Requests: 0").is_ok(), "opened card retains its own expansion and the reported zero");
        let bounds = view.find(|candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. } if content.starts_with("Description: ") => Some(bounds),
            _ => None,
        }).unwrap();
        assert!(bounds.x + bounds.width <= 230.0 && bounds.height > 50.0, "{bounds:?}");
        assert!(view.find("Tool calls: 0").is_err(), "missing counts stay missing");
    }

    #[test]
    fn finished_details_show_final_metrics_but_not_live_activity_or_transcript_path() {
        use omgui_bus::SessionId;
        use omgui_contracts_base::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};
        use omgui_core::Draft;

        let path = "/private/native/child.jsonl";
        let snapshot = RunDetails {
            pending: Some(true),
            activity: Some(Activity::RunningTool),
            current_tool: Some(RunTool { name: "lookup".into(), ..Default::default() }),
            retry: Some(RunRetry { attempt: Some(1), ..Default::default() }),
            result: Some(RunResult { abort_reason: Some("Interrupted by user".into()), ..Default::default() }),
            ..Default::default()
        };
        let mut dom = Dom::new();
        let root = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session,
            [(attr::ID, Value::from("parent")), (attr::HARNESS, "omp".into()), (attr::NODE, "node".into()), (attr::CREATED, 0_i64.into())], ""), 0).unwrap().node;
        let turn = dom.commit(Draft::insert(root, ElementKind::Turn, [] as [(&str, Value); 0], ""), 0).unwrap().node;
        let call = dom.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "task")], ""), 0).unwrap().node;
        dom.commit(Draft::insert(call, ElementKind::Job, [(attr::KIND, "subagent"), (attr::ID, "Oak"), (attr::TITLE, "Review")], ""), 0).unwrap();
        let id = dom.commit(Draft::insert(call, ElementKind::Job, [
            (attr::KIND, Value::from("subagent")), (attr::ID, "Oak.Elm".into()), (attr::STATUS, "cancelled".into()), (attr::CALL, call.into()),
            (attr::SESSION, path.into()), (attr::RUN_DETAILS, snapshot.encode().into()),
        ], ""), 0).unwrap().node;
        dom.commit(Draft::insert(id, ElementKind::Usage,
            [(attr::INPUT_TOKENS, Value::Int(0)), (attr::TOTAL_TOKENS, 0_i64.into()), (attr::COST, 0.0.into()),
                (attr::DURATION_MS, 8_000_i64.into())], ""), 0).unwrap();
        let parent = SessionId::from("parent");
        let mut state = State::default();
        state.toggle_details(parent.clone(), id);
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(250.0, 750.0),
            job_view(&state, &dom, dom.get(id).unwrap(), false, Some(&parent), false, false));
        for text in ["Oak.Elm", "Stopped", "8s", "Parent tool call: task", "Parent agent: Review", "Input tokens: 0", "Cost: $0",
            "Abort reason: Interrupted by user", "Transcript available: Yes", "Transcript"] {
            assert!(ui.find(text).is_ok(), "{text}");
        }
        for text in ["Pending", "Running lookup", "Current tool: lookup", "Retry: attempt 1", "Output tokens: 0"] {
            assert!(ui.find(text).is_err(), "{text}");
        }
        assert!(ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
            iced_test::selector::Candidate::Text { content, .. } if content.contains(path) => Some(()),
            _ => None,
        }).is_err());
    }

    #[test]
    fn recent_lists_newest_first() {
        let mut dom = Dom::new();
        let root: Vec<(&str, Value)> = vec![(attr::ID, "s".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n".into()), (attr::CREATED, Value::Int(0))];
        let session = dom.commit(omgui_core::Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root, ""), 0).unwrap().node;
        for (title, started) in [("a", Some(1)), ("b", Some(3)), ("none", None), ("c", Some(2)), ("d", Some(3))] {
            let mut attrs: Vec<(&str, Value)> = vec![(attr::KIND, "shell".into()), (attr::TITLE, title.into())];
            attrs.extend(started.map(|s| (attr::STARTED, Value::Int(s))));
            dom.commit(omgui_core::Draft::insert(session, ElementKind::Job, attrs, ""), 0).unwrap();
        }
        let order: Vec<_> = recent(&dom, omgui_core::JobKind::Shell).iter().map(|n| n.str_attr(attr::TITLE).unwrap()).collect();
        assert_eq!(order, ["none", "d", "b", "c", "a"]);
    }
}
