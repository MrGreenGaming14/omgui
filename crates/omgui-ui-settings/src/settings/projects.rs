pub mod notes;

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::widget::{Column, Space, button, column, container, operation, row, scrollable, text_editor};
use iced::{Alignment, Element, Fill, Subscription, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::SessionConfig;
use omgui_contracts_base::tools::ToolSpec;
use omgui_core::{Draft, NodeId, Op, attr};
use omgui_harness::omp::HARNESS;
use omgui_harness::omp::history::{ProjectSession, delete_project_session, project_history, project_session};
use omgui_harness::omp::native::{self, X_SESSION_FILE};
use omgui_projects::{FileSettingsStore, LiveSessions, ProjectService, ProjectSummary, RebuildOutcome};
use omgui_projects::model::{DigestState, PinnedFile, ProjectOverview, ProjectSettings, SessionRow};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::ago;
use tokio::sync::mpsc::UnboundedReceiver;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use omgui_ui_kit::widgets::{action, check, confirm, editor, field, label, list_editor, scroll, section};
use omgui_ui_session::sessions::{self, Change, Target};
use omgui_ui_core::watch::{PtrKey, watch};
use omgui_ui_core::shell::picker::{Choice, picker};
use omgui_ui_core::shell::{self, sidebar};
use omgui_ui_core::shell::windows::jams;

const OPEN_COMMAND: &str = "open:";
const PIN_COMMAND: &str = "pin:";
const SHOWN_DECISIONS: usize = 3;
const NAME_ID: &str = "omgui-new-project-name";
const PAGE_ID: &str = "omgui-project-page";
const NO_PROJECT: &str = "No project";
/// How long an edit to the project page must settle before it is written.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(600);
const AUTOSAVE_TICK: Duration = Duration::from_millis(200);

type Answer<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub enum Msg {
    Open(String),
    RefreshCatalogue,
    Listed(u64, Answer<Vec<ProjectSummary>>),
    Overview(u64, String, Answer<ProjectOverview>),
    Edit(Edit),
    /// Ticks while the project page has unsaved edits.
    Autosave,
    SetIncluded { session: String, included: bool },
    Excluded(String, Answer<bool>),
    OpenSession(String),
    Context(String, Answer<Option<String>>),
    Rebuild(RebuildOutcome),
    Activate(String),
    Picked(Option<String>),
    ChangeFolder,
    ConfirmDelete,
    Deleted(String, Answer<usize>),
    Form(FormEdit),
    ChooseFormFolder,
    Create,
    CancelForm,
    Created(String, Answer<Option<PathBuf>>),
    FolderChosen(Option<String>, Option<PathBuf>),
    FolderSet(String, Answer<PathBuf>),
    Renamed(String, String, Answer<()>),
    Moved(Answer<()>),
    HistoryLoaded(u64, Answer<Vec<ProjectSession>>),
    OpenHistory(String),
    ConfirmDeleteHistory,
    HistoryOpened(u64, String, Answer<String>),
    HistoryDeleted(String, Answer<()>),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


type Listing = Answer<Option<Vec<ProjectSession>>>;

/// Each scan has at most one running task and one queued refresh, regardless of burst size.
#[derive(Default)]
struct Refresh {
    request: u64,
    running: bool,
    queued: bool,
}

impl Refresh {
    fn start(&mut self) -> Option<u64> {
        if self.running {
            self.queued = true;
            return None;
        }
        self.running = true;
        self.request += 1;
        Some(self.request)
    }

    fn finish(&mut self, request: u64) -> Option<bool> {
        if !self.running || request != self.request { return None }
        self.running = false;
        Some(std::mem::take(&mut self.queued))
    }
}

#[derive(Default)]
pub struct State {
    service: Option<ProjectService>,
    sessions: Option<LiveSessions>,
    tools: Vec<ToolSpec>,
    outcomes: Arc<Mutex<Option<UnboundedReceiver<RebuildOutcome>>>>,
    projects: Vec<ProjectSummary>,
    page: Option<Page>,
    notes: notes::State,
    catalogue_refresh: Refresh,
    overview_refresh: Refresh,
    creating: Option<NewProject>,
    contexts: HashMap<String, Option<String>>,
    new_chat: Option<(String, Option<PathBuf>)>,
    history_scan: u64,
    history_folder: Option<PathBuf>,
    history: Option<Listing>,
    busy: HashSet<String>,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn projects(&self) -> &State;
    fn projects_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn projects(&self) -> &State { self.state() }
    fn projects_mut(&mut self) -> &mut State { self.state_mut() }
}


#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[Command::new("projects.", "", "Projects", |app, arg| {
    if let Some(project) = arg.strip_prefix(PIN_COMMAND) {
        let on = !app.shell.sidebar.pinned_projects.contains(project);
        sidebar::save_pin(app, true, project, on);
        return Task::none();
    }
    match arg.strip_prefix(OPEN_COMMAND) {
        Some(project) => open(app, project.to_owned()),
        None => omgui_ui_core::commands::unknown(app, "projects.", arg),
    }
})
.each(|app| {
    let pinned = &app.shell.sidebar.pinned_projects;
    let rows = names(app).into_iter().flat_map(|name| {
        let verb = if pinned.contains(&name) { "Unpin" } else { "Pin" };
        [(format!("{OPEN_COMMAND}{name}"), format!("Open project: {name}")), (format!("{PIN_COMMAND}{name}"), format!("{verb} project: {name}"))]
    });
    rows.collect()
})];

pub fn boot(app: &mut App) -> Task<Message> {
    let library = &app.services.library;
    let sessions = LiveSessions::new(Arc::clone(library));
    let settings = FileSettingsStore::in_data_dir(&app.services.dirs.data);
    let (service, outcomes) = ProjectService::start(sessions.clone(), settings, app.services.summarizer.clone());
    let s = app.projects_mut();
    (s.tools, s.service, s.sessions) = (service.tools(), Some(service), Some(sessions));
    *s.outcomes.locked() = Some(outcomes);
    let context = app.shell.workspace.project.clone().map_or_else(Task::none, |project| refresh_context(app, project));
    Task::batch([Task::done(own(Msg::RefreshCatalogue)), context])
}

