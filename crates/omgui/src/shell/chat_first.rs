use iced::widget::{button, column, container, row, rule, text};
use iced::{Alignment, Element, Fill, FillPortion, Padding, font};

use super::{button_bars, picker, sidebar, tiles};
use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, sp, tokens, width};
use crate::kit::widgets::{SCROLLBAR, icon_button, label};
use crate::{chat, panels, sessions};
use omgui_settings::app::Place;

pub(super) const SESSION_PICKER: &str = "workspace-sessions";

pub(super) fn compact_width(available: f32) -> bool {
    available < width(LayoutRole::NavWidth) + width(LayoutRole::ComposerWidth) * 0.8
}

fn split_composer(app: &App) -> bool {
    app.shell.tiles.contains("composer") || app.shell.windows.is_detached("composer")
}

pub(crate) fn composer_visible(app: &App) -> bool {
    let p = &app.profiles.profile;
    p.composer_style.compact(p.chat_first) && sessions::can_send(app, app.sessions.active.as_ref()).is_ok()
        && if split_composer(app) {
            app.shell.tiles.rendered("composer") || app.shell.windows.is_detached("composer")
        } else {
            !super::chat_hidden(app)
        }
}

pub(super) fn chat<'a>(app: &'a App, compact: bool, side_questions: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let key = app.sessions.active.as_ref();
    let session = key.and_then(|id| app.sessions.get(id.as_str()));
    let summary = session.and_then(sessions::Session::summary).or_else(|| key.and_then(|id| app.sessions.summary(id.as_str())));
    let title = summary.map_or("New session", |s| s.title.as_str());
    let place: Option<Element<'_, Message>> = summary.and_then(|s| {
        let project = s.project.as_deref();
        let node = crate::settings::peers::node(app, &s.node);
        let detail = if node.local { project.map(str::to_owned) } else { Some(project.map_or_else(|| format!("on {}", node.name), |p| format!("{p} on {}", node.name))) }?;
        let line = container(label(detail, T::Caption, Tone::Muted).wrapping(text::Wrapping::None)).clip(true);
        Some(match project {
            Some(project) => button(line).padding(Padding::ZERO).style(style::button(ButtonKind::Ghost)).on_press(sidebar::open_project(project)).into(),
            None => line.into(),
        })
    });
    let status = if summary.is_some_and(|s| s.waiting) {
        Some(("Needs you", Tone::Warn))
    } else if key.is_none() && app.sessions.starting.is_some() {
        Some(("Starting", Tone::Muted))
    } else {
        session.and_then(|s| sessions::turn_status(&s.dom)).map(|status| (status, if status == "Error" { Tone::Danger } else { Tone::Muted }))
    };
    let details = column![single_line(title, T::Heading, Tone::Normal, true), place].width(Fill);
    let compact_nav = compact.then(|| compact_navigation(app));
    let add_tile = if compact && !app.shell.layout_locked {
        app.shell.tiles.find("chat").map(|(pane, _)| tiles::add_tile_button(app, pane, true))
    } else {
        None
    };
    let status = status.map(|(value, tone)| label(value, T::Caption, tone));
    let header = row![compact_nav, add_tile, details, status].extend(button_bars::controls(app, Place::Topbar))
        .push(compact.then(new_session)).spacing(sp(Sp::M)).align_y(Alignment::Center);
    let header = container(header)
        .center_y(width(LayoutRole::BarHeight) + sp(Sp::M))
        .padding(pad_x(if compact { Sp::M } else { Sp::Gutter }));

    let strip = app.shell.workspace.project_tabs.then(|| column![super::workspace::strip(app), rule::horizontal(1).style(style::rule)]);
    let body = if let Some(screen) = app.shell.screen {
        super::view_screen(app, screen)
    } else {
        let transcript = if key.is_some() {
            chat::view_transcript(app, key, 0.0)
        } else {
            container(label("What should we work on?", T::Title, Tone::Normal)).center(Fill).into()
        };
        // Only the built-in inspector split becomes stacked at narrow widths.
        // Its pane is still owned by the saved grid, not by the chat widget.
        let main = if let Some(inspector) = side_questions {
            column![container(transcript).height(FillPortion(2)), rule::horizontal(style::TILE_DIVIDER_WIDTH).style(style::tile_divider_rule),
                container(inspector).height(FillPortion(1))].height(Fill)
        } else {
            column![container(transcript).height(Fill)]
        };
        let conversation = column![main, (!split_composer(app)).then(|| composer(app))].height(Fill).into();
        panels::subagents::view_center(app, conversation)
    };
    let ask = app.shell.ask.as_ref().filter(|ask| key == Some(&ask.session)).map(super::ask_view);
    column![strip, header, rule::horizontal(1).style(style::rule), container(body).height(Fill), ask, super::notice_view(app)]
        .width(Fill).height(Fill).into()
}

pub(super) fn composer(app: &App) -> Element<'_, Message> {
    let content = container(chat::view_composer(app, app.sessions.active.as_ref())).width(Fill).max_width(width(LayoutRole::ComposerWidth));
    container(content).center_x(Fill)
        .padding(Padding::from([sp(Sp::S), sp(Sp::Gutter)]).right(sp(Sp::Gutter) + SCROLLBAR).bottom(sp(Sp::L)))
        .into()
}

fn compact_navigation(app: &App) -> Element<'_, Message> {
    let anchor = row![tinted(Icon::Files, T::Body, Tone::Muted), label("Sessions", T::Label, Tone::Muted)]
        .spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let menu = if app.shell.picker == Some(SESSION_PICKER) {
        container(sidebar::session_picker(app)).width(width(LayoutRole::NavWidth))
            .max_height(width(LayoutRole::BarHeight) * 10.0)
            .padding(style::surface_padding(Surface::Popup, sp(Sp::Xs))).style(style::container(Surface::Popup)).into()
    } else {
        iced::widget::space().into()
    };
    picker::toggle(app, SESSION_PICKER, anchor.into(), false, menu)
}

fn new_session<'a>() -> Element<'a, Message> {
    icon_button(Icon::Plus, "New session", Some(Message::Run("session.new".into())))
}

fn single_line(value: &str, role: T, tone: Tone, strong: bool) -> iced::widget::Container<'_, Message> {
    let mut text = label(value, role, tone).wrapping(text::Wrapping::None);
    if strong { text = text.font(iced::Font { weight: font::Weight::Semibold, ..tokens().font(role) }) }
    container(text).width(Fill).clip(true)
}

pub(super) fn session_title(value: &str, selected: bool) -> iced::widget::Container<'_, Message> {
    single_line(value, T::Body, Tone::Normal, selected)
}

pub(super) fn session_project(value: &str) -> iced::widget::Container<'_, Message> {
    single_line(value, T::Caption, Tone::Muted, false)
}

pub(super) fn picker_open(app: &App) -> bool {
    app.shell.picker == Some(SESSION_PICKER)
}
