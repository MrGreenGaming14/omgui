use omgui_ui_session::sessions::StateAccess as _;
use std::collections::HashSet;
use std::time::Duration;

use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, button, container, row, rule, scrollable, tooltip};
use iced::{Center, Element, Fill, Subscription, Task};
use omgui_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, Node, NodeId, Op, attr};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, icon};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::text::{format_count, format_duration};
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use omgui_ui_kit::widgets::{badge, code, label, plain, text_button, tip};
use omgui_ui_session::sessions::{self, Change};

const TAIL_LINES: usize = 200;
/// Long commands / preview lines are cut here (≈ a few wrapped lines); the full title stays in a tooltip.
const TITLE_CHARS: usize = 240;
const PREVIEW_CHARS: usize = 200;
const TITLE_LINES: u16 = 3;
const PREVIEW_LINES: u16 = 2;

#[derive(Clone, Debug)]
pub enum Msg { Tick(i64), Toggle(NodeId), ToggleFull(NodeId), Open(NodeId), Transcript(NodeId), Detach(NodeId), Cancel(NodeId) }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Default)]
pub struct State { expanded: HashSet<NodeId>, full: HashSet<NodeId>, now: i64 }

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
            if let Some(reference) = node(app, n).and_then(|n| attr_of(n, attr::SESSION)).map(str::to_owned) {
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
    }
    Task::none()
}