fn call<T: Send + 'static, M: Into<Message>>(app: &App, work: impl FnOnce(&ProjectService) -> Result<T> + Send + 'static, done: impl FnOnce(Answer<T>) -> M + Send + 'static) -> Task<Message> {
    let Some(service) = app.projects().service.clone() else { return Task::none() };
    Task::perform(async move { service.run(work).await.map_err(|e| e.to_string()) }, move |result| done(result).into())
}

fn perform<T: Send + 'static>(work: impl Future<Output = Result<T>> + Send + 'static, done: impl FnOnce(Answer<T>) -> Msg + Send + 'static) -> Task<Message> {
    Task::perform(async move { work.await.map_err(|e| e.to_string()) }, move |result| own(done(result)))
}

fn list(app: &mut App) -> Task<Message> {
    let s = app.projects_mut();
    if s.service.is_none() { return Task::none() }
    let Some(request) = s.catalogue_refresh.start() else { return Task::none() };
    call(app, |s| s.projects(), move |result| Msg::Listed(request, result))
}

fn refresh_context(app: &App, project: String) -> Task<Message> {
    let name = project.clone();
    call(app, move |s| s.context(&name, None, ""), move |result| Msg::Context(project, result))
}

fn reload_page(app: &mut App) -> Task<Message> {
    let s = app.projects_mut();
    let Some(page) = s.page.as_ref().filter(|_| s.service.is_some()) else { return Task::none() };
    let Some(request) = s.overview_refresh.start() else { return Task::none() };
    let project = page.project.clone();
    let name = project.clone();
    call(app, move |s| s.overview(&name), move |result| Msg::Overview(request, project, result))
}

fn folder(app: &App, project: &str) -> Option<PathBuf> {
    app.projects().projects.iter().find(|summary| summary.name == project).and_then(|summary| summary.cwd.as_deref()).map(PathBuf::from).filter(|folder| folder.is_dir())
}

fn on_screen(app: &App) -> bool { shell::screen_is(app, "projects") }

pub fn names(app: &App) -> Vec<String> { app.projects().projects.iter().map(|project| project.name.clone()).collect() }

pub fn shown(app: &App) -> Option<&str> {
    let s = &app.projects();
    s.page.as_ref().filter(|_| s.creating.is_none() && on_screen(app)).map(|page| page.project.as_str())
}

pub fn open(app: &mut App, project: String) -> Task<Message> {
    if (omgui_ui_session::hooks::script(app).in_transition)(app) {
        let problem = match app.projects().projects.iter().find(|summary| summary.name == project) {
            None => Some(format!("No project named `{project}`")),
            Some(row) => row.cwd.as_deref().filter(|cwd| !std::path::Path::new(cwd).is_dir())
                .map(|cwd| format!("Project `{project}` folder `{cwd}` is missing")),
        };
        if let Some(problem) = problem {
            (omgui_ui_session::hooks::script(app).transition_failed)(app, &problem);
            return Task::none();
        }
    }
    let cwd = folder(app, &project);
    open_in(app, project, cwd)
}

fn open_in(app: &mut App, project: String, cwd: Option<PathBuf>) -> Task<Message> {
    let activated = omgui_ui_core::shell::activate_project(app, project.clone(), cwd);
    Task::batch([activated, show(app, project)])
}

fn show(app: &mut App, project: String) -> Task<Message> {
    app.projects_mut().creating = None;
    let mut flushed = Task::none();
    if app.projects().page.as_ref().is_none_or(|page| page.project != project) {
        flushed = save_edits(app).map_or_else(Task::none, |project| refresh_context(app, project));
        if let Some(page) = app.projects().page.as_ref().filter(|page| page.edited.is_some()) {
            let notice = format!("Edits to project {} weren't saved: {}", page.project, page.error.as_deref().unwrap_or("it's busy"));
            app.notify(notice);
        }
        app.projects_mut().page = Some(Page::new(project.clone()));
    }
    let screen = shell::show_screen(app, "projects");
    set_history(app, None, None);
    Task::batch([flushed, screen, reload_page(app), refresh_context(app, project)])
}

pub fn new(app: &mut App) -> Task<Message> {
    app.projects_mut().creating = Some(NewProject::new(app.shell.workspace.cwd.display().to_string()));
    let screen = shell::show_screen(app, "projects");
    Task::batch([screen, iced::widget::operation::focus(NAME_ID)])
}

pub fn new_chat_in(app: &mut App, project: String) -> Task<Message> {
    if app.shell.sidebar.renaming_project(&project) { return Task::none() }
    let cwd = folder(app, &project);
    app.projects_mut().new_chat = Some((project, cwd));
    let started = sessions::start(app, None);
    app.projects_mut().new_chat = None;
    started
}

pub fn ask_delete(app: &mut App, project: String) -> Task<Message> {
    let task = show(app, project);
    if let Some(page) = &mut app.projects_mut().page {
        page.confirm_delete = true;
    }
    Task::batch([task, operation::snap_to(PAGE_ID, scrollable::RelativeOffset::START)])
}

pub fn move_session(app: &mut App, id: String, project: Option<String>) -> Task<Message> {
    let renaming = |p: &str| app.shell.sidebar.renaming_project(p);
    if project.as_deref().is_some_and(renaming) || app.sessions().summary(&id).and_then(|s| s.project.as_deref()).is_some_and(renaming) {
        app.notify("Wait for the project rename to finish");
        return Task::none();
    }
    call(app, move |s| s.move_session(&id, project.as_deref()), Msg::Moved)
}

pub fn rename(app: &mut App, from: String, to: String) -> Task<Message> {
    if from == to {
        app.shell.sidebar.rename = None;
        return Task::none();
    }
    if app.sessions().starting.is_some() {
        app.notify("Wait for the session to finish starting before renaming a project");
        return Task::none();
    }
    let flushed = if app.projects().page.as_ref().is_some_and(|p| p.project == from) { flush(app) } else { Task::none() };
    if notes::has_changes(app, &from) || app.projects().page.as_ref().is_some_and(|p| p.project == from && p.edited.is_some()) {
        app.notify("Save or revert the project's notes and its unsaved edits before renaming");
        return flushed;
    }
    if app.projects().service.is_none() || !claim(app, &from) { return flushed }
    if let Some(draft) = &mut app.shell.sidebar.rename { draft.saving = true; }
    let (source, destination) = (from.clone(), to.clone());
    let grants = Arc::clone(&app.services.node.grants);
    call(app, move |s| {
        let now = omgui_util::time::now_ms();
        if grants.issued()?.into_iter().any(|grant| grant.revoked_ms.is_none() && grant.until_ms.is_none_or(|until| now < until)
            && grant.scopes.is_some_and(|scopes| scopes.iter().any(|scope| matches!(&scope.resource,
                omgui_trust::Resource::Project { id } if id == &source || id == &destination))))
        {
            return fail(Errc::PermissionDenied, "Revoke peer grants for both project names before renaming");
        }
        s.rename(&source, &destination)
    }, move |r| Msg::Renamed(from, to, r))
}

