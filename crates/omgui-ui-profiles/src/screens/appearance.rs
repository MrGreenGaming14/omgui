mod gallery;
mod inspector;

use std::collections::BTreeMap;

use iced::widget::{Column, Row, Space, column, container, row, scrollable, slider, text};
use iced::{Alignment, Border, Element, Fill, Font, Length, Task};

use omgui_settings::app::ThemeRef;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_core::shell::keymap::{ChordKey::Char as C, PRIMARY};
use omgui_ui_kit::fonts;
use omgui_ui_kit::theme::{self, ColorRole, LayoutRole, RadiusRole, SpaceRole, TextRole, TokenSet, sp, tokens, width};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::widgets::{check, collapsible, confirm, field, label, labeled, plain, row_button, scroll, section, text_button};
use omgui_ui_core::shell;

#[derive(Default)]
pub struct State {
    gallery: gallery::State,
    inspector: inspector::State,
    advanced_open: bool,
    colors_open: bool,
    advanced_drafts: BTreeMap<String, String>,
    color_drafts: BTreeMap<String, String>,
    save_name: String,
    confirm_delete: Option<String>,
    /// Leave fonts and sizing out of a saved theme; off by default so they're included.
    skip_sizing: bool,
    /// Write the saved theme as an `extends` child of the active user theme.
    extend: bool,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn appearance(&self) -> &State;
    fn appearance_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn appearance(&self) -> &State { self.state() }
    fn appearance_mut(&mut self) -> &mut State { self.state_mut() }
}


impl State {
    pub fn clear_drafts(&mut self) {
        self.color_drafts.clear();
        self.advanced_drafts.clear();
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    SetTheme(ThemeRef),
    Font(String, String),
    RescanFonts,
    Scale(String, f32),
    Num(String, String),
    Color(ColorRole, String),
    Reset(String),
    SaveName(String),
    IncludeSizing(bool),
    ExtendTheme(bool),
    ReduceMotion(Option<bool>),
    PlainBackground(bool),
    Save,
    Export,
    AskDelete(String),
    DeleteTheme(String),
    CancelDelete,
    ToggleAdvanced,
    ToggleColors,
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("appearance.open", "Appearance settings", "Commands", |app, _| open(app)),
    Command::new("appearance.export", "Export resolved theme", "Theme", |app, _| update(app, Msg::Export)),
    Command::new("appearance.text.bigger", "Bigger text", "Commands", |app, _| step_text(app, 0.1)).keys(&[(C('='), PRIMARY)]),
    Command::new("appearance.text.smaller", "Smaller text", "Commands", |app, _| step_text(app, -0.1)).keys(&[(C('-'), PRIMARY)]),
    Command::new("appearance.text.reset", "Reset text size", "Commands", |app, _| reset_text(app)).keys(&[(C('0'), PRIMARY)]),
];

fn float_value(v: f32) -> toml::Value {
    toml::Value::Float((f64::from(v) * 100.0).round() / 100.0)
}
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::SetTheme(theme) => { crate::profiles::edit_appearance(app, |appearance| appearance.theme = theme); }
        Msg::Font(key, family) => {
            let family = if family == "Default" { "default".to_owned() } else { family };
            crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(toml::Value::String(family))));
        }
        Msg::RescanFonts => {
            fonts::rescan();
            return shell::check_profile(app, true);
        }
        Msg::Scale(key, v) => crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(float_value(v)))),
        Msg::Num(key, draft) => {
            if let Ok(v) = draft.trim().parse::<f32>() {
                crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(float_value(v))));
            }
            app.appearance_mut().advanced_drafts.insert(key, draft);
        }
        Msg::Color(role, draft) => {
            let key = format!("color.{}", role.as_str());
            let hex = draft.trim().to_owned();
            if matches!(theme::TokenValue::parse(&hex), theme::TokenValue::Color(_)) {
                crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(toml::Value::String(hex))));
            }
            app.appearance_mut().color_drafts.insert(role.as_str().to_owned(), draft);
        }
        Msg::Reset(key) => {
            app.appearance_mut().advanced_drafts.remove(&key);
            app.appearance_mut().color_drafts.remove(key.strip_prefix("color.").unwrap_or(&key));
            crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, None));
        }
        Msg::SaveName(name) => app.appearance_mut().save_name = name,
        Msg::IncludeSizing(on) => app.appearance_mut().skip_sizing = !on,
        Msg::Save => {
            let name = app.appearance().save_name.trim().to_owned();
            return save(app, name);
        }
        Msg::Export => return export(app),
        Msg::AskDelete(id) => app.appearance_mut().confirm_delete = Some(id),
        Msg::DeleteTheme(id) => return delete_theme(app, id),
        Msg::ExtendTheme(on) => app.appearance_mut().extend = on,
        Msg::ReduceMotion(choice) => {
            if app.edit_config("settings", |config| config.reduce_motion = choice).is_some() {
                omgui_ui_kit::motion::set_preference(choice);
            }
        }
        Msg::PlainBackground(on) => {
            let themed = theme::theme_value(app.shell.appearance.theme.as_str(), "window.plain").and_then(|v| v.as_bool()) == Some(true);
            let value = if on { Some(toml::Value::Boolean(true)) } else { themed.then_some(toml::Value::Boolean(false)) };
            crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "window.plain", value));
        }
        Msg::CancelDelete => app.appearance_mut().confirm_delete = None,
        Msg::ToggleAdvanced => app.appearance_mut().advanced_open = !app.appearance_mut().advanced_open,
        Msg::ToggleColors => app.appearance_mut().colors_open = !app.appearance_mut().colors_open,
    }
    Task::none()
}

