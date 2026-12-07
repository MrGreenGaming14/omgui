use iced::widget::{button, column, container, row, rule, scrollable::Scrollbar, text, tooltip};
use iced::{Alignment, Element, Fill, FillPortion, Length};
use omgui_settings::app::ActivityBarPlacement as Placement;

use super::{chat_first, tiles};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{Msg, windows};
use omgui_ui_kit::icons::{Icon, colored};
use omgui_ui_kit::style::{self, ButtonKind, Surface};
use omgui_ui_kit::theme::{ColorRole, LayoutRole, SpaceRole as Sp, StyleState, TextRole as T, sp, text_size, tokens, width};
use omgui_ui_kit::widgets::{plain, scrollable, tab_scroll, tip, width_responsive};
use omgui_ui_profiles::profiles::StateAccess as _;

/// Non-tile entries share the same ordered strip as catalog tiles and user-defined button bars.
/// These descriptions also drive the profile editor; storing an id never instantiates a tile.
pub(crate) const ACTIONS: &[(&str, &str, Icon)] = &[
    ("action.panels", "Panels", Icon::Panels), ("action.commands", "Commands", Icon::Search),
    ("action.layout", "Layout", Icon::Layout), ("action.configs", "Configs", Icon::SlidersHorizontal),
    ("action.settings", "Settings", Icon::Settings), ("action.pins", "Pins", Icon::Pin),
    ("action.spacer", "Flexible space", Icon::GripVertical),
];
const GAP: &str = "action.spacer";

fn placement(app: &App, available: f32) -> Placement {
    let profile = &app.profiles().profile;
    match profile.activity_bar {
        Placement::Auto if !profile.chat_first => Placement::Hidden,
        Placement::Auto if chat_first::compact_width(available) => Placement::Top,
        Placement::Auto => Placement::Left,
        configured => configured,
    }
}

fn rail_width(labels: bool) -> f32 { width(if labels { LayoutRole::ActivityWidth } else { LayoutRole::ActivityIconWidth }) }

pub(super) fn grid_width(app: &App, window: f32) -> f32 {
    let profile = &app.profiles().profile;
    if !profile.activity_pins.is_empty() && matches!(placement(app, window), Placement::Left | Placement::Right) {
        window - rail_width(profile.activity_labels) - 1.0
    } else { window }
}

fn run(command: &str) -> Message { Message::Run(command.into()) }
fn window(msg: windows::Msg) -> Message { Message::Shell(Msg::Window(msg)) }

fn control<'a>(app: &'a App, id: &str, vertical: bool, position: tooltip::Position) -> Option<Element<'a, Message>> {
    let (name, icon, hint, selected, on) = if let Some(&(_, name, icon)) = ACTIONS.iter().find(|&&(key, ..)| key == id) {
        let (name, hint, selected, on) = match id {
            "action.panels" => (name, "Browse all panels", false, run("panel.catalog")),
            "action.commands" => (name, "Command palette", false, run("palette.toggle")),
            "action.layout" if app.shell.layout_locked => ("Unlock", "Unlock tile layout", false, run("layout.lock.toggle")),
            "action.layout" if app.shell.arranging_tiles => ("Done", "Finish arranging tiles", true, run("layout.arrange.toggle")),
            "action.layout" => (name, "Arrange tiles", false, run("layout.arrange.toggle")),
            "action.configs" => (name, "Harness configuration", false, window(windows::Msg::OpenConfigs(windows::ConfigsTab::Models))),
            "action.settings" => (name, "Application settings", false, window(windows::Msg::OpenSettings(windows::SettingsTab::General))),
            "action.pins" => (name, "Customize activity bar", false, run("activity.pins.open")),
            _ => return None,
        };
        (name, icon, hint, selected, on)
    } else {
        let (name, icon) = tiles::kind_label(app, id)?;
        let grid = &app.shell.tiles;
        let selected = grid.focus.and_then(|pane| grid.grid.get(pane)).and_then(|stack| stack.tabs.get(stack.active)).is_some_and(|tab| tab == id)
            && !app.shell.windows.is_detached(id);
        (name, icon.unwrap_or(Icon::Panels), name, selected, Message::Run(format!("{}{id}", tiles::REVEAL_COMMAND)))
    };
    let kind = ButtonKind::Activity { selected };
    let t = tokens();
    let fg = t.look(kind.key(), if selected { StyleState::Selected } else { StyleState::Base }).fg.unwrap_or(t.color(ColorRole::Text));
    let glyph = colored(icon, text_size(if vertical { T::Heading } else { T::Body }), fg);
    let caption = app.profiles().profile.activity_labels.then(|| plain(name, T::Caption).wrapping(text::Wrapping::None));
    let content: Element<'a, Message> = if vertical {
        column![glyph, caption].align_x(Alignment::Center).spacing(sp(Sp::Xs)).width(Fill).into()
    } else {
        row![glyph, caption].align_y(Alignment::Center).spacing(sp(Sp::Xs)).into()
    };
    let length = if vertical { Length::Fill } else { Length::Shrink };
    let b = button(content).width(length).on_press(on).clip(true).style(style::button(kind))
        .padding(style::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)]));
    Some(container(tip(b, hint, position)).width(length).id(format!("activity:{id}")).into())
}

