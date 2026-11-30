//! Projects: groups of sessions, each optionally with a folder its new chats start in. Creates, moves sessions
//! between, re-folders and deletes projects; runs the project page (with the folder's OMP terminal history), digest
//! rebuilds, the context new chats receive and the `project_search` / `project_read` tools.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use iced::{Element, Subscription, Task};
use loa_contracts::harness::SessionConfig;
use loa_contracts::tools::ToolSpec;
use loa_core::{Draft, NodeId, attr};
use loa_harness::omp::HARNESS;
use loa_harness::omp::history::{ProjectSession, delete_project_session, project_history, project_session};
use loa_harness::omp::native::{self, X_SESSION_FILE};
use loa_projects::{FileSettingsStore, LiveSessions, ProjectService, ProjectSummary, RebuildOutcome};
use loa_settings::projects::{Ideas, ProjectOverview, ProjectSettings};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::area::{Area, AreaCommand, Ctx, Listed, Request, Target, perform};
use crate::runtime::session::SessionEvent;
use crate::settings::projects::{Edit, FormEdit, NAME_ID, NewProject, Page};
use crate::watch::{PtrKey, watch};

#[cfg(test)]
mod tests;

/// Palette command id prefixes that open a project and toggle its sidebar pin, followed by its name.
const OPEN_COMMAND: &str = "open:";
const PIN_COMMAND: &str = "pin:";

type Answer<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub enum Message {
    /// The user picked this project in the sidebar or the palette.
    Open(String),
    Listed(Answer<Vec<ProjectSummary>>),
    Overview(u64, String, Answer<ProjectOverview>),
    Edit(Edit),
    Save,
    Saved(String, Answer<(ProjectSettings, SavedIdeas)>),
    ReloadIdeas,
    SetIncluded { session: String, included: bool },
    Excluded(String, Answer<bool>),
    OpenSession(String),
    Context(String, Answer<Option<String>>),
    Rebuild(RebuildOutcome),
    /// Make this project the active one without showing its page.
    Activate(String),
    /// A new chat in the shown project, in its folder.
    NewChat,
    /// A new chat in this project, in its folder: the `+` on its row.
    NewChatIn(String),
    ChangeFolder,
    /// Show the project's page asking to confirm its deletion.
    AskDelete(String),
    ConfirmDelete,
    Deleted(String, Answer<usize>),
    New,
    Form(FormEdit),
    ChooseFormFolder,
    Create,
    CancelForm,
    Created(String, Answer<Option<PathBuf>>),
    FolderChosen(Pick, Answer<Option<PathBuf>>),
    FolderSet(String, Answer<PathBuf>),
    /// Move a session to a project, or out of every project with `None`.
    Move { session: String, project: Option<String> },
    Moved(Answer<()>),
    HistoryLoaded(u64, Answer<Vec<ProjectSession>>),
    OpenHistory(String),
    ConfirmDeleteHistory,
    HistoryOpened(u64, Answer<String>),
    HistoryDeleted(Answer<()>),
}

/// What a folder dialog picks for.
#[derive(Clone, Debug)]
pub enum Pick {
    Form,
    Project(String),
}

/// Whether a settings save also stored the edited notes.
#[derive(Clone, Debug)]
pub enum SavedIdeas {
    Stored(Option<Ideas>),
    ChangedOnDisk,
}

/// What the page's terminal history section lists: loading (`Ok(None)`), the rows, or why they can't be listed.
pub type Listing = Answer<Option<Vec<ProjectSession>>>;

/// The shown project's terminal history and the project operations in flight.
#[derive(Default)]
pub struct History {
    scan: u64,
    folder: Option<PathBuf>,
    /// `None` while hidden (no folder).
    pub listing: Option<Listing>,
    /// The project whose history row is being opened or deleted; one row at a time.
    pub busy: Option<String>,
    /// Projects whose folder change or deletion runs.
    changing: HashSet<String>,
}