fn save(app: &mut App, name: String) -> Task<Message> {
    if name.is_empty() { return Task::none() }
    let dir = shell::themes_dir(app);
    let current = app.shell.appearance.clone();
    let variant = tokens().variant;
    let include_sizing = !app.appearance().skip_sizing;
    let extend = app.appearance().extend && extendable(app);
    match theme::save_as_theme(&dir, &name, &current, variant, include_sizing, extend) {
        Ok((_, new)) => {
            crate::profiles::edit_appearance(app, |a| *a = new);
            app.notify(format!("Theme saved as {name}"));
        }
        Err(error) => app.notify(format!("Could not save theme: {error}")),
    }
    Task::none()
}

/// The name an exported theme gets: the typed save name, else the active theme's name, plus "(full)".
fn export_name(app: &App) -> String {
    let typed = app.appearance().save_name.trim();
    let base = if typed.is_empty() {
        let active = app.shell.appearance.theme.as_str();
        theme::theme_choices().into_iter().find(|(id, _)| id == active).map_or_else(|| active.to_owned(), |(_, name)| name)
    } else {
        typed.to_owned()
    };
    format!("{base} (full)")
}

fn export(app: &mut App) -> Task<Message> {
    let dir = shell::themes_dir(app);
    let name = export_name(app);
    match theme::export_theme(&dir, &name, &tokens()) {
        Ok(id) => {
            let fonts = shell::rescan_themes(app);
            app.notify(format!("Exported theme as {id}"));
            fonts
        }
        Err(error) => {
            app.notify(format!("Could not export theme: {error}"));
            Task::none()
        }
    }
}

fn delete_theme(app: &mut App, id: String) -> Task<Message> {
    if app.shell.appearance.theme.as_str() == id {
        crate::profiles::edit_appearance(app, |a| a.theme = ThemeRef::default());
    }
    match theme::delete_theme(&shell::themes_dir(app), &id) {
        Ok(()) => {}
        Err(error) => app.notify(format!("Could not delete theme: {error}")),
    }
    let fonts = shell::rescan_themes(app);
    app.appearance_mut().confirm_delete = None;
    fonts
}

pub fn open(app: &mut App) -> Task<Message> {
    app.shell.windows.overlay = None;
    shell::open_tab(app, "appearance")
}

pub fn step_text(app: &mut App, delta: f32) -> Task<Message> {
    let current = tokens().text_scale;
    let next = ((current + delta).clamp(0.5, 3.0) * 100.0).round() / 100.0;
    crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", Some(float_value(next))));
    Task::none()
}

