use omgui_ui_profiles::profiles::StateAccess as _;
use iced::widget::{button, container, row, text, tooltip};
use iced::{Alignment, Element, Fill};
use omgui_settings::app::{Bar, Button, PINNED_COMPOSER_BAR, Place};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::button_bars::MoreAction;
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{plain, scrollable, spinner, tip};

pub(super) const TILE_PREFIX: &str = "bar.";

pub(super) fn tile_bars(app: &App) -> impl Iterator<Item = &Bar> {
    app.profiles().profile.bars.iter().filter(|bar| bar.place == Place::Tile)
}

pub(super) fn tile_bar<'a>(app: &'a App, id: &str) -> Option<&'a Bar> {
    let id = id.strip_prefix(TILE_PREFIX)?;
    tile_bars(app).find(|bar| bar.id == id)
}

pub(crate) fn controls(app: &App, place: Place) -> impl Iterator<Item = Element<'_, Message>> {
    let position = if place == Place::Composer { tooltip::Position::Top } else { tooltip::Position::Bottom };
    app.profiles().profile.bars.iter().filter(move |bar| bar.place == place).flat_map(move |bar| buttons(app, bar, position))
}

pub(crate) fn pinned_composer(app: &App) -> impl Iterator<Item = Element<'_, Message>> {
    pinned_bar(app).into_iter().flat_map(move |bar| buttons(app, bar, tooltip::Position::Top))
}

pub(crate) fn has_more_composer(app: &App) -> bool { unpinned_buttons(app).next().is_some() }

pub(crate) fn more_composer(app: &App) -> Vec<MoreAction<'_>> {
    unpinned_buttons(app).map(|def| action(app, def).0).collect()
}

fn pinned_bar(app: &App) -> Option<&Bar> {
    app.profiles().profile.bars.iter().find(|bar| bar.id == PINNED_COMPOSER_BAR && bar.place == Place::Composer)
}

fn unpinned_buttons(app: &App) -> impl Iterator<Item = &Button> {
    let pinned = pinned_bar(app);
    app.profiles().profile.bars.iter().filter(|bar| bar.place == Place::Composer && bar.id != PINNED_COMPOSER_BAR)
        .flat_map(move |bar| definitions(app, bar))
        .filter(move |def| pinned.is_none_or(|bar| !bar.buttons.contains(&def.id)))
}

pub(super) fn tile<'a>(app: &'a App, bar: &'a Bar) -> Element<'a, Message> {
    let controls = row(buttons(app, bar, tooltip::Position::Bottom)).spacing(sp(Sp::S)).width(Fill).wrap();
    scrollable(container(controls).padding(sp(Sp::M)).width(Fill)).into()
}

fn buttons<'a>(app: &'a App, bar: &'a Bar, position: tooltip::Position) -> impl Iterator<Item = Element<'a, Message>> {
    definitions(app, bar).map(move |def| view_button(app, def, position))
}

fn definitions<'a>(app: &'a App, bar: &'a Bar) -> impl Iterator<Item = &'a Button> {
    bar.buttons.iter().filter_map(move |id| app.profiles().profile.buttons.iter().find(|button| &button.id == id))
}

fn action<'a>(app: &'a App, def: &'a Button) -> (MoreAction<'a>, bool) {
    let (disabled, status_icon, tone, running) = match app.profiles().programs.get(&def.id) {
        Some(Err(error)) => (Some(error.as_str()), Some(Icon::TriangleAlert), Tone::Warn, false),
        None => (Some("No compiled program for this button"), Some(Icon::TriangleAlert), Tone::Warn, false),
        Some(Ok(_)) if omgui_ui_profiles::script::is_shell_running(app, &def.id) => (Some("Running"), Some(Icon::LoaderCircle), Tone::Accent, true),
        Some(Ok(_)) => (None, None, Tone::Muted, false),
    };
    let icon = status_icon.or_else(|| def.icon.as_deref().and_then(Icon::parse)).or(def.icon_only.then_some(Icon::Play));
    let hint = def.tooltip.as_deref().filter(|hint| !hint.is_empty()).unwrap_or(&def.label);
    let on = disabled.is_none().then(|| Message::Run(format!("button.{}", def.id)));
    (MoreAction { label: &def.label, icon, tone, hint, disabled, on }, running)
}

fn view_button<'a>(app: &'a App, def: &'a Button, position: tooltip::Position) -> Element<'a, Message> {
    let (MoreAction { icon, tone, hint, disabled, on, .. }, running) = action(app, def);
    let glyph: Option<Element<'a, Message>> = if running { Some(spinner(T::Body).into()) } else { icon.map(|icon| tinted(icon, T::Body, tone).into()) };
    let content = row![glyph, (!def.icon_only).then(|| plain(def.label.as_str(), T::Label).wrapping(text::Wrapping::None))]
        .spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let kind = ButtonKind::Ghost;
    let action = button(content).padding(style::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)])).style(style::button(kind))
        .on_press_maybe(on);
    match disabled {
        Some(reason) => tip(action, format!("{hint}\n{reason}"), position),
        None => tip(action, hint, position),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::TestApp;
    use iced::Size;
    use omgui_settings::app::Profile;

    fn button_def(id: &str, label: &str, steps: &[&str]) -> Button {
        Button {
            id: id.into(), label: label.into(), icon: Some("zap".into()), tooltip: None, keys: None,
            icon_only: false, steps: steps.iter().map(|step| (*step).into()).collect(), script: None, file: None,
        }
    }

    fn setup(place: Place, buttons: Vec<Button>) -> TestApp {
        let mut test = crate::app::tests::TestApp::test("fake");
        let bar = Bar { id: "review-tools".into(), place, buttons: buttons.iter().map(|button| button.id.clone()).collect() };
        let profile = Profile { bars: vec![bar], buttons, ..Profile::default() };
        test.app.profiles().store.save("default", &profile).unwrap();
        test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
        test
    }

    fn click(app: &App, label: &str) -> Vec<Message> {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), crate::shell::view(app));
        ui.click(label).unwrap();
        ui.into_messages().collect()
    }

    #[test]
    fn topbar_runs_enabled_buttons_and_disables_broken_ones() {
        let mut broken = button_def("broken", "Broken script", &[]);
        broken.script = Some("let =".into());
        let mut test = setup(Place::Topbar, vec![broken, button_def("review", "Review draft", &["insert: Review notes", "notify: Review ready"])]);
        let messages = click(&test.app, "Broken script");
        assert!(!messages.iter().any(|message| matches!(message, Message::Run(_))), "a disabled button must not dispatch");
        for message in messages { test.send(message); }
        for message in click(&test.app, "Review draft") { test.send(message); }
        assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notes");
        assert_eq!(test.app.shell.notice.as_deref(), Some("Review ready"));
    }

    #[test]
    fn tile_bar_opens_from_palette_catalog_and_runs_button_commands() {
        let mut test = setup(Place::Tile, vec![button_def("review", "Tile review", &["insert: Review notes"])]);
        let rows = omgui_ui_core::commands::palette(&test.app);
        assert!(rows.iter().any(|row| row.id.as_str() == "tab.bar.review-tools"));
        assert!(rows.iter().any(|row| row.id.as_str() == "button.review"));
        test.command("tab.bar.review-tools");
        for message in click(&test.app, "Tile review") { test.send(message); }
        assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notes");
        test.command("button.review");
        assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notesReview notes");
    }
}
