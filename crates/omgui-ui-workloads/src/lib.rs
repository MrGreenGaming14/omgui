use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use iced::widget::{column, row};
use iced::{Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::HarnessSession;
use omgui_util::workload::{self, Control, Group, Owner, Protection, Snapshot, Usage};

use omgui_ui_core::app::{App, Message};
use omgui_ui_chat::chat::composer::Activity;
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::text::format_bytes;
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{confirm, label, scroll, section, text_button};
use omgui_ui_session::sessions::{self, StateAccess as _};
use omgui_ui_terminal::terminal;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
enum Msg {
    Refresh,
    Sampled(Result<(Instant, Snapshot), String>),
    Interrupt(u64, Option<Weak<dyn HarnessSession>>),
    Pause(u64),
    Resume(u64),
    AskStop(u64),
    ConfirmStop(u64),
    CancelStop(u64),
    Controlled(u64, Result<Instant, String>),
}

#[derive(Default)]
pub struct State {
    sample: Option<Reading>,
    previous: Option<Reading>,
    sampling: bool,
    sample_error: Option<String>,
    pending: Option<Pending>,
    confirmation: Option<u64>,
    control_error: Option<String>,
    pressure: Pressure,
    pressure_binding: Option<Weak<dyn HarnessSession>>,
    auto_note: Option<String>,
}

trait StateAccess {
    fn process_manager(&self) -> &State;
    fn process_manager_mut(&mut self) -> &mut State;
}

impl StateAccess for App {
    fn process_manager(&self) -> &State { self.state() }
    fn process_manager_mut(&mut self) -> &mut State { self.state_mut() }
}

struct Reading {
    at: Instant,
    snapshot: Snapshot,
}

impl Reading {
    fn group(&self, id: u64) -> Option<&Group> {
        let groups = &self.snapshot.groups;
        groups.binary_search_by_key(&id, |group| group.id).ok().map(|i| &groups[i])
    }
}

struct Pending {
    id: u64,
    finished: Option<Instant>,
}

#[derive(Default)]
struct Pressure {
    run: Option<(u64, u8)>,
    interrupted: bool,
}

impl Pressure {
    fn observe(&mut self, over_soft: bool, candidate: Option<u64>, throttled_again: bool) -> bool {
        if !over_soft {
            *self = Self::default();
            return false;
        }
        if self.interrupted { return false }
        self.run = candidate.map(|id| match self.run {
            Some((previous, count)) if previous == id && throttled_again => (id, count + 1),
            _ => (id, 1),
        });
        self.interrupted = self.run.is_some_and(|(_, count)| count >= 3);
        self.interrupted
    }
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> { update(app, self) }
}

fn own(msg: Msg) -> Message { Message::from(msg) }

pub fn boot() -> Task<Message> { Task::done(own(Msg::Refresh)) }

pub fn subscription() -> Subscription<Message> {
    iced::time::every(SAMPLE_INTERVAL).map(|_| own(Msg::Refresh))
}

fn sample(state: &mut State) -> Task<Message> {
    if state.sampling || state.sample.as_ref().is_some_and(|s| s.at.elapsed() < SAMPLE_INTERVAL / 2) {
        return Task::none();
    }
    state.sampling = true;
    Task::perform(async {
        tokio::task::spawn_blocking(|| {
            let at = Instant::now();
            let mut snapshot = workload::snapshot();
            snapshot.groups.sort_unstable_by_key(|group| group.id);
            (at, snapshot)
        }).await.map_err(|error| format!("Can't read workload usage: {error}"))
    }, |result| own(Msg::Sampled(result)))
}

fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let state = app.process_manager_mut();
    match msg {
        Msg::Refresh => return sample(state),
        Msg::Sampled(result) => {
            state.sampling = false;
            let (at, snapshot) = match result {
                Ok(sample) => sample,
                Err(error) => {
                    state.sample = None;
                    state.previous = None;
                    state.confirmation = None;
                    state.pressure.run = None;
                    state.pressure_binding = None;
                    state.sample_error = Some(error);
                    return Task::none();
                }
            };
            state.sample_error = None;
            state.previous = state.sample.replace(Reading { at, snapshot });
            if state.pending.as_ref().and_then(|p| p.finished).is_some_and(|finished| at >= finished) {
                state.pending = None;
            }
            if state.confirmation.is_some_and(|id| active_group(state, id).is_none()) {
                state.confirmation = None;
            }
            return check_pressure(app);
        }
        Msg::Interrupt(id, binding) => return interrupt(app, id, binding),
        Msg::Pause(id) => return control(app, id, Control::Pause),
        Msg::Resume(id) => return control(app, id, Control::Resume),
        Msg::AskStop(id) => {
            if state.pending.is_none() && active_group(state, id).is_some() { state.confirmation = Some(id); }
        }
        Msg::ConfirmStop(id) if state.confirmation == Some(id) => {
            state.confirmation = None;
            return control(app, id, Control::Kill);
        }
        Msg::CancelStop(id) if state.confirmation == Some(id) => state.confirmation = None,
        Msg::Controlled(id, result) if state.pending.as_ref().is_some_and(|p| p.id == id) => {
            match result {
                Ok(at) => {
                    if state.sample.as_ref().is_some_and(|sample| sample.at >= at) {
                        state.pending = None;
                    } else if let Some(pending) = &mut state.pending {
                        pending.finished = Some(at);
                    }
                }
                Err(error) => {
                    state.pending = None;
                    state.control_error = Some(error.clone());
                    app.add_notice(error);
                }
            }
        }
        _ => {}
    }
    Task::none()
}