impl History {
    fn row(&self, id: &str) -> Option<&ProjectSession> {
        match &self.listing {
            Some(Ok(Some(rows))) => rows.iter().find(|row| row.id == id),
            _ => None,
        }
    }
}

pub struct State {
    service: ProjectService,
    sessions: LiveSessions,
    history: History,
    tools: Vec<ToolSpec>,
    /// The rebuild driver's outcomes, until the subscription takes them.
    outcomes: Arc<Mutex<Option<UnboundedReceiver<RebuildOutcome>>>>,
    projects: Vec<ProjectSummary>,
    page: Option<Page>,
    overview_request: Cell<u64>,
    /// The New project form, drawn instead of the page while open.
    creating: Option<NewProject>,
    contexts: HashMap<String, Option<String>>,
    /// The project and folder the next new session starts in, taken by its `contribute`.
    new_chat: Mutex<Option<(String, Option<PathBuf>)>>,
    boot_runtime: Option<tokio::runtime::Runtime>,
}

fn note(ctx: &mut Ctx, text: impl Into<String>) -> Task<Message> {
    ctx.notify(text);
    Task::none()
}

impl State {
    /// The project whose page this area shows, if any.
    pub(crate) fn shown(&self) -> Option<&str> { self.page.as_ref().filter(|_| self.creating.is_none()).map(|page| page.project.as_str()) }

    /// The cached context new chats in `project` receive.
    fn context(&self, project: &str) -> Option<&str> { self.contexts.get(project).and_then(Option::as_deref) }

