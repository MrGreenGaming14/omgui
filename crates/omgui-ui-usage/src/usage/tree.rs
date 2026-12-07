use iced::widget::{
    Space, button, column, container, row, rule,
    scrollable::{Direction, Scrollbar},
    text::{Shaping, Wrapping},
    tooltip,
};
use iced::{Alignment, Element, Fill, FillPortion, Length, Padding};

use super::{Account, Msg, Provider, StateAccess as _};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size, tokens};
use omgui_ui_kit::widgets::{label, meter_slot, scrollable, text_button, tip};

// Independent quotas cannot be added. Each overview shows the most-used
// reported limit for that period, ignoring other windows and unknown values.
fn peaks<'a>(accounts: impl Iterator<Item = &'a Account>) -> [Option<f32>; 2] {
    let mut windows = [None::<f32>; 2];
    for limit in accounts.flat_map(|a| &a.limits) {
        let slot = match limit.window.as_str() { "5h" => 0, "7d" => 1, _ => continue };
        if let Some(f) = limit.fraction { windows[slot] = Some(windows[slot].map_or(f, |old| old.max(f))); }
    }
    windows
}

fn meter<'a>(window: &'static str, fraction: Option<f32>) -> Element<'a, Message> {
    let (caption, tone, track) = match fraction {
        Some(f) => (format!("{window} {:.0}%", f64::from(f) * 100.0), Tone::Muted, meter_slot(Some(f))),
        // Leave the track absent, not empty: an empty track denotes a reported 0%.
        None => (format!("{window} —"), Tone::Faint, Space::new().height(sp(Sp::Xs) + 2.).into()),
    };
    let lane = column![label(caption, T::Caption, tone).wrapping(Wrapping::None), track]
        .spacing(sp(Sp::Xs) / 2.)
        .width(Fill);
    let lane = if fraction.is_none() { tip(lane, "Not reported", tooltip::Position::Top) } else { lane.into() };
    container(lane).width(FillPortion(1)).into()
}

fn meters<'a>([short, long]: [Option<f32>; 2]) -> Element<'a, Message> {
    row![meter("5h", short), meter("7d", long)].spacing(sp(Sp::M)).width(Fill).into()
}

fn chevron<'a>(open: bool) -> Element<'a, Message> {
    tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, T::Caption, Tone::Muted).into()
}

fn title(name: &str, role: T, tone: Tone) -> Element<'_, Message> {
    let mut text = label(name, role, tone).wrapping(Wrapping::None);
    if !name.is_ascii() { text = text.shaping(Shaping::Advanced); }
    tip(container(text).width(Fill).clip(true), name, tooltip::Position::Top)
}

fn entry_padding() -> Padding { style::button_padding(ButtonKind::Ghost, sp(Sp::Xs)) }

fn control<'a>(content: impl Into<Element<'a, Message>>, on: Message) -> button::Button<'a, Message> {
    button(content).padding(entry_padding()).width(Fill).style(style::button(ButtonKind::Ghost)).on_press(on)
}

fn entry<'a>(id: String, title: impl Into<Element<'a, Message>>, values: [Option<f32>; 2], on: Message) -> Element<'a, Message> {
    let title: Element<'a, Message> = title.into();
    let content = column![title, meters(values)].spacing(sp(Sp::Xs));
    container(control(content, on)).id(id).into()
}

fn root<'a>(summary: Option<[Option<f32>; 2]>, open: bool, details: &Message) -> Element<'a, Message> {
    let heading = row![
        tinted(Icon::Gauge, T::Body, Tone::Normal),
        label("Usage", T::Heading, Tone::Normal).width(Fill),
        chevron(open),
    ].spacing(sp(Sp::S)).align_y(Alignment::Center);
    let heading: Element<'_, Message> = if summary.is_some() {
        tip(heading, "Highest reported usage per window", tooltip::Position::Top)
    } else {
        heading.into()
    };
    let toggle = Message::from(Msg::ToggleSidebar);
    let lanes = summary.map(meters);
    let content: Element<'_, Message> = if open {
        let head = row![control(heading, toggle), text_button("Details", ButtonKind::Ghost, Some(details.clone()))]
            .spacing(sp(Sp::Xs)).align_y(Alignment::Center);
        match lanes {
            Some(lanes) => column![head, container(lanes).padding(Padding { top: 0., ..entry_padding() })].into(),
            None => head.into(),
        }
    } else {
        let body = match lanes {
            Some(lanes) => column![heading, lanes].spacing(sp(Sp::Xs)).into(),
            None => heading,
        };
        control(body, toggle).into()
    };
    container(content).id("usage-sidebar-root").into()
}

fn provider<'a>(p: &'a Provider, open: bool, details: &Message) -> Element<'a, Message> {
    let heading = row![title(&p.name, T::Label, Tone::Normal), chevron(open)]
        .spacing(sp(Sp::S)).align_y(Alignment::Center);
    let summary = entry(
        format!("usage-sidebar-provider:{}", p.id), heading,
        peaks(p.accounts.iter()), Message::from(Msg::ToggleProvider(p.id.clone())),
    );
    if !open || p.accounts.is_empty() { return summary; }

    let accounts = column(p.accounts.iter().enumerate().map(|(index, a)| entry(
        format!("usage-sidebar-account:{}:{index}", p.id),
        title(&a.label, T::Body, Tone::Muted),
        peaks(std::iter::once(a)),
        details.clone(),
    ))).spacing(sp(Sp::Xs)).width(Fill);
    let branch = row![rule::vertical(1).style(style::rule), accounts]
        .spacing(sp(Sp::Xs)).padding(Padding::ZERO.left(sp(Sp::S))).height(Length::Shrink);
    column![summary, branch].spacing(sp(Sp::Xs)).into()
}

pub fn compact(app: &App, details: Message, available_height: f32, show_summary: bool) -> Element<'_, Message> {
    let state = app.usage();
    let providers: &[Provider] = state.usage.as_ref().and_then(|r| r.as_ref().ok()).map_or(&[], |usage| usage.providers.as_slice());
    let summary = show_summary.then(|| peaks(providers.iter().flat_map(|p| &p.accounts)));
    let root = root(summary, state.sidebar_open, &details);
    if !state.sidebar_open { return root; }

    let rows = column(providers.iter().map(|p| provider(p, state.expanded_providers.contains(&p.id), &details)))
        .spacing(sp(Sp::Xs));
    let rows = if providers.is_empty() {
        let hint = match state.usage.as_ref() { None => "Reading usage…", Some(Err(_)) => "Usage unavailable", _ => "No reported subscriptions" };
        rows.push(container(label(hint, T::Caption, Tone::Muted)).padding(entry_padding()))
    } else { rows };
    let gutter = sp(Sp::Xs);
    let scroll = scrollable(rows).direction(Direction::Vertical(Scrollbar::new().width(gutter).scroller_width(gutter).spacing(gutter))).height(Length::Shrink);
    // Leave room to compare a provider and two accounts before scrolling.
    let cap = 3.0 * (text_size(T::Body) * tokens().line_height + text_size(T::Caption) * tokens().line_height + sp(Sp::Xl));
    column![root, container(scroll).max_height(cap.min(available_height)).width(Fill)].spacing(gutter).into()
}
