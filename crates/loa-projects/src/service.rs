use crate::Summarizers;
use crate::digest::{RebuildOutcome, digest_of, digest_state, spawn_rebuilds};
use crate::sessions::{LiveSessions, SessionInfo, blocking, exclude_draft, is_excluded, not_found};
use crate::settings::FileSettingsStore;
use loa_contracts::tools::ToolSpec;
use loa_core::{Dom, Draft, ElementKind, attr};
use loa_settings::projects::{ProjectOverview, ProjectSettings, SessionRow};
use loa_util::error::{Errc, Result, fail};
use loa_util::fs::Snapshot;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

/// Quiet time after a turn end before a digest rebuild.
const DEBOUNCE: Duration = Duration::from_secs(10);
/// Project context budget in estimated tokens.
const CONTEXT_BUDGET: usize = 4_000;

/// A project as the sidebar lists it: `cwd` is its folder when set, else that of its latest session;
/// `last_active` in Unix ms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSummary {
    pub name: String,
    pub cwd: Option<String>,
    pub sessions: usize,
    pub last_active: i64,
}

fn session_row(info: &SessionInfo, dom: &Dom) -> SessionRow {
    let (root, digest) = (dom.root(), digest_of(dom));
    let (id, title, created, last_active) = (info.id.clone(), info.title.clone(), info.created, info.last_active);
    let harness = root.and_then(|r| r.str_attr(attr::HARNESS)).map(str::to_owned);
    let turns = root.map_or(0, |r| dom.children_of_kind(r.id, ElementKind::Turn).count());
    let (digest_state, digest_model, excluded) = (digest_state(dom), digest.as_ref().and_then(|d| d.model.clone()), is_excluded(dom));
    SessionRow { id, title, harness, created, last_active, turns, excluded, digest_state, digest_model, digest: digest.map(|d| d.content) }
}

/// Name of the links folder inside a project's folder: one symlink per directory its sessions run in, so the work is
/// one folder away, and a `.gitignore` of `*`.
pub const LINKS_DIR: &str = ".omgui";
const GITIGNORE: &str = ".gitignore";

/// Syncs the `.omgui` links of `folder` when it exists, logging a failure: the listing matters more.
fn links(project: &str, folder: &Path, dirs: &BTreeSet<PathBuf>) {
    if folder.is_dir()
        && let Err(error) = sync_links(folder, dirs)
    {
        tracing::warn!(project, folder = %folder.display(), %error, "can't update the .omgui links");
    }
}

/// Makes `<folder>/.omgui` hold one link to each existing dir of `dirs` but `folder` itself, named after the
/// directory (`-2`, `-3`, … on a clash). Other links go, other files stay; with no links left the `.gitignore` goes,
/// and the folder when nothing of the user's is in it.
fn sync_links(folder: &Path, dirs: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    let links = folder.join(LINKS_DIR);
    let mut wanted: BTreeSet<&Path> = dirs.iter().map(PathBuf::as_path).filter(|dir| *dir != folder && dir.is_dir()).collect();
    let (mut taken, mut linked) = (BTreeSet::<OsString>::new(), false);
    if links.is_dir() {
        for entry in fs::read_dir(&links)? {
            let entry = entry?;
            let link = entry.file_type()?.is_symlink();
            if !link || wanted.remove(fs::read_link(entry.path())?.as_path()) {
                linked |= link;
                taken.insert(entry.file_name());
            } else {
                // Windows directory links are removed as directories.
                fs::remove_file(entry.path()).or_else(|_| fs::remove_dir(entry.path()))?;
            }
        }
    }
    let ignore = links.join(GITIGNORE);
    if !linked && wanted.is_empty() {
        if ignore.exists() {
            fs::remove_file(&ignore)?;
        }
        return match fs::remove_dir(&links) {
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty) => Ok(()),
            result => result,
        };
    }
    fs::create_dir_all(&links)?;
    if !ignore.exists() {
        fs::write(&ignore, "*\n")?;
        taken.insert(GITIGNORE.into());
    }
    for dir in wanted {
        let base = dir.file_name().map_or_else(|| OsString::from("root"), OsString::from);
        let (mut name, mut n) = (base.clone(), 2);
        while taken.contains(&name) {
            name = base.clone();
            name.push(format!("-{n}"));
            n += 1;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir, links.join(&name))?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(dir, links.join(&name))?;
        taken.insert(name);
    }
    Ok(())
}

