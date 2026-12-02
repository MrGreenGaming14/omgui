use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::{column, container, row, rule, scrollable, space, text, text_input};
use iced::{Alignment, Element, Fill, Length, Size, Task, window};
use omgui_bus::SessionId;
use omgui_settings::app::{InteropSettings, Layout, ThemeRef, WindowTab};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use crate::kit::widgets::{card, icon_button, label, mono_block, section_header, side_nav, text_button, two_line_row};
use crate::shell::tiles::Tiles;
use crate::{script, settings, tools, usage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigsTab { Models, Tools, Agents, Skills, Rules }

static CONFIGS: [(ConfigsTab, &str, Option<&str>, &str); 5] = [
    (ConfigsTab::Models, "Model roles", Some("Models"), "Which model and effort each role runs on, and where a role falls back when its model fails."),
    (ConfigsTab::Agents, "Agents", Some("Delegation"), "Agent definitions omp can delegate to. Each is a Markdown file with front matter."),
    (ConfigsTab::Skills, "Skills", Some("Delegation"), "Skills load when a task matches their description."),
    (ConfigsTab::Tools, "Tools & MCP", Some("Behavior"), "Built-in tools, MCP servers and remote hosts the harness may call."),
    (ConfigsTab::Rules, "Rules", Some("Behavior"), "Instruction files loaded into every session, in this order."),
];

impl ConfigsTab {
    fn places(self) -> &'static str {
        match self {
            ConfigsTab::Agents => ".omp/agents/ or ~/.omp/agent/agents/",
            ConfigsTab::Skills => ".omp/skills/<name>/SKILL.md or ~/.omp/agent/skills/",
            _ => "RULES.md, AGENTS.md or ~/.omp/agent/RULES.md",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab { General, Peers, Harnesses, Interop, Updates }

const SETTINGS: [(SettingsTab, &str, Option<&str>); 5] =
    [(SettingsTab::General, "General", None), (SettingsTab::Peers, "Peers & sharing", None), (SettingsTab::Harnesses, "Harnesses", None), (SettingsTab::Interop, "Interop", None), (SettingsTab::Updates, "Updates", None)];

#[derive(Debug, Clone, Copy)]
pub enum InteropLimit { Depth, Children, Live }

impl InteropLimit {
    const ALL: [Self; 3] = [Self::Depth, Self::Children, Self::Live];

    fn name(self) -> &'static str {
        match self {
            Self::Depth => "Maximum delegation depth",
            Self::Children => "Maximum live children per parent",
            Self::Live => "Maximum live delegated sessions",
        }
    }

    fn value(self, settings: &InteropSettings) -> usize {
        match self {
            Self::Depth => settings.max_depth,
            Self::Children => settings.max_children,
            Self::Live => settings.max_live,
        }
    }

    fn set(self, settings: &mut InteropSettings, value: usize) {
        match self {
            Self::Depth => settings.max_depth = value,
            Self::Children => settings.max_children = value,
            Self::Live => settings.max_live = value,
        }
    }
}

fn parse_limit(value: &str) -> Option<usize> { usize::try_from(value.trim().parse::<i64>().ok()?).ok() }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocFile {
    pub name: String,
    pub path: PathBuf,
    pub scope: &'static str,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Docs {
    pub files: Vec<DocFile>,
    pub selected: usize,
    pub full: bool,
}

pub fn scan(tab: ConfigsTab, project: &Path, home: Option<&Path>) -> Vec<DocFile> {
    let global = home.map(|home| home.join(".omp/agent"));
    let list = |dir: &Path, skill: bool| -> Vec<(PathBuf, String)> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut files: Vec<_> = match skill {
            true => entries.map(|path| path.join("SKILL.md")).filter(|path| path.is_file()).collect(),
            false => entries.filter(|path| path.extension().is_some_and(|ext| ext == "md")).collect(),
        };
        files.sort();
        let name = |path: &Path| if skill { path.parent().and_then(Path::file_name) } else { path.file_stem() }.map(|name| name.to_string_lossy().into_owned());
        files.into_iter().map(|path| (path.clone(), name(&path).unwrap_or_default())).collect()
    };
    let mut found: Vec<(PathBuf, String, &'static str)> = Vec::new();
    let mut add = |files: Vec<(PathBuf, String)>, scope| found.extend(files.into_iter().map(|(path, name)| (path, name, scope)));
    match tab {
        ConfigsTab::Agents | ConfigsTab::Skills => {
            let (local, shared, skill) = if tab == ConfigsTab::Agents { (".omp/agents", "agents", false) } else { (".omp/skills", "skills", true) };
            add(list(&project.join(local), skill), "This project");
            if let Some(global) = &global {
                add(list(&global.join(shared), skill), "All projects");
            }
        }
        ConfigsTab::Rules => {
            add(global.iter().map(|global| (global.join("RULES.md"), "RULES.md".to_owned())).collect(), "All projects");
            add(["RULES.md", "AGENTS.md", "CLAUDE.md"].map(|name| (project.join(name), name.to_owned())).to_vec(), "This project");
        }
        ConfigsTab::Models | ConfigsTab::Tools => {}
    }
    found.into_iter().filter_map(|(path, name, scope)| Some(DocFile { text: std::fs::read_to_string(&path).ok()?, name, path, scope })).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay { Usage, Configs(ConfigsTab), Settings(SettingsTab), ConfirmScript { run: u64 },
    #[cfg(windows)]
    ConfirmQuit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detached {
    Tab(String),
    Transcript(SessionId),
}

#[derive(Default)]
pub struct Windows {
    pub overlay: Option<Overlay>,
    pub docs: Docs,
    interop_limits: [Option<String>; 3],
    pub main: Option<window::Id>,
    pub focused: Option<window::Id>,
    pub detached: Vec<(window::Id, Detached)>,
    pub tray: bool,
}

impl Windows {
    pub fn is_detached(&self, tab: &str) -> bool { self.detached.iter().any(|(_, what)| matches!(what, Detached::Tab(t) if t == tab)) }
    fn find(&self, what: &Detached) -> Option<window::Id> { self.detached.iter().find(|(_, shown)| shown == what).map(|(id, _)| *id) }
}

#[derive(Debug, Clone)]
pub enum Msg {
    OpenUsage,
    OpenConfigs(ConfigsTab),
    PickDoc(usize),
    ToggleDocFull,
    OpenSettings(SettingsTab),
    InteropEnabled(bool),
    InteropHarness { harness: String, injection: bool, enabled: bool },
    EditInteropLimit(InteropLimit, String),
    SaveInteropLimits,
    CloseOverlay,
    Detach(String),
    Show(String),
    Dismiss(String),
    Remove(String),
    ReattachTab(String),
    Reattach(window::Id),
    #[cfg(windows)]
    TrayPoll,
    #[cfg(windows)]
    TrayReady(window::Id, Result<(), String>),
    #[cfg(windows)]
    TrayHint(bool),
    #[cfg(windows)]
    SetCloseToTray(bool),
    #[cfg(windows)]
    TrayQuit,
    #[cfg(windows)]
    QuitConfirmed,
}

fn settings_for(size: Size) -> window::Settings {
    window::Settings {
        size,
        min_size: Some(Size::new(width(LayoutRole::MinWidth), width(LayoutRole::MinHeight))),
        #[cfg(windows)]
        icon: Some(window_icon()),
        ..window::Settings::default()
    }
}

#[cfg(windows)]
pub(super) fn icon_rgba() -> (Vec<u8>, u32, u32) {
    let image = image::load_from_memory_with_format(
        include_bytes!("../../icons/omp.ico"),
        image::ImageFormat::Ico,
    )
    .expect("bundled OMP icon should decode")
    .into_rgba8();
    let (width, height) = image.dimensions();
    (image.into_raw(), width, height)
}

#[cfg(windows)]
fn window_icon() -> window::Icon {
    let (rgba, width, height) = icon_rgba();
    window::icon::from_rgba(rgba, width, height)
        .expect("bundled OMP icon should have valid RGBA dimensions")
}

fn own(msg: Msg) -> Message { Message::Shell(crate::shell::Msg::Window(msg)) }

pub fn open_main(app: &mut App) -> Task<Message> {
    let settings = settings_for(Size::new(width(LayoutRole::MainWidth), width(LayoutRole::MainHeight)));
    #[cfg(windows)]
    let settings = window::Settings { exit_on_close_request: false, ..settings };
    let (id, open) = window::open(settings);
    (app.shell.windows.main, app.shell.windows.focused) = (Some(id), Some(id));
    open.discard()
}

pub fn main_blurred(app: &App) -> bool {
    let w = &app.shell.windows;
    w.main.is_some_and(|main| w.focused != Some(main))
}

pub fn background(app: &App) -> bool {
    let w = &app.shell.windows;
    w.focused.is_none() && (cfg!(windows) || w.main.is_some())
}

/// True while the main window is hidden in the system tray.
pub fn in_tray(app: &App) -> bool { app.shell.windows.tray }

pub fn close_overlay(app: &mut App) {
    if matches!(app.shell.windows.overlay.take(), Some(Overlay::ConfirmScript { .. })) {
        script::cancel_pending(app);
    }
}

fn replace_overlay(app: &mut App, overlay: Overlay) {
    close_overlay(app);
    app.shell.windows.overlay = Some(overlay);
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        #[cfg(windows)]
        Msg::TrayPoll => super::tray::poll(app),
        #[cfg(windows)]
        Msg::TrayReady(id, result) => {
            if app.shell.windows.main != Some(id) { return Task::none() }
            if let Err(error) = result {
                app.notify(format!("Can't open the system tray icon: {error}"));
                return if app.shell.windows.tray { super::tray::restore(app) } else { Task::none() };
            }
            let first = !app.shell.windows.tray
                && app.services.config.load().map_or(true, |config| !config.tray_hint_seen);
            app.shell.windows.tray = true;
            app.shell.windows.focused = None;
            let mut tasks: Vec<Task<Message>> = app.shell.windows.detached.iter()
                .map(|(detached, _)| window::set_mode(*detached, window::Mode::Hidden))
                .collect();
            tasks.push(window::set_mode(id, window::Mode::Hidden));
            if first { tasks.push(super::tray::first_close()) }
            Task::batch(tasks)
        }
        #[cfg(windows)]
        Msg::TrayHint(shown) => {
            if shown {
                app.edit_config("system tray settings", |config| config.tray_hint_seen = true);
            }
            Task::none()
        }
        #[cfg(windows)]
        Msg::SetCloseToTray(keep) => {
            app.edit_config("window close settings", |config| config.close_to_tray = Some(keep));
            Task::none()
        }
        #[cfg(windows)]
        Msg::TrayQuit => {
            if super::tray::active_work(app) == (0, 0) { return iced::exit() }
            replace_overlay(app, Overlay::ConfirmQuit);
            super::tray::restore(app)
        }
        #[cfg(windows)]
        Msg::QuitConfirmed => iced::exit(),
        Msg::OpenUsage => {
            replace_overlay(app, Overlay::Usage);
            usage::refresh(app)
        }
        Msg::OpenConfigs(tab) => {
            replace_overlay(app, Overlay::Configs(tab));
            app.shell.windows.docs = Docs { files: scan(tab, &app.shell.workspace.cwd, omgui_util::fs::home().as_deref()), selected: 0, full: false };
            let load = match tab {
                ConfigsTab::Models => settings::models::open_configs(app),
                ConfigsTab::Agents => settings::agents::open(app),
                _ => Task::none(),
            };
            app.shell.screen = None;
            load
        }
        Msg::PickDoc(index) => {
            let docs = &mut app.shell.windows.docs;
            docs.selected = index.min(docs.files.len().saturating_sub(1));
            Task::none()
        }
        Msg::ToggleDocFull => {
            app.shell.windows.docs.full = !app.shell.windows.docs.full;
            Task::none()
        }
        Msg::OpenSettings(tab) => {
            replace_overlay(app, Overlay::Settings(tab));
            let load = match tab {
                SettingsTab::Harnesses => settings::models::open_signin(app),
                SettingsTab::Updates => settings::updates::open(app),
                SettingsTab::Peers => settings::peers::refresh(app),
                SettingsTab::Interop => {
                    app.shell.windows.interop_limits = Default::default();
                    Task::none()
                }
                SettingsTab::General => Task::none(),
            };
            app.shell.screen = None;
            load
        }
        Msg::InteropEnabled(enabled) => {
            app.edit_config("interop settings", |config| config.interop.enabled = enabled);
            Task::none()
        }
        Msg::InteropHarness { harness, injection, enabled } => {
            if harness != "antigravity" {
                app.edit_config("interop settings", |config| {
                    let policy = config.interop.harness.entry(harness.clone()).or_default();
                    if injection { policy.inject = enabled } else { policy.target = enabled }
                    if *policy == Default::default() { config.interop.harness.remove(&harness); }
                });
            }
            Task::none()
        }
        Msg::EditInteropLimit(limit, value) => {
            app.shell.windows.interop_limits[limit as usize] = Some(value);
            Task::none()
        }
        Msg::SaveInteropLimits => {
            let drafts = &app.shell.windows.interop_limits;
            let updates: Option<Vec<_>> = InteropLimit::ALL.into_iter().filter_map(|limit| {
                drafts[limit as usize].as_deref().map(|value| parse_limit(value).map(|value| (limit, value)))
            }).collect();
            if let Some(updates) = updates.filter(|values| !values.is_empty())
                && app.edit_config("interop limits", |config| {
                    for (limit, value) in updates { limit.set(&mut config.interop, value); }
                }).is_some()
            {
                app.shell.windows.interop_limits = Default::default();
            }
            Task::none()
        }
        Msg::CloseOverlay => {
            close_overlay(app);
            Task::none()
        }
        Msg::Detach(tab) => detach(app, Detached::Tab(tab)),
        Msg::Show(tab) => app.shell.windows.find(&Detached::Tab(tab)).map_or_else(Task::none, window::gain_focus),
        Msg::Dismiss(tab) => match app.shell.windows.find(&Detached::Tab(tab)) {
            Some(id) => {
                let (_, closed) = forget(app, id);
                Task::batch([closed, window::close(id)])
            }
            None => Task::none(),
        },
        Msg::Remove(tab) => {
            // The last remaining tile cannot be closed; keep its window too.
            if let Some((pane, index)) = app.shell.tiles.find(&tab) {
                if !app.shell.tiles.can_close(pane) {
                    return Task::none();
                }
                app.shell.tiles.close(pane, index);
            }
            app.shell.tiles.remove_hidden_tab(&tab);
            update(app, Msg::Dismiss(tab))
        }
        Msg::ReattachTab(tab) => match app.shell.windows.find(&Detached::Tab(tab)) {
            Some(id) => update(app, Msg::Reattach(id)),
            None => Task::none(),
        },
        Msg::Reattach(id) => {
            let (what, closed) = forget(app, id);
            let Some(what) = what else { return Task::none() };
            let task = match what {
                Detached::Tab(tab) => {
                    app.shell.tiles.open(&tab, true);
                    Task::none()
                }
                Detached::Transcript(_) => crate::shell::open_tab(app, "agents"),
            };
            Task::batch([task, closed, window::close(id)])
        }
    }
}

pub fn event(app: &mut App, id: window::Id, event: window::Event) -> Task<Message> {
    match event {
        #[cfg(windows)]
        window::Event::CloseRequested if app.shell.windows.main == Some(id) => {
            if close_to_tray(app) { super::tray::prepare(app, id) } else { iced::exit() }
        }
        window::Event::Closed if app.shell.windows.main == Some(id) => iced::exit(),
        window::Event::Closed => {
            let (what, closed) = forget(app, id);
            match what {
                Some(Detached::Tab(tab)) if !app.shell.tiles.contains(&tab) => {
                    app.shell.tiles.open(&tab, true);
                    closed
                }
                _ => closed,
            }
        }
        window::Event::Resized(size) => {
            resized(app, id, size);
            Task::none()
        }
        window::Event::FileDropped(path) => {
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("omgui-profile")) {
                settings::profiles::import_path(app, path)
            } else {
                crate::chat::file_dropped(app, path)
            }
        }
        window::Event::Focused => {
            app.shell.windows.focused = Some(id);
            Task::none()
        }
        window::Event::Unfocused => {
            if app.shell.windows.focused == Some(id) {
                app.shell.windows.focused = None;
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Opens an OS window for `what` at `size` without touching the tile layout's
/// window rows (`apply_layout` manages those itself).
fn spawn_at(app: &mut App, what: Detached, size: Size) -> Task<Message> {
    if let Some(id) = app.shell.windows.find(&what) {
        return window::gain_focus(id);
    }
    let (id, open) = window::open(settings_for(size));
    app.shell.windows.detached.push((id, what));
    let open: Task<Message> = open.discard();
    if app.shell.windows.tray { open.chain(window::set_mode(id, window::Mode::Hidden)) } else { open }
}

pub fn detach(app: &mut App, what: Detached) -> Task<Message> {
    let size = match &what {
        Detached::Tab(tab) if tab.starts_with("surface") => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
        Detached::Tab(_) => Size::new(width(LayoutRole::DetachWidth), width(LayoutRole::DetachHeight)),
        _ => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
    };
    if app.shell.windows.find(&what).is_none() {
        if let Detached::Tab(tab) = &what {
            app.shell.tiles.windows.push(WindowTab { tab: tab.clone(), width: size.width, height: size.height });
            app.shell.tiles.touch();
        }
    }
    spawn_at(app, what, size)
}

fn forget(app: &mut App, id: window::Id) -> (Option<Detached>, Task<Message>) {
    let windows = &mut app.shell.windows;
    let Some(index) = windows.detached.iter().position(|(window, _)| *window == id) else { return (None, Task::none()) };
    let (_, what) = windows.detached.remove(index);
    if let Detached::Tab(tab) = &what {
        app.shell.tiles.windows.retain(|w| w.tab != *tab);
        app.shell.tiles.touch();
    }
    let closed = match &what {
        Detached::Transcript(key) if !app.sessions.is_active(key.as_str()) => crate::sessions::close(app, key.as_str(), false),
        _ => Task::none(),
    };
    (Some(what), closed)
}

fn resized(app: &mut App, id: window::Id, size: Size) {
    let Some((_, what)) = app.shell.windows.detached.iter().find(|(window, _)| *window == id) else { return };
    let Detached::Tab(tab) = what else { return };
    if let Some(win) = app.shell.tiles.windows.iter_mut().find(|w| w.tab == *tab) {
        if (win.width - size.width).abs() > 0.5 || (win.height - size.height).abs() > 0.5 {
            (win.width, win.height) = (size.width, size.height);
            app.shell.tiles.touch();
        }
    }
}

pub fn detach_transcript(app: &mut App, id: SessionId) -> Task<Message> { detach(app, Detached::Transcript(id)) }
/// Replaces the tile layout with `layout` and reconciles open windows.
pub(crate) fn apply_layout(app: &mut App, layout: &Layout) -> Task<Message> {
    let old_sizes: HashMap<String, (f32, f32)> = app.shell.tiles.windows.iter()
        .map(|w| (w.tab.clone(), (w.width, w.height)))
        .collect();
    app.shell.tiles = Tiles::from_layout(layout);
    let wanted: HashMap<&str, ()> = app.shell.tiles.windows.iter()
        .map(|w| (w.tab.as_str(), ()))
        .collect();
    let mut tasks = Vec::new();
    let mut kept = Vec::with_capacity(app.shell.windows.detached.len());
    for (id, what) in std::mem::take(&mut app.shell.windows.detached) {
        match &what {
            Detached::Transcript(_) => kept.push((id, what)),
            Detached::Tab(tab) if wanted.contains_key(tab.as_str()) => kept.push((id, what)),
            Detached::Tab(_) => tasks.push(window::close(id)),
        }
    }
    app.shell.windows.detached = kept;
    let rows = app.shell.tiles.windows.clone();
    for win in &rows {
        let size = Size::new(win.width, win.height);
        if let Some(id) = app.shell.windows.find(&Detached::Tab(win.tab.clone())) {
            let moved = old_sizes.get(&win.tab).is_some_and(|&(w, h)| {
                (w - size.width).abs() > 0.5 || (h - size.height).abs() > 0.5
            });
            if moved {
                tasks.push(window::resize(id, size));
            }
        } else {
            tasks.push(spawn_at(app, Detached::Tab(win.tab.clone()), size));
        }
    }
    Task::batch(tasks)
}

fn detached_title(app: &App, what: &Detached) -> String {
    match what {
        Detached::Tab(tab) => crate::shell::tiles::title(app, tab).map(|title| title.to_owned()).unwrap_or_else(|| tab.clone()),
        Detached::Transcript(key) => {
            let session = app.sessions.get(key.as_str());
            let named = session.and_then(|s| if let crate::sessions::Source::Copy { title: Some(title) } = &s.source { Some(title) } else { None });
            named.cloned().or_else(|| session.and_then(|s| Some(s.summary()?.title.clone()))).unwrap_or_else(|| "Subagent transcript".to_owned())
        }
    }
}

pub fn title(app: &App, id: window::Id) -> String {
    match app.shell.windows.detached.iter().find(|(window, _)| *window == id) {
        Some((_, what)) => format!("{} — Oh My GUI", detached_title(app, what)),
        None => "Oh My GUI".to_owned(),
    }
}

pub fn view(app: &App, id: window::Id) -> Element<'_, Message> {
    let Some((_, what)) = app.shell.windows.detached.iter().find(|(window, _)| *window == id) else { return crate::shell::view(app) };
    let body = match what {
        Detached::Tab(tab) if crate::shell::tiles::title(app, tab).is_none() => {
            let on_remove = match app.shell.tiles.find(tab) {
                Some((pane, _)) if !app.shell.tiles.can_close(pane) => None,
                _ => Some(own(Msg::Remove(tab.clone()))),
            };
            crate::shell::tiles::unknown_kind(tab, on_remove)
        }
        Detached::Tab(tab) => crate::shell::tiles::view_kind(app, tab),
        Detached::Transcript(key) if app.sessions.get(key.as_str()).is_some() => crate::chat::view(app, Some(key)),
        Detached::Transcript(_) => container(label("This transcript is no longer open", TextRole::Body, Tone::Muted)).center(Fill).into(),
    };
    let header = row![tinted(Icon::ExternalLink, TextRole::Body, Tone::Muted), label(detached_title(app, what), TextRole::Body, Tone::Normal).width(Fill)]
        .push(text_button("Reattach", ButtonKind::Ghost, Some(own(Msg::Reattach(id)))))
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center);
    let header = container(header).padding([sp(SpaceRole::Xs), sp(SpaceRole::M)]).style(style::container(Surface::Side));
    container(column![header, rule::horizontal(1).style(style::rule), settings::profiles::import_notice(app), container(body).width(Fill).height(Fill)]).style(style::container(Surface::Ground)).width(Fill).height(Fill).into()
}

fn window_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content).style(style::container(Surface::Popup)).width(width(LayoutRole::WindowWidth)).height(width(LayoutRole::WindowHeight)).clip(true).into()
}

pub fn overlay_view(app: &App, overlay: Overlay) -> Element<'_, Message> {
    match overlay {
        Overlay::Usage => usage::view(app),
        Overlay::Configs(tab) => configs_view(app, tab),
        Overlay::Settings(tab) => settings_view(app, tab),
        Overlay::ConfirmScript { run } => confirm_script_view(app, run),
        #[cfg(windows)]
        Overlay::ConfirmQuit => {
            let (turns, agents) = super::tray::active_work(app);
            let noun = if agents == 1 { "agent is" } else { "agents are" };
            let detail = if agents > 0 { format!("{agents} {noun} still running. Quit anyway?") }
                else if turns == 1 { "A session is still running. Quit anyway?".into() }
                else { format!("{turns} sessions are still running. Quit anyway?") };
            dialog_frame(crate::kit::widgets::confirm(detail, "Quit OMGUI", "Keep running",
                Some(own(Msg::QuitConfirmed)), own(Msg::CloseOverlay)))
        }
    }
}

fn confirm_script_view(app: &App, run: u64) -> Element<'_, Message> {
    let cancel = text_button("Cancel", ButtonKind::Ghost, Some(own(Msg::CloseOverlay)));
    let Some((name, actions)) = script::pending(app, run) else {
        return dialog_frame(column![
            label("This script run is no longer pending.", TextRole::Body, Tone::Muted),
            cancel,
        ].spacing(sp(SpaceRole::M)));
    };
    let listing = column(actions.iter().filter_map(|action| {
        let (kind, payload) = match action {
            script::Action::Shell(payload) => ("Shell command", payload),
            script::Action::Prompt(payload) => ("Prompt", payload),
            _ => return None,
        };
        let code = label(payload.as_str(), TextRole::Mono, Tone::Normal).wrapping(text::Wrapping::None);
        Some(column![label(kind, TextRole::Label, Tone::Muted), code].spacing(sp(SpaceRole::Xs)).into())
    })).spacing(sp(SpaceRole::M));
    let listing = scrollable(listing).height(Fill).style(style::scrollbar)
        .direction(scrollable::Direction::Both { vertical: Default::default(), horizontal: Default::default() });
    let confirm = |trust| Some(Message::Script(script::Msg::Confirm { run, trust }));
    let choices = row![
        text_button("Run once", ButtonKind::Primary, confirm(false)),
        text_button("Trust this code", ButtonKind::Secondary, confirm(true)),
        cancel,
    ].spacing(sp(SpaceRole::S)).wrap();
    dialog_frame(column![
        label("Approve imported script", TextRole::Heading, Tone::Normal),
        label(format!("{name} wants to run the following:"), TextRole::Body, Tone::Normal),
        listing,
        label("Trusting this code lets it run shell commands and send prompts without asking again, including different commands or prompts it generates in future runs.", TextRole::Label, Tone::Warn),
        choices,
    ].spacing(sp(SpaceRole::M)))
}

