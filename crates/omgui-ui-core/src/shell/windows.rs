use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::window;
use omgui_bus::SessionId;
use omgui_settings::app::{InteropSettings, SessionHook};

use omgui_ui_kit::theme::{Backdrop, ChromePaint};

pub mod jams;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigsTab { Models, Tools, Agents, Skills, Rules }

pub static CONFIGS: [(ConfigsTab, &str, Option<&str>, &str); 5] = [
    (ConfigsTab::Models, "Model roles", Some("Models"), "Which model and effort each role runs on, and where a role falls back when its model fails."),
    (ConfigsTab::Agents, "Agents", Some("Delegation"), "Agent definitions omp can delegate to. Each is a Markdown file with front matter."),
    (ConfigsTab::Skills, "Skills", Some("Delegation"), "Skills load when a task matches their description."),
    (ConfigsTab::Tools, "Tools & MCP", Some("Behavior"), "Built-in tools, MCP servers and remote hosts the harness may call."),
    (ConfigsTab::Rules, "Rules", Some("Behavior"), "Instruction files loaded into every session, in this order."),
];

impl ConfigsTab {
    pub fn places(self) -> &'static str {
        match self {
            ConfigsTab::Agents => ".omp/agents/ or ~/.omp/agent/agents/",
            ConfigsTab::Skills => ".omp/skills/<name>/SKILL.md or ~/.omp/agent/skills/",
            _ => "RULES.md, AGENTS.md or ~/.omp/agent/RULES.md",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab { General, Workspace, Appearance, Profiles, Buttons, Peers, Harnesses, Interop, Jams, Updates }

pub const SETTINGS: [(SettingsTab, &str, Option<&str>); 10] = [
    (SettingsTab::General, "General", None),
    (SettingsTab::Workspace, "Workspace", None),
    (SettingsTab::Appearance, "Appearance", None),
    (SettingsTab::Profiles, "Profiles", None),
    (SettingsTab::Buttons, "Buttons", None),
    (SettingsTab::Peers, "Peers & sharing", None),
    (SettingsTab::Harnesses, "Harnesses", None),
    (SettingsTab::Interop, "Interop", None),
    (SettingsTab::Jams, "Jams", None),
    (SettingsTab::Updates, "Updates", None),
];

#[derive(Debug, Clone, Copy)]
pub enum InteropLimit { Depth, Children, Live }

impl InteropLimit {
    pub const ALL: [Self; 3] = [Self::Depth, Self::Children, Self::Live];

    pub fn name(self) -> &'static str {
        match self {
            Self::Depth => "Maximum delegation depth",
            Self::Children => "Maximum live children per parent",
            Self::Live => "Maximum live delegated sessions",
        }
    }

    pub fn value(self, settings: &InteropSettings) -> usize {
        match self {
            Self::Depth => settings.max_depth,
            Self::Children => settings.max_children,
            Self::Live => settings.max_live,
        }
    }

    pub fn set(self, settings: &mut InteropSettings, value: usize) {
        match self {
            Self::Depth => settings.max_depth = value,
            Self::Children => settings.max_children = value,
            Self::Live => settings.max_live = value,
        }
    }
}

pub fn parse_limit(value: &str) -> Option<usize> { usize::try_from(value.trim().parse::<i64>().ok()?).ok() }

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
    pub interop_limits: [Option<String>; 3],
    /// The harness whose "Inject session tools" awaits the terms confirmation.
    pub interop_inject_pending: Option<String>,
    pub interop_caller_pending: bool,
    pub interop_hook_pending: Option<SessionHook>,
    pub jam_draft: jams::Draft,
    pub main: Option<window::Id>,
    pub focused: Option<window::Id>,
    pub detached: Vec<(window::Id, Detached)>,
    pub tray: bool,
    pub effects: Effects,
    /// Device pixels per logical pixel, per open window.
    pub scales: HashMap<window::Id, f32>,
}

impl Windows {
    pub fn is_detached(&self, tab: &str) -> bool { self.detached.iter().any(|(_, what)| matches!(what, Detached::Tab(t) if t == tab)) }
    pub fn find(&self, what: &Detached) -> Option<window::Id> { self.detached.iter().find(|(_, shown)| shown == what).map(|(id, _)| *id) }
    /// Device pixels per logical pixel of the window showing `tab`: its own when detached, else the main one's.
    pub fn scale_for(&self, tab: &str) -> f32 {
        self.find(&Detached::Tab(tab.to_owned())).or(self.main).and_then(|id| self.scales.get(&id)).copied().unwrap_or(1.0)
    }
}

/// Native window-effect state. Lets `sync_effects` skip windows whose last
/// applied effect set already matches the active theme.
#[derive(Debug, Default)]
pub struct Effects {
    pub applied: HashMap<window::Id, AppliedEffects>,
    /// Where the unsupported-effects notice stands this session.
    pub notice: EffectsNotice,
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
pub enum EffectsNotice {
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
pub fn backdrop_supported() -> bool {
    false
}

/// Converts an iced colour to a Win32 COLORREF (`0x00BBGGRR`); DWM drops alpha.
pub fn color_to_colorref(color: iced::Color) -> u32 {
    let [r, g, b, _] = color.into_rgba8();
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// Rounds whole-window opacity to the byte alpha `SetLayeredWindowAttributes` takes.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn opacity_alpha(opacity: f32) -> u8 {
    (opacity.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The effect snapshot `tokens` wants. A theme that sets no window key yields `AppliedEffects::default()`.
pub fn desired_effects(tokens: &omgui_ui_kit::theme::TokenSet) -> AppliedEffects {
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
pub fn unsupported_notice(tokens: &omgui_ui_kit::theme::TokenSet, windows: bool) -> Option<&'static str> {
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
    pub fn pending(&mut self, ids: impl IntoIterator<Item = window::Id>, desired: AppliedEffects) -> Vec<window::Id> {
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

#[derive(Debug, Clone)]
pub enum Msg {
    OpenUsage,
    OpenConfigs(ConfigsTab),
    PickDoc(usize),
    ToggleDocFull,
    OpenSettings(SettingsTab),
    InteropEnabled(bool),
    InteropHarness { harness: String, injection: bool, enabled: bool },
    /// The answer to the warning shown before session tools turn on for a harness.
    InteropInjectAnswer { harness: String, confirmed: bool },
    InteropCallerMode(bool),
    InteropCallerAnswer(bool),
    InteropHook { harness: String, hook: SessionHook, enabled: bool },
    InteropHookAnswer { hook: SessionHook, confirmed: bool },
    EditInteropLimit(InteropLimit, String),
    SaveInteropLimits,
    EditJam(jams::Edit),
    SaveJams,
    RevertJams,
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
    /// Next-prompt predictions on, and with alternatives.
    SetPredictions(bool, bool),
}

pub fn main_blurred(app: &crate::app::App) -> bool {
    let w = &app.shell.windows;
    w.main.is_some_and(|main| w.focused != Some(main))
}

pub fn background(app: &crate::app::App) -> bool {
    let w = &app.shell.windows;
    w.focused.is_none() && (cfg!(windows) || w.main.is_some())
}

/// True while the main window is hidden in the system tray.
pub fn in_tray(app: &crate::app::App) -> bool { app.shell.windows.tray }