/// `folder`, unless it is the system temp folder itself (`/tmp`): then a new directory inside it, named like
/// `/tmp/.tmpAbC123`, so the project's files and `.omgui` links don't mix with everything else there.
fn isolated(folder: PathBuf) -> Result<PathBuf> {
    let temp = std::env::temp_dir();
    let same = |a: &Path, b: &Path| a == b || a.canonicalize().ok().is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b));
    if !same(&folder, &temp) {
        return Ok(folder);
    }
    Ok(tempfile::Builder::new().tempdir_in(&folder)?.keep())
}

/// Projects: listing, creating, moving and deleting them, the project screen, digest rebuilds, chat context and
/// tools. Methods block on disk; call them through [`ProjectService::run`] from async code. Cheap to clone; every
/// clone feeds the same rebuild driver.
#[derive(Clone)]
pub struct ProjectService {
    sessions: LiveSessions,
    settings: FileSettingsStore,
    rebuild: mpsc::UnboundedSender<String>,
}

impl ProjectService {
    /// Starts the rebuild driver on the current runtime; it stops with the last clone.
    pub fn start(sessions: LiveSessions, settings: FileSettingsStore, summarizers: Summarizers) -> (Self, mpsc::UnboundedReceiver<RebuildOutcome>) {
        let (rebuild, outcomes) = spawn_rebuilds(sessions.clone(), settings.clone(), summarizers, DEBOUNCE);
        (Self { sessions, settings, rebuild }, outcomes)
    }