fn active_reading(state: &State) -> Option<&Reading> {
    state.sample.as_ref().filter(|s| matches!(s.snapshot.protection, Protection::Active(_)))
}

fn active_group(state: &State, id: u64) -> Option<&Group> {
    active_reading(state)?.group(id).filter(|group| group.usage.tasks > 0)
}

fn session_for_group<'a>(app: &'a App, group: &Group) -> Option<&'a sessions::Session> {
    let Owner::Session(id) = &group.owner else { return None };
    let sample = active_reading(app.process_manager())?;
    if sample.snapshot.groups.iter().any(|g| g.id != group.id && g.usage.tasks > 0 && g.owner == group.owner) {
        return None;
    }
    app.sessions().get(id).filter(|s| s.is_local())
}

fn live_binding(session: Option<&sessions::Session>) -> Option<&Arc<dyn HarnessSession>> {
    session.filter(|s| s.rewind_block().is_none()).and_then(sessions::Session::live_harness)
}

fn can_interrupt(app: &App, group: &Group) -> bool {
    let state = app.process_manager();
    !group.paused && group.usage.tasks > 0 && !state.pending.as_ref().is_some_and(|p| p.id == group.id)
}

fn interrupt(app: &mut App, id: u64, binding: Option<Weak<dyn HarnessSession>>) -> Task<Message> {
    let Some(group) = active_group(app.process_manager(), id).filter(|g| can_interrupt(app, g)) else { return Task::none() };
    match &group.owner {
        Owner::Session(session) => {
            let live = live_binding(session_for_group(app, group));
            if !live.zip(binding.and_then(|binding| binding.upgrade())).is_some_and(|(live, bound)| Arc::ptr_eq(live, &bound)) {
                return Task::none();
            }
            let session = SessionId::from(session.as_str());
            sessions::interrupt(app, &session)
        }
        Owner::Terminal { id, .. } => {
            terminal::interrupt(app, *id);
            Task::none()
        }
        Owner::Job(_) => Task::none(),
    }
}