fn dialog_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content).width(width(LayoutRole::PopupWidth)).height(width(LayoutRole::WindowHeight))
        .padding(sp(SpaceRole::L)).style(style::container(Surface::Popup)).clip(true).into()
}

fn configs_view(app: &App, tab: ConfigsTab) -> Element<'_, Message> {
    let documents = matches!(tab, ConfigsTab::Agents | ConfigsTab::Skills | ConfigsTab::Rules);
    if app.shell.windows.docs.full && documents {
        return window_frame(docs_view(app, tab));
    }
    let content = match tab {
        ConfigsTab::Models => settings::models::view_configs(app),
        ConfigsTab::Tools => tools::view_tab(app, "tools").unwrap_or_else(|| space().into()),
        ConfigsTab::Agents => settings::agents::view_configs(app).unwrap_or_else(|| docs_view(app, tab)),
        _ => docs_view(app, tab),
    };
    let close = icon_button(Icon::X, "Close", Some(own(Msg::CloseOverlay)));
    let &(_, title, _, blurb) = CONFIGS.iter().find(|row| row.0 == tab).expect("every tab has a row");
    let body = column![section_header(title, [close]), label(blurb, TextRole::Label, Tone::Muted), container(content).height(Fill)];
    let nav = CONFIGS.map(|(tab, label, group, _)| (tab, label, group));
    window_frame(side_nav(None, &nav, tab, |tab| own(Msg::OpenConfigs(tab)), body.spacing(sp(SpaceRole::M)).into()))
}

