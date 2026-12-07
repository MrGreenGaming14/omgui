use std::path::PathBuf;

use iced::widget::{column, row, text_editor};
use iced::{Element, Task};
use omgui_settings::app::{Bar, Button, PINNED_COMPOSER_BAR, Place, valid_control_id};

use crate::app::{App, Message};
use crate::kit::icons::Icon;
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use crate::kit::widgets::{self as form, action, editor_field, label, radio, two_line_row};
use crate::shell::keymap::parse_key;
use crate::{profiles, script};

#[derive(Default)]
pub struct State {
    draft: Option<Draft>,
    bar_id: String,
    bar_place: Placement,
    bar_error: Option<String>,
}

struct Draft {
    saved: Option<String>,
    button: Button,
    auto_id: bool,
    source: Source,
    step: String,
    script: text_editor::Content,
    file: String,
    bars: Vec<String>,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { Steps, Script, File }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Placement { #[default] Topbar, Composer, Tile }

impl Placement {
    const ALL: [Self; 3] = [Self::Topbar, Self::Composer, Self::Tile];

    fn from_place(place: &Place) -> Self {
        match place { Place::Topbar => Self::Topbar, Place::Composer => Self::Composer, Place::Tile => Self::Tile }
    }

    fn place(self) -> Place {
        match self { Self::Topbar => Place::Topbar, Self::Composer => Place::Composer, Self::Tile => Place::Tile }
    }
}

impl std::fmt::Display for Placement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self { Self::Topbar => "Topbar", Self::Composer => "Composer", Self::Tile => "Tile" })
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    New, Select(String), Close, Delete, Test,
    Label(String), Id(String), Icon(Option<&'static str>), IconOnly(bool), Tooltip(String), Keys(String),
    Source(Source), Step(String), AddStep, RemoveStep(usize), MoveStep(usize, usize),
    Script(text_editor::Action), File(String), Member(String, bool),
    BarId(String), BarPlace(Placement), AddBar, AddPinnedBar, RemoveBar(String), MoveBar(String, Placement),
}

fn own(msg: Msg) -> Message { Message::Buttons(msg) }

fn derive_id(label: &str) -> String {
    let mut id = String::new();
    for part in label.split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty()) {
        if !id.is_empty() { id.push('-'); }
        id.extend(part.chars().map(|c| c.to_ascii_lowercase()));
    }
    id
}

impl Draft {
    fn new(saved: Option<&Button>, bars: &[Bar]) -> Self {
        let mut button = saved.cloned().unwrap_or_else(|| Button {
            id: String::new(), label: String::new(), icon: None, tooltip: None, keys: None,
            icon_only: false, steps: Vec::new(), script: None, file: None,
        });
        let source = if button.script.is_some() { Source::Script } else if button.file.is_some() { Source::File } else { Source::Steps };
        Self {
            saved: saved.map(|b| b.id.clone()), auto_id: saved.is_none(), source,
            script: text_editor::Content::with_text(button.script.take().as_deref().unwrap_or_default()),
            file: button.file.take().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
            bars: bars.iter().filter(|bar| bar.buttons.contains(&button.id)).map(|bar| bar.id.clone()).collect(),
            step: String::new(), error: None, button,
        }
    }

    fn edit(&mut self, msg: Msg) -> bool {
        let b = &mut self.button;
        match msg {
            Msg::Label(v) => {
                if self.auto_id { b.id = derive_id(&v); }
                b.label = v;
            }
            Msg::Id(v) => { self.auto_id = false; b.id = v; }
            Msg::Icon(v) => b.icon = v.map(str::to_owned),
            Msg::IconOnly(v) => b.icon_only = v,
            Msg::Tooltip(v) => b.tooltip = (!v.trim().is_empty()).then_some(v),
            Msg::Keys(v) => b.keys = (!v.trim().is_empty()).then_some(v),
            Msg::Source(v) => self.source = v,
            Msg::Step(v) => { self.step = v; return false; }
            Msg::AddStep if !self.step.trim().is_empty() => b.steps.push(std::mem::take(&mut self.step)),
            Msg::RemoveStep(i) if i < b.steps.len() => { b.steps.remove(i); }
            Msg::MoveStep(from, to) => form::move_item(&mut b.steps, from, to),
            Msg::Script(action) => {
                let edit = action.is_edit();
                self.script.perform(action);
                return edit;
            }
            Msg::File(v) => self.file = v,
            Msg::Member(id, on) => {
                self.bars.retain(|bar| bar != &id);
                if on { self.bars.push(id); }
            }
            _ => return false,
        }
        true
    }