fn control(app: &mut App, id: u64, action: Control) -> Task<Message> {
    if app.process_manager().pending.is_some() { return Task::none() }
    let Some(group) = active_group(app.process_manager(), id) else { return Task::none() };
    let terminal = matches!(group.owner, Owner::Terminal { .. });
    let verb = match action {
        Control::Pause if terminal && !group.paused => "pause",
        Control::Resume if terminal && group.paused => "resume",
        Control::Kill => "force stop",
        _ => return Task::none(),
    };
    let name = group_label(app, &group.owner);
    app.process_manager_mut().pending = Some(Pending { id, finished: None });
    app.process_manager_mut().control_error = None;
    Task::perform(async move {
        let result = tokio::task::spawn_blocking(move || workload::control(id, action).map(|()| Instant::now())).await;
        result.map_err(std::io::Error::other).and_then(|result| result)
            .map_err(|error| format!("Can't {verb} {name} (group #{id}): {error}"))
    }, move |result| own(Msg::Controlled(id, result)))
}

fn dominant_group(snapshot: &Snapshot) -> Option<&Group> {
    let required = snapshot.total.memory - snapshot.total.memory / 3;
    let mut candidates = snapshot.groups.iter().filter(|g| g.usage.resident >= required);
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn check_pressure(app: &mut App) -> Task<Message> {
    let state = app.process_manager();
    let Some((current, Protection::Active(limits))) = state.sample.as_ref().map(|sample| (sample, &sample.snapshot.protection)) else {
        app.process_manager_mut().pressure.run = None;
        app.process_manager_mut().pressure_binding = None;
        return Task::none();
    };
    let snapshot = &current.snapshot;
    let soft = limits.memory_high;
    let over_soft = snapshot.total.memory >= soft - soft / 50;
    if over_soft && state.pressure.interrupted { return Task::none() }
    let new_hit = state.previous.as_ref().is_some_and(|previous| {
        matches!(previous.snapshot.protection, Protection::Active(_))
            && current.at.duration_since(previous.at) <= SAMPLE_INTERVAL * 2
            && snapshot.total.memory_throttles > previous.snapshot.total.memory_throttles
    });
    let candidate = over_soft.then(|| {
        let group = dominant_group(snapshot).filter(|g| can_interrupt(app, g))?;
        let session = session_for_group(app, group).filter(|session| session.busy() || session.btw_running())?;
        let binding = Arc::downgrade(live_binding(Some(session))?);
        Some((group.id, binding))
    }).flatten();
    let same_binding = candidate.as_ref().zip(state.pressure_binding.as_ref()).is_some_and(|((_, binding), previous)| binding.ptr_eq(previous));
    let id = candidate.as_ref().map(|(id, _)| *id);
    app.process_manager_mut().pressure_binding = candidate.map(|(_, binding)| binding);
    if !app.process_manager_mut().pressure.observe(over_soft, id, new_hit && same_binding) { return Task::none() }
    let state = app.process_manager();
    let (Some(id), Some(sample)) = (id, active_reading(state)) else { return Task::none() };
    let Some(group) = sample.group(id) else { return Task::none() };
    let name = group_label(app, &group.owner);
    let note = format!("Process Manager requested an interrupt for {name}: shared memory stayed near or above {} with repeated throttling; the session had {} resident out of {} charged to the budget.",
        format_bytes(soft), format_bytes(group.usage.resident), format_bytes(sample.snapshot.total.memory));
    let binding = state.pressure_binding.clone();
    app.process_manager_mut().auto_note = Some(note.clone());
    app.add_notice(note);
    interrupt(app, id, binding)
}

fn group_label(app: &App, owner: &Owner) -> String {
    match owner {
        Owner::Session(id) => match app.sessions().summary(id).map(|summary| summary.title.as_str()).filter(|title| !title.is_empty() && *title != id.as_str()) {
            Some(title) => format!("Session: {title} ({id})"),
            None => format!("Session: {id}"),
        },
        Owner::Terminal { id, label } => format!("Terminal {id}: {label}"),
        Owner::Job(label) => format!("Job: {label}"),
    }
}

fn activity(session: Option<&sessions::Session>, group: &Group) -> iced::widget::text::Text<'static> {
    let muted = |text: &'static str| label(text, T::Label, Tone::Muted);
    if group.paused { return label("Paused", T::Label, Tone::Warn) }
    if group.usage.tasks == 0 { return muted("No live tasks") }
    if let Some(session) = session.filter(|s| s.live_harness().is_some()) {
        return match Activity::of(&session.dom) {
            Activity::Working { label: text, .. } => label(text, T::Label, Tone::Muted),
            Activity::Waiting => muted("Waiting for input"),
            Activity::Idle if session.busy() || session.btw_running() => muted("Working"),
            Activity::Idle => muted("Idle"),
        };
    }
    muted("Running")
}

