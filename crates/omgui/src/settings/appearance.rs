use std::collections::BTreeMap;

use iced::widget::{Column, Space, column, container, row, slider, text_input};
use iced::{Alignment, Border, Element, Fill, Task};

use omgui_settings::app::ThemeRef;

use crate::app::{App, Message};
use crate::kit::fonts;
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{self, ColorRole, RadiusRole, SpaceRole, TextRole, sp, text_size, tokens};
use crate::kit::widgets::{collapsible, confirm, label, labeled, pick, scroll, section, text_button};
use crate::shell;

#[derive(Default)]
pub struct State {
    advanced_open: bool,
    colors_open: bool,
    advanced_drafts: BTreeMap<String, String>,
    color_drafts: BTreeMap<String, String>,
    save_name: String,
    confirm_delete: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SetTheme(ThemeRef),
    Font(String, String),
    RescanFonts,
    ScaleText(f32),
    ScaleSpace(f32),
    LineHeight(f32),
    Num(String, String),
    Color(ColorRole, String),
    Reset(String),
    SaveName(String),
    Save,
    AskDelete(String),
    DeleteTheme(String),
    CancelDelete,
    ToggleAdvanced,
    ToggleColors,
}

fn own(msg: Msg) -> Message { Message::Appearance(msg) }

fn float_value(v: f32) -> toml::Value {
    toml::Value::Float((f64::from(v) * 100.0).round() / 100.0)
}
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::SetTheme(theme) => return Task::done(Message::Shell(crate::shell::Msg::SetTheme(theme))),
        Msg::Font(key, family) => {
            let value = if family == "Default" { None } else { Some(toml::Value::String(family)) };
            shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, value));
        }
        Msg::RescanFonts => fonts::rescan(),
        Msg::ScaleText(v) => shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", Some(float_value(v)))),
        Msg::ScaleSpace(v) => shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.space", Some(float_value(v)))),
        Msg::LineHeight(v) => shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "line.height", Some(float_value(v)))),
        Msg::Num(key, draft) => {
            if let Ok(v) = draft.trim().parse::<f32>() {
                shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(float_value(v))));
            }
            app.appearance.advanced_drafts.insert(key, draft);
        }
        Msg::Color(role, draft) => {
            let key = format!("color.{}", role.as_str());
            let hex = draft.trim().to_owned();
            if matches!(theme::TokenValue::parse(&hex), theme::TokenValue::Color(_)) {
                shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(toml::Value::String(hex))));
            }
            app.appearance.color_drafts.insert(role.as_str().to_owned(), draft);
        }
        Msg::Reset(key) => {
            app.appearance.advanced_drafts.remove(&key);
            app.appearance.color_drafts.remove(key.strip_prefix("color.").unwrap_or(&key));
            shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, None));
        }
        Msg::SaveName(name) => app.appearance.save_name = name,
        Msg::Save => {
            let name = app.appearance.save_name.trim().to_owned();
            return save(app, name);
        }
        Msg::AskDelete(id) => app.appearance.confirm_delete = Some(id),
        Msg::DeleteTheme(id) => return delete_theme(app, id),
        Msg::CancelDelete => app.appearance.confirm_delete = None,
        Msg::ToggleAdvanced => app.appearance.advanced_open = !app.appearance.advanced_open,
        Msg::ToggleColors => app.appearance.colors_open = !app.appearance.colors_open,
    }
    Task::none()
}

fn save(app: &mut App, name: String) -> Task<Message> {
    if name.is_empty() { return Task::none() }
    let dir = shell::themes_dir(app);
    let current = app.shell.appearance.clone();
    let variant = tokens().variant;
    match theme::save_as_theme(&dir, &name, &current, variant) {
        Ok((_, new)) => {
            shell::edit_appearance(app, |a| *a = new);
            app.notify(format!("Theme saved as {name}"));
        }
        Err(error) => app.notify(format!("Could not save theme: {error}")),
    }
    Task::none()
}

fn delete_theme(app: &mut App, id: String) -> Task<Message> {
    if app.shell.appearance.theme.as_str() == id {
        shell::edit_appearance(app, |a| a.theme = ThemeRef::default());
    }
    match theme::delete_theme(&shell::themes_dir(app), &id) {
        Ok(()) => {}
        Err(error) => app.notify(format!("Could not delete theme: {error}")),
    }
    shell::rescan_themes(app);
    app.appearance.confirm_delete = None;
    Task::none()
}

pub fn open(app: &mut App) -> Task<Message> {
    app.shell.windows.overlay = None;
    shell::open_tab(app, "appearance")
}

pub fn step_text(app: &mut App, delta: f32) -> Task<Message> {
    let current = override_f32(app, "scale.text", 1.0);
    let next = ((current + delta).clamp(0.5, 3.0) * 100.0).round() / 100.0;
    shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", Some(float_value(next))));
    Task::none()
}

pub fn reset_text(app: &mut App) -> Task<Message> {
    shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", None));
    Task::none()
}

