//! The folder and project the app works in: recent folders, project tabs, the composer's folder
//! chip, git and the desktop folder dialog.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use iced::Task;
use loa_core::attr;

use crate::app::{App, Message};
use crate::{live, panels, settings, terminal};

/// Folders worked in this run and the sessions already offered a project tab.
#[derive(Default)]
pub struct Workspace {
    /// Most recent first, for the folder menu.
    pub recent: Vec<PathBuf>,
    tabbed: HashSet<String>,
}

/// A folder as the composer's chip shows it: home shortened to `~`, `full` on hover, the git branch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chip {
    pub path: String,
    pub full: String,
    pub branch: Option<String>,
}

pub fn chip(cwd: &Path) -> Chip {
    let full = cwd.display().to_string();
    let path = match loa_util::fs::home().and_then(|home| cwd.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => full.clone(),
    };
    Chip { path, full, branch: git_branch(cwd) }
}

/// The branch checked out in the repository `dir` is in, or a short commit id when detached.
pub fn git_branch(dir: &Path) -> Option<String> {
    let git = dir.ancestors().map(|dir| dir.join(".git")).find(|git| git.exists())?;
    let git_dir = if git.is_file() {
        let target = PathBuf::from(std::fs::read_to_string(&git).ok()?.strip_prefix("gitdir:")?.trim());
        if target.is_absolute() { target } else { git.parent()?.join(target) }
    } else {
        git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    match head.trim().strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_owned()),
        None => head.trim().get(..7).map(str::to_owned),
    }
}

/// The folder chosen in the desktop's folder dialog, starting in `start`; `Ok(None)` when cancelled.
#[cfg(windows)]
pub async fn pick_folder(start: PathBuf) -> Result<Option<PathBuf>, String> {
    const SCRIPT: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Choose a folder'
$dialog.SelectedPath = $env:LOA_FOLDER_START
$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
if ($dialog.ShowDialog($owner) -eq 'OK') { [Console]::Out.Write($dialog.SelectedPath) }";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = tokio::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", SCRIPT])
        .env("LOA_FOLDER_START", start)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .await
        .map_err(|error| format!("The folder dialog failed: {error}"))?;
    if !output.status.success() {
        return Err(format!("The folder dialog failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let chosen = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((!chosen.is_empty()).then(|| PathBuf::from(chosen)))
}

/// The folder chosen with zenity or kdialog, starting in `start`; `Ok(None)` when cancelled.
#[cfg(not(windows))]
pub async fn pick_folder(start: PathBuf) -> Result<Option<PathBuf>, String> {
    let start = format!("{}/", start.display());
    let dialogs: [(&str, Vec<&str>); 2] = [
        ("zenity", vec!["--file-selection", "--directory", "--title=Choose a folder", "--filename", start.as_str()]),
        ("kdialog", vec!["--getexistingdirectory", start.as_str(), "--title", "Choose a folder"]),
    ];
    for (program, args) in dialogs {
        match tokio::process::Command::new(program).args(&args).output().await {
            Ok(output) if output.status.success() => {
                let chosen = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                return Ok((!chosen.is_empty()).then(|| PathBuf::from(chosen)));
            }
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("The folder dialog failed: {error}")),
        }
    }
    Err("No folder dialog found: install zenity or kdialog, or pick a recent folder".to_owned())
}

/// Asks for a folder with the desktop's folder dialog.
pub fn browse(app: &App) -> Task<Message> {
    Task::perform(pick_folder(app.live.cwd.clone()), |chosen| Message::Shell(crate::shell::Msg::FolderChosen(chosen)))
}

/// Works in `path` from now on; an open session is replaced by a fresh one there.
pub fn switch_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    let path = path.canonicalize().unwrap_or(path);
    if !path.is_dir() {
        app.notify(format!("{} isn't a folder", path.display()));
        return Task::none();
    }
    if path == app.live.cwd {
        return Task::none();
    }
    let moved = set_folder(app, path);
    let start = if app.live.active.is_some() { live::start(app, None) } else { Task::none() };
    Task::batch([moved, start])
}

