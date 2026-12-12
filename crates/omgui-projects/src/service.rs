use crate::Summarizers;
use crate::digest::{RebuildOutcome, digest_of, spawn_rebuilds};
use crate::sessions::{LiveSessions, blocking, exclude_draft, is_excluded, not_found};
use crate::settings::FileSettingsStore;
use omgui_contracts_base::tools::ToolSpec;
use omgui_core::{Dom, Draft, ElementKind, attr};
use crate::model::{DigestState, Notes, ProjectOverview, ProjectSettings, SessionRow};
use omgui_session::library::ProjectMember;
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Result, fail};
use omgui_util::fs::Snapshot;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const DEBOUNCE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSummary {
    pub name: String,
    pub cwd: Option<String>,
    pub sessions: usize,
    pub last_active: i64,
}

fn session_row(info: &ProjectMember, dom: &Dom) -> SessionRow {
    let (id, created, last_active) = (info.id.clone(), info.created, info.last_active);
    let title = omgui_contracts_base::session::title(dom);
    let harness = dom.root().and_then(|r| r.str_attr(attr::HARNESS)).map(str::to_owned);
    let turns = dom.children_of_kind(info.root, ElementKind::Turn).count();
    let (digest_state, digest_model, digest) = match digest_of(dom) {
        Some(d) => (if d.stale { DigestState::Stale } else { DigestState::Fresh }, d.model, Some(d.content)),
        None => (DigestState::Missing, None, None),
    };
    SessionRow { id, title, harness, created, last_active, turns, excluded: is_excluded(dom), digest_state, digest_model, digest }
}

pub const LINKS_DIR: &str = ".omgui";
const GITIGNORE: &str = ".gitignore";

fn links(project: &str, folder: &Path, dirs: BTreeSet<&Path>) {
    if folder.is_dir()
        && let Err(error) = sync_links(folder, dirs)
    {
        tracing::warn!(project, folder = %folder.display(), %error, "can't update the .omgui links");
    }
}