pub fn reset_text(app: &mut App) -> Task<Message> {
    crate::profiles::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", None));
    Task::none()
}

/// The effective family used by text in this picker, including profile overrides.
#[doc(hidden)]
pub fn font_choice(set: &TokenSet, key: &str) -> String {
    let role = if key == "font.mono" { TextRole::Mono } else { TextRole::Body };
    theme::font_name(set.font(role)).unwrap_or("Default").to_owned()
}

/// Whether `key` comes from the active user theme: no override, and the theme sets it.
#[doc(hidden)]
pub fn from_theme(overrides: &toml::Table, theme_id: &str, key: &str) -> bool {
    theme::override_value(overrides, key).is_none() && theme::theme_value(theme_id, key).is_some()
}

/// The resolved value a sizing slider shows; the token set already includes overrides.
fn slider_value(set: &TokenSet, key: &str) -> f32 {
    match key {
        "scale.text" => set.text_scale,
        "scale.space" => set.space_scale,
        "line.height" => set.line_height,
        "layout.composer.width" => set.layout(LayoutRole::ComposerWidth),
        _ => 1.0,
    }
}

/// The label of a colour row: the role's name as themes spell it.
fn color_label(role: ColorRole) -> &'static str { role.as_str() }

fn from_theme_caption<'a>(app: &App, key: &str) -> Option<Element<'a, Message>> {
    from_theme(&app.shell.appearance.overrides, app.shell.appearance.theme.as_str(), key)
        .then(|| label("From theme", TextRole::Caption, Tone::Muted).into())
}

pub fn view<'a>(app: &'a App, chat_section: Element<'a, Message>) -> Element<'a, Message> {
    let s = &app.appearance();
    scroll(column![
        section(None, "Theme", theme_row(app)),
        section(None, "Chat transcript", chat_section),
        gallery::view(app),
        inspector::view(app),
        section(None, "Background", check(tokens().window.plain, "Plain background", |on| own(Msg::PlainBackground(on)))),
        section(None, "Reduce motion", motion_row()),
        font_section(app, "UI font", "font.ui"),
        font_section(app, "Mono font", "font.mono"),
        slider_section(app, "Text size", "scale.text", 0.5..=3.0, SliderUnit::Percent),
        slider_section(app, "Workspace density", "scale.space", 0.5..=3.0, SliderUnit::Percent),
        slider_section(app, "Line height", "line.height", 0.8..=3.0, SliderUnit::Ratio),
        slider_section(app, "Transcript and composer width", "layout.composer.width", 320.0..=1600.0, SliderUnit::Pixels),
        collapsible("Advanced", s.advanced_open, own(Msg::ToggleAdvanced), || advanced_body(app)),
        collapsible("Colors", s.colors_open, own(Msg::ToggleColors), || colors_body(app)),
        section(None, "Save as theme…", save_body(app)),
        section(None, "Your themes", themes_body(app)),
    ].spacing(sp(SpaceRole::M)))
}

fn motion_row<'a>() -> Element<'a, Message> {
    let current = omgui_ui_kit::motion::preference();
    let mut row = row![].spacing(sp(SpaceRole::S));
    for (name, choice) in [("System", None), ("On", Some(true)), ("Off", Some(false))] {
        let kind = if choice == current { ButtonKind::Primary } else { ButtonKind::Ghost };
        row = row.push(text_button(name, kind, Some(own(Msg::ReduceMotion(choice)))));
    }
    row.into()
}

fn theme_row(app: &App) -> Element<'_, Message> {
    let active = app.shell.appearance.theme.as_str();
    let mut row = row![].spacing(sp(SpaceRole::S));
    for (id, name) in theme::theme_choices() {
        let kind = if id == active { ButtonKind::Primary } else { ButtonKind::Ghost };
        row = row.push(text_button(name, kind, Some(own(Msg::SetTheme(ThemeRef(id))))));
    }
    row.into()
}

