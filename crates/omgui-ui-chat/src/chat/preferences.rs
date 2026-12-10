use iced::widget::{column, row, text_input};
use iced::{Alignment, Element, Fill, Task};
use omgui_settings::app::{CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN};
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_core::shell::{self, windows::{Msg, Overlay, SettingsTab}};
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp, tokens};
use omgui_ui_kit::widgets::{check, label, text_button, width_responsive};

use super::StateAccess as _;

fn own(msg: Msg) -> Message { Message::Shell(shell::Msg::Window(msg)) }

/// Drops a draft made against a value replaced by an external config edit while
/// the chat section can be on screen in either of its hosts.
pub fn sync(app: &mut App) {
    if chat_line_visible(app) && app.chat().line_length() != app.shell.windows.chat_line_synced {
        app.shell.windows.chat_line_draft = None;
        app.shell.windows.chat_line_synced = app.chat().line_length();
    }
}

pub fn open_appearance(app: &mut App) -> Task<Message> {
    app.shell.windows.chat_line_draft = None;
    app.shell.windows.chat_line_synced = app.chat().line_length();
    Task::none()
}

pub fn line_typed(app: &mut App, text: String) -> Task<Message> {
    app.shell.windows.chat_line_draft = Some(text);
    Task::none()
}

pub fn set_predictions(app: &mut App, on: bool, alternatives: bool) -> Task<Message> {
    if app.edit_config("settings", |config| (config.prompt_predictions, config.prediction_alternatives) = (on, alternatives)).is_some() {
        super::set_prompt_predictions(app, on, alternatives);
    }
    Task::none()
}

pub fn parse_chat_line_length(draft: &str) -> Option<u16> {
    let length: u16 = draft.trim().parse().ok()?;
    (CHAT_LINE_LENGTH_MIN..=CHAT_LINE_LENGTH_MAX).contains(&length).then_some(length)
}

pub fn line_apply(app: &mut App) -> Task<Message> {
    let Some(length) = app.shell.windows.chat_line_draft.as_deref().and_then(parse_chat_line_length) else { return Task::none() };
    if app.edit_config("settings", |config| config.chat_line_length = Some(length)).is_none() { return Task::none() }
    super::set_line_length(app, Some(length));
    app.shell.windows.chat_line_draft = None;
    app.shell.windows.chat_line_synced = Some(length);
    Task::none()
}

pub fn line_reset(app: &mut App) -> Task<Message> {
    if app.edit_config("settings", |config| config.chat_line_length = None).is_none() { return Task::none() }
    super::set_line_length(app, None);
    app.shell.windows.chat_line_draft = None;
    app.shell.windows.chat_line_synced = None;
    Task::none()
}

#[derive(Debug, Clone)]
struct SetExpandChatActivity(bool);

impl FeatureMsg for SetExpandChatActivity {
    fn update(self, app: &mut App) -> Task<Message> {
        let Self(on) = self;
        if app.edit_config("settings", |config| config.expand_chat_activity = on).is_some() {
            super::set_expand_activity(app, on);
        }
        Task::none()
    }
}

/// The label of the Appearance chat-section checkbox that expands thoughts and tool calls.
pub const EXPAND_CHAT_ACTIVITY_LABEL: &str = "Expand all thoughts and tool calls";

/// Whether the Appearance page's chat section can be on screen: its settings
/// overlay, or the docked/detached Appearance tile.
pub fn chat_line_visible(app: &App) -> bool {
    matches!(app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Appearance)))
        || app.shell.tiles.contains("appearance")
        || app.shell.windows.is_detached("appearance")
}

pub fn view_section(app: &App) -> Element<'_, Message> {
    column![
        width_responsive(move |available| chat_line_setting(app, available < 520.0)),
        check(app.chat().expand_activity(), EXPAND_CHAT_ACTIVITY_LABEL, |on| Message::from(SetExpandChatActivity(on))),
    ].spacing(sp(SpaceRole::S)).into()
}

fn chat_line_setting(app: &App, stacked: bool) -> Element<'_, Message> {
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
        .padding(style::input_padding(sp(SpaceRole::Xs)))
        .font(tokens().font(TextRole::Body))
        .style(style::input)
        .width(sp(SpaceRole::Xl) * 5.0);
    let controls = row![input,
        text_button("Apply", ButtonKind::Primary, valid.then(|| own(Msg::ChatLineApply))),
        text_button("Theme default", ButtonKind::Secondary, Some(own(Msg::ChatLineReset))),
    ].spacing(sp(SpaceRole::L));
    setting_row(stacked, help, controls, SpaceRole::L)
}

pub fn view_predictions(app: &App, stacked: bool) -> Element<'_, Message> {
    let (on, alternatives) = app.chat().prompt_predictions();
    let setting = |title, help, current: bool, message: fn(bool) -> Msg| {
        let option = |text, value| text_button(text, if current == value { ButtonKind::Primary } else { ButtonKind::Secondary }, Some(own(message(value))));
        let help = column![label(title, TextRole::Body, Tone::Normal), label(help, TextRole::Label, Tone::Faint)].width(Fill);
        setting_row(stacked, help, row![option("On", true), option("Off", false)].spacing(sp(SpaceRole::S)), SpaceRole::S)
    };
    let help = "After a turn finishes, a small model guesses your next message and the empty composer shows it: Tab or → inserts it. Each finished turn makes one extra small-model request.";
    let predict = setting("Predict my next prompt", help, on, if alternatives { |on| Msg::SetPredictions(on, true) } else { |on| Msg::SetPredictions(on, false) });
    let help = "Ask for up to four distinct predictions instead of one, most likely first. A draft shows the first one it begins; after inserting one, press Tab again for the next. The same single request returns a few more output tokens.";
    let alternatives = on.then(|| setting("Prediction alternatives", help, alternatives, |alternatives| Msg::SetPredictions(true, alternatives)));
    column![predict].push(alternatives).spacing(sp(SpaceRole::M)).into()
}

fn setting_row<'a>(stacked: bool, description: impl Into<Element<'a, Message>>, controls: iced::widget::Row<'a, Message>, gap: SpaceRole) -> Element<'a, Message> {
    let description = description.into();
    let controls = controls.align_y(Alignment::Center);
    if stacked {
        column![description, controls.wrap()].spacing(sp(SpaceRole::Xs)).into()
    } else {
        row![description, controls].spacing(sp(gap)).align_y(Alignment::Center).into()
    }
}
