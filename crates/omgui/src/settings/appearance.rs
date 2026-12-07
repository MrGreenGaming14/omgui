use std::collections::BTreeMap;

use iced::widget::{Column, Row, Space, column, container, row, slider};
use iced::{Alignment, Border, Element, Fill, Task};

use omgui_settings::app::ThemeRef;

use crate::app::{App, Message};
use crate::kit::fonts;
use crate::kit::theme::{self, ColorRole, LayoutRole, RadiusRole, SpaceRole, TextRole, TokenSet, sp, tokens};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::widgets::{check, collapsible, confirm, field, label, labeled, pick, scroll, section, text_button};
use crate::shell;

#[derive(Default)]
pub struct State {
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

impl State {
    pub(crate) fn clear_drafts(&mut self) {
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

fn own(msg: Msg) -> Message { Message::Appearance(msg) }

fn float_value(v: f32) -> toml::Value {
    toml::Value::Float((f64::from(v) * 100.0).round() / 100.0)
}
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::SetTheme(theme) => return shell::update(app, shell::Msg::SetTheme(theme)),
        Msg::Font(key, family) => {
            let family = if family == "Default" { "default".to_owned() } else { family };
            shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(toml::Value::String(family))));
        }
        Msg::RescanFonts => {
            fonts::rescan();
            return shell::check_profile(app, true);
        }
        Msg::Scale(key, v) => shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, &key, Some(float_value(v)))),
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
        Msg::IncludeSizing(on) => app.appearance.skip_sizing = !on,
        Msg::Save => {
            let name = app.appearance.save_name.trim().to_owned();
            return save(app, name);
        }
        Msg::Export => return export(app),
        Msg::AskDelete(id) => app.appearance.confirm_delete = Some(id),
        Msg::DeleteTheme(id) => return delete_theme(app, id),
        Msg::ExtendTheme(on) => app.appearance.extend = on,
        Msg::ReduceMotion(choice) => {
            if app.edit_config("settings", |config| config.reduce_motion = choice).is_some() {
                crate::kit::motion::set_preference(choice);
            }
        }
        Msg::PlainBackground(on) => {
            let themed = theme::theme_value(app.shell.appearance.theme.as_str(), "window.plain").and_then(|v| v.as_bool()) == Some(true);
            let value = if on { Some(toml::Value::Boolean(true)) } else { themed.then_some(toml::Value::Boolean(false)) };
            shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "window.plain", value));
        }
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
    let include_sizing = !app.appearance.skip_sizing;
    let extend = app.appearance.extend && extendable(app);
    match theme::save_as_theme(&dir, &name, &current, variant, include_sizing, extend) {
        Ok((_, new)) => {
            shell::edit_appearance(app, |a| *a = new);
            app.notify(format!("Theme saved as {name}"));
        }
        Err(error) => app.notify(format!("Could not save theme: {error}")),
    }
    Task::none()
}

/// The name an exported theme gets: the typed save name, else the active theme's name, plus "(full)".
fn export_name(app: &App) -> String {
    let typed = app.appearance.save_name.trim();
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
        shell::edit_appearance(app, |a| a.theme = ThemeRef::default());
    }
    match theme::delete_theme(&shell::themes_dir(app), &id) {
        Ok(()) => {}
        Err(error) => app.notify(format!("Could not delete theme: {error}")),
    }
    let fonts = shell::rescan_themes(app);
    app.appearance.confirm_delete = None;
    fonts
}

pub fn open(app: &mut App) -> Task<Message> {
    app.shell.windows.overlay = None;
    shell::open_tab(app, "appearance")
}

pub fn step_text(app: &mut App, delta: f32) -> Task<Message> {
    let current = tokens().text_scale;
    let next = ((current + delta).clamp(0.5, 3.0) * 100.0).round() / 100.0;
    shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", Some(float_value(next))));
    Task::none()
}