/// Points Files, Diff, terminals and new sessions at `path`; the active project stays.
pub fn set_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    app.live.cwd = path.clone();
    remember(app, &path);
    app.notify(format!("Working in {}", chip(&path).path));
    Task::batch([panels::files::set_root(app, path.clone()), panels::diff::refresh(app), terminal::follow(app, path)])
}

/// Puts `path` first among the recent folders.
pub fn remember(app: &mut App, path: &Path) {
    let recent = &mut app.shell.workspace.recent;
    recent.retain(|folder| folder != path);
    recent.insert(0, path.to_owned());
    recent.truncate(8);
}

/// Makes `project` active with its folder `cwd`: new sessions, terminals, Files and Diff follow, and the choice is saved.
pub fn activate_project(app: &mut App, project: String, cwd: Option<PathBuf>) -> Task<Message> {
    app.shell.sidebar.active_project = Some(project.clone());
    add_project_tab(app, &project);
    let cwd = cwd.unwrap_or_else(|| app.live.cwd.clone());
    if app.live.project.as_deref() == Some(project.as_str()) && app.live.cwd == cwd {
        return Task::none();
    }
    app.live.project = Some(project.clone());
    app.live.cwd = cwd.clone();
    remember(app, &cwd);
    crate::tools::project_activated(app, &project);
    let saved = loa_settings::app::ActiveProject { name: project, cwd: cwd.clone() };
    app.edit_config("settings", |config| config.active_project = Some(saved));
    Task::batch([panels::files::set_root(app, cwd.clone()), panels::diff::refresh(app), terminal::follow(app, cwd)])
}

/// No project is active: new sessions join none.
pub fn clear_project(app: &mut App) {
    app.live.project = None;
    app.shell.sidebar.active_project = None;
    app.edit_config("settings", |config| config.active_project = None);
}

/// Drops every trace of the deleted `project`: its tab, its pin, its place as the active project.
pub fn forget_project(app: &mut App, project: &str) {
    app.shell.open_projects.retain(|open| open != project);
    if app.shell.sidebar.pinned_projects.remove(project) {
        let pins = app.shell.sidebar.pinned_projects.clone();
        app.edit_config("settings", |config| config.pinned_projects = pins.into_iter().collect());
    }
    if app.live.project.as_deref() == Some(project) {
        clear_project(app);
    }
}

fn add_project_tab(app: &mut App, project: &str) {
    if !app.shell.open_projects.iter().any(|open| open == project) {
        app.shell.open_projects.push(project.to_owned());
    }
}

/// Gives a tab to the project of every session opened since the last call.
pub fn sync_project_tabs(app: &mut App) {
    let fresh: Vec<(String, Option<String>)> = app
        .live
        .sessions
        .iter()
        .filter(|(id, _)| !app.shell.workspace.tabbed.contains(id.as_str()))
        .filter_map(|(id, session)| session.dom.root().map(|root| (id.to_string(), root.str_attr(attr::PROJECT).map(str::to_owned))))
        .collect();
    for (id, project) in fresh {
        app.shell.workspace.tabbed.insert(id);
        if let Some(project) = project.filter(|project| !project.is_empty()) {
            add_project_tab(app, &project);
        }
    }
}

/// Opens the project tab after (or before) the active project's, wrapping.
pub fn step_project_tab(app: &mut App, forward: bool) -> Task<Message> {
    if !app.shell.project_tabs {
        app.notify("Project tabs are off; turn them on from the palette");
        return Task::none();
    }
    let tabs = &app.shell.open_projects;
    let Some(last) = tabs.len().checked_sub(1) else {
        app.notify("No project tabs are open");
        return Task::none();
    };
    let index = match (tabs.iter().position(|open| app.live.project.as_deref() == Some(open.as_str())), forward) {
        (Some(i), true) => if i == last { 0 } else { i + 1 },
        (Some(i), false) => i.checked_sub(1).unwrap_or(last),
        (None, true) => 0,
        (None, false) => last,
    };
    let project = tabs[index].clone();
    settings::projects::open(app, project)
}
