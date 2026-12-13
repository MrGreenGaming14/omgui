use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_contracts_harness::SessionState;
use omgui_core::{CallStatus, Dom, ElementKind, MessageStatus, Node, TurnStatus, attr};
use omgui_session::rewind::recovery_block;
use omgui_util::LockExt;
use omgui_util::text::{ellipsize, random_hex};
use omgui_util::workload::{
    self, Control, Group, Limits, Owner, PressureReason, PressureScope, PressureState, PressureStatus,
    Protection, Snapshot, Usage,
};
use serde::Serialize;

use crate::operation_error;
use crate::runtime::{Lease, blocking};

const MAX_STOP_TICKETS: usize = 32;
const MAX_TITLE_CHARS: usize = 60;
const WORKING_LABEL: &str = "Working…";
const THINKING_LABEL: &str = "Thinking…";
const ROLE_NOTE_PREFIX: &str = "The active model role is now `";

static MONOTONIC_EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
static STOP_TICKETS: LazyLock<Mutex<HashMap<PathBuf, HashMap<String, StopTicket>>>> =
    LazyLock::new(Mutex::default);

struct StopTicket {
    group_id: u64,
    owner: Owner,
    order: u64,
    issued: Instant,
}

/// A force-stop confirmation is only good for the dialog that asked for it.
const STOP_TICKET_TTL: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum ExportProtection {
    Active { limits: ExportLimits },
    Unavailable { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportLimits {
    tasks: u64,
    memory_high: u64,
    memory_max: u64,
    cpu_percent: u64,
}

impl From<Limits> for ExportLimits {
    fn from(limits: Limits) -> Self {
        Self {
            tasks: limits.tasks,
            memory_high: limits.memory_high,
            memory_max: limits.memory_max,
            cpu_percent: limits.cpu_percent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportPressure {
    available: bool,
    state: PressureState,
    enforce: bool,
    sample_seq: u64,
    sampled_at_unix_ms: Option<u64>,
    host_headroom_pct: Option<f64>,
    cgroup_headroom_pct: Option<f64>,
    psi_scope: Option<PressureScope>,
    memory_some_avg10_pct: Option<f64>,
    memory_full_avg10_pct: Option<f64>,
    memory_current_bytes: Option<u64>,
    memory_high_bytes: Option<u64>,
    swap_current_bytes: Option<u64>,
    swap_max_bytes: Option<u64>,
    memory_high_events: Option<u64>,
    memory_high_delta: Option<u64>,
    oom_kill_count: Option<u64>,
    last_reason: Option<PressureReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportAdmission {
    delegates: usize,
    launch_reviews: usize,
    jam_agents: usize,
    jam_programs: usize,
    recovering: bool,
    shadow_would_defer: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportUsage {
    tasks: u64,
    memory: u64,
    resident: u64,
    cpu_usec: u64,
    task_limit_hits: u64,
    memory_throttles: u64,
    #[cfg(windows)]
    memory_limit_hits: u64,
    oom_kills: u64,
}

impl From<Usage> for ExportUsage {
    fn from(usage: Usage) -> Self {
        Self {
            tasks: usage.tasks,
            memory: usage.memory,
            resident: usage.resident,
            cpu_usec: usage.cpu_usec,
            task_limit_hits: usage.task_limit_hits,
            memory_throttles: usage.memory_throttles,
            #[cfg(windows)]
            memory_limit_hits: usage.memory_limit_hits,
            oom_kills: usage.oom_kills,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum ExportOwner {
    Session {
        session_id: String,
        title: Option<String>,
    },
    Terminal {
        terminal_id: String,
        label: String,
    },
    Job {
        label: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum GroupStatus {
    Running,
    Working,
    Waiting,
    Idle,
    Paused,
    Exited,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportGroup {
    id: String,
    owner: ExportOwner,
    label: String,
    state: GroupStatus,
    state_detail: String,
    paused: bool,
    can_interrupt: bool,
    can_pause: bool,
    can_resume: bool,
    can_stop: bool,
    usage: ExportUsage,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkloadSnapshotReport {
    sampled_ms: u64,
    sampled_at_unix_ms: u64,
    protection: ExportProtection,
    pressure: ExportPressure,
    admission: Option<ExportAdmission>,
    largest_group_id: Option<String>,
    total: ExportUsage,
    groups: Vec<ExportGroup>,
    recent_memory: Vec<workload::MemorySample>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct StopTicketResponse {
    ticket: String,
    group_id: String,
    label: String,
}

#[derive(Clone, Debug, Default)]
struct SessionMeta {
    title: Option<String>,
    live_state: Option<SessionState>,
    has_pending_input: bool,
    rewind_blocked: bool,
    dom_status: Option<(GroupStatus, String)>,
}

fn monotonic_ms() -> u64 {
    u64::try_from(MONOTONIC_EPOCH.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn next_ticket_order() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn parse_group_id(raw: &str) -> Result<u64> {
    if !raw.is_empty()
        && raw.len() <= 20
        && !raw.starts_with('0')
        && raw.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(id) = raw.parse::<u64>()
        && id > 0
    {
        return Ok(id);
    }
    Err(Error::new(Status::InvalidArg, "Invalid workload group ID"))
}

fn validate_stop_ticket(raw: &str) -> Result<()> {
    if raw.len() == 32
        && raw
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid workload stop confirmation"))
    }
}

fn clean_title(dom: &Dom, session_id: &str) -> Option<String> {
    let title = dom
        .root()
        .and_then(|root| root.str_attr(attr::TITLE))
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            dom.iter()
                .find(|node| node.is_user_message())
                .and_then(|prompt| {
                    let line = prompt
                        .text
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty() && !line.starts_with(ROLE_NOTE_PREFIX))?;
                    Some(ellipsize(line, MAX_TITLE_CHARS))
                })
        })?;
    (!title.is_empty() && title != session_id).then_some(title)
}

fn newest_first<'a>(dom: &'a Dom, node: &'a Node) -> impl Iterator<Item = &'a Node> {
    node.children
        .iter()
        .rev()
        .filter_map(|id| dom.get(*id))
}

fn dom_activity(dom: &Dom) -> (GroupStatus, String) {
    let Some(turn) = dom
        .root()
        .and_then(|root| newest_first(dom, root).find(|node| node.kind == ElementKind::Turn))
    else {
        return (GroupStatus::Idle, "Idle".into());
    };
    match turn.str_attr(attr::STATUS).and_then(TurnStatus::parse) {
        Some(TurnStatus::Running) => {}
        Some(TurnStatus::Waiting) => return (GroupStatus::Waiting, "Waiting for input".into()),
        _ => return (GroupStatus::Idle, "Idle".into()),
    }
    let label = newest_first(dom, turn).find_map(|node| match node.kind {
        ElementKind::Call
            if node.str_attr(attr::STATUS).and_then(CallStatus::parse)
                == Some(CallStatus::Running) =>
        {
            let title = node
                .str_attr(attr::TITLE)
                .and_then(|title| title.lines().next())
                .map(str::trim)
                .filter(|title| !title.is_empty());
            let cut = ellipsize(title.or(node.str_attr(attr::TOOL)).unwrap_or_default(), MAX_TITLE_CHARS - 1);
            Some(format!("{}…", cut.trim_end_matches(['…', '.', ' '])))
        }
        ElementKind::Message
            if node.str_attr(attr::STATUS).and_then(MessageStatus::parse)
                == Some(MessageStatus::Streaming) =>
        {
            Some(if node.is_thinking() {
                THINKING_LABEL.to_owned()
            } else {
                WORKING_LABEL.to_owned()
            })
        }
        _ => None,
    });
    (
        GroupStatus::Working,
        label.unwrap_or_else(|| WORKING_LABEL.to_owned()),
    )
}

fn collect_session_meta(app: Option<&Application>, groups: &[Group]) -> HashMap<String, SessionMeta> {
    let mut meta = HashMap::new();
    let Some(app) = app else {
        return meta;
    };
    for group in groups {
        let Owner::Session(id) = &group.owner else {
            continue;
        };
        if meta.contains_key(id) {
            continue;
        }
        let dom = app.snapshot(id).ok();
        let binding = app.binding(id);
        let entry = SessionMeta {
            title: dom.as_deref().and_then(|dom| clean_title(dom, id)),
            live_state: binding.as_ref().map(|session| session.state()),
            has_pending_input: binding
                .as_ref()
                .is_some_and(|session| session.has_pending_input()),
            rewind_blocked: dom
                .as_deref()
                .is_some_and(|dom| recovery_block(dom).ok().flatten().is_some()),
            dom_status: dom.as_deref().map(dom_activity),
        };
        meta.insert(id.clone(), entry);
    }
    meta
}

fn group_label(owner: &Owner, session_title: Option<&str>) -> String {
    match owner {
        Owner::Session(id) => match session_title.filter(|title| !title.is_empty() && *title != id.as_str()) {
            Some(title) => format!("Session: {title} ({id})"),
            None => format!("Session: {id}"),
        },
        Owner::Terminal { id, label } => format!("Terminal {id}: {label}"),
        Owner::Job(label) => format!("Job: {label}"),
    }
}

fn group_status(group: &Group, session: Option<&SessionMeta>, unique_session: bool) -> (GroupStatus, String) {
    if group.paused {
        return (GroupStatus::Paused, "Paused".into());
    }
    if group.usage.tasks == 0 {
        return (GroupStatus::Exited, (if cfg!(windows) { "No live processes" } else { "No live tasks" }).into());
    }
    if unique_session
        && let Some(session) = session
        && session.live_state.is_some_and(|state| state != SessionState::Closed)
    {
        return match session.dom_status.clone() {
            Some((GroupStatus::Working, detail)) => (GroupStatus::Working, detail),
            Some((GroupStatus::Waiting, detail)) => (GroupStatus::Waiting, detail),
            Some((GroupStatus::Idle, _))
                if session.live_state == Some(SessionState::Running) || session.has_pending_input =>
            {
                (GroupStatus::Working, "Working".into())
            }
            Some((state, detail)) => (state, detail),
            None if session.live_state == Some(SessionState::Running) || session.has_pending_input => {
                (GroupStatus::Working, "Working".into())
            }
            None => (GroupStatus::Idle, "Idle".into()),
        };
    }
    (GroupStatus::Running, "Running".into())
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|number| number.is_finite())
}

fn export_pressure(pressure: PressureStatus) -> ExportPressure {
    let available = pressure.available || pressure.state != PressureState::Normal;
    let psi = |readings: workload::PressureReadings| {
        (finite(readings.memory_some_avg10_pct), finite(readings.memory_full_avg10_pct))
    };
    let (some, full) = psi(pressure.signals.cgroup);
    let (psi_scope, some, full) = match pressure.signals.cgroup_scope {
        Some(scope) if some.is_some() || full.is_some() => (Some(scope), some, full),
        _ => {
            let (some, full) = psi(pressure.signals.host);
            let scope = (some.is_some() || full.is_some()).then_some(PressureScope::Host);
            (scope, some, full)
        }
    };
    ExportPressure {
        available,
        state: pressure.state,
        enforce: pressure.enforce,
        sample_seq: pressure.sample_seq,
        sampled_at_unix_ms: pressure.sampled_at_unix_ms,
        host_headroom_pct: finite(pressure.signals.host.memory_headroom_pct),
        cgroup_headroom_pct: finite(pressure.signals.cgroup.memory_headroom_pct),
        psi_scope,
        memory_some_avg10_pct: some,
        memory_full_avg10_pct: full,
        memory_current_bytes: pressure.signals.cgroup.memory_current_bytes,
        memory_high_bytes: pressure.signals.cgroup.memory_high_bytes,
        swap_current_bytes: pressure.signals.cgroup.swap_current_bytes,
        swap_max_bytes: pressure.signals.cgroup.swap_max_bytes,
        memory_high_events: pressure.signals.cgroup.memory_high_events,
        memory_high_delta: pressure.signals.cgroup.memory_high_delta,
        oom_kill_count: pressure.signals.cgroup.oom_kill_count,
        last_reason: pressure.last_transition.map(|transition| transition.reason),
    }
}

fn build_report(
    sampled_ms: u64,
    sampled_at_unix_ms: u64,
    mut snapshot: Snapshot,
    pressure: PressureStatus,
    admission: Option<ExportAdmission>,
    sessions: &HashMap<String, SessionMeta>,
) -> WorkloadSnapshotReport {
    snapshot.groups.sort_unstable_by_key(|group| group.id);
    let largest_group_id = snapshot.largest_workload().map(|group| group.id.to_string());
    let mut active_session_counts: HashMap<String, usize> = HashMap::new();
    for group in &snapshot.groups {
        if group.usage.tasks > 0
            && let Owner::Session(id) = &group.owner
        {
            *active_session_counts.entry(id.clone()).or_default() += 1;
        }
    }
    let active_protection = matches!(snapshot.protection, Protection::Active(_));
    let protection = match snapshot.protection {
        Protection::Active(limits) => ExportProtection::Active {
            limits: limits.into(),
        },
        Protection::Unavailable(reason) => ExportProtection::Unavailable { reason },
    };
    let groups = snapshot
        .groups
        .into_iter()
        .map(|group| {
            let (session_meta, unique_session) = match &group.owner {
                Owner::Session(id) => (
                    sessions.get(id.as_str()),
                    active_session_counts.get(id.as_str()).copied() == Some(1),
                ),
                _ => (None, false),
            };
            let label = group_label(&group.owner, session_meta.and_then(|meta| meta.title.as_deref()));
            let (state, state_detail) = group_status(&group, session_meta, unique_session);
            let active = active_protection && group.usage.tasks > 0;
            let is_terminal = !cfg!(windows) && matches!(group.owner, Owner::Terminal { .. });
            let can_interrupt = active
                && !group.paused
                && unique_session
                && session_meta.is_some_and(|meta| {
                    meta.live_state.is_some_and(|state| state != SessionState::Closed)
                        && !meta.rewind_blocked
                });
            let owner = match group.owner {
                Owner::Session(session_id) => ExportOwner::Session {
                    session_id,
                    title: session_meta.and_then(|meta| meta.title.clone()),
                },
                Owner::Terminal { id, label } => ExportOwner::Terminal {
                    terminal_id: id.to_string(),
                    label,
                },
                Owner::Job(label) => ExportOwner::Job { label },
            };
            ExportGroup {
                id: group.id.to_string(),
                owner,
                label,
                state,
                state_detail,
                paused: group.paused,
                can_interrupt,
                can_pause: active && is_terminal && !group.paused,
                can_resume: active && is_terminal && group.paused,
                can_stop: active,
                usage: group.usage.into(),
            }
        })
        .collect();

    WorkloadSnapshotReport {
        sampled_ms,
        sampled_at_unix_ms,
        protection,
        pressure: export_pressure(pressure),
        admission,
        largest_group_id,
        total: snapshot.total.into(),
        groups,
        recent_memory: workload::recent_memory(),
    }
}

fn active_group_from_snapshot(snapshot: &Snapshot, id: u64) -> Result<&Group> {
    if !matches!(snapshot.protection, Protection::Active(_)) {
        return Err(Error::from_reason("Local process protection is not active"));
    }
    snapshot
        .groups
        .iter()
        .find(|group| group.id == id && group.usage.tasks > 0)
        .ok_or_else(|| Error::from_reason("This workload has already exited"))
}

#[napi]
pub(crate) async fn process_manager_snapshot(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().cloned();
    drop(lease);
    blocking(move || {
        let sampled_ms = monotonic_ms();
        let sampled_at_unix_ms = u64::try_from(omgui_util::time::now_ms().max(0)).unwrap_or(0);
        let snapshot = workload::snapshot();
        let pressure = workload::pressure_status();
        let sessions = collect_session_meta(app.as_ref(), &snapshot.groups);
        let admission = app.as_ref().map(|app| {
            let status = app.launch_admission_status();
            ExportAdmission {
                delegates: status.queued.delegates,
                launch_reviews: status.queued.launch_reviews,
                jam_agents: status.queued.jam_agents,
                jam_programs: status.queued.jam_programs,
                recovering: status.recovering,
                shadow_would_defer: status.shadow_would_defer,
            }
        });
        let report = build_report(
            sampled_ms,
            sampled_at_unix_ms,
            snapshot,
            pressure,
            admission,
            &sessions,
        );
        serde_json::to_string(&report)
            .map_err(|error| operation_error("Serialize workload snapshot", error))
    })
    .await
}

#[napi]
pub(crate) async fn process_manager_interrupt(data_dir: String, group_id: String) -> Result<()> {
    let id = parse_group_id(&group_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease
        .app()
        .cloned()
        .ok_or_else(|| Error::from_reason("No active workspace sessions are running"))?;
    // Read the binding together with the snapshot that validated the group; interrupt_bound
    // then refuses if a reconnect replaced it, so the interrupt can't reach a newer process.
    let (session_id, binding) = blocking(move || {
        let snapshot = workload::snapshot();
        let group = active_group_from_snapshot(&snapshot, id)?;
        if group.paused {
            return Err(Error::from_reason("Cannot interrupt a paused workload"));
        }
        let Owner::Session(session_id) = &group.owner else {
            return Err(Error::from_reason(
                "Interrupt is only supported for active local sessions",
            ));
        };
        let unique = snapshot
            .groups
            .iter()
            .filter(|candidate| candidate.usage.tasks > 0 && candidate.owner == group.owner)
            .count()
            == 1;
        if !unique {
            return Err(Error::from_reason(
                "Multiple workload groups share this session; interrupt it from chat or stop a specific group",
            ));
        }
        if let Ok(dom) = app.snapshot(session_id)
            && recovery_block(&dom).ok().flatten().is_some()
        {
            return Err(Error::from_reason(
                "Resolve the pending recovery on this session before interrupting",
            ));
        }
        let binding = app
            .binding(session_id)
            .ok_or_else(|| Error::from_reason(format!("Session {session_id} isn't running")))?;
        Ok((session_id.clone(), binding))
    })
    .await?;
    let running_app = lease
        .app()
        .ok_or_else(|| Error::from_reason("No active workspace sessions are running"))?;
    running_app
        .interrupt_bound(&session_id, &binding)
        .await
        .map_err(|error| operation_error("Interrupt workload", error))
}

#[napi]
pub(crate) async fn process_manager_pause(data_dir: String, group_id: String) -> Result<()> {
    control_terminal_group(data_dir, group_id, Control::Pause).await
}

#[napi]
pub(crate) async fn process_manager_resume(data_dir: String, group_id: String) -> Result<()> {
    control_terminal_group(data_dir, group_id, Control::Resume).await
}

async fn control_terminal_group(data_dir: String, group_id: String, action: Control) -> Result<()> {
    let id = parse_group_id(&group_id)?;
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let _lease = lease;
        let snapshot = workload::snapshot();
        let group = active_group_from_snapshot(&snapshot, id)?;
        if !matches!(group.owner, Owner::Terminal { .. }) {
            return Err(Error::from_reason(
                "Only local terminals can be paused or resumed",
            ));
        }
        match action {
            Control::Pause if group.paused => {
                return Err(Error::from_reason("This terminal is already paused"));
            }
            Control::Resume if !group.paused => {
                return Err(Error::from_reason("This terminal is not paused"));
            }
            Control::Pause | Control::Resume => {}
            Control::Kill => unreachable!(),
        }
        let verb = if action == Control::Pause {
            "Pause"
        } else {
            "Resume"
        };
        workload::control(id, action)
            .map_err(|error| operation_error(&format!("{verb} workload (group #{id})"), error))
    })
    .await
}

#[napi]
pub(crate) async fn process_manager_request_stop(
    data_dir: String,
    group_id: String,
) -> Result<String> {
    let id = parse_group_id(&group_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    let app = lease.app().cloned();
    drop(lease);
    blocking(move || {
        let snapshot = workload::snapshot();
        let group = active_group_from_snapshot(&snapshot, id)?;
        let title = match (&group.owner, app.as_ref()) {
            (Owner::Session(session_id), Some(app)) => {
                app.snapshot(session_id).ok().and_then(|dom| clean_title(&dom, session_id))
            }
            _ => None,
        };
        let label = group_label(&group.owner, title.as_deref());
        let ticket = random_hex(16);
        let order = next_ticket_order();
        {
            let mut by_workspace = STOP_TICKETS.locked();
            let active_ids: HashSet<u64> = snapshot.groups.iter().map(|g| g.id).collect();
            let tickets = by_workspace.entry(data).or_default();
            tickets.retain(|_, item| item.group_id != id && active_ids.contains(&item.group_id));
            if tickets.len() >= MAX_STOP_TICKETS {
                let mut oldest: Vec<(String, u64)> = tickets
                    .iter()
                    .map(|(token, item)| (token.clone(), item.order))
                    .collect();
                oldest.sort_by_key(|(_, order)| *order);
                let remove = oldest.len().saturating_sub(MAX_STOP_TICKETS - 1);
                for (token, _) in oldest.into_iter().take(remove) {
                    tickets.remove(&token);
                }
            }
            tickets.insert(
                ticket.clone(),
                StopTicket {
                    group_id: id,
                    owner: group.owner.clone(),
                    order,
                    issued: Instant::now(),
                },
            );
        }
        serde_json::to_string(&StopTicketResponse {
            ticket,
            group_id: id.to_string(),
            label,
        })
        .map_err(|error| operation_error("Serialize stop confirmation", error))
    })
    .await
}

#[napi]
pub(crate) async fn process_manager_confirm_stop(
    data_dir: String,
    group_id: String,
    ticket: String,
) -> Result<()> {
    let id = parse_group_id(&group_id)?;
    validate_stop_ticket(&ticket)?;
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    blocking(move || {
        let _lease = lease;
        let expected = {
            let mut by_workspace = STOP_TICKETS.locked();
            let Some(tickets) = by_workspace.get_mut(&data) else {
                return Err(Error::from_reason(
                    "The force stop confirmation expired. Choose Force Stop again.",
                ));
            };
            let found = tickets
                .get(&ticket)
                .is_some_and(|item| item.group_id == id && item.issued.elapsed() < STOP_TICKET_TTL)
                .then(|| tickets.remove(&ticket))
                .flatten();
            tickets.retain(|_, item| item.group_id != id);
            found
        }
        .ok_or_else(|| {
            Error::from_reason("The force stop confirmation expired. Choose Force Stop again.")
        })?;

        let snapshot = workload::snapshot();
        let group = active_group_from_snapshot(&snapshot, id)?;
        if group.owner != expected.owner {
            return Err(Error::from_reason(
                "This workload was replaced. Refresh before stopping it.",
            ));
        }
        workload::control(id, Control::Kill)
            .map_err(|error| operation_error(&format!("Force stop workload (group #{id})"), error))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::with_workspace;
    use omgui_core::{DomWriter, MemorySink, Value as Attr};
    use omgui_util::workload::{
        PressureReadings, PressureSignals, PressureThresholds, PressureTransition,
    };

    fn sample_thresholds() -> PressureThresholds {
        PressureThresholds {
            watch_some_avg10_pct: 5.0,
            watch_headroom_below_pct: 10.0,
            hold_full_avg10_pct: 2.0,
            hold_headroom_below_pct: 5.0,
            hold_memory_high_used_pct: 95.0,
            hold_swap_used_pct: 90.0,
            recover_full_avg10_below_pct: 1.0,
            recover_hold_headroom_above_pct: 8.0,
            entry_seconds: 10,
            recovery_seconds: 30,
        }
    }

    fn sample_pressure(state: PressureState, enforce: bool, available: bool) -> PressureStatus {
        PressureStatus {
            state,
            enforce,
            available,
            sample_seq: 7,
            sampled_at_unix_ms: Some(1_700_000_000_000),
            signals: PressureSignals {
                host: PressureReadings {
                    memory_some_avg10_pct: Some(1.5),
                    memory_full_avg10_pct: Some(0.25),
                    memory_headroom_pct: Some(42.5),
                    ..PressureReadings::default()
                },
                cgroup: PressureReadings {
                    memory_some_avg10_pct: Some(2.0),
                    memory_full_avg10_pct: Some(0.5),
                    memory_headroom_pct: Some(60.0),
                    ..PressureReadings::default()
                },
                cgroup_scope: Some(PressureScope::Omgui),
            },
            thresholds: sample_thresholds(),
            last_transition: Some(PressureTransition {
                from: PressureState::Normal,
                to: state,
                scope: Some(PressureScope::Omgui),
                reason: PressureReason::SustainedMemoryPressure,
                condition_duration_s: 10,
                sample_seq: 7,
                at_unix_ms: 1_700_000_000_000,
                observed: PressureSignals::default(),
            }),
        }
    }

    #[test]
    fn exports_reclaim_even_without_kernel_oom_kills() {
        let mut status = sample_pressure(PressureState::Hold, true, true);
        status.last_transition.as_mut().unwrap().reason = PressureReason::SustainedWorkloadReclaim;
        let readings = &mut status.signals.cgroup;
        readings.memory_current_bytes = Some(14_000);
        readings.memory_high_bytes = Some(13_800);
        readings.swap_current_bytes = Some(2_159);
        readings.swap_max_bytes = Some(2_160);
        readings.memory_high_events = Some(2_312_276);
        readings.memory_high_delta = Some(81);
        readings.oom_kill_count = Some(0);
        let json = serde_json::to_value(export_pressure(status)).unwrap();
        assert_eq!(json["lastReason"], "sustained_workload_reclaim");
        assert_eq!(json["psiScope"], "omgui");
        assert_eq!(json["memoryCurrentBytes"], 14_000);
        assert_eq!(json["memoryHighBytes"], 13_800);
        assert_eq!(json["swapCurrentBytes"], 2_159);
        assert_eq!(json["swapMaxBytes"], 2_160);
        assert_eq!(json["memoryHighEvents"], 2_312_276);
        assert_eq!(json["memoryHighDelta"], 81);
        assert_eq!(json["oomKillCount"], 0);
    }

    #[test]
    fn exports_psi_from_one_scope_even_when_a_reading_is_missing() {
        let mut status = sample_pressure(PressureState::Watch, true, true);
        status.signals.cgroup.memory_full_avg10_pct = None;
        let partial = export_pressure(status);
        assert_eq!(partial.psi_scope, Some(PressureScope::Omgui));
        assert_eq!(partial.memory_some_avg10_pct, Some(2.0));
        assert_eq!(partial.memory_full_avg10_pct, None);

        status.signals.cgroup.memory_some_avg10_pct = None;
        let fallback = export_pressure(status);
        assert_eq!(fallback.psi_scope, Some(PressureScope::Host));
        assert_eq!(fallback.memory_some_avg10_pct, Some(1.5));
        assert_eq!(fallback.memory_full_avg10_pct, Some(0.25));
    }

    #[test]
    fn validates_group_ids_and_stop_tickets() {
        assert_eq!(parse_group_id("1").unwrap(), 1);
        assert_eq!(parse_group_id("18446744073709551615").unwrap(), u64::MAX);
        for bad in ["", "0", "01", "-1", "1\n", "12a", "18446744073709551616"] {
            assert!(parse_group_id(bad).is_err(), "accepted {bad:?}");
        }
        let good_ticket = "0123456789abcdef0123456789abcdef";
        assert!(validate_stop_ticket(good_ticket).is_ok());
        for bad in ["", "short", "0123456789ABCDEF0123456789ABCDEF", "g".repeat(32).as_str()] {
            assert!(validate_stop_ticket(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[tokio::test]
    async fn process_controls_require_valid_groups_and_a_live_workspace() {
        with_workspace(async |dir| {
            let interrupt = process_manager_interrupt(dir.into(), "1".into()).await.unwrap_err();
            assert!(interrupt.reason.contains("No active workspace sessions"));
            for error in [
                process_manager_pause(dir.into(), "01".into()).await.unwrap_err(),
                process_manager_resume(dir.into(), "0".into()).await.unwrap_err(),
                process_manager_request_stop(dir.into(), "18446744073709551616".into()).await.unwrap_err(),
            ] {
                assert_eq!(error.status, Status::InvalidArg);
                assert!(error.reason.contains("group ID"));
            }

            // A late poll must fail before starting host pressure sampling.
            crate::shutdown(dir.into()).await.unwrap();
            let error = process_manager_snapshot(dir.into()).await.unwrap_err();
            assert!(error.reason.contains("workspace has shut down"));
        }).await;
    }

    #[tokio::test]
    async fn a_mismatched_stop_confirmation_invalidates_only_the_requested_group() {
        with_workspace(async |dir| {
            let ticket = |group_id| StopTicket {
                group_id,
                owner: Owner::Job("index".into()),
                order: next_ticket_order(),
                issued: Instant::now(),
            };
            let first = "a".repeat(32);
            let second = "b".repeat(32);
            let path = PathBuf::from(dir);
            let group = u64::MAX;
            STOP_TICKETS.locked().insert(path.clone(), HashMap::from([
                (first.clone(), ticket(group - 1)),
                (second.clone(), ticket(group)),
            ]));
            let mismatch = process_manager_confirm_stop(dir.into(), group.to_string(), first.clone()).await;
            let replay = process_manager_confirm_stop(dir.into(), group.to_string(), second).await;
            let remaining = STOP_TICKETS.locked().remove(&path).unwrap();
            for result in [mismatch, replay] {
                assert!(result.unwrap_err().reason.contains("confirmation expired"));
            }
            assert!(remaining.contains_key(&first));
        }).await;
    }

    #[test]
    fn maps_snapshot_groups_labels_controls_and_sorted_order() {
        let groups = vec![
            Group {
                id: 30,
                owner: Owner::Job("MCP: git".into()),
                usage: Usage {
                    tasks: 3,
                    memory: 4096,
                    resident: 2048,
                    cpu_usec: 100_000,
                    task_limit_hits: 0,
                    memory_throttles: 1,
                    #[cfg(windows)]
                    memory_limit_hits: 2,
                    oom_kills: 0,
                },
                paused: false,
            },
            Group {
                id: 10,
                owner: Owner::Session("s1".into()),
                usage: Usage {
                    tasks: 2,
                    memory: 8192,
                    resident: 4096,
                    cpu_usec: 500_000,
                    ..Usage::default()
                },
                paused: false,
            },
            Group {
                id: 20,
                owner: Owner::Terminal {
                    id: 4,
                    label: "repo".into(),
                },
                usage: Usage {
                    tasks: 1,
                    memory: 1024,
                    resident: 512,
                    cpu_usec: 50_000,
                    ..Usage::default()
                },
                paused: true,
            },
        ];
        let snapshot = Snapshot {
            protection: Protection::Active(Limits {
                tasks: 8192,
                memory_high: 10_000_000,
                memory_max: 12_000_000,
                cpu_percent: 400,
            }),
            total: Usage {
                tasks: 6,
                memory: 13312,
                resident: 6656,
                cpu_usec: 650_000,
                task_limit_hits: 0,
                memory_throttles: 1,
                #[cfg(windows)]
                memory_limit_hits: 2,
                oom_kills: 0,
            },
            groups,
        };
        let mut sessions = HashMap::new();
        sessions.insert(
            "s1".into(),
            SessionMeta {
                title: Some("Fix parser".into()),
                live_state: Some(SessionState::Running),
                has_pending_input: false,
                rewind_blocked: false,
                dom_status: Some((GroupStatus::Working, "cargo test…".into())),
            },
        );
        let report = build_report(
            2_500,
            1_700_000_002_500,
            snapshot,
            sample_pressure(PressureState::Watch, false, true),
            None,
            &sessions,
        );
        assert_eq!(report.largest_group_id.as_deref(), Some("10"));
        assert_eq!(
            report.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(),
            ["10", "20", "30"]
        );
        let s = &report.groups[0];
        assert_eq!(s.label, "Session: Fix parser (s1)");
        assert_eq!(s.state, GroupStatus::Working);
        assert_eq!(s.state_detail, "cargo test…");
        assert!(s.can_interrupt && s.can_stop && !s.can_pause && !s.can_resume);

        let term = &report.groups[1];
        assert_eq!(term.label, "Terminal 4: repo");
        assert_eq!(term.state, GroupStatus::Paused);
        assert_eq!(term.state_detail, "Paused");
        assert!(!term.can_interrupt && !term.can_pause && term.can_resume == !cfg!(windows) && term.can_stop);

        let job = &report.groups[2];
        assert_eq!(job.label, "Job: MCP: git");
        assert_eq!(job.state, GroupStatus::Running);
        assert!(!job.can_interrupt && !job.can_pause && !job.can_resume && job.can_stop);
        assert!(report.pressure.available);
        assert_eq!(report.pressure.state, PressureState::Watch);
        assert_eq!(report.pressure.memory_some_avg10_pct, Some(2.0));
    }

    #[test]
    fn duplicate_session_groups_and_rewind_blocks_disable_scoped_interrupt() {
        let groups = vec![
            Group {
                id: 1,
                owner: Owner::Session("dup".into()),
                usage: Usage {
                    tasks: 1,
                    ..Usage::default()
                },
                paused: false,
            },
            Group {
                id: 2,
                owner: Owner::Session("dup".into()),
                usage: Usage {
                    tasks: 1,
                    ..Usage::default()
                },
                paused: false,
            },
            Group {
                id: 3,
                owner: Owner::Session("blocked".into()),
                usage: Usage {
                    tasks: 1,
                    ..Usage::default()
                },
                paused: false,
            },
        ];
        let mut sessions = HashMap::new();
        sessions.insert(
            "dup".into(),
            SessionMeta {
                title: None,
                live_state: Some(SessionState::Running),
                has_pending_input: false,
                rewind_blocked: false,
                dom_status: Some((GroupStatus::Working, "Working…".into())),
            },
        );
        sessions.insert(
            "blocked".into(),
            SessionMeta {
                title: Some("Rewinding".into()),
                live_state: Some(SessionState::Idle),
                has_pending_input: false,
                rewind_blocked: true,
                dom_status: Some((GroupStatus::Idle, "Idle".into())),
            },
        );
        let snapshot = Snapshot {
            protection: Protection::Active(Limits::default()),
            total: Usage::default(),
            groups,
        };
        let report = build_report(
            100,
            1_700_000_000_100,
            snapshot,
            sample_pressure(PressureState::Normal, false, false),
            None,
            &sessions,
        );
        assert!(!report.groups[0].can_interrupt);
        assert_eq!(report.groups[0].state, GroupStatus::Running);
        assert!(!report.groups[2].can_interrupt);
        assert!(report.groups[2].can_stop);
    }

    #[test]
    fn derives_session_title_and_activity_from_dom() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(1);
        let root = w
            .insert(
                omgui_core::NodeId::DOCUMENT,
                ElementKind::Session,
                [
                    (attr::ID, Attr::from("s-dom")),
                    (attr::HARNESS, "omp".into()),
                    (attr::NODE, "local".into()),
                    (attr::CREATED, 1i64.into()),
                ],
                "",
            )
            .unwrap();
        let turn = w
            .insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")
            .unwrap();
        w.insert(
            turn,
            ElementKind::Message,
            [(attr::ROLE, omgui_core::Role::User)],
            "Investigate memory pressure",
        )
        .unwrap();
        let call = w
            .insert(
                turn,
                ElementKind::Call,
                [
                    (attr::TOOL, omgui_core::Value::from("bash")),
                    (attr::TITLE, "cargo check".into()),
                    (attr::STATUS, CallStatus::Running.into()),
                ],
                "",
            )
            .unwrap();
        assert_eq!(
            sink.with_dom(|dom| clean_title(dom, "s-dom")),
            Some("Investigate memory pressure".into())
        );
        assert_eq!(
            sink.with_dom(dom_activity),
            (GroupStatus::Working, "cargo check…".into())
        );
        w.set(call, attr::STATUS, CallStatus::Done).unwrap();
        w.set(turn, attr::STATUS, TurnStatus::Waiting).unwrap();
        assert_eq!(
            sink.with_dom(dom_activity),
            (GroupStatus::Waiting, "Waiting for input".into())
        );
    }
}