fn font_section<'a>(app: &'a App, title: &'static str, key: &'static str) -> Element<'a, Message> {
    let selected = font_choice(&tokens(), key);
    let menu = if app.shell.picker == Some(key) {
        let default = if key == "font.mono" { Font::MONOSPACE } else { fonts::DEFAULT };
        let rows = std::iter::once("Default".to_owned()).chain(fonts::families()).map(|family| {
            let current = family == selected;
            let font = if family == "Default" { default } else { theme::family(&family) };
            let name = plain(family.clone(), TextRole::Body).width(Fill);
            let preview = label("Lorem ipsum dolor", TextRole::Body, Tone::Muted)
                .font(font).shaping(text::Shaping::Advanced).width(Fill).align_x(Alignment::End);
            let content = row![name, preview].spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
            row_button(content, current, shell::picker::picked(own(Msg::Font(key.to_owned(), family))))
        });
        container(scrollable(column(rows)).height(Length::Shrink).style(style::scrollbar))
            .padding(style::surface_padding(Surface::Popup, sp(SpaceRole::Xs)))
            .width(width(LayoutRole::ListWidth)).style(style::container(Surface::Popup)).into()
    } else {
        iced::widget::space().into()
    };
    let picker = shell::picker::toggle(app, key, plain(selected, TextRole::Label).into(), false, menu);
    let mut body = row![picker].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    body = body.push(from_theme_caption(app, key))
        .push(text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(key.to_owned())))));
    if key == "font.ui" {
        body = body.push(text_button("Rescan", ButtonKind::Ghost, Some(own(Msg::RescanFonts))));
    }
    section(None, title, body)
}

enum SliderUnit { Percent, Ratio, Pixels }

fn slider_section<'a>(app: &'a App, title: &'static str, key: &'static str, range: std::ops::RangeInclusive<f32>, unit: SliderUnit) -> Element<'a, Message> {
    let value = slider_value(&tokens(), key);
    let (shown, step): (String, f32) = match unit {
        SliderUnit::Percent => (format!("{:.0}%", value * 100.0), 0.05),
        SliderUnit::Ratio => (format!("{value:.2}"), 0.05),
        SliderUnit::Pixels => (format!("{value:.0} px"), 10.0),
    };
    let slider = slider(range, value, move |v| own(Msg::Scale(key.to_owned(), v)))
        .step(step).width(Fill).style(omgui_ui_kit::style::appearance_slider);
    let body = row![slider, label(shown, TextRole::Label, Tone::Muted)]
        .push(from_theme_caption(app, key))
        .push(text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(key.to_owned())))));
    section(None, title, body.spacing(sp(SpaceRole::S)).align_y(Alignment::Center))
}

fn advanced_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance();
    let texts = role_rows(s, "text", TextRole::ALL, TextRole::as_str, |r| tokens().text_base(r));
    let spaces = role_rows(s, "space", SpaceRole::ALL, SpaceRole::as_str, |r| tokens().space_base(r));
    column![label("Text sizes", TextRole::Label, Tone::Muted), texts, label("Spacing", TextRole::Label, Tone::Muted), spaces].spacing(sp(SpaceRole::S)).into()
}

fn role_rows<'a, R: Copy>(s: &'a State, prefix: &str, roles: &[R], name: fn(R) -> &'static str, base: fn(R) -> f32) -> Column<'a, Message> {
    Column::with_children(roles.iter().map(|role| {
        let key = format!("{prefix}.{}", name(*role));
        let draft = s.advanced_drafts.get(&key).map(String::as_str).unwrap_or("");
        num_row(name(*role), key, draft, format!("{}", base(*role)))
    })).spacing(sp(SpaceRole::S))
}

fn num_row<'a>(name: &'a str, key: String, draft: &'a str, placeholder: String) -> Element<'a, Message> {
    let invalid = (!draft.is_empty() && draft.trim().parse::<f32>().is_err()).then(|| format!("Not a number: {draft}"));
    let input = field(&placeholder, draft, { let k = key.clone(); move |v| own(Msg::Num(k.clone(), v)) });
    let row = row![labeled(name, input)];
    edit_row(row, key, invalid)
}

fn edit_row<'a>(row: Row<'a, Message>, key: String, invalid: Option<String>) -> Element<'a, Message> {
    let row = row.push(text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(key))))).spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    match invalid {
        Some(msg) => column![row, label(msg, TextRole::Caption, Tone::Danger)].spacing(sp(SpaceRole::Xs)).into(),
        None => row.into(),
    }
}