    /// Runs `work` on a clone of `self` off the async runtime.
    pub async fn run<T: Send + 'static>(&self, work: impl FnOnce(&Self) -> Result<T> + Send + 'static) -> Result<T> {
        let this = self.clone();
        blocking(move || work(&this)).await
    }

    /// Queues a digest rebuild once `session` goes quiet (after a turn end or compaction).
    pub fn notify(&self, session: &str) -> bool {
        self.rebuild.send(session.to_owned()).is_ok()
    }

    /// Every project: each stored one and each a session names, most recently active first. A project's folder is
    /// its stored one when set, else the cwd of its most recent session. Also syncs each stored folder's `.omgui`
    /// links with its sessions' directories.
    pub fn projects(&self) -> Result<Vec<ProjectSummary>> {
        let mut folders = BTreeMap::new();
        let mut projects: BTreeMap<String, (ProjectSummary, i64)> = BTreeMap::new();
        for name in self.settings.names()? {
            if let Some(folder) = self.settings.load(&name)?.folder {
                folders.insert(name.clone(), folder);
            }
            projects.insert(name.clone(), (ProjectSummary { name, cwd: None, sessions: 0, last_active: 0 }, i64::MIN));
        }
        let mut dirs: BTreeMap<String, BTreeSet<PathBuf>> = BTreeMap::new();
        for (info, _) in self.sessions.all()? {
            if let Some(cwd) = &info.cwd {
                dirs.entry(info.project.clone()).or_default().insert(PathBuf::from(cwd));
            }
            let fresh = || (ProjectSummary { name: info.project.clone(), cwd: None, sessions: 0, last_active: info.last_active }, i64::MIN);
            let (summary, cwd_at) = projects.entry(info.project.clone()).or_insert_with(fresh);
            summary.sessions += 1;
            summary.last_active = summary.last_active.max(info.last_active);
            if info.cwd.is_some() && info.last_active >= *cwd_at {
                summary.cwd = info.cwd;
                *cwd_at = info.last_active;
            }
        }
        for (name, folder) in &folders {
            links(name, folder, &dirs.remove(name).unwrap_or_default());
        }
        let mut projects: Vec<ProjectSummary> = projects
            .into_iter()
            .map(|(name, (mut summary, _))| {
                summary.cwd = folders.remove(&name).map(|folder| folder.to_string_lossy().into_owned()).or(summary.cwd);
                summary
            })
            .collect();
        projects.sort_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| a.name.cmp(&b.name)));
        Ok(projects)
    }

    /// Creates a project with `settings` and returns the folder it stored, which `isolated` may have replaced.
    /// A blank name is `InvalidArgument`, one a stored project has `AlreadyExists`.
    pub fn create(&self, name: &str, settings: &ProjectSettings) -> Result<Option<PathBuf>> {
        let name = name.trim();
        if name.is_empty() {
            return fail(Errc::InvalidArgument, "the project name is empty");
        }
        if self.settings.names()?.iter().any(|stored| stored == name) {
            return fail(Errc::AlreadyExists, format!("a project named {name} already exists"));
        }
        let settings = ProjectSettings { folder: settings.folder.clone().map(isolated).transpose()?, ..settings.clone() };
        self.settings.save(name, &settings)?;
        Ok(settings.folder)
    }

    /// Makes `folder` the project's folder, or a new one inside it per `isolated`, and returns it. Its `.omgui`
    /// links move with it on the next listing; the old folder's are removed now.
    pub fn set_folder(&self, project: &str, folder: PathBuf) -> Result<PathBuf> {
        let mut settings = self.settings.load(project)?;
        if settings.folder.as_ref() == Some(&folder) {
            return Ok(folder);
        }
        let folder = isolated(folder)?;
        let old = settings.folder.replace(folder.clone());
        self.settings.save(project, &settings)?;
        if let Some(old) = old {
            links(project, &old, &BTreeSet::new());
        }
        Ok(folder)
    }

    /// Deletes `project`: its settings, its ideas notes and its folder's `.omgui` links go, and its sessions are
    /// kept, in no project. Returns how many sessions it had.
    pub fn delete(&self, project: &str) -> Result<usize> {
        let settings = self.settings.load(project)?;
        let mut moved = 0;
        for (info, dom) in self.sessions.all()? {
            if let Some(root) = dom.root().filter(|_| info.project == project) {
                self.sessions.commit(&info.id, Draft::clear(root.id, attr::PROJECT))?;
                moved += 1;
            }
        }
        self.settings.remove(project)?;
        if let Some(folder) = settings.folder {
            links(project, &folder, &BTreeSet::new());
        }
        Ok(moved)
    }

    /// Puts `session` into `project`, or out of every project when `None`; a blank name counts as `None`.
    pub fn move_session(&self, session: &str, project: Option<&str>) -> Result<()> {
        let project = project.map(str::trim).filter(|name| !name.is_empty());
        let dom = self.sessions.get(session)?;
        let root = dom.root().ok_or_else(|| not_found(session))?;
        if root.str_attr(attr::PROJECT).map(str::trim).filter(|name| !name.is_empty()) == project {
            return Ok(());
        }
        let draft = match project {
            Some(name) => Draft::set(root.id, attr::PROJECT, name),
            None => Draft::clear(root.id, attr::PROJECT),
        };
        self.sessions.commit(session, draft).map(drop)
    }

    /// The project screen's data; `cwd` is the project's folder when set, else its latest session's. Ideas notes
    /// that can't be read are reported with the rest.
    pub fn overview(&self, project: &str) -> Result<ProjectOverview> {
        let settings = self.settings.load(project)?;
        let ideas = self.settings.load_ideas(project).map_err(|error| error.to_string());
        let (mut sessions, mut cwd) = (Vec::new(), None::<(i64, String)>);
        for (info, dom) in self.sessions.project(project)? {
            if let Some(dir) = &info.cwd
                && cwd.as_ref().is_none_or(|(at, _)| info.last_active >= *at)
            {
                cwd = Some((info.last_active, dir.clone()));
            }
            sessions.push(session_row(&info, &dom));
        }
        sessions.sort_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| a.id.cmp(&b.id)));
        let cwd = settings.folder.as_ref().map(|dir| dir.to_string_lossy().into_owned()).or_else(|| cwd.map(|(_, dir)| dir));
        Ok(ProjectOverview { name: project.to_owned(), cwd, settings, ideas, sessions })
    }

    /// Stores the project's settings, then its ideas notes when given, with the file as seen when they were loaded
    /// (`Errc::Conflict` when it changed since); `None` leaves the stored notes. Returns the notes file as written.
    pub fn save_settings(&self, project: &str, settings: &ProjectSettings, ideas: Option<(Snapshot, &str)>) -> Result<Option<Snapshot>> {
        self.settings.save(project, settings)?;
        ideas.map(|(seen, text)| self.settings.save_ideas(project, seen, text)).transpose()
    }

    /// Sets the exclude toggle (including again queues a rebuild); whether anything changed.
    pub fn set_excluded(&self, session: &str, excluded: bool) -> Result<bool> {
        let Some(draft) = exclude_draft(&*self.sessions.get(session)?, excluded) else { return Ok(false) };
        self.sessions.commit(session, draft)?;
        if !excluded {
            self.notify(session);
        }
        Ok(true)
    }

    /// Markdown context for a new chat; `query` is its first prompt or title. `None` when empty.
    pub fn context(&self, project: &str, session: Option<&str>, query: &str) -> Result<Option<String>> {
        crate::context::render(&self.sessions, &self.settings, project, session, query, CONTEXT_BUDGET)
    }

    /// `project_search` and `project_read` for every new session.
    pub fn tools(&self) -> Vec<ToolSpec> {
        crate::tools::tools(self.sessions.clone())
    }
}
