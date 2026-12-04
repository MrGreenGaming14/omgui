use crate::chat::StateAccess as _;
use crate::sessions::StateAccess as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::{column, container, opaque, row, rule, scrollable, space, text, text_input};
use iced::{Alignment, Element, Fill, FillPortion, Length, Padding, Size, Task, window};
use omgui_bus::SessionId;
use omgui_settings::app::{CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, InteropSettings, Layout, ThemeRef, WindowTab};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{Backdrop, ChromePaint, LayoutRole, SpaceRole, TextRole, sp, tokens, width};
use crate::kit::widgets::{card, icon_button, label, mono_block, section_header, side_nav, text_button, two_line_row};
use crate::shell::tiles::Tiles;
use crate::{script, settings, tools, usage};

#[cfg(windows)]
pub(crate) mod effects;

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
    pub chat_line_draft: Option<String>,
    pub chat_line_synced: Option<u16>,
    pub docs: Docs,
    interop_limits: [Option<String>; 3],
    pub main: Option<window::Id>,
    pub focused: Option<window::Id>,
    pub detached: Vec<(window::Id, Detached)>,
    pub tray: bool,
    pub effects: Effects,
    /// Device pixels per logical pixel, per open window.
    scales: HashMap<window::Id, f32>,
}

impl Windows {
    pub fn is_detached(&self, tab: &str) -> bool { self.detached.iter().any(|(_, what)| matches!(what, Detached::Tab(t) if t == tab)) }
    fn find(&self, what: &Detached) -> Option<window::Id> { self.detached.iter().find(|(_, shown)| shown == what).map(|(id, _)| *id) }
    /// Device pixels per logical pixel of the window showing `tab`: its own when detached, else the main one's.
    pub fn scale_for(&self, tab: &str) -> f32 {
        self.find(&Detached::Tab(tab.to_owned())).or(self.main).and_then(|id| self.scales.get(&id)).copied().unwrap_or(1.0)
    }
}
/// Native window-effect state. Lets `sync_effects` skip windows whose last
/// applied effect set already matches the active theme.
#[derive(Debug, Default)]
pub struct Effects {
    applied: HashMap<window::Id, AppliedEffects>,
    /// Where the unsupported-effects notice stands this session.
    notice: EffectsNotice,
}

/// A resolved snapshot of the native effects a window should have right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppliedEffects {
    /// Whole-window opacity, 0.3–1.0.
    pub opacity: f32,
    /// System backdrop; `None` keeps the opaque surface.
    pub backdrop: Backdrop,
    /// Caption background as COLORREF; `None` (= system) restores the native colour.
    pub caption_bg: Option<u32>,
    /// Caption text as COLORREF; `None` restores the native colour.
    pub caption_fg: Option<u32>,
    /// Window border as COLORREF; `None` restores the native colour.
    pub border: Option<u32>,
    /// Whether the theme is dark (the immersive dark-mode toggle on Windows 10).
    pub dark_mode: bool,
}

impl Default for AppliedEffects {
    fn default() -> Self {
        Self { opacity: 1.0, backdrop: Backdrop::None, caption_bg: None, caption_fg: None, border: None, dark_mode: false }
    }
}
/// Where the unsupported-effects notice stands this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum EffectsNotice {
    /// Not shown yet; the next effect sync adds it.
    #[default]
    Waiting,
    /// Shown once; the sync brings it back if a newer notice evicts it before
    /// the user dismisses the slot.
    Shown,
    /// The slot emptied after the notice was in it (dismissed); never again.
    Dismissed,
}


/// Whether the current renderer composites the window surface with alpha.
///
/// The phase 6 spike measured both wgpu backends iced_wgpu 0.14 uses: Vulkan
/// (the default) offers `PreMultiplied` but shows no DWM backdrop, and DX12
/// only offers `Opaque` (reaching `Dx12SwapchainKind::DxgiFromVisual` would
/// need `InstanceDescriptor::with_env`, which iced does not expose). Until a
/// positive native control proves otherwise, system backdrops stay disabled:
/// a theme asking for one gets a notice and an opaque surface.
pub(crate) fn backdrop_supported() -> bool {
    false
}