fn docs_view(app: &App, tab: ConfigsTab) -> Element<'_, Message> {
    let docs = &app.shell.windows.docs;
    let Some(file) = docs.files.get(docs.selected) else {
        return card(label(format!("Nothing yet. omp reads these from {}.", tab.places()), TextRole::Body, Tone::Muted)).width(Fill).into();
    };
    let rows = docs.files.iter().enumerate().map(|(index, file)| two_line_row(file.name.as_str(), file.scope, index == docs.selected, own(Msg::PickDoc(index))));
    let list = column(rows).spacing(sp(SpaceRole::Xs)).width(width(LayoutRole::NavWidth));
    let full = if docs.full { "Exit full screen" } else { "Full screen" };
    let toolbar = row![label(file.path.display().to_string(), TextRole::Caption, Tone::Muted).width(Fill), label(format!("{} lines", file.text.lines().count()), TextRole::Caption, Tone::Faint)]
        .push(text_button(full, ButtonKind::Ghost, Some(own(Msg::ToggleDocFull))))
        .spacing(sp(SpaceRole::M))
        .align_y(Alignment::Center);
    let content = scrollable(mono_block(file.text.as_str())).direction(scrollable::Direction::Both { vertical: Default::default(), horizontal: Default::default() });
    let viewer = column![toolbar, content.height(if docs.full { Length::Fill } else { Length::Fixed(width(LayoutRole::ListWidth)) })].spacing(sp(SpaceRole::S)).width(Fill);
    if docs.full {
        return container(viewer).padding(sp(SpaceRole::Xl)).style(style::container(Surface::Ground)).width(Fill).height(Fill).into();
    }
    row![list, viewer].spacing(sp(SpaceRole::L)).into()
}

