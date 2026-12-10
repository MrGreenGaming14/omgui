use omgui_ui_core::shell::tiles::SIDE_QUESTIONS;
use omgui_ui_kit::icons::Icon;
use omgui_ui_panels::panels;
use omgui_ui_profiles::screens;
use omgui_ui_sandbox::sandbox;
use omgui_ui_settings::settings;
use omgui_ui_shell::shell::{self, tiles::{Catalog, Kind}};
use omgui_ui_surfaces::surfaces;
use omgui_ui_terminal::terminal;
use omgui_ui_tools::tools;
use omgui_ui_usage::usage;

pub const CATALOG: Catalog = Catalog(&[
    Kind { id: "sidebar", title: "Sidebar", icon: Some(Icon::PanelRight), view: shell::sidebar::view },
    Kind { id: "chat", title: "Chat", icon: Some(Icon::Chat), view: shell::chat_tile },
    Kind { id: "composer", title: "Composer", icon: Some(Icon::Brain), view: shell::tiles::composer_view },
    Kind { id: "diff", title: "Diff", icon: Some(Icon::GitCompare), view: |app| panels::diff::view_tab(app, "diff").unwrap() },
    Kind { id: "files", title: "Files", icon: Some(Icon::Folder), view: |app| panels::files::view_tab(app, "files").unwrap() },
    Kind { id: settings::projects::notes::TAB, title: "Notes", icon: Some(Icon::FileText), view: settings::projects::notes::view_tab },
    Kind { id: "terminal", title: "Terminal", icon: Some(Icon::Terminal), view: |app| terminal::view_tab(app, "terminal").unwrap() },
    Kind { id: "process-manager", title: "Process Manager", icon: Some(Icon::Cpu), view: omgui_ui_workloads::view },
    Kind { id: "harnesses", title: "Harnesses", icon: Some(Icon::Cpu), view: |app| omgui_ui_session::harness::view_tab(app, "harnesses").unwrap() },
    Kind { id: "agents", title: "Live Agents", icon: Some(Icon::Bot), view: |app| panels::agents::view_tab(app, "agents").unwrap() },
    Kind { id: "jobs", title: "Background Jobs", icon: Some(Icon::Terminal), view: |app| panels::agents::view_tab(app, "jobs").unwrap() },
    Kind { id: "session", title: "Session tree", icon: Some(Icon::GitFork), view: |app| panels::tree::view_tab(app, "session").unwrap() },
    Kind { id: "jam", title: "Jam", icon: None, view: omgui_ui_jam::view },
    Kind { id: "jam.board", title: "Jam Board", icon: None, view: omgui_ui_jam::view_board },
    Kind { id: "jam.graph", title: "Jam Graph", icon: None, view: omgui_ui_jam::view_graph },
    Kind { id: SIDE_QUESTIONS, title: "Side questions", icon: Some(Icon::CircleDot), view: shell::tiles::side_questions_view },
    Kind { id: "tools", title: "Tools", icon: Some(Icon::Wrench), view: |app| tools::view_tab(app, "tools").unwrap() },
    Kind { id: "remote-shell", title: "Remote shell", icon: Some(Icon::Terminal), view: |app| terminal::view_tab(app, "remote-shell").unwrap() },
    Kind { id: "surfaces", title: "Surfaces", icon: Some(Icon::Globe), view: |app| surfaces::view_tab(app, "surfaces").unwrap() },
    Kind { id: "peers", title: "Peers", icon: Some(Icon::Globe), view: |app| settings::peers::view_tab(app, "peers").unwrap() },
    Kind { id: "sandbox", title: "Sandbox", icon: Some(Icon::Shield), view: |app| sandbox::view_tab(app, "sandbox").unwrap() },
    Kind { id: "profiles", title: "Profiles", icon: Some(Icon::Settings), view: screens::profiles::view },
    Kind { id: "buttons", title: "Buttons", icon: Some(Icon::Play), view: screens::buttons::view },
    Kind { id: "screen.sessions", title: "Sessions", icon: Some(Icon::GitFork), view: omgui_ui_session::sessions::transfer::view_screen },
    Kind { id: "screen.decisions", title: "Decisions", icon: Some(Icon::Shield), view: omgui_ui_decisions::decisions::view_screen },
    Kind { id: "screen.models", title: "Models", icon: Some(Icon::Cpu), view: settings::models::view_screen },
    Kind { id: "screen.agents", title: "Agent Definitions", icon: Some(Icon::Bot), view: settings::agents::view_screen },
    Kind { id: "screen.workflows", title: "Workflows", icon: Some(Icon::SlidersHorizontal), view: settings::workflows::view_screen },
    Kind { id: "screen.projects", title: "Projects", icon: Some(Icon::Folder), view: settings::projects::view_screen },
    Kind { id: "screen.peers", title: "Peers", icon: Some(Icon::Globe), view: settings::peers::view_screen },
    Kind { id: "screen.updates", title: "Updates", icon: Some(Icon::Gauge), view: settings::updates::view_screen },
    Kind { id: "usage", title: "Usage", icon: Some(Icon::Gauge), view: usage::view },
    Kind { id: "appearance", title: "Appearance", icon: Some(Icon::SlidersHorizontal), view: shell::windows::appearance_settings },
]);