    fn candidate(&self) -> Result<Button, String> {
        let b = &self.button;
        if b.label.trim().is_empty() { return Err("Enter a label.".into()); }
        if !valid_control_id(&b.id) { return Err("Use only lowercase letters, digits and hyphens in the id.".into()); }
        if b.keys.as_deref().is_some_and(|key| parse_key(key).is_none()) {
            return Err("Invalid shortcut. Try ctrl+shift+r or alt+f5.".into());
        }
        let button = Button {
            id: b.id.clone(), label: b.label.clone(), icon: b.icon.clone(), icon_only: b.icon_only,
            tooltip: b.tooltip.clone(), keys: b.keys.clone(),
            steps: if self.source == Source::Steps { b.steps.clone() } else { Vec::new() },
            script: (self.source == Source::Script).then(|| self.script.text()),
            file: (self.source == Source::File && !self.file.trim().is_empty()).then(|| PathBuf::from(self.file.trim())),
        };
        button.validate()?;
        Ok(button)
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let profile = &mut app.profiles.profile;
    let state = &mut app.buttons;
    match msg {
        Msg::New => state.draft = Some(Draft::new(None, &profile.bars)),
        Msg::Select(id) => {
            if !state.draft.as_ref().is_some_and(|d| d.saved.as_ref() == Some(&id)) {
                state.draft = profile.buttons.iter().find(|b| b.id == id).map(|b| Draft::new(Some(b), &profile.bars));
            }
        }
        Msg::Close => state.draft = None,
        Msg::Delete => {
            if let Some(id) = state.draft.take().and_then(|draft| draft.saved) { profiles::remove_button(app, &id); }
        }
        Msg::Test => {
            if let Some(id) = state.draft.as_ref().filter(|d| d.error.is_none()).and_then(|d| d.saved.clone()) {
                return script::run(app, &id);
            }
        }
        Msg::BarId(id) => { state.bar_id = id; state.bar_error = None; }
        Msg::BarPlace(place) => state.bar_place = place,
        Msg::AddBar => {
            let id = &state.bar_id;
            state.bar_error = if !valid_control_id(id) {
                Some("Use only lowercase letters, digits and hyphens in the bar id.".into())
            } else if profile.bars.iter().any(|bar| &bar.id == id) {
                Some("A bar already has that id.".into())
            } else {
                profile.bars.push(Bar { id: std::mem::take(&mut state.bar_id), place: state.bar_place.place(), buttons: Vec::new() });
                None
            };
            if state.bar_error.is_none() { profiles::mark_dirty(app); }
        }
        Msg::AddPinnedBar => {
            if !profile.bars.iter().any(|bar| bar.id == PINNED_COMPOSER_BAR) {
                profile.bars.push(Bar { id: PINNED_COMPOSER_BAR.into(), place: Place::Composer, buttons: Vec::new() });
                profiles::mark_dirty(app);
            }
        }
        Msg::RemoveBar(id) => {
            if let Some(index) = profile.bars.iter().position(|b| b.id == id) {
                profile.bars.remove(index);
                if let Some(draft) = &mut state.draft { draft.bars.retain(|bar| bar != &id); }
                profiles::mark_dirty(app);
            }
        }
        Msg::MoveBar(id, place) => {
            if let Some(bar) = profile.bars.iter_mut().find(|b| b.id == id && Placement::from_place(&b.place) != place) {
                bar.place = place.place();
                profiles::mark_dirty(app);
            }
        }
        edit => {
            let Some(draft) = &mut state.draft else { return Task::none() };
            if !draft.edit(edit) { return Task::none(); }
            match draft.candidate() {
                Ok(button) => {
                    let previous = draft.saved.take();
                    let bars = std::mem::take(&mut draft.bars);
                    let result = profiles::edit_button(app, previous.as_deref(), button, &bars);
                    let draft = app.buttons.draft.as_mut().expect("editing keeps the active draft");
                    draft.bars = bars;
                    draft.error = result.err();
                    draft.saved = if draft.error.is_none() && previous.as_deref() != Some(draft.button.id.as_str()) {
                        Some(draft.button.id.clone())
                    } else { previous };
                }
                Err(error) => draft.error = Some(error),
            }
        }
    }
    Task::none()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let state = &app.buttons;
    let profile = &app.profiles.profile;
    let buttons = column(profile.buttons.iter().map(|b| {
        let selected = state.draft.as_ref().and_then(|d| d.saved.as_deref()) == Some(b.id.as_str());
        two_line_row(b.label.as_str(), b.id.as_str(), selected, own(Msg::Select(b.id.clone())))
    }));
    form::scroll(column![
        form::section(Some(Icon::Zap), "Buttons", buttons.push(action("New button", ButtonKind::Secondary, Some(own(Msg::New))))),
    ].push(state.draft.as_ref().map(|draft| editor(app, draft))).push(bars_view(app)).spacing(sp(SpaceRole::M)))
}

fn field<'a>(name: &'static str, hint: &str, value: &str, on: fn(String) -> Msg) -> Element<'a, Message> {
    form::labeled(name, form::field(hint, value, move |v| own(on(v))))
}