fn settings_view(app: &App, tab: SettingsTab) -> Element<'_, Message> {
    let content = match tab {
        SettingsTab::General => general_settings(app),
        SettingsTab::Peers => settings::peers::view_tab(app, "peers").unwrap_or_else(|| space().into()),
        SettingsTab::Harnesses => settings::models::view_signin(app),
        SettingsTab::Updates => settings::updates::view_screen(app),
        SettingsTab::Interop => interop_settings(app),
    };
    let close = icon_button(Icon::X, "Close", Some(own(Msg::CloseOverlay)));
    let title = SETTINGS.iter().find(|row| row.0 == tab).map_or("", |row| row.1);
    let body = column![section_header(title, [close]), container(content).height(Fill)].spacing(sp(SpaceRole::M));
    window_frame(side_nav(Some("Settings"), &SETTINGS, tab, |tab| own(Msg::OpenSettings(tab)), body.into()))
}

fn general_settings(app: &App) -> Element<'_, Message> {
    let current = app.shell.appearance.theme.as_str();
    let choices = crate::kit::theme::theme_choices().into_iter().map(|(id, name)| {
        let kind = if id == current { ButtonKind::Primary } else { ButtonKind::Secondary };
        text_button(name, kind, Some(Message::Shell(crate::shell::Msg::SetTheme(ThemeRef(id)))))
    });
    let help = column![label("Theme", TextRole::Body, Tone::Normal), label("Follows your system unless set", TextRole::Label, Tone::Faint)].width(Fill);
    let setting = row![help, row(choices).spacing(sp(SpaceRole::Xs))].spacing(sp(SpaceRole::L)).align_y(Alignment::Center);
    let appearance = row![label("Appearance", TextRole::Body, Tone::Normal), text_button("Appearance…", ButtonKind::Secondary, Some(Message::Run("appearance.open".into())))].spacing(sp(SpaceRole::L)).align_y(Alignment::Center);
    let profiles = row![label("Profiles", TextRole::Body, Tone::Normal), text_button("Profiles…", ButtonKind::Secondary, Some(Message::Run("profiles.open".into())))].spacing(sp(SpaceRole::L)).align_y(Alignment::Center);
    let settings = column![setting, appearance, profiles];
    #[cfg(windows)]
    let settings = settings.push({
        let keep = close_to_tray(app);
        let option = |label, value| text_button(label, if keep == value { ButtonKind::Primary } else { ButtonKind::Secondary },
            Some(own(Msg::SetCloseToTray(value))));
        row![label("When I close the window", TextRole::Body, Tone::Normal).width(Fill),
            option("Keep running in the tray", true), option("Quit OMGUI", false)]
            .spacing(sp(SpaceRole::S)).align_y(Alignment::Center)
    });
    settings.push(rule::horizontal(1).style(style::rule)).spacing(sp(SpaceRole::M)).into()
}