fn renamed(app: &mut App, from: String, to: String, result: Answer<()>) -> Task<Message> {
    app.projects_mut().busy.remove(&from);
    if app.report("Can't rename project", result).is_none() {
        if let Some(draft) = &mut app.shell.sidebar.rename { draft.saving = false; }
        return Task::none();
    }
    app.shell.sidebar.rename = None;
    shell::rename_project(app, &from, &to);
    for stored in app.sessions_mut().stored.values_mut() {
        if stored.summary.project.as_deref() == Some(from.as_str()) {
            stored.summary.project = Some(to.clone());
        }
    }
    sidebar::reorder(app);
    let s = app.projects_mut();
    s.contexts.remove(&from);
    if let Some(page) = s.page.as_mut().filter(|p| p.project == from) { page.project.clone_from(&to); }
    let notes = notes::renamed(app, &from, &to);
    Task::batch([list(app), reload_page(app), notes])
}

fn choose_folder(start: PathBuf, pick: Option<String>) -> Task<Message> {
    omgui_ui_core::app::task(omgui_ui_kit::dialogs::pick_folder(start), move |chosen| own(Msg::FolderChosen(pick.clone(), chosen)))
}

/// Writes the page's pending edits once they have settled for [`AUTOSAVE_DELAY`].
fn autosave(app: &mut App) -> Task<Message> {
    let settled = app.projects().page.as_ref().and_then(|page| page.edited).is_some_and(|at| at.elapsed() >= AUTOSAVE_DELAY);
    if settled { flush(app) } else { Task::none() }
}

/// Writes the project page's pending edits now. The write is synchronous, so nothing is left in
/// flight when the page is replaced or the app quits; a failed or blocked write stays pending.
pub fn flush(app: &mut App) -> Task<Message> {
    let Some(project) = save_edits(app) else { return Task::none() };
    Task::batch([reload_page(app), refresh_context(app, project)])
}

fn save_edits(app: &mut App) -> Option<String> {
    let s = app.projects_mut();
    let (service, page) = (s.service.as_ref()?, s.page.as_mut()?);
    if page.edited.is_none() || s.busy.contains(&page.project) { return None }
    let settings = page.save()?;
    let project = page.project.clone();
    page.saved(service.save_settings(&project, settings).map_err(|e| e.to_string()));
    Some(project)
}

fn history_row<'a>(s: &'a State, id: &str) -> Option<&'a ProjectSession> { s.history.as_ref()?.as_ref().ok()?.as_ref()?.iter().find(|row| row.id == id) }

fn set_history(app: &mut App, folder: Option<PathBuf>, listing: Option<Listing>) {
    let s = app.projects_mut();
    s.history_scan += 1;
    (s.history_folder, s.history) = (folder, listing);
    let loading = matches!(s.history, Some(Ok(None)));
    let gone = s.page.as_ref().and_then(|p| p.confirm_delete_history.as_deref()).is_some_and(|id| history_row(s, id).is_none());
    if !loading && gone && let Some(page) = &mut s.page {
        page.confirm_delete_history = None;
    }
}

fn scan_history(app: &mut App, folder: Option<PathBuf>) -> Task<Message> {
    set_history(app, folder.clone(), folder.as_ref().map(|_| Ok(None)));
    let (Some(folder), Some(sessions)) = (folder, app.projects().sessions.clone()) else { return Task::none() };
    let (scan, backend) = (app.projects().history_scan, app.services.models.clone());
    perform(async move {
        let files = backend.files().await?;
        let mut rows = tokio::task::spawn_blocking(move || project_history(&files.agent_dir, &folder)).await??;
        if !rows.is_empty() {
            let imported = sessions.native_sessions(HARNESS).await?;
            rows.retain(|row| !imported.contains_key(&row.id));
        }
        Ok::<_, Error>(rows)
    }, move |result| Msg::HistoryLoaded(scan, result))
}

fn rescan_history(app: &mut App) -> Task<Message> {
    if app.projects().page.is_some() && on_screen(app) { scan_history(app, app.projects().history_folder.clone()) } else { Task::none() }
}

fn claim(app: &mut App, project: &str) -> bool {
    let free = app.projects_mut().busy.insert(project.to_owned());
    if !free {
        app.notify("Wait for the current project operation to finish");
    }
    free
}

fn claim_row(app: &mut App, id: &str) -> Option<(String, PathBuf, ProjectSession)> {
    let project = shown(app)?.to_owned();
    let (folder, row) = (app.projects().history_folder.clone()?, history_row(app.projects(), id)?.clone());
    claim(app, &project).then_some((project, folder, row))
}

fn open_history(app: &mut App, id: &str) -> Task<Message> {
    let Some((project, folder, row)) = claim_row(app, id) else { return Task::none() };
    let Some(sessions) = app.projects().sessions.clone() else { return Task::none() };
    let (scan, library, owner, done) = (app.projects().history_scan, Arc::clone(&app.services.library), app.services.node.key.clone(), project.clone());
    perform(async move {
        if let Some(id) = sessions.native_sessions(HARNESS).await?.remove(&row.id) {
            return Ok(id);
        }
        tokio::task::spawn_blocking(move || -> Result<String> {
            let cwd = omgui_util::fs::canonicalize(&folder)?;
            let id = sessions::new_session_id();
            library.import_staged(&id, &owner, &project, |staged, target, sink| {
                let name = "terminal-history.jsonl";
                let copy = staged.join(name);
                omgui_util::fs::write_atomic(&copy, &std::fs::read(&row.path)?, Some(0o600))?;
                if !project_session(&copy, &cwd)?.is_some_and(|session| session.id == row.id) {
                    return fail(Errc::Conflict, "The terminal session changed since this project was opened");
                }
                native::import(&copy, sink, &owner)?;
                sink.commit(Draft::set(NodeId(1), X_SESSION_FILE, target.join(name).to_string_lossy().as_ref()))?;
                sink.commit(Draft::set(NodeId(1), attr::CWD, cwd.to_string_lossy().as_ref()))?;
                Ok(())
            })?;
            Ok(id)
        })
        .await?
    }, move |result| Msg::HistoryOpened(scan, done, result))
}