fn swatch(role: ColorRole) -> Element<'static, Message> {
    container(Space::new())
        .width(sp(SpaceRole::M))
        .height(sp(SpaceRole::M))
        .style(move |_| iced::widget::container::Style {
            background: Some(tokens().color(role).into()),
            border: Border { color: tokens().color(ColorRole::LineStrong), width: 1.0, radius: tokens().radius(RadiusRole::Dot).into() },
            ..iced::widget::container::Style::default()
        })
        .into()
}

fn colors_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance();
    Column::with_children(ColorRole::ALL.iter().map(|role| {
        let draft = s.color_drafts.get(role.as_str()).map(String::as_str).unwrap_or("");
        let placeholder = theme::hex_string(tokens().color(*role));
        let value = if draft.is_empty() {
            theme::override_value(&app.shell.appearance.overrides, &format!("color.{}", role.as_str())).and_then(|v| v.as_str()).unwrap_or(placeholder.as_str())
        } else { draft };
        let invalid = (!draft.is_empty() && !matches!(theme::TokenValue::parse(draft.trim()), theme::TokenValue::Color(_))).then(|| "Not a valid hex colour".to_owned());
        let input = row![swatch(*role), field(&placeholder, value, move |v| own(Msg::Color(*role, v)))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
        let row = row![labeled(color_label(*role), input)];
        edit_row(row, format!("color.{}", role.as_str()), invalid)
    })).spacing(sp(SpaceRole::S)).into()
}

fn save_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance();
    let can_save = !s.save_name.trim().is_empty();
    let name = row![
        field("Theme name", &s.save_name, |v| own(Msg::SaveName(v))),
        text_button("Save", ButtonKind::Primary, can_save.then_some(own(Msg::Save))),
        text_button("Export resolved theme", ButtonKind::Ghost, Some(own(Msg::Export))),
    ].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let mut body = column![name, check(!s.skip_sizing, "Include fonts and sizing", |on| own(Msg::IncludeSizing(on)))].spacing(sp(SpaceRole::S));
    if extendable(app) {
        body = body.push(check(s.extend, EXTEND_LABEL, |on| own(Msg::ExtendTheme(on))));
    }
    body.into()
}

const EXTEND_LABEL: &str = "Extend the current theme";

/// Whether the active theme is a user theme, the only kind a new theme can extend.
fn extendable(app: &App) -> bool {
    let active = app.shell.appearance.theme.as_str();
    theme::user_themes().iter().any(|t| t.id == active)
}

/// The question shown before deleting `id`, naming the themes that extend it.
#[doc(hidden)]
pub fn delete_question(id: &str, children: &[String]) -> String {
    if children.is_empty() { return "Delete this theme?".to_owned() }
    let names: Vec<String> = children.iter().map(|child| theme_name(child)).collect();
    format!("Delete this theme? {} extend{} {}.", names.join(", "), if names.len() == 1 { "s" } else { "" }, theme_name(id))
}

fn theme_name(id: &str) -> String {
    theme::theme_choices().into_iter().find(|(choice, _)| choice == id).map_or_else(|| id.to_owned(), |(_, name)| name)
}

fn themes_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance();
    let themes = theme::user_themes();
    if themes.is_empty() {
        return label("No user themes yet", TextRole::Caption, Tone::Faint).into();
    }
    Column::with_children(themes.iter().map(|t| {
        if s.confirm_delete.as_ref() == Some(&t.id) {
            confirm(delete_question(&t.id, &theme::theme_children(&t.id)), "Delete", "Cancel", Some(own(Msg::DeleteTheme(t.id.clone()))), own(Msg::CancelDelete))
        } else {
            let extends = t.extends.as_deref().map(|parent| label(format!("extends {}", theme_name(parent)), TextRole::Caption, Tone::Muted));
            row![label(t.name.clone(), TextRole::Body, Tone::Normal)].push(extends).push(Space::new().width(Fill)).push(text_button("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(t.id.clone()))))).spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into()
        }
    })).spacing(sp(SpaceRole::S)).into()
}