    /// Runs `work` on the service off the UI thread and hands its result to `done`.
    fn call<T: Send + 'static>(&self, work: impl FnOnce(&ProjectService) -> Result<T> + Send + 'static, done: impl FnOnce(Answer<T>) -> Message + Send + 'static) -> Task<Message> {
        let service = self.service.clone();
        perform(async move { service.run(work).await }, done)
    }

    fn list(&self) -> Task<Message> { self.call(|s| s.projects(), Message::Listed) }

    fn load_overview(&self, project: String) -> Task<Message> {
        let (request, name) = (self.overview_request.get() + 1, project.clone());
        self.overview_request.set(request);
        self.call(move |s| s.overview(&name), move |result| Message::Overview(request, project, result))
    }

    fn refresh_context(&self, project: String) -> Task<Message> {
        let name = project.clone();
        self.call(move |s| s.context(&name, None, ""), move |result| Message::Context(project, result))
    }

    fn reload_page(&self) -> Task<Message> { self.page.as_ref().map_or_else(Task::none, |page| self.load_overview(page.project.clone())) }

    /// The folder of `project` when it still exists.
    fn folder(&self, project: &str) -> Option<PathBuf> {
        self.projects.iter().find(|summary| summary.name == project).and_then(|summary| summary.cwd.as_deref()).map(PathBuf::from).filter(|folder| folder.is_dir())
    }

    /// Puts the project names and the current project (the shown session's, else the active one) into the composer chip.
    fn sync_chip(&self, ctx: &mut Ctx) {
        let current = match ctx.runtime.sessions().active() {
            Some(session) => session.summary().and_then(|summary| summary.project.clone()),
            None => ctx.runtime.project().map(str::to_owned),
        };
        ctx.composer.set_projects(self.names(), current);
    }

    fn names(&self) -> Vec<String> { self.projects.iter().map(|project| project.name.clone()).collect() }

    /// Makes `project` active, with `folder`, and shows its page.
    fn open(&mut self, project: String, folder: Option<PathBuf>, ctx: &mut Ctx) -> Task<Message> {
        ctx.request(Request::ActivateProject { project: project.clone(), cwd: folder });
        self.show(project, ctx)
    }

    /// Shows `project`'s page without making it the active project.
    fn show(&mut self, project: String, ctx: &mut Ctx) -> Task<Message> {
        self.creating = None;
        if self.page.as_ref().is_none_or(|page| page.project != project) {
            self.page = Some(Page::new(project.clone()));
        }
        ctx.show_screen(Self::ID);
        self.set_history(None, None);
        Task::batch([self.load_overview(project.clone()), self.refresh_context(project)])
    }

    /// The desktop's folder dialog, starting at `start`, answering for `pick`.
    fn choose_folder(start: PathBuf, pick: Pick) -> Task<Message> {
        Task::perform(crate::app::workspace::pick_folder(start), move |result| Message::FolderChosen(pick.clone(), result))
    }

    fn new_chat(&mut self, project: String, cwd: Option<PathBuf>, ctx: &mut Ctx) -> Task<Message> {
        *self.new_chat.locked() = Some((project, cwd));
        ctx.request(Request::NewSession);
        Task::none()
    }

    fn save(&mut self) -> Task<Message> {
        let Some(page) = self.page.as_mut() else { return Task::none() };
        let Some((settings, ideas)) = page.save() else { return Task::none() };
        let (project, name) = (page.project.clone(), page.project.clone());
        self.call(move |s| {
            let (text, seen) = ideas.map_or((None, None), |(text, file)| (Some(text), Some(file)));
            let result = s.save_settings(&name, &settings, seen.zip(text.as_deref()));
            let saved = match (result, text) {
                (Ok(Some(file)), Some(text)) => SavedIdeas::Stored(Some(Ideas { text, file })),
                (Ok(None), Some(_)) => SavedIdeas::ChangedOnDisk,
                (Err(error), _) if error.code == Errc::Conflict => SavedIdeas::ChangedOnDisk,
                (Ok(_), None) => SavedIdeas::Stored(None),
                (Err(error), _) => return Err(error),
            };
            Ok((settings, saved))
        }, move |result| Message::Saved(project, result))
    }

    /// Shows `listing` for `folder`'s history, starting a new scan; a pending delete question goes with its row.
    fn set_history(&mut self, folder: Option<PathBuf>, listing: Option<Listing>) {
        self.history.scan += 1;
        (self.history.folder, self.history.listing) = (folder, listing);
        if let Some(page) = &mut self.page
            && !matches!(self.history.listing, Some(Ok(None)))
            && page.confirm_delete_history.as_deref().is_some_and(|id| self.history.row(id).is_none())
        {
            page.confirm_delete_history = None;
        }
    }

    fn scan_history(&mut self, folder: Option<PathBuf>, ctx: &Ctx) -> Task<Message> {
        self.set_history(folder.clone(), folder.as_ref().map(|_| Ok(None)));
        let Some(folder) = folder else { return Task::none() };
        let (scan, backend, sessions) = (self.history.scan, ctx.backends.models.clone(), self.sessions.clone());
        let list = async move {
            let files = backend.files().await?;
            let mut rows = tokio::task::spawn_blocking(move || project_history(&files.agent_dir, &folder)).await??;
            if !rows.is_empty() {
                let imported = sessions.native_sessions(HARNESS).await?;
                rows.retain(|row| !imported.contains_key(&row.id));
            }
            Ok::<_, Error>(rows)
        };
        perform(list, move |result| Message::HistoryLoaded(scan, result))
    }

    /// Lists the history again unless the user left this area's screen.
    fn rescan_history(&mut self, ctx: &Ctx) -> Task<Message> {
        if self.page.is_some() && ctx.screen() == Some(Self::ID) { self.scan_history(self.history.folder.clone(), ctx) } else { Task::none() }
    }

    /// Claims the history for one operation on the shown project's listed row `id`: its project, folder and row.
    fn claim_row(&mut self, id: &str, ctx: &mut Ctx) -> Option<(String, PathBuf, ProjectSession)> {
        if self.history.busy.is_some() || self.creating.is_some() || ctx.screen() != Some(Self::ID) {
            return None;
        }
        let project = self.page.as_ref()?.project.clone();
        let (folder, row) = (self.history.folder.clone()?, self.history.row(id)?.clone());
        if self.history.changing.contains(&project) {
            ctx.notify("Wait for the current project operation to finish");
            return None;
        }
        self.history.busy = Some(project.clone());
        Some((project, folder, row))
    }

    /// Imports the listed conversation `id` into the shown project (once) and opens it.
    fn open_history(&mut self, id: &str, ctx: &mut Ctx) -> Task<Message> {
        let Some((project, folder, row)) = self.claim_row(id, ctx) else { return Task::none() };
        let (scan, sessions, library, owner) = (self.history.scan, self.sessions.clone(), Arc::clone(ctx.runtime.library()), ctx.services.node.key.clone());
        let import = async move {
            if let Some(id) = sessions.native_sessions(HARNESS).await?.remove(&row.id) {
                return Ok(id);
            }
            tokio::task::spawn_blocking(move || -> Result<String> {
                let cwd = loa_util::fs::canonicalize(&folder)?;
                let id = crate::runtime::session::new_session_id();
                library.import_staged(&id, &owner, &project, |staged, target, sink| {
                    let name = "terminal-history.jsonl";
                    let copy = staged.join(name);
                    copy_session(&row.path, &copy)?;
                    if !project_session(&copy, &cwd)?.is_some_and(|session| session.id == row.id) {
                        return fail(Errc::Conflict, "The terminal session changed since this project was opened");
                    }
                    native::import(&copy, sink, &owner)?;
                    // The OMP importer inserts the session root first.
                    sink.commit(Draft::set(NodeId(1), X_SESSION_FILE, target.join(name).to_string_lossy().as_ref()))?;
                    sink.commit(Draft::set(NodeId(1), attr::CWD, cwd.to_string_lossy().as_ref()))?;
                    Ok(())
                })?;
                Ok(id)
            })
            .await?
        };
        perform(import, move |result| Message::HistoryOpened(scan, result))
    }
}