#[cfg(windows)]
fn close_to_tray(app: &App) -> bool {
    app.services.config.load().ok().and_then(|config| config.close_to_tray).unwrap_or(true)
}


fn interop_settings(app: &App) -> Element<'_, Message> {
    let Ok(config) = app.services.config.load() else {
        return label("Interop settings could not be read.", TextRole::Body, Tone::Muted).into();
    };
    let enabled = config.interop.enabled;
    let mut controls = column![
        iced::widget::checkbox(enabled).label("Enable interop").on_toggle(|value| own(Msg::InteropEnabled(value))),
        label("Tool availability is applied when a session starts. Turning off injection disables calls from existing sessions.", TextRole::Caption, Tone::Muted),
    ].spacing(sp(SpaceRole::M));
    for harness in app.services.harnesses.list.iter().filter(|harness| harness.id != "antigravity") {
        let policy = config.interop.harness.get(&harness.id).cloned().unwrap_or_default();
        let control = |title, checked, injection| {
            let id = harness.id.clone();
            iced::widget::checkbox(checked).label(title).on_toggle_maybe(enabled.then_some(move |enabled| {
                own(Msg::InteropHarness { harness: id.clone(), injection, enabled })
            }))
        };
        controls = controls.push(row![
            label(harness.label.clone(), TextRole::Body, Tone::Normal).width(Fill),
            control("Inject session tools", policy.inject, true),
            control("Allow delegation target", policy.target, false),
        ].spacing(sp(SpaceRole::M)).align_y(Alignment::Center));
    }
    let drafts = &app.shell.windows.interop_limits;
    let invalid = drafts.iter().flatten().any(|value| parse_limit(value).is_none());
    let save = (enabled && !invalid && drafts.iter().any(Option::is_some)).then(|| own(Msg::SaveInteropLimits));
    let limits = InteropLimit::ALL.into_iter().map(|limit| {
        let current = limit.value(&config.interop).to_string();
        let value = drafts[limit as usize].as_deref().unwrap_or(&current);
        let input = text_input("0", value)
            .on_input_maybe(enabled.then_some(move |value| own(Msg::EditInteropLimit(limit, value))))
            .on_submit_maybe(save.clone()).style(style::input)
            .padding(sp(SpaceRole::S)).width(sp(SpaceRole::Xl) * 4.0);
        row![label(limit.name(), TextRole::Body, Tone::Normal).width(Fill), input]
            .spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    controls = controls.push(rule::horizontal(1).style(style::rule))
        .push(label("Delegation limits", TextRole::Heading, Tone::Normal))
        .extend(limits)
        .push(invalid.then(|| label("Enter a non-negative whole number for each limit.", TextRole::Caption, Tone::Danger)))
        .push(text_button("Save limits", ButtonKind::Secondary, save.clone()));
    scrollable(controls).into()
}