fn feedback(error: Option<&str>) -> Option<Element<'_, Message>> {
    error.map(|error| label(error, TextRole::Label, Tone::Danger).into())
}

fn editor<'a>(app: &'a App, draft: &'a Draft) -> Element<'a, Message> {
    let b = &draft.button;
    let icon = Icon::NAMES.iter().copied().find(|name| Some(*name) == b.icon.as_deref());
    let icon = row![form::pick(Icon::NAMES, icon, "No icon", |v| own(Msg::Icon(Some(v)))),
        action("Clear icon", ButtonKind::Ghost, b.icon.as_ref().map(|_| own(Msg::Icon(None))))].spacing(sp(SpaceRole::S));
    let mode = row([("Steps", Source::Steps), ("Script", Source::Script), ("File", Source::File)].into_iter().map(|(name, mode)| {
        radio(name, mode, Some(draft.source), |v| own(Msg::Source(v))).into()
    })).spacing(sp(SpaceRole::M)).wrap();
    let source = match draft.source {
        Source::Steps => form::list_editor(&b.steps, String::clone, |i| own(Msg::RemoveStep(i)), Some(&|from, to| own(Msg::MoveStep(from, to))),
            &draft.step, |v| own(Msg::Step(v)), own(Msg::AddStep)),
        Source::Script => editor_field(&draft.script, TextRole::Body, TextRole::Mono, sp(SpaceRole::S)).placeholder("Rhai script")
            .height(width(LayoutRole::ListWidth)).on_action(|a| own(Msg::Script(a))).into(),
        Source::File => field("File", "Relative to scripts/", &draft.file, Msg::File),
    };
    let bars = column(app.profiles.profile.bars.iter().map(|bar| {
        let caption = if app.profiles.profile.chat_first && bar.id == PINNED_COMPOSER_BAR && bar.place == Place::Composer {
            "Pinned composer"
        } else {
            bar.id.as_str()
        };
        form::check(draft.bars.contains(&bar.id), caption, |on| own(Msg::Member(bar.id.clone(), on)))
    })).spacing(sp(SpaceRole::Xs));
    let program = draft.saved.as_ref().and_then(|id| app.profiles.programs.get(id));
    let compile_error = program.and_then(|r| r.as_ref().err());
    let running = draft.saved.as_ref().is_some_and(|id| script::is_shell_running(app, id));
    let can_test = program.is_some_and(Result::is_ok) && draft.error.is_none() && !running;
    form::section(None, if draft.saved.is_some() { "Edit button" } else { "New button draft" }, column![
        field("Label", "Button label", &b.label, Msg::Label), field("Id", "button-id", &b.id, Msg::Id),
        form::labeled("Icon", icon), form::check(b.icon_only, "Icon only", |v| own(Msg::IconOnly(v))),
        field("Tooltip", "Optional tooltip", b.tooltip.as_deref().unwrap_or_default(), Msg::Tooltip),
        field("Keys", "ctrl+shift+r", b.keys.as_deref().unwrap_or_default(), Msg::Keys),
        mode, source, form::section(None, "Bar membership", bars),
        row![action("Test run", ButtonKind::Secondary, can_test.then(|| own(Msg::Test))),
            action("Delete button", ButtonKind::Danger, draft.saved.as_ref().map(|_| own(Msg::Delete))),
            action("Close editor", ButtonKind::Ghost, Some(own(Msg::Close)))].spacing(sp(SpaceRole::S)).wrap(),
    ].push(feedback(draft.error.as_deref().or(compile_error.map(String::as_str)))).spacing(sp(SpaceRole::S)))
}