fn override_f32(app: &App, key: &str, default: f32) -> f32 {
    theme::override_value(&app.shell.appearance.overrides, key)
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
        .map_or(default, |f| f as f32)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    scroll(column![
        section(None, "Theme", theme_row(app)),
        font_section(app, "UI font", "font.ui"),
        font_section(app, "Mono font", "font.mono"),
        slider_section(app, "Text size", "scale.text", 0.75..=2.0, 1.0, true, Msg::ScaleText),
        slider_section(app, "Spacing", "scale.space", 0.5..=2.0, 1.0, false, Msg::ScaleSpace),
        slider_section(app, "Line height", "line.height", 1.0..=2.0, tokens().line_height, false, Msg::LineHeight),
        collapsible("Advanced", s.advanced_open, own(Msg::ToggleAdvanced), || advanced_body(app)),
        collapsible("Colors", s.colors_open, own(Msg::ToggleColors), || colors_body(app)),
        section(None, "Save as theme…", save_body(app)),
        section(None, "Your themes", themes_body(app)),
    ].spacing(sp(SpaceRole::M)))
}

fn theme_row(app: &App) -> Element<'_, Message> {
    let active = app.shell.appearance.theme.as_str();
    let mut row = row![].spacing(sp(SpaceRole::S));
    for (id, name) in theme::theme_choices() {
        let kind = if id == active { ButtonKind::Primary } else { ButtonKind::Ghost };
        row = row.push(text_button(name, kind, Some(Message::Shell(crate::shell::Msg::SetTheme(ThemeRef(id))))));
    }
    row.into()
}

fn font_section<'a>(app: &'a App, title: &'static str, key: &'static str) -> Element<'a, Message> {
    let mut options = vec!["Default".to_owned()];
    options.extend(fonts::families());
    let current = theme::override_value(&app.shell.appearance.overrides, key).and_then(|v| v.as_str()).map(str::to_owned);
    let selected = Some(current.unwrap_or_else(|| "Default".to_owned()));
    let picker = pick(options, selected, "Family", move |choice| own(Msg::Font(key.to_owned(), choice)));
    let mut body = row![picker].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    if key == "font.ui" {
        body = body.push(text_button("Rescan", ButtonKind::Ghost, Some(own(Msg::RescanFonts))));
    }
    section(None, title, body)
}

fn slider_section<'a>(
    app: &'a App,
    title: &'static str,
    key: &'static str,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    percent: bool,
    msg: fn(f32) -> Msg,
) -> Element<'a, Message> {
    let value = override_f32(app, key, default).clamp(*range.start(), *range.end());
    let shown = if percent { format!("{:.0}%", value * 100.0) } else { format!("{value:.2}") };
    let slider = slider(range.clone(), value, move |v| own(msg(v))).step(0.05_f32).width(Fill);
    section(None, title, row![slider, label(shown, TextRole::Label, Tone::Muted), text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(key.to_owned()))))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center))
}

fn advanced_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    let texts = Column::with_children(TextRole::ALL.iter().map(|role| {
        let key = format!("text.{}", role.as_str());
        let draft = s.advanced_drafts.get(&key).map(String::as_str).unwrap_or("");
        let placeholder = format!("{}", tokens().text_base(*role));
        advanced_row(role.as_str(), key, draft, &placeholder)
    })).spacing(sp(SpaceRole::S));
    let spaces = Column::with_children(SpaceRole::ALL.iter().map(|role| {
        let key = format!("space.{}", role.as_str());
        let draft = s.advanced_drafts.get(&key).map(String::as_str).unwrap_or("");
        let placeholder = format!("{}", tokens().space_base(*role));
        advanced_row(role.as_str(), key, draft, &placeholder)
    })).spacing(sp(SpaceRole::S));
    column![label("Text sizes", TextRole::Label, Tone::Muted), texts, label("Spacing", TextRole::Label, Tone::Muted), spaces].spacing(sp(SpaceRole::S)).into()
}

fn advanced_row<'a>(name: &'a str, key: String, draft: &'a str, placeholder: &str) -> Element<'a, Message> {
    let reset = own(Msg::Reset(key.clone()));
    let input = text_input(placeholder, draft).on_input(move |v| own(Msg::Num(key.clone(), v))).size(text_size(TextRole::Body)).padding(sp(SpaceRole::Xs)).style(style::input);
    let invalid = !draft.is_empty() && draft.trim().parse::<f32>().is_err();
    let row = row![labeled(name, input), text_button("Reset", ButtonKind::Ghost, Some(reset))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    if invalid { column![row, label(format!("Not a number: {draft}"), TextRole::Caption, Tone::Danger)].spacing(sp(SpaceRole::Xs)).into() } else { row.into() }
}

fn swatch(role: ColorRole) -> Element<'static, Message> {
    container(Space::new())
        .width(sp(SpaceRole::M))
        .height(sp(SpaceRole::M))
        .style(move |_| iced::widget::container::Style {
            background: Some(tokens().color(role).into()),
            border: Border { radius: tokens().radius(RadiusRole::Dot).into(), ..Border::default() },
            ..iced::widget::container::Style::default()
        })
        .into()
}