/// Copies an omp session file to a new file only this user can read.
fn copy_session(source: &Path, target: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(source)?;
    let mut options = std::fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut output = options.open(target)?;
    std::io::copy(&mut source, &mut output)?;
    output.sync_all()
}

impl Area for State {
    const ID: &'static str = "projects";
    const COMMANDS: &'static [AreaCommand<Self>] = &[AreaCommand::<Self>::new("projects.", "", "Projects", |state, arg, ctx| {
        if let Some(project) = arg.strip_prefix(PIN_COMMAND) {
            let toggle = crate::shell::sidebar::Message::ToggleProjectPin(project.to_owned());
            ctx.request(Request::Forward(Box::new(crate::app::Message::Shell(crate::shell::Message::Sidebar(toggle)))));
            return Task::none();
        }
        match arg.strip_prefix(OPEN_COMMAND) {
            Some(project) => state.update(Message::Open(project.to_owned()), ctx),
            None => note(ctx, format!("Unknown command projects.{arg}")),
        }
    })
    .listed(Listed::Each(|state, ctx| {
        let pinned = ctx.shell.sidebar().pinned_projects();
        let rows = state.names().into_iter().flat_map(|name| {
            let verb = if pinned.contains(&name) { "Unpin" } else { "Pin" };
            [(format!("{OPEN_COMMAND}{name}"), format!("Open project: {name}")), (format!("{PIN_COMMAND}{name}"), format!("{verb} project: {name}"))]
        });
        rows.collect()
    }))];

    type Message = Message;

    /// The projects of this node, digests built by the app's summarizer.
    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let library = ctx.runtime.library();
        let sessions = LiveSessions::new(Arc::clone(library.bus()), library.store().clone());
        let settings = FileSettingsStore::new(ctx.services.storage.dirs.data.join("projects"));
        let boot_runtime = tokio::runtime::Handle::try_current().is_err().then(|| {
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).thread_name("loa-projects").enable_all().build()
                .expect("starting the project digest runtime")
        });
        let entered = boot_runtime.as_ref().map(tokio::runtime::Runtime::enter);
        let (service, outcomes) = ProjectService::start(sessions.clone(), settings, ctx.backends.summarizer.clone());
        drop(entered);
        let tools = service.tools();
        for spec in &tools {
            ctx.set_app_tool(crate::view::panel::ToolInfo::from(spec));
        }
        let outcomes = Arc::new(Mutex::new(Some(outcomes)));
        let (projects, contexts, overview_request) = (Vec::new(), HashMap::new(), Cell::new(0));
        let state = Self { service, sessions, history: History::default(), tools, outcomes, projects, page: None, overview_request, creating: None, contexts, new_chat: Mutex::new(None), boot_runtime };
        let context = ctx.runtime.project().map_or_else(Task::none, |project| state.refresh_context(project.to_owned()));
        let task = Task::batch([state.list(), context]);
        (state, task)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        use Message::*;
        if !matches!(message, Edit(_) | Form(_)) { self.new_chat.locked().take(); }
        match message {
            Open(project) => {
                let folder = self.folder(&project);
                return self.open(project, folder, ctx);
            }
            Listed(Ok(projects)) => {
                self.projects = projects;
                ctx.shell.sidebar_mut().set_projects(self.names());
                self.sync_chip(ctx);
                let uncached = self.projects.iter().filter(|p| !self.contexts.contains_key(&p.name));
                return Task::batch(uncached.map(|p| self.refresh_context(p.name.clone())));
            }
            Listed(Err(error)) => ctx.notify(format!("Can't list projects: {error}")),
            Overview(request, project, result) if request == self.overview_request.get() => {
                let Some(page) = self.page.as_mut().filter(|p| p.project == project) else { return Task::none() };
                let Some(overview) = result.inspect_err(|e| page.set_error(format!("Can't load project {project}: {e}"))).ok() else { return Task::none() };
                let folder = overview.settings.folder.clone().filter(|f| f.is_dir());
                page.set_overview(overview, loa_core::now_ms());
                if self.history.folder != folder { return self.scan_history(folder, ctx); }
            }
            Edit(edit) => if let Some(page) = &mut self.page { page.edit(edit); },
            Save => return self.save(),
            Saved(project, result) => {
                if let Some(page) = self.page.as_mut().filter(|p| p.project == project) {
                    match result {
                        Ok((settings, SavedIdeas::Stored(ideas))) => page.saved(Ok((settings, ideas))),
                        Ok((settings, SavedIdeas::ChangedOnDisk)) => page.ideas_changed_outside(settings),
                        Err(error) => page.saved(Err(error)),
                    }
                }
                return self.refresh_context(project);
            }
            ReloadIdeas if self.page.as_mut().is_some_and(Page::reload_ideas) => return self.reload_page(),
            SetIncluded { session, included } => {
                let Some(page) = &mut self.page else { return Task::none() };
                if page.set_included(&session, included) {
                    let project = page.project.clone();
                    return self.call(move |s| s.set_excluded(&session, !included), move |r| Excluded(project, r));
                }
            }
            Excluded(project, result) => {
                if let (Err(error), Some(page)) = (result, self.page.as_mut()) {
                    page.set_error(format!("Can't change the session's context toggle: {error}"));
                }
                return Task::batch([self.reload_page(), self.refresh_context(project)]);
            }
            OpenSession(id) if self.page.as_ref().and_then(|p| p.overview.as_ref()).is_some_and(|o| o.sessions.iter().any(|s| s.id == id)) => {
                ctx.close_screen();
                ctx.request(Request::OpenSession(id));
            }
            Context(project, Ok(context)) => { self.contexts.insert(project, context); }
            Context(project, Err(error)) => ctx.notify(format!("Can't build the context of project {project}: {error}")),
            Rebuild(RebuildOutcome::Rebuilt { .. }) => return Task::batch(self.contexts.keys().map(|p| self.refresh_context(p.clone())).chain([self.reload_page()])),
            Rebuild(RebuildOutcome::Failed { session, error }) => {
                ctx.notify(format!("Digest of session {session} failed: {error}"));
                return self.reload_page();
            }
            Activate(project) => ctx.request(Request::ActivateProject { cwd: self.folder(&project), project }),
            NewChat => if let Some(page) = &self.page {
                let cwd = page.overview.as_ref().and_then(|o| o.cwd.as_deref()).map(PathBuf::from);
                return self.new_chat(page.project.clone(), cwd, ctx);
            },
            NewChatIn(project) => {
                let cwd = self.folder(&project);
                return self.new_chat(project, cwd, ctx);
            }
            ChangeFolder => if let Some(page) = &self.page {
                let start = page.overview.as_ref().and_then(|o| o.cwd.as_deref()).map_or_else(|| ctx.runtime.cwd().to_path_buf(), PathBuf::from);
                return Self::choose_folder(start, Pick::Project(page.project.clone()));
            },
            AskDelete(project) => {
                let task = self.show(project, ctx);
                if let Some(page) = &mut self.page { page.confirm_delete = true; }
                return task;
            }
            ConfirmDelete => {
                let Some(page) = self.page.as_mut().filter(|p| p.confirm_delete) else { return Task::none() };
                page.confirm_delete = false;
                let project = page.project.clone();
                if self.history.busy.as_ref() == Some(&project) || !self.history.changing.insert(project.clone()) {
                    return note(ctx, "Wait for the current project operation to finish");
                }
                let name = project.clone();
                return self.call(move |s| s.delete(&name), move |r| Deleted(project, r));
            }
            Deleted(project, result) => {
                self.history.changing.remove(&project);
                if let Err(error) = result { return note(ctx, format!("Can't delete project {project}: {error}")); }
                self.contexts.remove(&project);
                if self.page.as_ref().is_some_and(|p| p.project == project) { self.page = None; ctx.close_screen(); }
                ctx.request(Request::ForgetProject(project));
                return self.list();
            }
            New => {
                self.creating = Some(NewProject::new(ctx.runtime.cwd().display().to_string()));
                ctx.show_screen(Self::ID);
                return iced::widget::operation::focus(NAME_ID);
            }
            Form(edit) => if let Some(form) = &mut self.creating { form.edit(edit); },
            ChooseFormFolder => if let Some(form) = &self.creating { return Self::choose_folder(PathBuf::from(form.folder.trim()), Pick::Form); },
            Create => {
                let Some(form) = &mut self.creating else { return Task::none() };
                let Some((name, settings)) = form.create() else { return Task::none() };
                if let Some(folder) = settings.folder.as_ref().filter(|f| !f.is_dir()) {
                    form.failed(format!("{} isn't a folder", folder.display()));
                    return Task::none();
                }
                let project = name.clone();
                return self.call(move |s| s.create(&project, &settings), move |r| Created(name, r));
            }
            CancelForm => {
                self.creating = None;
                if self.page.is_none() { ctx.close_screen(); }
            }
            Created(name, Ok(folder)) => {
                let open = self.open(name, folder, ctx);
                return Task::batch([self.list(), open]);
            }
            Created(name, Err(error)) => match &mut self.creating {
                Some(form) => form.failed(error),
                None => ctx.notify(format!("Can't create project {name}: {error}")),
            },
            FolderChosen(Pick::Form, Ok(Some(folder))) => if let Some(form) = &mut self.creating { form.edit(FormEdit::Folder(folder.display().to_string())); },
            FolderChosen(Pick::Project(project), Ok(Some(folder))) => {
                if self.history.busy.as_ref() == Some(&project) || !self.history.changing.insert(project.clone()) {
                    return note(ctx, "Wait for the current project operation to finish, then choose the folder again");
                }
                let name = project.clone();
                return self.call(move |s| s.set_folder(&name, folder), move |r| FolderSet(project, r));
            }
            FolderChosen(_, Err(error)) => ctx.notify(error),
            FolderSet(project, result) => {
                self.history.changing.remove(&project);
                let Some(folder) = ctx.report(&format!("Can't change the folder of {project}"), result) else { return Task::none() };
                if ctx.runtime.project() == Some(project.as_str()) { ctx.request(Request::ActivateProject { project: project.clone(), cwd: Some(folder) }); }
                if self.shown() == Some(project.as_str()) { self.set_history(None, None); }
                return Task::batch([self.list(), self.reload_page()]);
            }
            Move { session, project } => return self.call(move |s| s.move_session(&session, project.as_deref()), Moved),
            Moved(Ok(())) => return self.list(),
            Moved(Err(error)) => ctx.notify(format!("Can't move the session: {error}")),
            HistoryLoaded(scan, result) if scan == self.history.scan && self.page.is_some() => {
                let folder = self.history.folder.take();
                self.set_history(folder, Some(result.map(Some)));
            }
            OpenHistory(id) => return self.open_history(&id, ctx),
            HistoryOpened(scan, result) => {
                self.history.busy = None;
                let Some(id) = ctx.report("Can't open OMP terminal session", result) else { return Task::none() };
                if scan == self.history.scan && self.shown().is_some() && ctx.screen() == Some(Self::ID) {
                    ctx.close_screen();
                    ctx.request(Request::OpenSession(id));
                }
                let rescan = self.rescan_history(ctx);
                return Task::batch([self.list(), rescan]);
            }
            ConfirmDeleteHistory => {
                let Some(id) = self.page.as_mut().and_then(|p| p.confirm_delete_history.take()) else { return Task::none() };
                let Some((_, folder, row)) = self.claim_row(&id, ctx) else { return Task::none() };
                let backend = ctx.backends.models.clone();
                return perform(async move {
                    let files = backend.files().await?;
                    tokio::task::spawn_blocking(move || delete_project_session(&files.agent_dir, &folder, &row.id)).await?
                }, HistoryDeleted);
            }
            HistoryDeleted(result) => {
                self.history.busy = None;
                let _ = ctx.report("Can't delete OMP terminal session", result);
                return self.rescan_history(ctx);
            }
            Overview(..) | ReloadIdeas | OpenSession(_) | Rebuild(RebuildOutcome::Skipped { .. }) | FolderChosen(_, Ok(None)) | HistoryLoaded(..) => {}
        }
        Task::none()
    }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> {
        match &self.creating {
            Some(form) => Some(form.view()),
            None => self.page.as_ref().map(|page| page.view(&self.history)),
        }
    }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, _: &Ctx) {
        if target.resume {
            return;
        }
        if let Some((project, cwd)) = self.new_chat.locked().take() {
            config.project = Some(project);
            if let Some(cwd) = cwd {
                config.cwd = cwd;
            }
        }
        let Some(context) = config.project.as_deref().and_then(|project| self.context(project)) else { return };
        config.context = Some(match config.context.take() {
            Some(other) => format!("{other}\n\n{context}"),
            None => context.to_owned(),
        });
    }

    fn host_tools(&self, _: &SessionConfig, target: &Target<'_>, _: &Ctx) -> Vec<ToolSpec> {
        if target.capabilities.host_tools { self.tools.clone() } else { Vec::new() }
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        match event {
            SessionEvent::TurnEnded { session, .. } => {
                self.service.notify(session.as_str());
                Task::batch([self.list(), self.reload_page()])
            }
            SessionEvent::Compaction { session, .. } => {
                self.service.notify(session.as_str());
                Task::none()
            }
            // Also a session moved between projects.
            SessionEvent::Activated(_) | SessionEvent::Closed(_) => {
                self.sync_chip(ctx);
                self.list()
            }
            SessionEvent::Patch(_, patch) if matches!(&patch.op, loa_core::Op::Set { name, .. } if name == attr::PROJECT) => {
                self.sync_chip(ctx);
                self.list()
            }
            _ => Task::none(),
        }
    }

    /// The rebuild driver's outcomes; the receiver is taken once.
    fn subscription(&self) -> Subscription<Message> {
        let outcomes = Arc::clone(&self.outcomes);
        watch(PtrKey(&self.outcomes), move || outcomes.locked().take(), |outcome| Some(Message::Rebuild(outcome)))
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(runtime) = self.boot_runtime.take() {
            runtime.shutdown_background();
        }
    }
}