fn cpu_percent(usec: u64, previous: u64, elapsed: Duration) -> Option<f64> {
    if elapsed.is_zero() { return None }
    Some(usec.checked_sub(previous)? as f64 / elapsed.as_secs_f64() / 10_000.0)
}

fn cpu_text(current: &Reading, prior: Option<&Reading>, id: Option<u64>, value: u64) -> String {
    let cpu = prior.filter(|p| matches!(p.snapshot.protection, Protection::Active(_))).and_then(|p| {
        let previous = match id { Some(id) => p.group(id)?.usage.cpu_usec, None => p.snapshot.total.cpu_usec };
        cpu_percent(value, previous, current.at.checked_duration_since(p.at)?)
    });
    cpu.map_or_else(|| "—".into(), |percent| format!("{percent:.1}%"))
}

fn events(usage: &Usage) -> String {
    format!("Task limit hits: {} · Memory throttles: {} · OOM kills: {}", usage.task_limit_hits, usage.memory_throttles, usage.oom_kills)
}

fn group_view<'a>(app: &'a App, group: &Group, cpu: String) -> Element<'a, Message> {
    let state = app.process_manager();
    let name = group_label(app, &group.owner);
    let active = group.usage.tasks > 0;
    let controllable = active && state.pending.is_none();
    let terminal = matches!(group.owner, Owner::Terminal { .. });
    let id = group.id;
    let session = session_for_group(app, group);
    let interrupt = if can_interrupt(app, group) {
        match &group.owner {
            Owner::Session(_) => live_binding(session).map(|binding| own(Msg::Interrupt(id, Some(Arc::downgrade(binding))))),
            Owner::Terminal { .. } => Some(own(Msg::Interrupt(id, None))),
            Owner::Job(_) => None,
        }
    } else { None };
    let interrupt_button = match group.owner {
        Owner::Session(_) => Some(text_button("Interrupt", ButtonKind::Secondary, interrupt)),
        Owner::Terminal { .. } => Some(text_button("Interrupt (Ctrl+C)", ButtonKind::Secondary, interrupt)),
        Owner::Job(_) => None,
    };
    let pause = terminal.then(|| {
        let (title, msg) = if group.paused { ("Resume", Msg::Resume(id)) } else { ("Pause", Msg::Pause(id)) };
        text_button(title, ButtonKind::Secondary, controllable.then(|| own(msg)))
    });
    let stop = text_button("Force Stop…", ButtonKind::Ghost, controllable.then(|| own(Msg::AskStop(id))));
    let status = if state.pending.as_ref().is_some_and(|p| p.id == id) {
        label("Applying control…", T::Label, Tone::Muted)
    } else { activity(session, group) };
    let u = &group.usage;
    let mut info = column![
        status,
        label(format!("Group #{id} · {} tasks · CPU {cpu} · Memory {} · Resident {}", u.tasks, format_bytes(u.memory), format_bytes(u.resident)), T::Caption, Tone::Muted),
        label(events(u), T::Caption, if u.oom_kills > 0 { Tone::Danger } else { Tone::Muted }),
    ].spacing(sp(Sp::Xs));
    if state.confirmation == Some(id) {
        info = info.push(label(format!("Force stopping {name} (group #{id}) ends all processes in this group. Unsaved work or session state may be lost."), T::Body, Tone::Danger))
            .push(confirm("Stop this workload?", "Force Stop", "Cancel", controllable.then(|| own(Msg::ConfirmStop(id))), own(Msg::CancelStop(id))));
    } else {
        info = info.push(row![interrupt_button, pause, stop].spacing(sp(Sp::Xs)).wrap());
    }
    section(None, name, info)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let state = app.process_manager();
    let mut content = column![label("Process Manager", T::Title, Tone::Normal)].spacing(sp(Sp::M)).width(Fill);
    if let Some(error) = state.sample_error.as_deref() {
        content = content.push(label(error, T::Body, Tone::Danger));
    }
    if let Some(error) = state.control_error.as_deref() {
        content = content.push(label(error, T::Body, Tone::Danger));
    }
    if let Some(note) = state.auto_note.as_deref() {
        content = content.push(label(note, T::Body, Tone::Warn));
    }
    if let Some(sample) = &state.sample {
        let snapshot = &sample.snapshot;
        match &snapshot.protection {
            Protection::Unavailable(reason) => {
                content = content.push(label(format!("Protection unavailable: {reason}"), T::Body, Tone::Warn));
            }
            Protection::Active(limits) => {
                let total = &snapshot.total;
                let cpu = cpu_text(sample, state.previous.as_ref(), None, total.cpu_usec);
                let metrics = format!("{} workloads · Tasks {} / {} · CPU {cpu} / {}%\nCharged memory {} (soft {}, hard {})",
                    snapshot.groups.len(), total.tasks, limits.tasks, limits.cpu_percent, format_bytes(total.memory), format_bytes(limits.memory_high), format_bytes(limits.memory_max));
                content = content.push(label("Protection active · Shared local budget", T::Label, Tone::Normal))
                    .push(label(metrics, T::Body, Tone::Normal))
                    .push(label(events(total), T::Caption, if total.oom_kills > 0 { Tone::Danger } else { Tone::Muted }))
                    .push(label("CPU is measured between samples; 100% is one core. Tasks include threads. Charged memory includes cache.", T::Caption, Tone::Muted));
            }
        }
    } else if state.sample_error.is_none() {
        content = content.push(label("Reading workload protection…", T::Body, Tone::Muted));
    }
    content = content.push(label("Only managed local workloads are included. Remote processes and external daemons are not measured or controlled here.", T::Caption, Tone::Muted));
    if let Some(sample) = active_reading(state) {
        if sample.snapshot.groups.is_empty() {
            content = content.push(label("No managed workloads are running.", T::Body, Tone::Muted));
        }
        for group in &sample.snapshot.groups {
            content = content.push(group_view(app, group, cpu_text(sample, state.previous.as_ref(), Some(group.id), group.usage.cpu_usec)));
        }
    }
    scroll(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_harness::account_support::SystemUrlOpener;
    use omgui_harness::omp::account::OmpLaunch;
    use omgui_harness::omp::{OmpProgram, OneShot};
    use omgui_trust::{KeySource, NodeIdentity};
    use omgui_ui_core::app::FeatureMsg as _;
    use omgui_ui_core::services::{Dirs, Harnesses, NodeServices, Parts, Services, models_parts, small_model};
    use omgui_ui_core::shell::Shell;

    fn test_app(path: &std::path::Path) -> App {
        let dirs = Dirs::new(path.join("omgui"));
        let node = NodeServices::open(NodeIdentity::from_secret_bytes(&[1; 32]), "testhost".into(),
            KeySource::Memory { reason: "test".into() }, &dirs.data).unwrap();
        let harnesses = Harnesses::default();
        let omp_program = OmpProgram::from(path.join("no-omp"));
        let launch = OmpLaunch { executable: omp_program.clone(), cwd: None, env: Vec::new() };
        let parts = Parts {
            models: models_parts(launch, &harnesses),
            summarizer: small_model(OneShot::with_program(omp_program.clone(), dirs.data.clone())),
            harnesses,
            omp_program,
            home: path.join("home"),
            opener: Arc::new(SystemUrlOpener),
        };
        let services = Services::assemble(node, dirs, path.to_owned(), parts).unwrap();
        let (shell, _) = Shell::new(&services.config.load().unwrap(), &[]);
        let mut app = App::new(services, shell, None);
        app.insert_state(State::default());
        app
    }

    #[test]
    fn attribution_requires_one_group_to_dominate_the_total_charge() {
        let group = |id: u64, resident| Group { id, owner: Owner::Session(id.to_string()), usage: Usage { resident, ..Usage::default() }, paused: false };
        let mut snapshot = Snapshot {
            protection: Protection::Active(workload::Limits::default()), total: Usage { memory: 300, ..Usage::default() },
            groups: vec![group(1_u64, 199), group(2, 101)],
        };
        assert!(dominant_group(&snapshot).is_none());
        snapshot.groups[0].usage.resident = 200;
        assert_eq!(dominant_group(&snapshot).map(|group| group.id), Some(1));
        snapshot.groups[1].usage.resident = 200;
        assert!(dominant_group(&snapshot).is_none());
    }

    #[test]
    fn force_stop_confirmation_cannot_be_replayed_for_another_or_departed_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path());
        let group = Group { id: 1, owner: Owner::Job("job".into()), usage: Usage { tasks: 1, ..Usage::default() }, paused: false };
        let snapshot = |groups| Snapshot { protection: Protection::Active(workload::Limits::default()), total: Usage::default(), groups };
        drop(Msg::Sampled(Ok((Instant::now(), snapshot(vec![group])))).update(&mut app));
        drop(Msg::AskStop(1).update(&mut app));
        drop(Msg::ConfirmStop(2).update(&mut app));
        assert_eq!(app.process_manager().confirmation, Some(1));
        assert!(app.process_manager().pending.is_none());
        drop(Msg::Sampled(Ok((Instant::now(), snapshot(Vec::new())))).update(&mut app));
        drop(Msg::ConfirmStop(1).update(&mut app));
        assert_eq!(app.process_manager().confirmation, None);
        assert!(app.process_manager().pending.is_none());
    }

    #[test]
    fn pressure_needs_three_over_limit_samples_and_two_rises_from_the_same_offender() {
        let mut p = Pressure::default();
        assert!(!p.observe(true, Some(1), false));
        assert!(!p.observe(true, Some(1), true));
        assert!(!p.observe(true, Some(2), true));
        assert!(!p.observe(true, Some(2), true));
        assert!(!p.observe(true, Some(2), false));
        assert!(!p.observe(true, Some(2), true));
        assert!(p.observe(true, Some(2), true));
    }

    #[test]
    fn pressure_interrupts_once_until_the_budget_recovers() {
        let mut p = Pressure::default();
        assert!(!p.observe(true, Some(1), false));
        assert!(!p.observe(true, Some(1), true));
        assert!(p.observe(true, Some(1), true));
        assert!(!p.observe(true, None, true));
        for _ in 0..4 { assert!(!p.observe(true, Some(2), true)); }
        assert!(!p.observe(false, None, false));
        assert!(!p.observe(true, Some(2), false));
        assert!(!p.observe(true, Some(2), true));
        assert!(p.observe(true, Some(2), true));
    }

    #[test]
    fn cpu_is_elapsed_core_utilization_and_handles_counter_resets() {
        assert_eq!(cpu_percent(5_000_000, 2_000_000, Duration::from_secs(2)), Some(150.0));
        assert_eq!(cpu_percent(1, 2, Duration::from_secs(2)), None);
        assert_eq!(cpu_percent(1, 0, Duration::ZERO), None);
    }
}