fn current(app: &App) -> Option<String> {
    match app.sessions().active() {
        Some(session) => session.summary().and_then(|summary| summary.project.clone()),
        None => app.shell.workspace.project.clone(),
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    use Msg::*;
    match msg {
        Open(project) => return open(app, project),
        RefreshCatalogue => return list(app),
        Listed(request, result) => {
            let Some(queued) = app.projects_mut().catalogue_refresh.finish(request) else { return Task::none() };
            // A queued refresh supersedes this snapshot, including any failure reading it.
            if queued { return list(app) }
            if let Some(projects) = app.report("Can't list projects", result) {
                app.projects_mut().projects = projects;
                let uncached: Vec<String> = app.projects().projects.iter().filter(|p| !app.projects().contexts.contains_key(&p.name)).map(|p| p.name.clone()).collect();
                return Task::batch(uncached.into_iter().map(|p| refresh_context(app, p)));
            }
        }
        Overview(request, project, result) => {
            let Some(queued) = app.projects_mut().overview_refresh.finish(request) else { return Task::none() };
            // Resolve the target again: the user may have selected another page while this ran.
            if queued { return reload_page(app) }
            let Some(page) = app.projects_mut().page.as_mut().filter(|p| p.project == project) else { return Task::none() };
            let overview = match result {
                Ok(overview) => overview,
                Err(error) => {
                    page.overview_error = Some(format!("Can't load project {project}: {error}"));
                    return Task::none();
                }
            };
            let folder = overview.settings.folder.clone().filter(|f| f.is_dir());
            page.overview_error = None;
            page.set_overview(overview, omgui_util::time::now_ms());
            if app.projects().history_folder != folder {
                return scan_history(app, folder);
            }
        }
        Edit(edit) => if let Some(page) = &mut app.projects_mut().page {
            let reveal = matches!(edit, self::Edit::AskDelete(true));
            page.edit(edit);
            if reveal { return operation::snap_to(PAGE_ID, scrollable::RelativeOffset::START) }
        },
        Autosave => return autosave(app),
        SetIncluded { session, included } => {
            let Some(page) = &mut app.projects_mut().page else { return Task::none() };
            if page.set_included(&session, included) {
                let project = page.project.clone();
                return call(app, move |s| s.set_excluded(&session, !included), move |r| Excluded(project, r));
            }
        }
        Excluded(project, result) => {
            if let (Err(error), Some(page)) = (result, app.projects_mut().page.as_mut()) {
                page.error = Some(format!("Can't change the session's context toggle: {error}"));
            }
            return Task::batch([reload_page(app), refresh_context(app, project)]);
        }
        OpenSession(id) if app.projects().page.as_ref().and_then(|p| p.overview.as_ref()).is_some_and(|o| o.sessions.iter().any(|s| s.id == id)) => {
            let closed = shell::close_screen(app, "projects");
            return Task::batch([closed, omgui_ui_core::shell::open_session(app, id)]);
        }
        Context(project, result) => if let Some(context) = app.report(&format!("Can't build the context of project {project}"), result) {
            app.projects_mut().contexts.insert(project, context);
        },
        Rebuild(RebuildOutcome::Rebuilt { .. }) => {
            let projects: Vec<String> = app.projects().contexts.keys().cloned().collect();
            let contexts: Vec<_> = projects.into_iter().map(|p| refresh_context(app, p)).collect();
            return Task::batch(contexts.into_iter().chain([reload_page(app)]));
        }
        Rebuild(RebuildOutcome::Failed { session, error }) => {
            app.notify(format!("Digest of session {session} failed: {error}"));
            return reload_page(app);
        }
        Activate(project) => {
            let cwd = folder(app, &project);
            return omgui_ui_core::shell::activate_project(app, project, cwd);
        }
        Picked(project) => {
            if let Some(session) = app.sessions().active.clone() {
                return move_session(app, session.to_string(), project);
            }
            match project {
                Some(project) => return update(app, Activate(project)),
                None => omgui_ui_core::shell::clear_project(app),
            }
        }
        ChangeFolder => if let Some(page) = &app.projects().page {
            let start = page.overview.as_ref().and_then(|o| o.cwd.as_deref()).map_or_else(|| app.shell.workspace.cwd.clone(), PathBuf::from);
            return choose_folder(start, Some(page.project.clone()));
        },
        ConfirmDelete => {
            let Some(page) = app.projects_mut().page.as_mut().filter(|p| p.confirm_delete) else { return Task::none() };
            page.confirm_delete = false;
            let project = page.project.clone();
            if notes::saving(app, &project) {
                app.notify("Wait for the current project operation to finish");
                return Task::none();
            }
            if !claim(app, &project) {
                return Task::none();
            }
            let name = project.clone();
            return call(app, move |s| s.delete(&name), move |r| Deleted(project, r));
        }
        Deleted(project, result) => {
            app.projects_mut().busy.remove(&project);
            if app.report(&format!("Can't delete project {project}"), result).is_none() {
                return Task::none();
            }
            app.projects_mut().contexts.remove(&project);
            notes::forget(app, &project);
            let mut tasks = Vec::new();
            if app.projects().page.as_ref().is_some_and(|p| p.project == project) {
                app.projects_mut().page = None;
                tasks.push(shell::close_screen(app, "projects"));
            }
            omgui_ui_core::shell::forget_project(app, &project);
            tasks.push(list(app));
            return Task::batch(tasks);
        }
        Form(edit) => if let Some(form) = &mut app.projects_mut().creating { form.edit(edit) },
        ChooseFormFolder => if let Some(form) = &app.projects().creating {
            return choose_folder(PathBuf::from(form.folder.trim()), None);
        },
        Create => {
            let Some(form) = &mut app.projects_mut().creating else { return Task::none() };
            let Some((name, settings)) = form.create() else { return Task::none() };
            if let Some(folder) = settings.folder.as_ref().filter(|f| !f.is_dir()) {
                form.failed(format!("{} isn't a folder", folder.display()));
                return Task::none();
            }
            let project = name.clone();
            return call(app, move |s| s.create(&project, &settings), move |r| Created(name, r));
        }
        CancelForm => {
            app.projects_mut().creating = None;
            if app.projects().page.is_none() {
                return shell::close_screen(app, "projects");
            }
        }
        Created(name, Ok(folder)) => {
            let opened = open_in(app, name, folder);
            return Task::batch([list(app), opened]);
        }
        Created(name, Err(error)) => match &mut app.projects_mut().creating {
            Some(form) => form.failed(error),
            None => app.notify(format!("Can't create project {name}: {error}")),
        },
        FolderChosen(None, Some(folder)) => if let Some(form) = &mut app.projects_mut().creating { form.edit(FormEdit::Folder(folder.display().to_string())) },
        FolderChosen(Some(project), Some(folder)) => {
            if !claim(app, &project) {
                return Task::none();
            }
            let name = project.clone();
            return call(app, move |s| s.set_folder(&name, folder), move |r| FolderSet(project, r));
        }
        FolderSet(project, result) => {
            app.projects_mut().busy.remove(&project);
            let Some(folder) = app.report(&format!("Can't change the folder of {project}"), result) else { return Task::none() };
            let activated = if app.shell.workspace.project.as_deref() == Some(project.as_str()) { omgui_ui_core::shell::activate_project(app, project.clone(), Some(folder)) } else { Task::none() };
            if shown(app) == Some(project.as_str()) {
                set_history(app, None, None);
            }
            return Task::batch([activated, list(app), reload_page(app)]);
        }
        Renamed(from, to, result) => return renamed(app, from, to, result),
        Moved(result) => if app.report("Can't move the session", result).is_some() { return list(app) },
        HistoryLoaded(scan, result) if scan == app.projects().history_scan && app.projects().page.is_some() => {
            let folder = app.projects_mut().history_folder.take();
            set_history(app, folder, Some(result.map(Some)));
        }
        OpenHistory(id) => return open_history(app, &id),
        HistoryOpened(scan, project, result) => {
            app.projects_mut().busy.remove(&project);
            let Some(id) = app.report("Can't open OMP terminal session", result) else { return Task::none() };
            let mut tasks = Vec::new();
            if scan == app.projects().history_scan && shown(app).is_some() {
                tasks.push(shell::close_screen(app, "projects"));
                tasks.push(omgui_ui_core::shell::open_session(app, id));
            }
            tasks.extend([rescan_history(app), list(app)]);
            return Task::batch(tasks);
        }
        ConfirmDeleteHistory => {
            let Some(id) = app.projects_mut().page.as_mut().and_then(|p| p.confirm_delete_history.take()) else { return Task::none() };
            let Some((project, folder, row)) = claim_row(app, &id) else { return Task::none() };
            let backend = app.services.models.clone();
            return perform(async move {
                let files = backend.files().await?;
                tokio::task::spawn_blocking(move || delete_project_session(&files.agent_dir, &folder, &row.id)).await?
            }, move |result| HistoryDeleted(project, result));
        }
        HistoryDeleted(project, result) => {
            app.projects_mut().busy.remove(&project);
            let _ = app.report("Can't delete OMP terminal session", result);
            return rescan_history(app);
        }
        OpenSession(_) | Rebuild(RebuildOutcome::Skipped { .. }) | FolderChosen(_, None) | HistoryLoaded(..) => {}
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let notify = |app: &App, session: &SessionId| {
        if let Some(s) = &app.projects().service {
            s.notify(session.as_str());
        }
    };
    match change {
        Change::TurnEnded { session, .. } => {
            notify(app, session);
            Task::batch([list(app), reload_page(app)])
        }
        Change::Compaction { session, .. } => {
            notify(app, session);
            Task::none()
        }
        Change::Activated(_) | Change::Closed(_) => list(app),
        Change::Patch(_, patch) if matches!(&patch.op, Op::Set { name, value } if name == attr::PROJECT
            && !value.as_ref().and_then(omgui_core::Value::as_str).is_some_and(|p| app.shell.sidebar.renaming_project(p))) => list(app),
        _ => Task::none(),
    }
}

pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if target.resume {
        return;
    }
    if let Some((project, cwd)) = &app.projects().new_chat {
        config.project = Some(project.clone());
        if let Some(cwd) = cwd {
            config.cwd.clone_from(cwd);
        }
    }
    let Some(context) = config.project.as_deref().and_then(|project| app.projects().contexts.get(project)).and_then(Option::as_deref) else { return };
    config.context = Some(match config.context.take() {
        Some(other) => format!("{other}\n\n{context}"),
        None => context.to_owned(),
    });
}

pub fn host_tools(app: &App, _base: &SessionConfig, target: &Target<'_>) -> Vec<ToolSpec> {
    if target.capabilities.host_tools { app.projects().tools.clone() } else { Vec::new() }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    if app.projects().service.is_none() {
        return Subscription::none();
    }
    let outcomes = Arc::clone(&app.projects().outcomes);
    let open = move || outcomes.locked().take().unwrap_or_else(|| tokio::sync::mpsc::unbounded_channel().1);
    let rebuilds = watch(PtrKey(&app.projects().outcomes), open, |outcome| Some(own(Msg::Rebuild(outcome))));
    let pending = app.projects().page.as_ref().is_some_and(|page| page.edited.is_some());
    let autosave = pending.then(|| iced::time::every(AUTOSAVE_TICK).map(|_| own(Msg::Autosave)));
    Subscription::batch([Some(rebuilds), autosave].into_iter().flatten())
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let s = &app.projects();
    match (&s.creating, &s.page) {
        (Some(form), _) => form.view(),
        (None, Some(page)) => page.view(s.history.as_ref(), s.busy.contains(&page.project)),
        (None, None) => {
            let new = Message::Shell(shell::Msg::Sidebar(sidebar::Msg::NewProject));
            let rows = s.projects.iter().map(|p| omgui_ui_kit::widgets::menu_row(Some(Icon::Folder), p.name.as_str(), false, Message::Shell(shell::Msg::Sidebar(sidebar::Msg::OpenProject(p.name.clone())))));
            scroll(column![omgui_ui_kit::widgets::section_header("Projects", [action("New project", ButtonKind::Secondary, Some(new)).into()])]
                .extend(rows).spacing(sp(SpaceRole::S)))
        }
    }
}

pub fn chip(app: &App) -> Option<Element<'_, Message>> {
    let current = current(app);
    let none = Choice { label: NO_PROJECT.to_owned(), detail: None, current: current.is_none(), on: Some(own(Msg::Picked(None))) };
    let rows = names(app).into_iter().map(|name| Choice { current: current.as_deref() == Some(name.as_str()), on: Some(own(Msg::Picked(Some(name.clone())))), label: name, detail: None });
    let label = current.clone().unwrap_or_else(|| NO_PROJECT.to_owned());
    Some(picker(app, "project", Icon::Files, label, true, false, std::iter::once(none).chain(rows).collect()))
}

