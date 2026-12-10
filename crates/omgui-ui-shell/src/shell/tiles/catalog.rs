use iced::Task;
use iced::widget::pane_grid::Pane;

use super::{kind_label, kinds};
use crate::shell::{self, button_bars, chat_first, windows};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{Msg as ShellMsg, close_overlay, confirming_script, palette, windows::Msg as WindowMsg};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::Tone;

pub const REVEAL_COMMAND: &str = "panel.reveal.";

#[derive(Clone, Copy)]
enum Placement {
    Detached,
    Inline { pane: Pane, index: usize, visible: bool },
    Hidden,
    Closed,
}

impl Placement {
    fn of(app: &App, id: &str) -> Self {
        if app.shell.windows.is_detached(id) {
            return Self::Detached;
        }
        let tiles = &app.shell.tiles;
        if let Some((pane, index)) = tiles.find(id) {
            let visible = tiles.grid.maximized().is_none_or(|maximized| maximized == pane)
                && tiles.grid.panes[&pane].active == index;
            return Self::Inline { pane, index, visible };
        }
        if tiles.hidden_stacks().any(|stack| stack.tabs.iter().any(|tab| tab == id)) {
            Self::Hidden
        } else {
            Self::Closed
        }
    }

    fn allowed(self, locked: bool) -> bool {
        !locked || matches!(self, Self::Inline { .. } | Self::Detached)
    }

    fn status(self) -> (&'static str, Tone) {
        match self {
            Self::Detached => ("Detached window", Tone::Accent),
            Self::Inline { visible: true, .. } => ("Visible", Tone::Ok),
            Self::Inline { .. } => ("Open tab", Tone::Muted),
            Self::Hidden => ("Hidden pane", Tone::Muted),
            Self::Closed => ("Not open", Tone::Muted),
        }
    }
}

pub fn open(app: &mut App) -> Task<Message> {
    if confirming_script(app) { return Task::none() }
    let locked = app.shell.layout_locked;
    let commands = kinds(app).map(|(id, title, icon)| {
        let section = if id.starts_with(button_bars::TILE_PREFIX) {
            "Custom panels"
        } else if id.starts_with("screen.") {
            "Screens"
        } else {
            "Workspace panels"
        };
        let placement = Placement::of(app, &id);
        let (status, tone) = placement.status();
        palette::Command::new(palette::CommandId::new(format!("{REVEAL_COMMAND}{id}")), title, section)
            .panel(icon.unwrap_or(Icon::PanelRight), status, tone)
            .enabled(placement.allowed(locked))
    }).collect();
    let arrange = (!locked).then_some(palette::CommandId::from_static("tile.add"));
    close_overlay(app);
    app.shell.picker = None;
    app.shell.tiles.menu = None;
    super::cancel_drag(app);
    shell::update(app, ShellMsg::Palette(palette::Message::OpenPanels { commands, arrange }))
}

/// Shared by the chooser and activity pins. Prefer the original placement,
/// including a detached window or the saved geometry of a hidden stack.
pub fn reveal(app: &mut App, id: &str) -> Task<Message> {
    if confirming_script(app) { return Task::none() }
    let placement = Placement::of(app, id);
    let title = kind_label(app, id).map(|(title, _)| title);
    if matches!(placement, Placement::Closed) && title.is_none() {
        app.notify(format!("There is no {id} panel"));
        return Task::none();
    }
    if !placement.allowed(app.shell.layout_locked) {
        app.notify(format!("Unlock the tile layout to open {}", title.unwrap_or(id)));
        return Task::none();
    }

    close_overlay(app);
    app.shell.tiles.menu = None;
    app.shell.picker = None;
    if id == "chat" || app.shell.screen.is_some_and(|screen| id.strip_prefix("screen.") == Some(screen)) {
        app.shell.screen = None;
    }
    match placement {
        Placement::Detached => return windows::update(app, WindowMsg::Show(id.to_owned())),
        Placement::Inline { pane, index, .. } => app.shell.tiles.select(pane, index),
        Placement::Hidden | Placement::Closed => app.shell.tiles.reattach(id),
    }
    if id == "sidebar" && super::compact_picker_available(app) {
        // On the canonical narrow layout the sidebar is presented by this picker.
        app.shell.picker = Some(chat_first::SESSION_PICKER);
    }
    let loaded = super::super::session_tiles::load_tab(app, id);
    loaded.chain(app.shell.tiles.find(id).map_or_else(Task::none, |(pane, _)| super::focus_keyboard(app, pane)))
}
