use omgui_ui_core::shell::workspace::*;
use omgui_ui_session::sessions::StateAccess as _;
use std::path::{Path, PathBuf};

use iced::Alignment::Center;
use iced::widget::{button, container, row, text};
use iced::{Element, Fill, Task};

use super::Msg;
use omgui_ui_core::shell::picker::{Choice, menu, toggle};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, icon, tinted};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens, width};
use omgui_ui_kit::widgets::{Tab, label, plain, tab_strip, width_responsive};
use omgui_ui_panels::panels;
use omgui_ui_session::sessions;
use omgui_ui_settings::settings;
use omgui_ui_terminal::terminal;

pub fn chip(app: &App) -> Element<'_, Message> {
    let cwd = sessions::folder(app, app.sessions().active.as_ref().map(|id| id.as_str()));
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
        let chip = if open { chip } else { omgui_ui_kit::widgets::tip(chip, current.full.clone(), iced::widget::tooltip::Position::Top) };
        container(chip).id(CHIP_ID).max_width(available).clip(true).into()
    })
}

pub(super) fn browse(app: &App) -> Task<Message> {
    omgui_ui_core::app::task(omgui_ui_kit::dialogs::pick_folder(app.shell.workspace.cwd.clone()), |chosen| Message::Shell(omgui_ui_core::shell::Msg::FolderChosen(chosen)))
}

pub(super) fn switch_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    let path = path.canonicalize().unwrap_or(path);
    if !path.is_dir() {
        app.notify(format!("{} isn't a folder", path.display()));
        return Task::none();
    }
    if path == app.shell.workspace.cwd {
        return Task::none();
    }
    let moved = set_folder(app, path);
    let start = if app.sessions().active.is_some() { sessions::start(app, None) } else { Task::none() };
    Task::batch([moved, start])
}

pub fn set_folder(app: &mut App, path: PathBuf) -> Task<Message> {
    let moved = app.shell.workspace.cwd != path;
    if moved {
        app.shell.workspace.cwd = path.clone();
        omgui_ui_profiles::script::context_changed(app);
    }
    remember(app, &path);
    app.notify(format!("Working in {}", describe(&path).path));
    let plugins = if moved { omgui_ui_tools::tools::plugins_cwd_changed(app) } else { Task::none() };
    Task::batch([panels::files::set_root(app, path.clone()), panels::diff::refresh(app), terminal::follow(app, path), plugins])
}

pub(super) fn remember(app: &mut App, path: &Path) {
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
    let moved = app.shell.workspace.cwd != cwd;
    app.shell.workspace.cwd = cwd.clone();
    omgui_ui_profiles::script::context_changed(app);
    remember(app, &cwd);
    omgui_ui_tools::tools::project_activated(app, &project);
    let plugins = if moved { omgui_ui_tools::tools::plugins_cwd_changed(app) } else { Task::none() };
    let saved = omgui_settings::app::ActiveProject { name: project, cwd: cwd.clone() };
    app.edit_config("settings", |config| config.active_project = Some(saved));
    Task::batch([panels::files::set_root(app, cwd.clone()), panels::diff::refresh(app), terminal::follow(app, cwd), plugins])
}

pub fn clear_project(app: &mut App) {
    if app.shell.workspace.project.take().is_some() {
        omgui_ui_profiles::script::context_changed(app);
    }
    app.edit_config("settings", |config| config.active_project = None);
}

pub fn forget_project(app: &mut App, project: &str) {
    close_tab(app, project);
    omgui_ui_core::shell::sidebar::save_pin(app, true, project, false);
    if app.shell.workspace.project.as_deref() == Some(project) {
        clear_project(app);
    }
}

pub fn rename_project(app: &mut App, from: &str, to: &str) {
    let workspace = &mut app.shell.workspace;
    let active = workspace.project.as_deref() == Some(from);
    if active { workspace.project = Some(to.to_owned()); }
    if workspace.open_projects.iter().any(|name| name == to) {
        workspace.open_projects.retain(|name| name != from);
    } else if let Some(name) = workspace.open_projects.iter_mut().find(|name| name.as_str() == from) {
        *name = to.to_owned();
    }
    if app.shell.sidebar.pinned_projects.remove(from) { app.shell.sidebar.pinned_projects.insert(to.to_owned()); }
    app.edit_config("project settings", |config| {
        if config.pinned_projects.remove(from) { config.pinned_projects.insert(to.to_owned()); }
        if let Some(tools) = config.projects.remove(from) { config.projects.insert(to.to_owned(), tools); }
        if let Some(project) = config.active_project.as_mut().filter(|p| p.name == from) {
            project.name = to.to_owned();
        }
    });
    if active { omgui_ui_profiles::script::context_changed(app); }
    omgui_ui_tools::tools::project_renamed(app, from, to);
}

pub(super) fn close_tab(app: &mut App, project: &str) { app.shell.workspace.open_projects.retain(|open| open != project) }

pub fn toggle_tabs(app: &mut App) -> Task<Message> {
    let enabled = !app.shell.workspace.project_tabs;
    app.shell.workspace.project_tabs = enabled;
    app.edit_config("settings", |config| config.project_tabs = enabled);
    Task::none()
}

pub(super) fn strip(app: &App) -> Element<'_, Message> {
    let workspace = &app.shell.workspace;
    let tabs = tab_strip(workspace.open_projects.iter().map(|p| {
        let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(Message::Shell(Msg::CloseProjectTab(p.clone()))).style(kit::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
        Tab { label: p.as_str(), icon: None, active: workspace.project.as_deref() == Some(p.as_str()), on: super::sidebar::open_project(p), id: None, trailing: Some(close.into()) }
    }));
    container(super::scrolling_strip(PROJECT_TABS_ID, tabs)).style(kit::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(PROJECT_TABS_HEIGHT).width(Fill).into()
}

pub fn step_project_tab(app: &mut App, forward: bool) -> Task<Message> {
    if !app.shell.workspace.project_tabs {
        omgui_ui_profiles::script::transition_failed(app, "Project tabs are off; turn them on from the palette");
        app.notify("Project tabs are off; turn them on from the palette");
        return Task::none();
    }
    let tabs = &app.shell.workspace.open_projects;
    let Some(last) = tabs.len().checked_sub(1) else {
        omgui_ui_profiles::script::transition_failed(app, "No project tabs are open");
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