#[derive(Clone, Debug)]
pub enum Edit {
    Instructions(text_editor::Action),
    DigestModel(String),
    Jam(jams::Edit),
    PinPath(String),
    PinNote(String),
    AddPin,
    RemovePin(usize),
    AskDelete(bool),
    AskDeleteHistory(Option<String>),
}

#[derive(Debug, Default)]
struct Page {
    project: String,
    overview: Option<ProjectOverview>,
    now: i64,
    instructions: text_editor::Content,
    pinned: Vec<PinnedFile>,
    digest_model: String,
    jam: jams::Draft,
    new_pin: (String, String),
    /// When the draft last changed and has not been written yet.
    edited: Option<Instant>,
    error: Option<String>,
    overview_error: Option<String>,
    confirm_delete: bool,
    confirm_delete_history: Option<String>,
}

impl Page {
    pub fn new(project: String) -> Self { Self { project, ..Self::default() } }

    fn set_overview(&mut self, overview: ProjectOverview, now: i64) {
        // Rebuilding the editor drops the caret, so only do it when the stored settings changed.
        let keep = self.is_dirty() || self.overview.as_ref().is_some_and(|o| o.settings == overview.settings);
        (self.overview, self.now) = (Some(overview), now);
        if !keep { self.reset() }
    }