pub(super) fn view(app: &App) -> Element<'_, Message> {
    let profile = &app.profiles().profile;
    if profile.activity_pins.is_empty() || profile.activity_bar == Placement::Hidden || (profile.activity_bar == Placement::Auto && !profile.chat_first) {
        return tiles::view(app);
    }
    width_responsive(move |available| {
        let place = placement(app, available);
        let vertical = matches!(place, Placement::Left | Placement::Right);
        let tip_position = match place { Placement::Left => tooltip::Position::Right, Placement::Right => tooltip::Position::Left,
            Placement::Bottom => tooltip::Position::Top, _ => tooltip::Position::Bottom };
        let pins = &profile.activity_pins;
        let (head, tail) = pins.iter().position(|id| id == GAP).map_or((pins.as_slice(), &[][..]), |gap| (&pins[..gap], &pins[gap+1..]));
        let build = |ids: &'_ [String]| ids.iter().filter_map(|id| control(app, id, vertical, tip_position)).collect::<Vec<_>>();
        let a = build(head);
        let b = build(tail);
        let second = !b.is_empty();
        let wa = a.len().clamp(1, u16::MAX.into()) as u16;
        let wb = b.len().clamp(1, u16::MAX.into()) as u16;
        let tiles = container(tiles::view(app)).width(Fill).height(Fill);
        if vertical {
            let group = |entries| scrollable(column(entries).width(Fill).spacing(sp(Sp::Xs))).direction(iced::widget::scrollable::Direction::Vertical(Scrollbar::hidden()));
            let tail = second.then(|| container(group(b)).align_bottom(FillPortion(wb)).width(Fill));
            let rail = container(column![group(a).height(FillPortion(wa)), tail].width(Fill).height(Fill))
                .padding(style::surface_padding(Surface::Activity, sp(Sp::Xs))).width(rail_width(profile.activity_labels)).height(Fill).style(style::container(Surface::Activity));
            let divider = rule::vertical(1).style(style::rule);
            return if place == Placement::Left { row![rail, divider, tiles] } else { row![tiles, divider, rail] }.height(Fill).into();
        }
        let strip = |entries| tab_scroll(row(entries).spacing(sp(Sp::Xs)));
        let groups: Element<'_, Message> = if second && chat_first::compact_width(available) {
            column![strip(a).width(Fill), strip(b).width(Fill)].into()
        } else {
            row![strip(a).width(FillPortion(wa)), second.then(|| container(strip(b)).align_right(FillPortion(wb)))].into()
        };
        let bar = container(groups).padding(style::surface_padding(Surface::Activity, sp(Sp::Xs))).width(Fill).style(style::container(Surface::Activity));
        let divider = rule::horizontal(1).style(style::rule);
        if place == Placement::Bottom { column![tiles, divider, bar] } else { column![bar, divider, tiles] }.height(Fill).into()
    })
}