fn colors_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    Column::with_children(ColorRole::ALL.iter().map(|role| {
        let draft = s.color_drafts.get(role.as_str()).map(String::as_str).unwrap_or("");
        let placeholder = theme::hex_string(tokens().color(*role));
        let value = if !draft.is_empty() {
            draft
        } else {
            theme::override_value(&app.shell.appearance.overrides, &format!("color.{}", role.as_str())).and_then(|v| v.as_str()).unwrap_or(placeholder.as_str())
        };
        let input = text_input(&placeholder, value).on_input(move |v| own(Msg::Color(*role, v))).size(text_size(TextRole::Body)).padding(sp(SpaceRole::Xs)).style(style::input);
        let invalid = !draft.is_empty() && !matches!(theme::TokenValue::parse(draft.trim()), theme::TokenValue::Color(_));
        let row = row![swatch(*role), input, text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(format!("color.{}", role.as_str())))))]
            .spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        if invalid { column![row, label("Not a valid hex colour", TextRole::Caption, Tone::Danger)].spacing(sp(SpaceRole::Xs)).into() } else { row.into() }
    })).spacing(sp(SpaceRole::S)).into()
}

fn save_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    let can_save = !s.save_name.trim().is_empty();
    row![text_input("Theme name", &s.save_name).on_input(|v| own(Msg::SaveName(v))).size(text_size(TextRole::Body)).padding(sp(SpaceRole::Xs)).style(style::input), text_button("Save", ButtonKind::Primary, can_save.then_some(own(Msg::Save)))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
}

fn themes_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    let themes = theme::user_themes();
    if themes.is_empty() {
        return label("No user themes yet", TextRole::Caption, Tone::Faint).into();
    }
    Column::with_children(themes.iter().map(|t| {
        if s.confirm_delete.as_ref() == Some(&t.id) {
            confirm("Delete this theme?", "Delete", "Cancel", Some(own(Msg::DeleteTheme(t.id.clone()))), own(Msg::CancelDelete))
        } else {
            row![label(t.name.clone(), TextRole::Body, Tone::Normal), Space::new().width(Fill), text_button("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(t.id.clone()))))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
        }
    })).spacing(sp(SpaceRole::S)).into()
}

#[cfg(test)]
mod tests {
    use crate::app::tests::TestApp;
    use crate::app::{App, Message};
    use crate::kit::theme::{self, ColorRole, TextRole, Variant};
    use crate::settings::appearance::Msg;

    fn send(test: &mut TestApp, msg: Msg) {
        test.send(Message::Appearance(msg));
    }

    #[test]
    fn slider_writes_scale_and_resolve_scales_body() {
        let mut test = App::test("fake");
        send(&mut test, Msg::ScaleText(1.5));
        assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text"), Some(&toml::Value::Float(1.5)));
        let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert!(errors.is_empty());
        assert!((set.text(TextRole::Body) - 21.0).abs() < 0.001);
    }

    #[test]
    fn reset_removes_scale() {
        let mut test = App::test("fake");
        send(&mut test, Msg::ScaleText(1.5));
        send(&mut test, Msg::Reset("scale.text".to_owned()));
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_none());
        let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert!((set.text(TextRole::Body) - 14.0).abs() < 0.001);
    }

    #[test]
    fn valid_hex_sets_color_invalid_leaves_overrides_unchanged() {
        let mut test = App::test("fake");
        send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
        let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert_eq!(theme::hex_string(set.color(ColorRole::Accent)), "#ff0000");
        send(&mut test, Msg::Color(ColorRole::Accent, "not-a-color".to_owned()));
        assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "color.accent").and_then(|v| v.as_str()), Some("#ff0000"));
    }

    #[test]
    fn save_as_theme_writes_file_moves_keys_and_keeps_resolved_set() {
        let mut test = App::test("fake");
        send(&mut test, Msg::ScaleText(1.5));
        send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
        let before = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
        send(&mut test, Msg::SaveName("My Theme".to_owned()));
        send(&mut test, Msg::Save);
        let file = crate::shell::themes_dir(&test.app).join("my-theme.toml");
        assert!(file.exists(), "theme file created");
        assert_eq!(test.app.shell.appearance.theme.as_str(), "my-theme");
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "color.accent").is_none());
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_some());
        let after = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
        assert_eq!(after, before);
    }

    #[test]
    fn deleting_active_theme_switches_to_system_and_removes_file() {
        let mut test = App::test("fake");
        send(&mut test, Msg::SaveName("My Theme".to_owned()));
        send(&mut test, Msg::Save);
        assert_eq!(test.app.shell.appearance.theme.as_str(), "my-theme");
        send(&mut test, Msg::DeleteTheme("my-theme".to_owned()));
        assert_eq!(test.app.shell.appearance.theme.as_str(), "system");
        assert!(!crate::shell::themes_dir(&test.app).join("my-theme.toml").exists());
    }

    #[test]
    fn step_text_clamps_at_three() {
        let mut test = App::test("fake");
        let _ = super::step_text(&mut test.app, 10.0);
        assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").and_then(|v| v.as_float()), Some(3.0));
    }
}