    /// Takes in the result of writing [`Page::save`]'s draft; a failed write stays pending and retries.
    pub fn saved(&mut self, result: Answer<ProjectSettings>) {
        match result {
            Ok(settings) => {
                self.error = None;
                self.jam = Default::default();
                if let Some(o) = &mut self.overview { o.settings = settings; }
            }
            Err(error) => (self.error, self.edited) = (Some(error), Some(Instant::now())),
        }
    }

    pub fn model(&self) -> Option<&str> { Some(self.digest_model.trim()).filter(|m| !m.is_empty()) }

    pub fn is_dirty(&self) -> bool {
        self.overview.as_ref().is_some_and(|o| {
            let s = &o.settings;
            s.instructions != self.instructions.text().trim_end() || s.pinned != self.pinned || s.digest_model.as_deref() != self.model() || self.jam.is_dirty()
        })
    }

    pub fn reset(&mut self) {
        if let Some(o) = &self.overview {
            self.instructions = text_editor::Content::with_text(&o.settings.instructions);
            self.pinned.clone_from(&o.settings.pinned);
            self.digest_model = o.settings.digest_model.clone().unwrap_or_default();
            self.jam = Default::default();
        }
    }

    pub fn edit(&mut self, edit: Edit) {
        if matches!(edit, Edit::Instructions(_) | Edit::DigestModel(_) | Edit::Jam(_) | Edit::AddPin | Edit::RemovePin(_)) {
            self.edited = Some(Instant::now());
        }
        match edit {
            Edit::Instructions(action) => self.instructions.perform(action),
            Edit::DigestModel(model) => self.digest_model = model,
            Edit::Jam(edit) => if let Some(o) = self.overview.as_ref() {
                self.jam.edit(edit, o.settings.jam.graph_dirs.as_deref().unwrap_or_default());
            },
            Edit::PinPath(path) => self.new_pin.0 = path,
            Edit::PinNote(note) => self.new_pin.1 = note,
            Edit::AddPin => {
                let (path, note) = (self.new_pin.0.trim(), self.new_pin.1.trim());
                if !path.is_empty() && !self.pinned.iter().any(|p| p.path == path) {
                    self.pinned.push(PinnedFile { path: path.to_owned(), note: (!note.is_empty()).then(|| note.to_owned()) });
                    self.new_pin = Default::default();
                }
            }
            Edit::RemovePin(i) if i < self.pinned.len() => drop(self.pinned.remove(i)),
            Edit::RemovePin(_) => {}
            Edit::AskDelete(ask) => self.confirm_delete = ask,
            Edit::AskDeleteHistory(id) => self.confirm_delete_history = id,
        }
    }

    /// The draft to write, or `None` when there are no unsaved edits.
    pub fn save(&mut self) -> Option<ProjectSettings> {
        self.edited = None;
        if !self.is_dirty() { return None }
        let current = &self.overview.as_ref()?.settings;
        let jam = match self.jam.overrides(&current.jam) {
            Ok(jam) => jam,
            Err(error) => {
                self.error = Some(error);
                return None;
            }
        };
        let settings = ProjectSettings {
            instructions: self.instructions.text().trim_end().to_owned(),
            pinned: self.pinned.clone(),
            digest_model: self.model().map(str::to_owned),
            jam,
            ..ProjectSettings::default()
        };
        Some(settings)
    }

    pub fn set_included(&mut self, session: &str, included: bool) -> bool {
        let Some(row) = self.overview.as_mut().and_then(|o| o.sessions.iter_mut().find(|s| s.id == session && s.excluded == included)) else { return false };
        row.excluded = !included;
        true
    }

    fn error(&self) -> Option<&str> { self.error.as_deref().or(self.overview_error.as_deref()) }