fn toggle(set: &mut HashSet<NodeId>, n: NodeId) {
    if !set.insert(n) {
        set.remove(&n);
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let Change::Patch(id, patch) = change else { return Task::none() };
    if !matches!(patch.op, Op::Insert { kind: ElementKind::Job, .. }) || !app.sessions().is_active(id.as_str()) {
        return Task::none();
    }
    match app.sessions().get(id.as_str()).and_then(|s| s.dom.get(patch.node)).and_then(job_kind) {
        Some(JobKind::Shell) => omgui_ui_core::shell::reveal_tab(app, "jobs"),
        Some(JobKind::Subagent) => omgui_ui_core::shell::reveal_tab(app, "agents"),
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
    let Some(dom) = app.sessions().active().map(|s| &s.dom) else { return Some(container(label(empty, T::Label, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::L)]).into()) };
    let state = &app.jobs();
    let wait = waiting(dom);
    let running = sessions::running_jobs(dom, kind).count();
    let blocked = (wait && running > 0).then(|| badge("wait blocked", Tone::Muted));
    let header = row![label(format!("{running} running"), T::Caption, Tone::Muted), blocked].spacing(sp(Sp::S)).align_y(Center);
    let jobs = recent(dom, kind);
    let none = jobs.is_empty().then(|| label(empty, T::Label, Tone::Muted));
    let list = Column::new().push(header).push(none).extend(jobs.into_iter().map(|job| job_view(state, dom, job, wait, attr_of(job, attr::SESSION).is_some_and(|id| app.sessions().get(id).is_some_and(|s| s.is_local())))));
    Some(scrollable(list.spacing(sp(Sp::S)).padding([sp(Sp::Xs), sp(Sp::L)])).height(Fill).into())
}

/// One muted caption line of subagent usage: model, tokens, context fill, cost and the running tool. `None` when nothing is known.
fn agent_details<'a>(dom: &'a Dom, job: &'a Node) -> Option<Element<'a, Message>> {
    if job_kind(job) != Some(JobKind::Subagent) { return None }
    let usage = dom.children_of_kind(job.id, ElementKind::Usage).next();
    let model = job.str_attr(attr::MODEL).filter(|m| !m.is_empty()).map(|full| {
        let name = full.rsplit_once('/').map_or(full, |(_, id)| id);
        tip(label(name, T::Caption, Tone::Muted), full, tooltip::Position::Bottom)
    });
    let tokens = usage.and_then(|u| u.int_attr(attr::TOTAL_TOKENS)).map(|n| label(format!("{} tokens", format_count(n)), T::Caption, Tone::Muted).into());
    let context = job.int_attr(attr::CONTEXT_TOKENS).zip(job.int_attr(attr::CONTEXT_WINDOW).filter(|&w| w > 0)).map(|(used, window)| {
        let pct = used * 100 / window;
        label(format!("{} / {} ({pct}%)", format_count(used), format_count(window)), T::Caption, if pct >= 80 { Tone::Warn } else { Tone::Muted }).into()
    });
    let cost = usage.and_then(|u| u.attr(attr::COST)?.as_float()).filter(|&c| c > 0.0).map(|c| label(format!("${c:.3}"), T::Caption, Tone::Muted).into());
    let tool = (job_status(job) == JobStatus::Running).then(|| job.str_attr(attr::CURRENT_TOOL)).flatten().map(|t| label(t, T::Caption, Tone::Muted).into());
    let parts: Vec<Element<'a, Message>> = [model, tokens, context, cost, tool].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| Row::from_vec(parts).spacing(sp(Sp::M)).wrap().into())
}

fn job_view<'a>(state: &'a State, dom: &'a Dom, job: &'a Node, wait: bool, open_local: bool) -> Element<'a, Message> {
    let (n, status, subagent) = (job.id, job_status(job), job_kind(job) == Some(JobKind::Subagent));
    let running = !detached(job) && status == JobStatus::Running;
    let waiting = running && job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true);
    let (state_label, tone) = match status { JobStatus::Running => ("Running", Tone::Accent), JobStatus::Cancelled => ("Stopped", Tone::Muted), JobStatus::Error => ("Failed", Tone::Danger), JobStatus::Done => ("Done", Tone::Ok) };
    let exit = job.int_attr(attr::EXIT_CODE).filter(|&c| c != 0 && !running).map(|c| label(format!("exit {c}"), T::Caption, Tone::Danger));
    let elapsed = job.int_attr(attr::STARTED).zip(job.int_attr(attr::ENDED).or(running.then_some(state.now))).map(|(start, end)| (end - start).max(0));
    let can_open = subagent && attr_of(job, attr::ID).is_some();
    let full_title = job_label(job);
    let short = clip(full_title, TITLE_CHARS);
    let name = lines(plain(short.clone().unwrap_or_else(|| full_title.to_owned()), T::Body).wrapping(Wrapping::WordOrGlyph).width(Fill), T::Body, TITLE_LINES);
    let title = row![icon(if subagent { Icon::Cpu } else { Icon::Terminal }, ts(T::Body)), name].spacing(sp(Sp::S)).align_y(Center);
    let lead: Element<'a, Message> = if can_open { button(title).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill).style(kit::button(ButtonKind::Row { selected: false })).on_press(own(Msg::Open(n))).into() } else { title.into() };
    let lead = if short.is_some() { tip(lead, full_title, tooltip::Position::Bottom) } else { lead };
    let action = |s: &'a str, m| text_button(s, ButtonKind::Ghost, Some(own(m)));
    let expanded = state.expanded.contains(&n);
    let status = row![
        label(state_label, T::Caption, tone),
        exit,
        elapsed.map(|ms| label(format_duration(ms), T::Caption, Tone::Muted)),
        detached(job).then(|| badge("Detached", Tone::Muted)),
        waiting.then(|| badge("Waiting for input", Tone::Warn)),
        (wait && running).then(|| badge("waiting on", Tone::Muted)),
    ];
    let actions = row![
        can_open.then(|| action("Open", Msg::Open(n))),
        (subagent && attr_of(job, attr::SESSION).is_some()).then(|| tip(action("Transcript", Msg::Transcript(n)), "Read-only copy in a window", tooltip::Position::Bottom)),
        (open_local && subagent && job.attr(attr::DELEGATED_ACCESS).is_some() && !detached(job))
            .then(|| tip(action("Detach", Msg::Detach(n)), "Keep this session open when its parent closes", tooltip::Position::Bottom)),
        (!detached(job) && sessions::can_stop_job(job)).then(|| action(if subagent { "Stop" } else { "Cancel" }, Msg::Cancel(n))),
        (!job.text.is_empty()).then(|| action(if expanded { "Collapse" } else { "Expand" }, Msg::Toggle(n))),
    ];
    let footer = row![status.spacing(sp(Sp::S)).align_y(Center).width(Fill).wrap(), actions.spacing(sp(Sp::Xs)).align_y(Center).wrap()].spacing(sp(Sp::S)).align_y(Center);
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
    let card = Column::new().push(lead).push(agent_details(dom, job)).push(body).push(rule::horizontal(1).style(kit::rule)).push(footer).spacing(sp(Sp::S)).width(Fill);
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
        let list = iced::widget::Column::with_children(jobs.iter().map(|j| job_view(&state, &dom, j, false, false)));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 900.0), list);
        for word in ["Running", "Stopped", "Failed", "exit 2", "Done"] { assert!(ui.find(word).is_ok(), "{word}"); }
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
