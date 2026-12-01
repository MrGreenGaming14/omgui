use std::path::{Path, PathBuf};

use iced::Alignment::Center;
use iced::widget::{button, container, row, text};
use iced::{Element, Fill, Task};
use omgui_core::attr;

use super::Msg;
use super::picker::{Choice, menu, toggle};
use crate::app::{App, Message};
use crate::kit::icons::{Icon, icon, tinted};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{Tab, label, plain, tab_strip, width_responsive};
use crate::{panels, sessions, settings, terminal};

const CHIP_ID: &str = "omgui-composer-workspace";
const PROJECT_TABS_ID: &str = "omgui-project-tabs";
const PROJECT_TABS_HEIGHT: f32 = 34.0;

#[derive(Default)]
pub struct Workspace {
    pub project: Option<String>,
    pub cwd: PathBuf,
    pub recent: Vec<PathBuf>,
    pub project_tabs: bool,
    pub open_projects: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chip {
    pub path: String,
    pub full: String,
    pub branch: Option<String>,
}

pub fn describe(cwd: &Path) -> Chip {
    let full = cwd.display().to_string();
    let path = match omgui_util::fs::home().and_then(|home| cwd.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => full.clone(),
    };
    Chip { path, full, branch: git_branch(cwd) }
}

pub fn chip(app: &App) -> Element<'_, Message> {
    let cwd = sessions::folder(app, app.sessions.active.as_ref().map(|id| id.as_str()));
    let current = describe(&cwd);
    width_responsive(move |available| {
        let font = tokens().font(T::Label);
        let size = ts(T::Label);
        let (path, branch) = fit_folder_parts(&current, available, size, font);
        let mut chip = row![icon(Icon::Folder, ts(T::Body)).style(kit::tint(Tone::Muted)), plain(path, T::Label).size(size).font(font).wrapping(text::Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
        if let Some(branch) = branch {
            chip = chip.push(icon(Icon::GitFork, size).style(kit::tint(Tone::Faint))).push(label(branch, T::Label, Tone::Faint).size(size).font(font).wrapping(text::Wrapping::None));
        }
        let folders = std::iter::once(cwd.clone()).chain(app.shell.workspace.recent.iter().filter(|f| **f != cwd).cloned());
        let mut choices: Vec<Choice> = folders.map(|folder| {
            let shown = describe(&folder);
            Choice { label: shown.path, detail: shown.branch, current: folder == cwd, on: Some(Message::Shell(Msg::Folder(folder))) }
        }).collect();
        choices.push(Choice { label: "Choose another folder…".to_owned(), detail: None, current: false, on: Some(Message::Shell(Msg::Browse)) });
        choices.push(Choice { label: "Show in Files".to_owned(), detail: None, current: false, on: Some(Message::Run("tab.files".into())) });
        let open = app.shell.picker == Some("folder");
        let chip = toggle(app, "folder", chip.into(), false, menu(choices, false, width(LayoutRole::ListWidth)));
        let chip = if open { chip } else { crate::kit::widgets::tip(chip, current.full.clone(), iced::widget::tooltip::Position::Top) };
        container(chip).id(CHIP_ID).max_width(available).clip(true).into()
    })
}

fn fit_folder_parts(chip: &Chip, available: f32, size: f32, font: iced::Font) -> (String, Option<String>) {
    let budget = (available - 2.0 * sp(Sp::S) - sp(Sp::S) - ts(T::Caption) - ts(T::Body) - sp(Sp::S) - if chip.branch.is_some() { 2.0 * sp(Sp::S) + size } else { 0.0 }).max(0.0);
    let path_w = measure_text_width(&chip.path, size, font);
    let branch_w = chip.branch.as_deref().map_or(0.0, |b| measure_text_width(b, size, font));
    if path_w + branch_w <= budget {
        return (chip.path.clone(), chip.branch.clone());
    }
    match chip.branch.as_deref() {
        None => (ellipsize_text(&chip.path, budget, size, font, EllipsisMode::Path), None),
        Some(branch) => {
            let path_budget = (budget - branch_w.min(budget * 0.35)).min(path_w).max(0.0);
            let path = ellipsize_text(&chip.path, path_budget, size, font, EllipsisMode::Path);
            let rest = (budget - measure_text_width(&path, size, font)).max(0.0);
            (path, Some(ellipsize_text(branch, rest, size, font, EllipsisMode::End)))
        }
    }
}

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

#[cfg(windows)]
pub async fn pick_folder(start: PathBuf) -> Result<Option<PathBuf>, String> {
    const SCRIPT: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = 'Choose a folder'
$dialog.SelectedPath = $env:OMGUI_FOLDER_START
$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
if ($dialog.ShowDialog($owner) -eq 'OK') { [Console]::Out.Write($dialog.SelectedPath) }";
    use omgui_util::exec::NoWindow;
    let output = tokio::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", SCRIPT])
        .env("OMGUI_FOLDER_START", start)
        .no_window()
        .output()
        .await
        .map_err(|error| format!("The folder dialog failed: {error}"))?;
    if !output.status.success() {
        return Err(format!("The folder dialog failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let chosen = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((!chosen.is_empty()).then(|| PathBuf::from(chosen)))
}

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

pub fn browse(app: &App) -> Task<Message> {
    crate::app::task(pick_folder(app.shell.workspace.cwd.clone()), |chosen| Message::Shell(crate::shell::Msg::FolderChosen(chosen)))
}

pub fn switch_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    let path = path.canonicalize().unwrap_or(path);
    if !path.is_dir() {
        app.notify(format!("{} isn't a folder", path.display()));
        return Task::none();
    }
    if path == app.shell.workspace.cwd {
        return Task::none();
    }
    let moved = set_folder(app, path);
    let start = if app.sessions.active.is_some() { sessions::start(app, None) } else { Task::none() };
    Task::batch([moved, start])
}

pub fn set_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    if app.shell.workspace.cwd != path {
        app.shell.workspace.cwd = path.clone();
        crate::script::context_changed(app);
    }
    remember(app, &path);
    app.notify(format!("Working in {}", describe(&path).path));
    Task::batch([panels::files::set_root(app, path.clone()), panels::diff::refresh(app), terminal::follow(app, path)])
}

pub fn remember(app: &mut App, path: &Path) {
    let recent = &mut app.shell.workspace.recent;
    recent.retain(|folder| folder != path);
    recent.insert(0, path.to_owned());
    recent.truncate(8);
}

pub fn activate_project(app: &mut App, project: String, cwd: Option<PathBuf>) -> Task<Message> {
    add_project_tab(app, &project);
    let cwd = cwd.unwrap_or_else(|| app.shell.workspace.cwd.clone());
    if app.shell.workspace.project.as_deref() == Some(project.as_str()) && app.shell.workspace.cwd == cwd {
        return Task::none();
    }
    app.shell.workspace.project = Some(project.clone());
    app.shell.workspace.cwd = cwd.clone();
    crate::script::context_changed(app);
    remember(app, &cwd);
    crate::tools::project_activated(app, &project);
    let saved = omgui_settings::app::ActiveProject { name: project, cwd: cwd.clone() };
    app.edit_config("settings", |config| config.active_project = Some(saved));
    Task::batch([panels::files::set_root(app, cwd.clone()), panels::diff::refresh(app), terminal::follow(app, cwd)])
}

pub fn clear_project(app: &mut App) {
    if app.shell.workspace.project.take().is_some() {
        crate::script::context_changed(app);
    }
    app.edit_config("settings", |config| config.active_project = None);
}

pub fn forget_project(app: &mut App, project: &str) {
    close_tab(app, project);
    crate::shell::sidebar::save_pin(app, true, project, false);
    if app.shell.workspace.project.as_deref() == Some(project) {
        clear_project(app);
    }
}

fn add_project_tab(app: &mut App, project: &str) {
    let open = &mut app.shell.workspace.open_projects;
    if !open.iter().any(|open| open == project) {
        open.push(project.to_owned());
    }
}

pub fn close_tab(app: &mut App, project: &str) { app.shell.workspace.open_projects.retain(|open| open != project) }

pub fn toggle_tabs(app: &mut App) -> Task<Message> {
    let enabled = !app.shell.workspace.project_tabs;
    app.shell.workspace.project_tabs = enabled;
    app.edit_config("settings", |config| config.project_tabs = enabled);
    Task::none()
}

pub fn strip(app: &App) -> Element<'_, Message> {
    let workspace = &app.shell.workspace;
    let tabs = tab_strip(workspace.open_projects.iter().map(|p| {
        let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(Message::Shell(Msg::CloseProjectTab(p.clone()))).style(kit::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
        Tab { label: p.as_str(), icon: None, active: workspace.project.as_deref() == Some(p.as_str()), on: super::sidebar::open_project(p), id: None, trailing: Some(close.into()) }
    }));
    container(super::scrolling_strip(PROJECT_TABS_ID, tabs)).style(kit::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(PROJECT_TABS_HEIGHT).width(Fill).into()
}

pub fn sync_project_tabs(app: &mut App) {
    let mut fresh = Vec::new();
    for session in app.sessions.open.values_mut().filter(|s| !s.tabbed) {
        let Some(root) = session.dom.root() else { continue };
        fresh.extend(root.str_attr(attr::PROJECT).filter(|project| !project.is_empty()).map(str::to_owned));
        session.tabbed = true;
    }
    for project in fresh {
        add_project_tab(app, &project);
    }
}

pub fn step_project_tab(app: &mut App, forward: bool) -> Task<Message> {
    if !app.shell.workspace.project_tabs {
        crate::script::transition_failed(app, "Project tabs are off; turn them on from the palette");
        app.notify("Project tabs are off; turn them on from the palette");
        return Task::none();
    }
    let tabs = &app.shell.workspace.open_projects;
    let Some(last) = tabs.len().checked_sub(1) else {
        crate::script::transition_failed(app, "No project tabs are open");
        app.notify("No project tabs are open");
        return Task::none();
    };
    let index = match (tabs.iter().position(|open| app.shell.workspace.project.as_deref() == Some(open.as_str())), forward) {
        (Some(i), true) => if i == last { 0 } else { i + 1 },
        (Some(i), false) => i.checked_sub(1).unwrap_or(last),
        (None, true) => 0,
        (None, false) => last,
    };
    let project = tabs[index].clone();
    settings::projects::open(app, project)
}