    pub fn view<'a>(&'a self, history: Option<&'a Listing>, busy: bool) -> Element<'a, Message> {
        let sessions = self.overview.as_ref().map(|o| o.sessions.len());
        let confirm = self.confirm_delete.then(|| container(self.delete_view(sessions)).padding(sp(SpaceRole::M)).style(style::container(Surface::Card)));
        let body: Element<'_, Message> = match &self.overview {
            None => {
                let status = match self.error() {
                    Some(error) => label(error, TextRole::Label, Tone::Danger),
                    None => label("Loading project…", TextRole::Label, Tone::Muted),
                };
                status.into()
            }
            Some(o) => {
                column![self.settings_view(o), sessions_view(&o.sessions, self.now), (!self.confirm_delete).then(|| self.delete_view(sessions))].spacing(sp(SpaceRole::Xl)).into()
            }
        };
        let history = history.map(|listing| self.history_view(listing, busy));
        let content = container(column![self.header(), confirm, history, body].spacing(sp(SpaceRole::Xl)).max_width(width(LayoutRole::ContentWidth))).center_x(Fill);
        scrollable(container(content).padding(sp(SpaceRole::M)).width(Fill)).id(PAGE_ID).style(style::scrollbar).height(Fill).into()
    }

    pub fn history_view<'a>(&'a self, listing: &'a Listing, busy: bool) -> Element<'a, Message> {
        let hint = label("Open a terminal conversation to import it into this project.", TextRole::Label, Tone::Muted);
        let content: Element<'a, Message> = match listing {
            Ok(None) => label("Loading terminal history…", TextRole::Label, Tone::Muted).into(),
            Err(error) => label(error.as_str(), TextRole::Label, Tone::Danger).into(),
            Ok(Some(rows)) if rows.is_empty() => label("No saved terminal conversations.", TextRole::Label, Tone::Muted).into(),
            Ok(Some(rows)) => {
                let rows = rows.iter().map(|r| {
                    let body = column![label(r.title.as_str(), TextRole::Body, Tone::Normal), label(ago(self.now, r.modified), TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::Xs)).width(Fill);
                    if self.confirm_delete_history.as_deref() == Some(r.id.as_str()) {
                        let actions = confirm("Delete this terminal conversation?", "Delete", "Cancel", (!busy).then_some(own(Msg::ConfirmDeleteHistory)), own(Msg::Edit(Edit::AskDeleteHistory(None))));
                        return container(column![body, actions].spacing(sp(SpaceRole::S))).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill).into();
                    }
                    let delete = action("Delete", ButtonKind::Ghost, (!busy).then(|| own(Msg::Edit(Edit::AskDeleteHistory(Some(r.id.clone()))))));
                    button(row![body, delete].spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill)
                        .style(style::button(ButtonKind::Row { selected: false }))
                        .on_press_maybe((!busy).then(|| own(Msg::OpenHistory(r.id.clone())))).into()
                });
                container(Column::with_children(rows)).style(style::container(Surface::Card)).into()
            }
        };
        section(None, "OMP terminal history", column![hint, content].spacing(sp(SpaceRole::S)))
    }

    pub fn delete_view(&self, sessions: Option<usize>) -> Element<'_, Message> {
        let kept = match sessions {
            None | Some(0) => "Its instructions, notes and pins are removed.".to_owned(),
            Some(1) => "Its instructions, notes and pins are removed. Its session is kept, in no project.".to_owned(),
            Some(n) => format!("Its instructions, notes and pins are removed. Its {n} sessions are kept, in no project."),
        };
        let actions = if self.confirm_delete {
            confirm(format!("Delete {}?", self.project), "Delete", "Cancel", Some(own(Msg::ConfirmDelete)), own(Msg::Edit(Edit::AskDelete(false))))
        } else {
            row![Space::new().width(Fill), action("Delete project", ButtonKind::Secondary, Some(own(Msg::Edit(Edit::AskDelete(true)))))].into()
        };
        section(None, "Delete project", column![label(kept, TextRole::Label, Tone::Muted), actions].spacing(sp(SpaceRole::S)))
    }

    pub fn header(&self) -> Element<'_, Message> {
        let details = self.overview.as_ref().map(|o| {
            let count = if o.sessions.len() == 1 { "1 session".to_owned() } else { format!("{} sessions", o.sessions.len()) };
            let folder = action(if o.cwd.is_some() { "Change folder…" } else { "Set folder…" }, ButtonKind::Ghost, Some(own(Msg::ChangeFolder)));
            row![label(format!("{}  ·  {count}", o.cwd.as_deref().unwrap_or("No folder")), TextRole::Caption, Tone::Muted), folder].spacing(sp(SpaceRole::S)).align_y(Alignment::Center)
        });
        let title = row![tinted(Icon::Folder, TextRole::Title, Tone::Normal), label(&self.project, TextRole::Title, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let new_chat = button(row![tinted(Icon::Plus, TextRole::Body, Tone::Normal), label("New chat", TextRole::Body, Tone::Normal)].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center));
        let new_chat = new_chat.padding([sp(SpaceRole::Xs), sp(SpaceRole::M)]).style(style::button(ButtonKind::Secondary)).on_press(sidebar_new_chat(&self.project));
        row![column![title, details].spacing(sp(SpaceRole::Xs)), Space::new().width(Fill), new_chat].align_y(Alignment::Center).into()
    }

    fn settings_view<'a>(&'a self, overview: &'a ProjectOverview) -> Element<'a, Message> {
        let hint = |s| label(s, TextRole::Label, Tone::Muted);
        let instructions = column![hint("Given to every chat in this project, like a CLAUDE.md for the whole project."), editor(&self.instructions, "Conventions, constraints, where things live…", Some(|a| own(Msg::Edit(Edit::Instructions(a)))))];
        let pin_label = |p: &PinnedFile| p.note.as_ref().map_or_else(|| p.path.clone(), |n| format!("{}  ·  {n}", p.path));
        let pins = list_editor(&self.pinned, pin_label, |i| own(Msg::Edit(Edit::RemovePin(i))), None, &self.new_pin.0, |p| own(Msg::Edit(Edit::PinPath(p))), own(Msg::Edit(Edit::AddPin)));
        let note = field("Why it matters (optional)", &self.new_pin.1, |n| own(Msg::Edit(Edit::PinNote(n)))).on_submit(own(Msg::Edit(Edit::AddPin)));
        let empty = self.pinned.is_empty().then(|| hint("No pinned files. Type the path of a file every chat should know about."));
        let digest = column![hint("Model or role that writes session digests. Empty uses omp's smol role."), field("@smol", &self.digest_model, |m| own(Msg::Edit(Edit::DigestModel(m)))).width(width(LayoutRole::LabelColumn) * 2.0)];
        let (jam_fields, _) = jams::view_overrides(&self.jam, &overview.settings.jam, "Use app setting", true, |edit| own(Msg::Edit(Edit::Jam(edit))));
        let jams = column![
            hint("Overrides for new runs in this project. Leave a field blank to use the app setting."),
            jam_fields,
        ].spacing(sp(SpaceRole::M));
        let status = match self.error() {
            Some(error) => label(error, TextRole::Caption, Tone::Danger),
            None if self.is_dirty() => label("Saving…", TextRole::Caption, Tone::Muted),
            None => label("All changes saved", TextRole::Caption, Tone::Muted),
        };
        let gap = sp(SpaceRole::S);
        column![section(None, "Shared instructions", instructions.spacing(gap)), section(None, "Pinned files", column![empty, pins, note].spacing(gap)), section(None, "Digest model", digest.spacing(gap)), section(None, "Jams", jams), status].spacing(sp(SpaceRole::L)).into()
    }
}