pub fn reset_text(app: &mut App) -> Task<Message> {
    shell::edit_appearance(app, |a| theme::set_override(&mut a.overrides, "scale.text", None));
    Task::none()
}

/// The effective family used by text in this picker, including profile overrides.
fn font_choice(set: &TokenSet, key: &str) -> String {
    let role = if key == "font.mono" { TextRole::Mono } else { TextRole::Body };
    theme::font_name(set.font(role)).unwrap_or("Default").to_owned()
}

/// Whether `key` comes from the active user theme: no override, and the theme sets it.
fn from_theme(overrides: &toml::Table, theme_id: &str, key: &str) -> bool {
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

pub fn view(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
    scroll(column![
        section(None, "Theme", theme_row(app)),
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
    let current = crate::kit::motion::preference();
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
    let mut options = vec!["Default".to_owned()];
    options.extend(fonts::families());
    let selected = Some(font_choice(&tokens(), key));
    let picker = pick(options, selected, "Family", move |choice| own(Msg::Font(key.to_owned(), choice)));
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
        .step(step).width(Fill).style(crate::kit::style::appearance_slider);
    let body = row![slider, label(shown, TextRole::Label, Tone::Muted)]
        .push(from_theme_caption(app, key))
        .push(text_button("Reset", ButtonKind::Ghost, Some(own(Msg::Reset(key.to_owned())))));
    section(None, title, body.spacing(sp(SpaceRole::S)).align_y(Alignment::Center))
}

fn advanced_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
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
    let s = &app.appearance;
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
    let s = &app.appearance;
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
fn delete_question(id: &str, children: &[String]) -> String {
    if children.is_empty() { return "Delete this theme?".to_owned() }
    let names: Vec<String> = children.iter().map(|child| theme_name(child)).collect();
    format!("Delete this theme? {} extend{} {}.", names.join(", "), if names.len() == 1 { "s" } else { "" }, theme_name(id))
}

fn theme_name(id: &str) -> String {
    theme::theme_choices().into_iter().find(|(choice, _)| choice == id).map_or_else(|| id.to_owned(), |(_, name)| name)
}

fn themes_body(app: &App) -> Element<'_, Message> {
    let s = &app.appearance;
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
    fn slider_writes_scale_and_reset_removes_it() {
        let mut test = App::test("fake");
        send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
        assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text"), Some(&toml::Value::Float(1.5)));
        let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert!(errors.is_empty());
        assert!((set.text(TextRole::Body) - 21.0).abs() < 0.001);
        send(&mut test, Msg::Reset("scale.text".to_owned()));
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_none());
        let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert!((set.text(TextRole::Body) - 14.0).abs() < 0.001);
    }

    #[test]
    fn transcript_width_and_density_resolve_as_independent_overrides() {
        use crate::kit::theme::LayoutRole;

        let mut test = App::test("fake");
        send(&mut test, Msg::Scale("layout.composer.width".into(), 840.0));
        send(&mut test, Msg::Scale("scale.space".into(), 0.85));
        let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert!(errors.is_empty());
        assert_eq!(set.layout(LayoutRole::ComposerWidth), 840.0);
        assert_eq!(set.space_scale, 0.85);

        send(&mut test, Msg::Reset("layout.composer.width".into()));
        let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
        assert_eq!(set.layout(LayoutRole::ComposerWidth), theme::builtin_tokens(Variant::Dark).layout(LayoutRole::ComposerWidth));
        assert_eq!(set.space_scale, 0.85);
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
        send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
        send(&mut test, Msg::Font("font.ui".to_owned(), "Appearance Test Sans".to_owned()));
        send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
        let before = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
        send(&mut test, Msg::SaveName("My Theme".to_owned()));
        send(&mut test, Msg::Save);
        let file = crate::shell::themes_dir(&test.app).join("my-theme.toml");
        assert!(file.exists(), "theme file created");
        assert_eq!(test.app.shell.appearance.theme.as_str(), "my-theme");
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "color.accent").is_none());
        // Fonts and sizing are included by default: scale.text moves into the file too.
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_none());
        assert_eq!(theme::theme_value("my-theme", "scale.text").and_then(|v| v.as_float()), Some(1.5));
        let after = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
        assert_eq!(after, before);
    }

    #[test]
    fn save_without_sizing_keeps_scale_as_an_override() {
        let mut test = App::test("fake");
        send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
        let before = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
        send(&mut test, Msg::IncludeSizing(false));
        send(&mut test, Msg::SaveName("Lean".to_owned()));
        send(&mut test, Msg::Save);
        assert_eq!(test.app.shell.appearance.theme.as_str(), "lean");
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_some());
        assert!(theme::theme_value("lean", "scale.text").is_none());
        assert_eq!(theme::resolve(&test.app.shell.appearance, Variant::Dark).0, before);
    }

    #[test]
    fn theme_fonts_and_sizing_show_as_from_theme() {
        let mut test = App::test("fake");
        let dir = crate::shell::themes_dir(&test.app);
        std::fs::create_dir_all(&dir).expect("themes dir");
        std::fs::write(dir.join("serif.toml"), "name = \"Serif\"\nbase = \"dark\"\nfont.ui = \"Georgia\"\nscale.space = 1.5\nscale.text = 3.0\nline.height = 0.8\n").expect("theme written");
        let fonts = crate::shell::rescan_themes(&mut test.app);
        test.run(fonts);
        send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("serif".to_owned())));
        assert_eq!(test.app.shell.appearance.theme.as_str(), "serif");
        let overrides = &test.app.shell.appearance.overrides;
        assert!(overrides.is_empty());
        let set = theme::tokens();
        assert_eq!(super::font_choice(&set, "font.ui"), "Georgia");
        assert!(super::from_theme(overrides, "serif", "font.ui"));
        assert!(super::from_theme(overrides, "serif", "scale.space"));
        {
            let mut ui = iced_test::Simulator::new(super::view(&test.app));
            for value in ["150%", "300%", "0.80", "From theme"] {
                assert!(ui.find(value).is_ok(), "{value} must be shown");
            }
        }
        // An override wins and is no longer "from theme".
        send(&mut test, Msg::Font("font.ui".to_owned(), "Default".to_owned()));
        let overrides = &test.app.shell.appearance.overrides;
        assert_eq!(super::font_choice(&theme::tokens(), "font.ui"), theme::font_name(crate::kit::fonts::DEFAULT).unwrap());
        assert!(!super::from_theme(overrides, "serif", "font.ui"));
        send(&mut test, Msg::Reset("font.ui".to_owned()));
        assert_eq!(super::font_choice(&theme::tokens(), "font.ui"), "Georgia");
    }

    #[test]
    fn a_missing_font_override_gives_one_notice() {
        let mut test = App::test("fake");
        send(&mut test, Msg::Font("font.ui".to_owned(), "No Such Font 590".to_owned()));
        let notice = test.app.shell.font_notice.as_deref().unwrap_or_default();
        assert_eq!(notice.matches("No Such Font 590").count(), 1, "notice: {notice}");
    }

    #[test]
    fn color_rows_are_labeled_with_role_names() {
        let mut test = App::test("fake");
        send(&mut test, Msg::ToggleColors);
        let mut ui = iced_test::Simulator::new(super::view(&test.app));
        for role in ColorRole::ALL.iter() {
            assert!(ui.find(role.as_str()).is_ok(), "{role} not labeled");
        }
    }

    #[test]
    fn theme_switch_replaces_invalid_color_draft_in_the_view() {
        let mut test = App::test("fake");
        let dir = crate::shell::themes_dir(&test.app);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("switch.toml"), "base = \"dark\"\ncolor.accent = \"#1276ab\"\n").unwrap();
        let task = crate::shell::rescan_themes(&mut test.app);
        test.run(task);
        send(&mut test, Msg::ToggleColors);
        send(&mut test, Msg::Color(ColorRole::Accent, "#unfinished".to_owned()));
        test.command("theme.switch");
        let mut ui = iced_test::Simulator::new(super::view(&test.app));
        assert!(ui.find("#1276ab").is_ok(), "the new theme's colour is shown");
        assert!(ui.find("#unfinished").is_err(), "the old draft is discarded");
    }

    #[test]
    fn export_writes_a_full_theme() {
        let mut test = App::test("fake");
        send(&mut test, Msg::Scale("scale.text".to_owned(), 1.25));
        send(&mut test, Msg::SaveName("Snap".to_owned()));
        test.command("appearance.export");
        let notice = test.app.shell.notice.clone().unwrap_or_default();
        let id = notice.strip_prefix("Exported theme as ").expect("an export notice").to_owned();
        assert!(theme::theme_choices().iter().any(|(choice, name)| *choice == id && name == "Snap (full)"));
        assert_eq!(theme::theme_value(&id, "scale.text").and_then(|v| v.as_float()), Some(1.25));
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

    #[test]
    fn reduce_motion_choice_is_saved_and_applied() {
        let mut test = App::test("fake");
        for choice in [Some(true), Some(false), None] {
            send(&mut test, Msg::ReduceMotion(choice));
            assert_eq!(test.app.services.config.load().unwrap().reduce_motion, choice);
            assert_eq!(crate::kit::motion::preference(), choice);
        }
        send(&mut test, Msg::ReduceMotion(Some(true)));
        assert!(crate::kit::motion::reduced());
        send(&mut test, Msg::ReduceMotion(None));
    }

    #[test]
    fn plain_background_writes_the_window_plain_override() {
        let mut test = App::test("fake");
        send(&mut test, Msg::PlainBackground(true));
        assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "window.plain"), Some(&toml::Value::Boolean(true)));
        assert!(theme::resolve(&test.app.shell.appearance, Variant::Dark).0.window.plain);
        send(&mut test, Msg::PlainBackground(false));
        assert!(theme::override_value(&test.app.shell.appearance.overrides, "window.plain").is_none());
        assert!(!theme::resolve(&test.app.shell.appearance, Variant::Dark).0.window.plain);
    }

    #[test]
    fn extending_saves_a_child_and_deleting_the_parent_names_it() {
        let mut test = App::test("fake");
        let dir = crate::shell::themes_dir(&test.app);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("parent.toml"), "name = \"Parent\"\nbase = \"dark\"\ncolor.accent = \"#1276ab\"\n").unwrap();
        let task = crate::shell::rescan_themes(&mut test.app);
        test.run(task);
        send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("parent".to_owned())));
        send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
        send(&mut test, Msg::ExtendTheme(true));
        send(&mut test, Msg::SaveName("Child".to_owned()));
        send(&mut test, Msg::Save);
        let child = theme::user_themes().into_iter().find(|t| t.id == "child").expect("the child theme");
        assert_eq!(child.extends.as_deref(), Some("parent"));
        let question = super::delete_question("parent", &theme::theme_children("parent"));
        assert!(question.contains("Child") && question.contains("Parent"), "{question}");
        assert_eq!(super::delete_question("child", &theme::theme_children("child")), "Delete this theme?");

        send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("parent".to_owned())));
        send(&mut test, Msg::ExtendTheme(false));
        send(&mut test, Msg::SaveName("Flat".to_owned()));
        send(&mut test, Msg::Save);
        assert_eq!(theme::user_themes().into_iter().find(|t| t.id == "flat").expect("the flat theme").extends, None);
    }

    #[test]
    fn extending_a_built_in_theme_saves_a_standalone_theme() {
        let mut test = App::test("fake");
        send(&mut test, Msg::ExtendTheme(true));
        send(&mut test, Msg::SaveName("Alone".to_owned()));
        send(&mut test, Msg::Save);
        assert_eq!(theme::user_themes().into_iter().find(|t| t.id == "alone").expect("the theme").extends, None);
    }
}