/// Converts an iced colour to a Win32 COLORREF (`0x00BBGGRR`); DWM drops alpha.
fn color_to_colorref(color: iced::Color) -> u32 {
    let [r, g, b, _] = color.into_rgba8();
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// Rounds whole-window opacity to the byte alpha `SetLayeredWindowAttributes` takes.
#[cfg_attr(not(windows), allow(dead_code))]
fn opacity_alpha(opacity: f32) -> u8 {
    (opacity.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The effect snapshot `tokens` wants. A theme that sets no window key yields `AppliedEffects::default()`.
fn desired_effects(tokens: &crate::kit::theme::TokenSet) -> AppliedEffects {
    let colorref = |p: ChromePaint| tokens.chrome(p).map(color_to_colorref);
    let (caption_bg, caption_fg, border) = (colorref(tokens.window.caption_bg), colorref(tokens.window.caption_fg), colorref(tokens.window.border));
    let opted_in = caption_bg.is_some() || caption_fg.is_some() || border.is_some();
    AppliedEffects {
        opacity: tokens.window_opacity(),
        backdrop: if backdrop_supported() { tokens.window_backdrop() } else { Backdrop::None },
        caption_bg,
        caption_fg,
        border,
        // Windows 10 only understands the dark-mode caption; apply it only for opted-in dark themes.
        dark_mode: opted_in && tokens.is_dark(),
    }
}

/// The one notice a theme earns for effects this build cannot show, if any.
fn unsupported_notice(tokens: &crate::kit::theme::TokenSet, windows: bool) -> Option<&'static str> {
    let backdrop = tokens.window_backdrop() != Backdrop::None;
    let faded = tokens.window_opacity() < 1.0;
    if !windows && (backdrop || faded) {
        Some(match (backdrop, faded) {
            (true, true) => "Theme: window backdrop and opacity are not supported on this platform",
            (true, false) => "Theme: window backdrop is not supported on this platform",
            (false, true) => "Theme: window opacity is not supported on this platform",
            (false, false) => unreachable!("guarded by the outer condition"),
        })
    } else if backdrop && !backdrop_supported() {
        Some("Theme: window backdrop is not supported by the renderer; the window shows without a system backdrop")
    } else {
        None
    }
}

impl Effects {
    /// Records `desired` for every id that does not already have it and returns those ids.
    fn pending(&mut self, ids: impl IntoIterator<Item = window::Id>, desired: AppliedEffects) -> Vec<window::Id> {
        let mut changed = Vec::new();
        for id in ids {
            if self.applied.get(&id) != Some(&desired) {
                self.applied.insert(id, desired);
                changed.push(id);
            }
        }
        changed
    }
}

/// Applies the active theme's window effects to the main and every detached
/// window whose last applied state differs. Idempotent; cheap when nothing
/// changed. When the theme asks for an effect this build cannot show, one notice
/// is added (joining whatever occupies the slot instead of overwriting it, so an
/// async startup error does not swallow it); if a newer notice evicts it, it is
/// brought back until the user dismisses the slot.
pub(crate) fn sync_effects(app: &mut App) -> Task<Message> {
    let tokens = crate::kit::theme::tokens();
    let desired = desired_effects(&tokens);
    if let Some(notice) = unsupported_notice(&tokens, cfg!(windows)) {
        let add = {
            let effects = &mut app.shell.windows.effects;
            match effects.notice {
                EffectsNotice::Waiting => {
                    effects.notice = EffectsNotice::Shown;
                    true
                }
                EffectsNotice::Shown => match app.shell.notice.as_deref() {
                    // The slot emptied after our notice was in it: dismissed, never re-show.
                    None => {
                        effects.notice = EffectsNotice::Dismissed;
                        false
                    }
                    // A newer notice evicted ours before it was read; bring it back alongside.
                    Some(current) if !current.contains(notice) => true,
                    _ => false,
                },
                EffectsNotice::Dismissed => false,
            }
        };
        if add { app.add_notice(notice); }
    }
    let windows = &mut app.shell.windows;
    let ids = windows.main.into_iter().chain(windows.detached.iter().map(|(id, _)| *id)).collect::<Vec<_>>();
    Task::batch(windows.effects.pending(ids, desired).into_iter().map(|id| effects_task(id, desired)))
}

/// A task that applies `desired` to the native window `id`.
fn effects_task(id: window::Id, desired: AppliedEffects) -> Task<Message> {
    #[cfg(windows)]
    {
        window::run(id, move |window| effects::apply(window, &desired)).discard()
    }
    #[cfg(not(windows))]
    {
        let _ = (id, desired);
        Task::none()
    }
}

/// Like `effects_task`, but skips the native calls for a window that opens with the system defaults.
fn open_effects(id: window::Id, desired: AppliedEffects) -> Task<Message> {
    if desired == AppliedEffects::default() { Task::none() } else { effects_task(id, desired) }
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
    TrayShown(Result<(), String>),
    #[cfg(windows)]
    TrayHint(bool),
    #[cfg(windows)]
    SetCloseToTray(bool),
    #[cfg(windows)]
    TrayQuit,
    #[cfg(windows)]
    QuitConfirmed,
    ChatLineTyped(String),
    ChatLineApply,
    ChatLineReset,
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
    let desired = desired_effects(&crate::kit::theme::tokens());
    app.shell.windows.effects.applied.insert(id, desired);
    #[cfg(windows)]
    if close_to_tray(app) {
        return open.then(move |opened| Task::batch([open_effects(opened, desired), super::tray::show_at_start(opened)]));
    }
    open.then(move |opened| open_effects(opened, desired))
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

fn can_reattach(app: &App, what: &Detached) -> bool {
    !app.shell.layout_locked || matches!(what, Detached::Transcript(_))
        && (app.shell.tiles.find("agents").is_some() || app.shell.windows.is_detached("agents"))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    // Discard any draft based on a value replaced by an external config edit.
    if matches!(app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::General)))
        && app.chat().line_length() != app.shell.windows.chat_line_synced
    {
        app.shell.windows.chat_line_draft = None;
        app.shell.windows.chat_line_synced = app.chat().line_length();
    }
    match msg {
        #[cfg(windows)]
        Msg::TrayPoll => super::tray::poll(app),
        #[cfg(windows)]
        Msg::TrayShown(result) => {
            if let Err(error) = result { app.notify(format!("Can't show the system tray icon: {error}")) }
            Task::none()
        }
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
            if super::tray::active_work(app) == (0, 0) { return super::quit::quit(app) }
            replace_overlay(app, Overlay::ConfirmQuit);
            super::tray::restore(app)
        }
        #[cfg(windows)]
        Msg::QuitConfirmed => super::quit::quit(app),
        Msg::ChatLineTyped(text) => {
            app.shell.windows.chat_line_draft = Some(text);
            Task::none()
        }
        Msg::ChatLineApply => chat_line_apply(app),
        Msg::ChatLineReset => chat_line_reset(app),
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
                SettingsTab::General => {
                    app.shell.windows.chat_line_draft = None;
                    app.shell.windows.chat_line_synced = app.chat().line_length();
                    Task::none()
                }
            };
            app.shell.screen = None;
            load
        }
        Msg::InteropEnabled(enabled) => {
            app.edit_config("interop settings", |config| config.interop.enabled = enabled);
            Task::none()
        }
        Msg::InteropHarness { harness, injection, enabled } => {
            app.edit_config("interop settings", |config| config.interop.allow(&harness, injection, enabled));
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
        Msg::Detach(tab) => {
            if app.shell.layout_locked { return Task::none() }
            detach(app, Detached::Tab(tab))
        }
        Msg::Show(tab) => app.shell.windows.find(&Detached::Tab(tab)).map_or_else(Task::none, |id| {
            // Restore a locked detached tile that was minimized by a native close request.
            window::minimize(id, false).chain(window::gain_focus(id))
        }),
        Msg::Dismiss(tab) => {
            if app.shell.layout_locked { return Task::none() }
            match app.shell.windows.find(&Detached::Tab(tab)) {
                Some(id) => {
                    let (_, closed) = forget(app, id);
                    Task::batch([closed, window::close(id)])
                }
                None => Task::none(),
            }
        }
        Msg::Remove(tab) => {
            if app.shell.layout_locked { return Task::none() }
            // The last remaining tile cannot be closed; keep its window too.
            let found = app.shell.tiles.find(&tab);
            if found.is_some_and(|(pane, _)| !app.shell.tiles.can_close(pane)) || crate::editor::close_blocked(app, &tab) {
                return Task::none();
            }
            if let Some((pane, index)) = found {
                app.shell.tiles.close(pane, index);
            }
            app.shell.tiles.remove_hidden_tab(&tab);
            update(app, Msg::Dismiss(tab))
        }
        Msg::ReattachTab(tab) => {
            if app.shell.layout_locked { return Task::none() }
            match app.shell.windows.find(&Detached::Tab(tab)) {
                Some(id) => update(app, Msg::Reattach(id)),
                None => Task::none(),
            }
        }
        Msg::Reattach(id) => {
            if app.shell.windows.detached.iter().any(|(window, what)| *window == id && !can_reattach(app, what)) {
                return Task::none();
            }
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

fn parse_chat_line_length(draft: &str) -> Option<u16> {
    let length: u16 = draft.trim().parse().ok()?;
    (CHAT_LINE_LENGTH_MIN..=CHAT_LINE_LENGTH_MAX).contains(&length).then_some(length)
}

fn chat_line_apply(app: &mut App) -> Task<Message> {
    let Some(length) = app.shell.windows.chat_line_draft.as_deref().and_then(parse_chat_line_length) else { return Task::none() };
    if app.edit_config("settings", |config| config.chat_line_length = Some(length)).is_none() { return Task::none() }
    crate::chat::set_line_length(app, Some(length));
    app.shell.windows.chat_line_draft = None;
    app.shell.windows.chat_line_synced = Some(length);
    Task::none()
}

fn chat_line_reset(app: &mut App) -> Task<Message> {
    if app.edit_config("settings", |config| config.chat_line_length = None).is_none() { return Task::none() }
    crate::chat::set_line_length(app, None);
    app.shell.windows.chat_line_draft = None;
    app.shell.windows.chat_line_synced = None;
    Task::none()
}

pub fn event(app: &mut App, id: window::Id, event: window::Event) -> Task<Message> {
    match event {
        #[cfg(windows)]
        window::Event::CloseRequested if app.shell.windows.main == Some(id) => {
            if close_to_tray(app) { super::tray::prepare(app, id) } else { super::quit::quit(app) }
        }
        window::Event::CloseRequested => {
            if !app.shell.windows.detached.iter().any(|(window, what)| *window == id && matches!(what, Detached::Tab(_))) {
                return Task::none();
            }
            if app.shell.layout_locked { window::minimize(id, true) } else { window::close(id) }
        }
        window::Event::Closed if app.shell.windows.main == Some(id) => super::quit::quit(app),
        window::Event::Closed => {
            app.shell.windows.scales.remove(&id);
            let (what, closed) = forget(app, id);
            let closed = match what {
                Some(Detached::Tab(tab)) if !app.shell.tiles.contains(&tab) => {
                    app.shell.tiles.open(&tab, true);
                    closed
                }
                _ => closed,
            };
            // A tab back from its own window draws at the main window's scale.
            Task::batch([closed, crate::surfaces::rescaled(app)])
        }
        window::Event::Opened { .. } => window::scale_factor(id).map(move |factor| Message::Window(id, window::Event::Rescaled(factor))),
        window::Event::Rescaled(factor) => {
            app.shell.windows.scales.insert(id, factor);
            crate::surfaces::rescaled(app)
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
            crate::kit::motion::refresh_system();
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
    let (id, open) = window::open(detached_settings(&what, size));
    app.shell.windows.detached.push((id, what));
    let desired = desired_effects(&crate::kit::theme::tokens());
    app.shell.windows.effects.applied.insert(id, desired);
    let open: Task<Message> = open.then(move |opened| open_effects(opened, desired));
    if app.shell.windows.tray { open.chain(window::set_mode(id, window::Mode::Hidden)) } else { open }
}

// Detached tile windows intercept close requests so the layout lock can keep a
// minimized window instead of letting the native close change tile placement.
// Transcript windows keep the runtime default (close exits the window directly).
fn detached_settings(what: &Detached, size: Size) -> window::Settings {
    let settings = settings_for(size);
    match what {
        Detached::Tab(_) => window::Settings { exit_on_close_request: false, ..settings },
        Detached::Transcript(_) => settings,
    }
}

pub fn detach(app: &mut App, what: Detached) -> Task<Message> {
    let size = match &what {
        Detached::Tab(tab) if tab.starts_with("surface") => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
        Detached::Tab(_) => Size::new(width(LayoutRole::DetachWidth), width(LayoutRole::DetachHeight)),
        _ => Size::new(width(LayoutRole::PopupWidth), width(LayoutRole::TallHeight)),
    };
    if app.shell.windows.find(&what).is_none() && let Detached::Tab(tab) = &what {
        app.shell.tiles.windows.push(WindowTab { tab: tab.clone(), width: size.width, height: size.height });
        app.shell.tiles.touch();
    }
    spawn_at(app, what, size)
}

fn forget(app: &mut App, id: window::Id) -> (Option<Detached>, Task<Message>) {
    let windows = &mut app.shell.windows;
    let Some(index) = windows.detached.iter().position(|(window, _)| *window == id) else { return (None, Task::none()) };
    let (_, what) = windows.detached.remove(index);
    windows.effects.applied.remove(&id);
    if let Detached::Tab(tab) = &what {
        app.shell.tiles.windows.retain(|w| w.tab != *tab);
        app.shell.tiles.touch();
    }
    let closed = match &what {
        Detached::Transcript(key) if !app.sessions().is_active(key.as_str()) && app.sessions().get(key.as_str()).is_some_and(|s| matches!(s.source, crate::sessions::Source::Copy { .. })) => crate::sessions::close(app, key.as_str(), false),
        _ => Task::none(),
    };
    (Some(what), closed)
}

fn resized(app: &mut App, id: window::Id, size: Size) {
    let Some((_, what)) = app.shell.windows.detached.iter().find(|(window, _)| *window == id) else { return };
    let Detached::Tab(tab) = what else { return };
    if let Some(win) = app.shell.tiles.windows.iter_mut().find(|w| w.tab == *tab) && ((win.width - size.width).abs() > 0.5 || (win.height - size.height).abs() > 0.5) {
        (win.width, win.height) = (size.width, size.height);
        app.shell.tiles.touch();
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
            let session = app.sessions().get(key.as_str());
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
            crate::shell::tiles::unknown_kind(tab, on_remove, app.shell.layout_locked)
        }
        Detached::Tab(tab) => crate::shell::tiles::view_kind(app, tab),
        Detached::Transcript(key) if app.sessions().get(key.as_str()).is_some() => crate::chat::view(app, Some(key)),
        Detached::Transcript(_) => container(label("This transcript is no longer open", TextRole::Body, Tone::Muted)).center(Fill).into(),
    };
    let mut header = row![tinted(Icon::ExternalLink, TextRole::Body, Tone::Muted), label(detached_title(app, what), TextRole::Body, Tone::Normal).width(Fill)];
    if can_reattach(app, what) {
        header = header.push(text_button("Reattach", ButtonKind::Ghost, Some(own(Msg::Reattach(id)))));
    }
    let header = header.spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let header = container(header).padding([sp(SpaceRole::Xs), sp(SpaceRole::M)]).style(style::container(Surface::Side));
    let content = container(column![header, rule::horizontal(1).style(style::rule), settings::profiles::import_notice(app), container(body).width(Fill).height(Fill)]).style(style::container(Surface::Ground)).width(Fill).height(Fill);
    crate::kit::ground::detached(app, content)
}

/// The Usage, Configs and Settings pages take this share of the main window's width and of its
/// height, as page portions against [`PAGE_MARGIN`] on each side: 34 / (34 + 2 × 3) = 85%.
const PAGE: u16 = 34;
const PAGE_MARGIN: u16 = 3;

/// A page centered in the window at a fixed share of its size. Only the page is opaque, so a
/// press on the margin reaches the scrim and closes it.
fn page_frame<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let page = container(content).style(style::container(Surface::Popup)).width(Fill).height(Fill).clip(true);
    let tall = column![space().height(FillPortion(PAGE_MARGIN)), container(opaque(page)).height(FillPortion(PAGE)), space().height(FillPortion(PAGE_MARGIN))];
    row![space().width(FillPortion(PAGE_MARGIN)), tall.width(FillPortion(PAGE)), space().width(FillPortion(PAGE_MARGIN))].height(Fill).into()
}

/// The overlay layer for `overlay`, placed over the main window above its scrim.
pub fn overlay_view(app: &App, overlay: Overlay) -> Element<'_, Message> {
    match overlay {
        Overlay::Usage => page_frame(container(usage::page(app)).padding(sp(SpaceRole::L))),
        Overlay::Configs(tab) => page_frame(configs_view(app, tab)),
        Overlay::Settings(tab) => page_frame(settings_view(app, tab)),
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
    let confirm = |trust| Some(Message::from(script::Msg::Confirm { run, trust }));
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
    let dialog = container(content).width(width(LayoutRole::PopupWidth)).height(width(LayoutRole::WindowHeight))
        .padding(sp(SpaceRole::L)).style(style::container(Surface::Popup)).clip(true);
    let top = Padding::from(sp(SpaceRole::Xl)).top(width(LayoutRole::NavWidth) / 4.0);
    container(opaque(dialog)).center_x(Fill).padding(top).into()
}

fn configs_view(app: &App, tab: ConfigsTab) -> Element<'_, Message> {
    let documents = matches!(tab, ConfigsTab::Agents | ConfigsTab::Skills | ConfigsTab::Rules);
    if app.shell.windows.docs.full && documents {
        return docs_view(app, tab);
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
    side_nav(None, &nav, tab, |tab| own(Msg::OpenConfigs(tab)), body.spacing(sp(SpaceRole::M)).into())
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
    side_nav(Some("Settings"), &SETTINGS, tab, |tab| own(Msg::OpenSettings(tab)), body.into())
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
    let chat_line = {
        let current = app.chat().line_length();
        let draft = (app.shell.windows.chat_line_synced == current).then_some(app.shell.windows.chat_line_draft.as_deref()).flatten();
        let shown = draft.map_or_else(|| current.map_or_else(String::new, |n| n.to_string()), str::to_owned);
        let valid = draft.and_then(parse_chat_line_length).is_some();
        let invalid = draft.is_some() && !valid;
        let help = column![
            label("Chat line length", TextRole::Body, Tone::Normal),
            label(if invalid {
                format!("Enter a whole number from {CHAT_LINE_LENGTH_MIN} to {CHAT_LINE_LENGTH_MAX}.")
            } else {
                format!("Approximate characters per line ({CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX}). Actual wrapping depends on the font and window width.")
            }, TextRole::Label, if invalid { Tone::Danger } else { Tone::Faint }),
        ].width(Fill);
        let input = text_input("Theme default", &shown)
            .on_input(|text| own(Msg::ChatLineTyped(text)))
            .on_submit(own(Msg::ChatLineApply))
            .padding(sp(SpaceRole::Xs))
            .font(tokens().font(TextRole::Body))
            .style(style::input)
            .width(sp(SpaceRole::Xl) * 5.0);
        row![help, input,
            text_button("Apply", ButtonKind::Primary, valid.then(|| own(Msg::ChatLineApply))),
            text_button("Theme default", ButtonKind::Secondary, Some(own(Msg::ChatLineReset))),
        ].spacing(sp(SpaceRole::L)).align_y(Alignment::Center)
    };
    let settings = column![setting, appearance, profiles, chat_line];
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
        iced::widget::checkbox(enabled).label("Enable interop").font(tokens().font(TextRole::Body)).on_toggle(|value| own(Msg::InteropEnabled(value))),
        label("Tool availability is applied when a session starts. Turning off injection disables calls from existing sessions.", TextRole::Caption, Tone::Muted),
    ].spacing(sp(SpaceRole::M));
    for harness in &app.services.harnesses.list {
        let allows = |injection| config.interop.allows(&harness.id, injection);
        let control = |title, checked, injection| {
            let id = harness.id.clone();
            iced::widget::checkbox(checked).label(title).font(tokens().font(TextRole::Body)).on_toggle_maybe((enabled && (injection || !harness.adapter.delegation_access().is_empty())).then_some(move |enabled| {
                own(Msg::InteropHarness { harness: id.clone(), injection, enabled })
            }))
        };
        controls = controls.push(row![
            label(harness.label.clone(), TextRole::Body, Tone::Normal).width(Fill),
            control("Inject session tools", allows(true), true),
            control("Allow delegation target", allows(false), false),
        ].spacing(sp(SpaceRole::M)).align_y(Alignment::Center));
        if harness.id == "antigravity" {
            controls = controls.push(label("Delegation is unavailable pending verification that agy asks before every edit and other mutating action (#216).", TextRole::Caption, Tone::Muted));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_settings::app::{Layout, Tile};

    fn stack(tabs: &[&str], active: usize) -> Tile {
        Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active }
    }

    fn detached_window_id(app: &App, tab: &str) -> window::Id {
        app.shell.windows.detached.iter().find_map(|(id, what)| {
            matches!(what, Detached::Tab(t) if t == tab).then_some(*id)
        }).expect("the detached window")
    }

    #[test]
    fn lock_blocks_detach_remove_and_reattach_for_tiles() {
        let mut test = App::test("lockwin");
        test.app.shell.layout_locked = true;
        test.send(own(Msg::Detach("files".into())));
        assert!(!test.app.shell.windows.is_detached("files"), "locked detach is ignored");

        test.app.shell.layout_locked = false;
        test.send(own(Msg::Detach("files".into())));
        assert!(test.app.shell.windows.is_detached("files"));
        let id = detached_window_id(&test.app, "files");

        test.app.shell.layout_locked = true;
        test.send(own(Msg::Remove("files".into())));
        assert!(test.app.shell.windows.is_detached("files"), "locked Remove keeps the detached window");
        test.send(own(Msg::ReattachTab("files".into())));
        assert!(test.app.shell.windows.is_detached("files"), "locked ReattachTab is ignored");
        test.send(own(Msg::Dismiss("files".into())));
        assert!(test.app.shell.windows.is_detached("files"), "locked Dismiss is ignored");
        test.send(own(Msg::Reattach(id)));
        assert!(test.app.shell.windows.is_detached("files"), "locked Reattach(id) is ignored");
    }

    #[test]
    fn close_request_minimizes_locked_detached_tiles_and_closes_otherwise() {
        let mut test = App::test("closewin");
        test.app.shell.tiles = Tiles::from_layout(&Layout {
            main: stack(&["chat", "files"], 0),
            hidden: vec![],
            windows: vec![],
        });
        test.send(own(Msg::Detach("files".into())));
        let id = detached_window_id(&test.app, "files");

        test.app.shell.layout_locked = true;
        test.send(Message::Window(id, window::Event::CloseRequested));
        assert!(test.app.shell.windows.is_detached("files"), "locked close request keeps the window");
        assert!(test.app.shell.tiles.contains("files"), "the inline placeholder stays");

        test.app.shell.layout_locked = false;
        test.send(Message::Window(id, window::Event::CloseRequested));
        test.send(Message::Window(id, window::Event::Closed));
        assert!(!test.app.shell.windows.is_detached("files"), "unlocked close request closes the window");
        assert!(test.app.shell.tiles.contains("files"), "the tab remains inline after closing its window");
    }

    #[test]
    fn locked_transcript_can_reattach_only_to_an_existing_agents_tile() {
        let mut test = App::test("transwin");
        test.app.shell.tiles = Tiles::from_layout(&Layout { main: stack(&["chat"], 0), hidden: vec![], windows: vec![] });
        let session = omgui_bus::SessionId::from("s1");
        test.app.shell.set_layout_locked(true);
        let task = super::detach_transcript(&mut test.app, session.clone());
        test.run(task);
        let id = test.app.shell.windows.detached.iter().find_map(|(id, what)| {
            matches!(what, Detached::Transcript(key) if *key == session).then_some(*id)
        }).expect("the detached transcript window");
        test.send(own(Msg::Reattach(id)));
        assert!(test.app.shell.windows.detached.iter().any(|(window, _)| *window == id), "reattach must not close the transcript if it cannot open Agents");
        assert!(!test.app.shell.tiles.contains("agents"));

        test.app.shell.set_layout_locked(false);
        test.command("panel.agents");
        test.app.shell.set_layout_locked(true);
        test.send(own(Msg::Reattach(id)));
        assert!(test.app.shell.windows.detached.iter().all(|(window, _)| *window != id));
        assert!(test.app.shell.tiles.rendered("agents"));
    }

    mod effect_state {
        use super::*;
        use crate::kit::theme::{Paint, TokenSet, Variant, builtin_tokens};
        use crate::kit::theme::{Backdrop, ChromePaint};
        use iced::Color;

        fn dark() -> TokenSet { (*builtin_tokens(Variant::Dark)).clone() }

        #[test]
        fn a_theme_without_window_keys_wants_the_system_defaults() {
            assert_eq!(desired_effects(&dark()), AppliedEffects::default());
            assert_eq!(desired_effects(&(*builtin_tokens(Variant::Light)).clone()), AppliedEffects::default());
        }

        #[test]
        fn chrome_colours_become_colorrefs_and_opt_dark_themes_into_the_caption_toggle() {
            let mut tokens = dark();
            tokens.window.caption_bg = ChromePaint::Paint(Paint::Literal(Color::from_rgb8(0x10, 0x20, 0x30))); // lint:allow
            let wanted = desired_effects(&tokens);
            assert_eq!(wanted.caption_bg, Some(0x0030_2010));
            assert_eq!((wanted.caption_fg, wanted.border), (None, None));
            assert!(wanted.dark_mode);
            tokens.window.caption_bg = ChromePaint::System;
            assert!(!desired_effects(&tokens).dark_mode, "dark mode follows an opted-in theme only");
        }

        #[test]
        fn opacity_maps_to_a_byte_and_plain_windows_ignore_it() {
            assert_eq!((opacity_alpha(1.0), opacity_alpha(0.85), opacity_alpha(0.4)), (255, 217, 102));
            let mut tokens = dark();
            tokens.window.opacity = 0.85;
            assert!((desired_effects(&tokens).opacity - 0.85).abs() < 1e-6);
            tokens.window.plain = true;
            assert_eq!(desired_effects(&tokens).opacity, 1.0);
        }

        #[test]
        fn pending_reports_each_window_once_until_the_state_changes() {
            let mut effects = Effects::default();
            let (a, b) = (window::Id::unique(), window::Id::unique());
            let base = AppliedEffects::default();
            let faded = AppliedEffects { opacity: 0.85, ..base };
            assert!(effects.pending([a, b], base).len() == 2, "an unseen window is applied");
            assert!(effects.pending([a, b], base).is_empty(), "same state is a no-op");
            assert_eq!(effects.pending([a, b], faded), vec![a, b]);
            assert!(effects.pending([a, b], faded).is_empty());
            let c = window::Id::unique();
            assert_eq!(effects.pending([a, b, c], faded), vec![c], "only the new window is applied");
            assert_eq!(effects.pending([a], base), vec![a], "reverting to defaults applies again");
        }

        #[test]
        fn a_requested_backdrop_gets_one_notice_and_stays_opaque() {
            let mut tokens = dark();
            tokens.window.backdrop = Backdrop::Mica;
            assert!(unsupported_notice(&tokens, true).is_some_and(|n| n.contains("renderer")));
            assert_eq!(desired_effects(&tokens).backdrop, Backdrop::None);
            assert!(unsupported_notice(&tokens, false).is_some_and(|n| n.contains("platform")));
            tokens.window.backdrop = Backdrop::None;
            assert!(unsupported_notice(&tokens, true).is_none());
            tokens.window.opacity = 0.9;
            assert!(unsupported_notice(&tokens, true).is_none(), "opacity works on Windows");
            assert!(unsupported_notice(&tokens, false).is_some());
        }

        #[test]
        fn sync_notifies_once_and_tracks_windows() {
            let mut test = App::test("effects");
            let tokens = {
                let mut tokens = dark();
                tokens.window.backdrop = Backdrop::Acrylic;
                tokens
            };
            crate::kit::theme::set_active(tokens);

            // An async startup peer bind error occupies the notice slot when the first
            // effect sync runs: the backdrop warning joins it instead of being
            // overwritten, and the pending notice stays visible.
            test.app.shell.notice = Some("The peer endpoint didn't start: address in use".into());
            drop(sync_effects(&mut test.app));
            let notice = test.app.shell.notice.clone().expect("a notice is showing");
            assert!(notice.contains("peer endpoint") && notice.contains("backdrop"), "{notice}");
            drop(sync_effects(&mut test.app));
            assert_eq!(test.app.shell.notice.as_deref(), Some(notice.as_str()), "the warning is not repeated");

            // A newer notice evicting the warning before it is read brings it back alongside.
            test.app.shell.notice = Some("a newer startup notice".into());
            drop(sync_effects(&mut test.app));
            assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("newer startup notice") && n.contains("backdrop")));

            // Dismissing the slot empties it; a later notice no longer brings the warning back.
            test.app.shell.notice = None;
            drop(sync_effects(&mut test.app));
            assert!(test.app.shell.notice.is_none());
            test.app.shell.notice = Some("a later notice".into());
            drop(sync_effects(&mut test.app));
            assert_eq!(test.app.shell.notice.as_deref(), Some("a later notice"), "the warning does not return after dismissal");

            test.send(own(Msg::Detach("files".into())));
            let id = detached_window_id(&test.app, "files");
            assert!(test.app.shell.windows.effects.applied.contains_key(&id));
            test.send(Message::Window(id, window::Event::CloseRequested));
            test.send(Message::Window(id, window::Event::Closed));
            assert!(!test.app.shell.windows.effects.applied.contains_key(&id), "closed windows are forgotten");
        }
    }

    #[test]
    fn chat_line_length_saves_only_on_apply_and_resets_to_theme_default() {
        let mut test = App::test("chatline");
        test.send(own(Msg::OpenSettings(SettingsTab::General)));

        // Typing only drafts; nothing reaches the config per keystroke.
        test.send(own(Msg::ChatLineTyped("100".into())));
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None);
        assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some("100"));

        for text in ["0", "19", "241", "abc", "-3", "100000"] {
            test.send(own(Msg::ChatLineTyped(text.to_owned())));
            test.send(own(Msg::ChatLineApply));
            assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None, "{text} must not save");
            assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some(text), "invalid drafts stay visible for retry");
        }

        test.send(own(Msg::ChatLineTyped("100".into())));
        test.send(own(Msg::ChatLineApply));
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(100));
        assert_eq!(test.app.chat().line_length(), Some(100));
        assert!(test.app.shell.windows.chat_line_draft.is_none());

        for length in ["20", "240"] {
            test.send(own(Msg::ChatLineTyped(length.to_owned())));
            test.send(own(Msg::ChatLineApply));
            assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(length.parse().unwrap()));
        }

        test.send(own(Msg::ChatLineReset));
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None);
        assert_eq!(test.app.chat().line_length(), None);
        assert!(test.app.shell.windows.chat_line_draft.is_none());
    }

    #[test]
    fn chat_line_length_drafts_clear_when_reopened_or_overridden_externally() {
        let mut test = App::test("chatline2");
        test.send(own(Msg::OpenSettings(SettingsTab::General)));

        test.send(own(Msg::ChatLineTyped("150".into())));
        test.send(own(Msg::OpenSettings(SettingsTab::General)));
        assert!(test.app.shell.windows.chat_line_draft.is_none(), "reopening drops the stale draft");

        test.send(own(Msg::ChatLineTyped("150".into())));
        assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some("150"));
        test.app.services.config.edit(|config| config.chat_line_length = Some(90)).unwrap();
        crate::app::sync_config(&mut test.app);
        test.send(own(Msg::ChatLineApply));
        assert!(test.app.shell.windows.chat_line_draft.is_none(), "outside edits drop the stale draft");
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(90), "the stale draft is not applied");
        assert_eq!(test.app.shell.windows.chat_line_synced, Some(90));
        assert_eq!(test.app.chat().line_length(), Some(90));
    }
}