fn sidebar_new_chat(project: &str) -> Message { Message::Shell(shell::Msg::Sidebar(sidebar::Msg::NewChatIn(project.to_owned()))) }

fn sessions_view(sessions: &[SessionRow], now: i64) -> Element<'_, Message> {
    let hint = label("Each session's digest is shared with new chats in this project. Turn a session off to keep it out.", TextRole::Label, Tone::Muted);
    let rows: Element<'_, Message> = if sessions.is_empty() {
        label("No sessions in this project yet.", TextRole::Label, Tone::Muted).into()
    } else {
        container(Column::with_children(sessions.iter().map(|s| session_row(s, now)))).style(style::container(Surface::Card)).into()
    };
    section(None, "Sessions", column![hint, rows].spacing(sp(SpaceRole::S)))
}

fn session_row(s: &SessionRow, now: i64) -> Element<'_, Message> {
    let title = s.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("Untitled session");
    let turns = if s.turns == 1 { "1 turn".to_owned() } else { format!("{} turns", s.turns) };
    let meta: Vec<String> = s.harness.clone().into_iter().chain([turns, ago(now, s.last_active)]).collect();
    let (state, tone) = match (s.excluded, s.digest_state, &s.digest_model) {
        (true, _, _) => ("not in context".to_owned(), Tone::Muted),
        (false, DigestState::Fresh, Some(model)) => (format!("digest by {model}"), Tone::Muted),
        (false, DigestState::Fresh, None) => ("digest up to date".to_owned(), Tone::Muted),
        (false, DigestState::Stale, _) => ("digest out of date".to_owned(), Tone::Warn),
        (false, DigestState::Missing, _) => ("no digest yet".to_owned(), Tone::Muted),
    };
    let meta = row![label(meta.join("  ·  "), TextRole::Caption, Tone::Muted), label("  ·  ", TextRole::Caption, Tone::Muted), label(state, TextRole::Caption, tone)];
    let digest = s.digest.iter().flat_map(|d| std::iter::once(label(d.summary.as_str(), TextRole::Label, Tone::Muted)).chain(d.decisions.iter().take(SHOWN_DECISIONS).map(|x| label(format!("• {x}"), TextRole::Caption, Tone::Muted))));
    let body = column![label(title, TextRole::Body, Tone::Normal), meta].extend(digest.map(Into::into)).spacing(sp(SpaceRole::Xs)).width(Fill);
    let session = s.id.clone();
    let include = check(!s.excluded, "In context", move |included| own(Msg::SetIncluded { session: session.clone(), included }));
    button(row![body, include].spacing(sp(SpaceRole::M)).align_y(Alignment::Center)).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).width(Fill).style(style::button(ButtonKind::Row { selected: false })).on_press(own(Msg::OpenSession(s.id.clone()))).into()
}

#[derive(Clone, Debug)]
pub enum FormEdit {
    Name(String),
    Folder(String),
    Instructions(text_editor::Action),
}

#[derive(Debug)]
struct NewProject {
    name: String,
    folder: String,
    instructions: text_editor::Content,
    creating: bool,
    error: Option<String>,
}

impl NewProject {
    fn new(folder: String) -> Self { Self { name: String::new(), folder, instructions: text_editor::Content::new(), creating: false, error: None } }

    fn edit(&mut self, edit: FormEdit) {
        match edit {
            FormEdit::Name(name) => self.name = name,
            FormEdit::Folder(folder) => (self.folder, self.error) = (folder, None),
            FormEdit::Instructions(action) => self.instructions.perform(action),
        }
    }

    fn failed(&mut self, error: String) { (self.creating, self.error) = (false, Some(error)) }

    fn can_create(&self) -> bool { !self.creating && !self.name.trim().is_empty() && !self.folder.trim().is_empty() }

    fn create(&mut self) -> Option<(String, ProjectSettings)> {
        if !self.can_create() {
            return None;
        }
        (self.creating, self.error) = (true, None);
        let settings = ProjectSettings { instructions: self.instructions.text().trim_end().to_owned(), folder: Some(PathBuf::from(self.folder.trim())), ..ProjectSettings::default() };
        Some((self.name.trim().to_owned(), settings))
    }

    fn view(&self) -> Element<'_, Message> {
        let title = row![tinted(Icon::Folder, TextRole::Title, Tone::Normal), label("New project", TextRole::Title, Tone::Normal)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let create = self.can_create().then_some(own(Msg::Create));
        let hint = |s| label(s, TextRole::Label, Tone::Muted);
        let form = |e: FormEdit| own(Msg::Form(e));
        let name = field("Launch plan", &self.name, move |n| form(FormEdit::Name(n))).id(NAME_ID).on_submit_maybe(create.clone());
        let folder = row![field("/path/to/folder", &self.folder, move |f| form(FormEdit::Folder(f))), action("Choose…", ButtonKind::Secondary, Some(own(Msg::ChooseFormFolder)))];
        let folder = column![hint("New chats in this project start here. Its .omgui folder links to every folder the project's chats run in."), folder.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)];
        let editor = editor(&self.instructions, "Conventions, constraints, where things live…", Some(move |a| form(FormEdit::Instructions(a))));
        let instructions = column![hint("Optional. Given to every chat in this project, like a CLAUDE.md for the whole project."), editor];
        let error = self.error.as_deref().map(|e| label(e, TextRole::Caption, Tone::Danger));
        let actions = row![error, Space::new().width(Fill), action("Cancel", ButtonKind::Ghost, Some(own(Msg::CancelForm))), action(if self.creating { "Creating…" } else { "Create project" }, ButtonKind::Primary, create)];
        let gap = sp(SpaceRole::S);
        let content = column![title, section(None, "Name", name), section(None, "Folder", folder.spacing(gap)), section(None, "Shared instructions", instructions.spacing(gap)), actions.spacing(gap).align_y(Alignment::Center)];
        scroll(container(content.spacing(sp(SpaceRole::L)).max_width(width(LayoutRole::ContentWidth))).center_x(Fill))
    }
}