fn bars_view(app: &App) -> Element<'_, Message> {
    let state = &app.buttons;
    let bars = column(app.profiles.profile.bars.iter().map(|bar| {
        let pick = form::pick(Placement::ALL, Some(Placement::from_place(&bar.place)), "Placement", |v| own(Msg::MoveBar(bar.id.clone(), v)));
        row![label(bar.id.as_str(), TextRole::Body, Tone::Normal), pick,
            action("Remove bar", ButtonKind::Ghost, Some(own(Msg::RemoveBar(bar.id.clone()))))].spacing(sp(SpaceRole::S)).wrap().into()
    }));
    let pin_setup = app.profiles.profile.chat_first.then(|| {
        let missing = !app.profiles.profile.bars.iter().any(|bar| bar.id == PINNED_COMPOSER_BAR);
        column![
            label("The pinned Composer bar stays beside the editor. Other Composer bars appear in More.", TextRole::Caption, Tone::Muted),
            missing.then(|| action("Add pinned composer bar", ButtonKind::Secondary, Some(own(Msg::AddPinnedBar)))),
        ].spacing(sp(SpaceRole::S))
    });
    form::section(None, "Bars", bars.push(pin_setup).push(field("Bar id", "bar-id", &state.bar_id, Msg::BarId))
        .push(row![form::pick(Placement::ALL, Some(state.bar_place), "Placement", |v| own(Msg::BarPlace(v))),
            action("Add bar", ButtonKind::Secondary, Some(own(Msg::AddBar)))].spacing(sp(SpaceRole::S)))
        .push(feedback(state.bar_error.as_deref())).spacing(sp(SpaceRole::S)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::TestApp;
    use crate::shell::palette::CommandId;
    use omgui_settings::app::Origin;

    fn send(test: &mut TestApp, msg: Msg) { test.send(own(msg)); }

    fn tap(test: &mut TestApp, caption: &str) {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 900.0), view(&test.app));
        ui.click(caption).unwrap();
        for message in ui.into_messages() { test.send(message); }
    }

    #[test]
    fn composer_pin_preserves_membership_in_other_bars() {
        let mut test = App::test("fake");
        test.app.profiles.profile.chat_first = true;
        send(&mut test, Msg::BarId("tools".into()));
        send(&mut test, Msg::BarPlace(Placement::Composer));
        send(&mut test, Msg::AddBar);
        tap(&mut test, "Add pinned composer bar");
        send(&mut test, Msg::New);
        send(&mut test, Msg::Label("Review".into()));
        send(&mut test, Msg::Step("notify: Reviewed".into()));
        send(&mut test, Msg::AddStep);
        send(&mut test, Msg::Member("tools".into(), true));
        tap(&mut test, "Pinned composer");
        assert_eq!(test.app.profiles.profile.bars[1], Bar {
            id: PINNED_COMPOSER_BAR.into(), place: Place::Composer, buttons: vec!["review".into()],
        });
        tap(&mut test, "Pinned composer");
        assert!(test.app.profiles.profile.bars[1].buttons.is_empty());
        assert_eq!(test.app.profiles.profile.bars[0].buttons, ["review"]);
    }

    #[test]
    fn button_editor_updates_bindings_palette_and_bar_membership_live() {
        let mut test = App::test("fake");
        send(&mut test, Msg::BarId("review-tools".into()));
        send(&mut test, Msg::AddBar);
        tap(&mut test, "New button");
        send(&mut test, Msg::Label("Review Changes".into()));
        send(&mut test, Msg::Step("notify: Reviewed".into()));
        send(&mut test, Msg::AddStep);
        send(&mut test, Msg::Member("review-tools".into(), true));
        send(&mut test, Msg::Keys("ctrl+shift+r".into()));
        let command = CommandId::new("button.review-changes".to_owned());
        let chord = test.app.shell.keymap.chord_for(&command).expect("live shortcut");
        assert_eq!(test.app.profiles.profile.bars[0].buttons, ["review-changes"]);
        assert!(crate::commands::palette(&test.app).iter().any(|row| row.id == command && row.title == "Button: Review Changes"));

        send(&mut test, Msg::Keys("ctrl+shift+".into()));
        assert_eq!(test.app.shell.keymap.chord_for(&command), Some(chord));
        assert!(test.app.buttons.draft.as_ref().unwrap().error.as_deref().unwrap().contains("Invalid shortcut"));
        send(&mut test, Msg::Keys("ctrl+shift+r".into()));
        send(&mut test, Msg::Id("review".into()));
        assert_eq!(test.app.profiles.profile.bars[0].buttons, ["review"]);
        assert!(test.app.shell.keymap.chord_for(&command).is_none());
        assert_eq!(test.app.shell.keymap.chord_for(&CommandId::new("button.review")), Some(chord));
        tap(&mut test, "Test run");
        assert_eq!(test.app.shell.notice.as_deref(), Some("Reviewed"));
        send(&mut test, Msg::Delete);
        assert!(test.app.profiles.profile.bars[0].buttons.is_empty());
        assert!(test.app.shell.keymap.chord_for(&CommandId::new("button.review")).is_none());
    }

    #[test]
    fn script_cursor_motion_does_not_dirty_profile() {
        use text_editor::{Action, Edit, Motion};

        let mut test = App::test("fake");
        send(&mut test, Msg::New);
        send(&mut test, Msg::Label("Review".into()));
        send(&mut test, Msg::Source(Source::Script));
        send(&mut test, Msg::Script(Action::Edit(Edit::Paste(std::sync::Arc::new("notify(\"Reviewed\");".into())))));
        test.app.profiles.dirty.take().expect("text edit dirtied the profile");
        send(&mut test, Msg::Script(Action::Move(Motion::DocumentEnd)));
        assert!(test.app.profiles.dirty.is_none());
    }

    #[test]
    fn imported_editor_test_and_shortcut_require_confirmation() {
        use crate::shell::windows::Overlay;
        use iced::keyboard::{Event, Key, Location, Modifiers, key::{Named, NativeCode, Physical}};
        use text_editor::{Action, Edit};

        let mut test = App::test("fake");
        test.app.profiles.profile.origin = Origin::Imported;
        send(&mut test, Msg::New);
        send(&mut test, Msg::Label("Review".into()));
        send(&mut test, Msg::Keys("ctrl+shift+r".into()));
        send(&mut test, Msg::Source(Source::Script));
        let source = r#"insert("Not approved"); shell("  echo hi  "); prompt(" first\n  second ");"#;
        send(&mut test, Msg::Script(Action::Edit(Edit::Paste(std::sync::Arc::new(source.into())))));

        tap(&mut test, "Test run");
        let Some(Overlay::ConfirmScript { run }) = test.app.shell.windows.overlay else { panic!("editor bypassed approval") };
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 900.0), crate::shell::view(&test.app));
        for caption in ["  echo hi  ", " first\n  second ", "Run once", "Trust this code"] {
            assert!(ui.find(caption).is_ok(), "missing {caption:?}");
        }
        ui.click("Cancel").unwrap();
        for message in ui.into_messages() { test.send(message); }
        assert!(test.app.shell.windows.overlay.is_none() && script::pending(&test.app, run).is_none());

        let press = |key: Key, modifiers| Message::Key(Event::KeyPressed {
            modified_key: key.clone(), key, modifiers, physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: Location::Standard, repeat: false, text: None,
        });
        test.send(press(Key::Character("r".into()), Modifiers::CTRL | Modifiers::SHIFT));
        let Some(Overlay::ConfirmScript { run }) = test.app.shell.windows.overlay else { panic!("shortcut bypassed approval") };
        let primary = test.app.shell.keymap.platform().primary();
        test.send(press(Key::Character("k".into()), primary));
        assert!(!test.app.shell.palette.is_open());
        test.send(press(Key::Named(Named::Escape), Modifiers::empty()));
        assert!(test.app.shell.windows.overlay.is_none() && script::pending(&test.app, run).is_none());
        assert!(crate::chat::draft_text(&test.app, None).is_empty());
        assert!(test.harness.seen().prompts.is_empty());
    }
}