fn sync_links(folder: &Path, mut wanted: BTreeSet<&Path>) -> std::io::Result<()> {
    let links = folder.join(LINKS_DIR);
    wanted.retain(|dir| *dir != folder && dir.is_dir());
    let (mut taken, mut linked) = (BTreeSet::<OsString>::new(), false);
    if links.is_dir() {
        for entry in fs::read_dir(&links)? {
            let entry = entry?;
            let link = entry.file_type()?.is_symlink();
            if !link || wanted.remove(fs::read_link(entry.path())?.as_path()) {
                linked |= link;
                taken.insert(entry.file_name());
            } else {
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

fn isolated(folder: PathBuf) -> Result<PathBuf> {
    let temp = std::env::temp_dir();
    let same = |a: &Path, b: &Path| a == b || a.canonicalize().ok().is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b));
    if !same(&folder, &temp) {
        return Ok(folder);
    }
    Ok(tempfile::Builder::new().tempdir_in(&folder)?.keep())
}

#[derive(Clone)]
pub struct ProjectService {
    sessions: LiveSessions,
    settings: FileSettingsStore,
    settings_write: Arc<Mutex<()>>,
    rebuild: Option<mpsc::UnboundedSender<String>>,
    manage_links: bool,
}

impl ProjectService {
    /// Edit project data without starting digest workers or managing links in project folders.
    pub fn local(sessions: LiveSessions, settings: FileSettingsStore) -> Self {
        Self { sessions, settings, settings_write: Arc::default(), rebuild: None, manage_links: false }
    }

    pub fn start(sessions: LiveSessions, settings: FileSettingsStore, summarizers: Summarizers) -> (Self, mpsc::UnboundedReceiver<RebuildOutcome>) {
        let (rebuild, outcomes) = spawn_rebuilds(sessions.clone(), settings.clone(), summarizers, DEBOUNCE);
        (Self { sessions, settings, settings_write: Arc::default(), rebuild: Some(rebuild), manage_links: true }, outcomes)
    }

    pub async fn run<T: Send + 'static>(&self, work: impl FnOnce(&Self) -> Result<T> + Send + 'static) -> Result<T> {
        let this = self.clone();
        blocking(move || work(&this)).await
    }

    pub fn notify(&self, session: &str) -> bool {
        self.rebuild.as_ref().is_some_and(|rebuild| rebuild.send(session.to_owned()).is_ok())
    }

    pub fn projects(&self) -> Result<Vec<ProjectSummary>> {
        #[derive(Default)]
        struct Project<'a> {
            folder: Option<PathBuf>,
            dirs: BTreeSet<&'a Path>,
            sessions: usize,
            last_active: i64,
            cwd: Option<(i64, &'a str)>,
        }
        let names = self.settings.names()?;
        let mut projects = BTreeMap::new();
        for name in &names {
            projects.insert(name.as_str(), Project { folder: self.settings.load(name)?.folder, ..Project::default() });
        }
        let members = self.sessions.library.project_members(None)?;
        for info in &members {
            let project = projects.entry(info.project.trim()).or_insert_with(|| Project { last_active: info.last_active, ..Project::default() });
            project.sessions += 1;
            project.last_active = project.last_active.max(info.last_active);
            if let Some(dir) = info.cwd.as_deref() {
                if project.folder.is_some() {
                    if self.manage_links { project.dirs.insert(Path::new(dir)); }
                } else if project.cwd.is_none_or(|(at, _)| info.last_active >= at) {
                    project.cwd = Some((info.last_active, dir));
                }
            }
        }
        let mut projects: Vec<_> = projects.into_iter().map(|(name, Project { folder, dirs, sessions, last_active, cwd })| {
            if self.manage_links && let Some(folder) = &folder { links(name, folder, dirs); }
            let cwd = folder.map(|dir| dir.to_string_lossy().into_owned()).or_else(|| cwd.map(|(_, dir)| dir.to_owned()));
            ProjectSummary { name: name.to_owned(), cwd, sessions, last_active }
        }).collect();
        projects.sort_unstable_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| a.name.cmp(&b.name)));
        Ok(projects)
    }

    pub fn create(&self, name: &str, settings: &ProjectSettings) -> Result<Option<PathBuf>> {
        let name = name.trim();
        if name.is_empty() {
            return fail(Errc::InvalidArgument, "the project name is empty");
        }
        let _write = self.settings_write.locked();
        if self.settings.names()?.iter().any(|stored| stored == name) {
            return fail(Errc::AlreadyExists, format!("a project named {name} already exists"));
        }
        let settings = ProjectSettings { folder: settings.folder.clone().map(isolated).transpose()?, ..settings.clone() };
        self.settings.save(name, &settings)?;
        Ok(settings.folder)
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        let to = to.trim();
        if from.trim().is_empty() || to.is_empty() {
            return fail(Errc::InvalidArgument, "the project name is empty");
        }
        let _write = self.settings_write.locked();
        let mut members = self.sessions.library.project_members(None)?;
        if from != to && members.iter().any(|info| info.project.trim() == to) {
            return fail(Errc::AlreadyExists, format!("a project named {to} already exists"));
        }
        members.retain(|info| info.project.trim() == from);
        let files = self.settings.plan_rename(from, to, !members.is_empty())?;
        if from == to {
            return Ok(());
        }

        let mut attempted = 0;
        let result = (|| {
            for member in &members {
                let id = &member.id;
                attempted += 1;
                self.sessions.commit(id, Draft::set(member.root, attr::PROJECT, to))
                    .with_context(|| format!("can't rename the project of session {id}"))?;
            }
            files.apply()
        })();
        if let Err(mut error) = result {
            for member in members[..attempted].iter().rev() {
                let id = &member.id;
                let restored = self.sessions.get(id).and_then(|dom| {
                    let Some(root) = dom.root().filter(|root| root.str_attr(attr::PROJECT) == Some(to)) else { return Ok(()) };
                    self.sessions.commit(id, Draft::set(root.id, attr::PROJECT, member.project.as_str())).map(drop)
                });
                if let Err(rollback) = restored {
                    error.msg.push_str(&format!("; can't restore the project of session {id}: {rollback}"));
                }
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn set_folder(&self, project: &str, folder: PathBuf) -> Result<PathBuf> {
        let write = self.settings_write.locked();
        let mut settings = self.settings.load(project)?;
        if settings.folder.as_ref() == Some(&folder) {
            return Ok(folder);
        }
        let folder = isolated(folder)?;
        let old = settings.folder.replace(folder.clone());
        self.settings.save(project, &settings)?;
        drop(write);
        if self.manage_links && let Some(old) = old {
            links(project, &old, BTreeSet::new());
        }
        Ok(folder)
    }

    pub fn delete(&self, project: &str) -> Result<usize> {
        let _write = self.settings_write.locked();
        let files = self.settings.project_files(project)?;
        let sessions = self.sessions.library.project_members(Some(project))?;
        if files.iter().all(Option::is_none) && sessions.is_empty() {
            return fail(Errc::NotFound, "Project not found");
        }
        let folder = if self.manage_links && files[0].is_some() { self.settings.load(project)?.folder } else { None };
        let moved = sessions.len();
        for info in sessions {
            self.sessions.commit(&info.id, Draft::clear(info.root, attr::PROJECT))?;
        }
        self.settings.remove(files)?;
        if let Some(folder) = folder {
            links(project, &folder, BTreeSet::new());
        }
        Ok(moved)
    }

    pub fn move_session(&self, session: &str, project: Option<&str>) -> Result<()> {
        let project = project.map(str::trim).filter(|name| !name.is_empty());
        let _write = self.settings_write.locked();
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

    pub fn overview(&self, project: &str) -> Result<ProjectOverview> {
        let settings = self.settings.load(project)?;
        let mut sessions = Vec::new();
        let mut latest: Option<Arc<ProjectMember>> = None;
        // On an activity tie prefer the last session in creation-descending, ID-ascending order.
        let priority = |m: &ProjectMember| (m.last_active, std::cmp::Reverse(m.created));
        self.sessions.library.visit_project(project, |member, dom| {
            if member.cwd.is_some() && latest.as_ref().is_none_or(|old|
                priority(member).cmp(&priority(old)).then_with(|| member.id.cmp(&old.id)).is_gt())
            {
                latest = Some(Arc::clone(member));
            }
            sessions.push(session_row(member, dom));
        })?;
        let cwd = settings.folder.as_ref().map(|dir| dir.to_string_lossy().into_owned()).or_else(|| latest?.cwd.clone());
        sessions.sort_unstable_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| a.id.cmp(&b.id)));
        Ok(ProjectOverview { name: project.to_owned(), cwd, settings, sessions })
    }

    pub fn load_notes(&self, project: &str) -> Result<(bool, std::result::Result<Notes, String>)> {
        let shared = self.settings.load(project)?.notes_in_context;
        Ok((shared, self.settings.load_notes(project).map_err(|e| e.to_string())))
    }

    pub fn save_settings(&self, project: &str, mut settings: ProjectSettings) -> Result<ProjectSettings> {
        let _write = self.settings_write.locked();
        let current = self.settings.load(project)?;
        (settings.folder, settings.notes_in_context) = (current.folder, current.notes_in_context);
        self.settings.save(project, &settings)?;
        Ok(settings)
    }

    pub fn save_notes(&self, project: &str, shared: Option<bool>, notes: Option<(String, Snapshot)>) -> Result<Option<Notes>> {
        let _write = self.settings_write.locked();
        if let Some(shared) = shared {
            let mut settings = self.settings.load(project)?;
            settings.notes_in_context = shared;
            self.settings.save(project, &settings)?;
        }
        notes.map(|(text, seen)| self.settings.save_notes(project, seen, &text).map(|file| Notes { text, file })).transpose()
    }

    pub fn set_excluded(&self, session: &str, excluded: bool) -> Result<bool> {
        let Some(draft) = exclude_draft(&*self.sessions.get(session)?, excluded) else { return Ok(false) };
        self.sessions.commit(session, draft)?;
        if !excluded {
            self.notify(session);
        }
        Ok(true)
    }

    pub fn tools(&self) -> Vec<ToolSpec> {
        crate::tools::tools(self.sessions.clone())
    }
}
