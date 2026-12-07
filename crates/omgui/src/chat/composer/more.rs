use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, renderer};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::{button, column, container, operation, row, text};
use iced::{Element, Event, Fill, Renderer, Size, Task, Theme};

use super::{DictationAction, Key as DraftKey, Message, State, attachment_picker, composer, local, submit_button};
use crate::app::{App, Message as AppMessage};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::text::measure_text_width;
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{label, plain, popover, scrollable, tip, width_responsive};
use crate::settings::{harness, models, workflows};
use crate::shell::{Msg, button_bars, palette::CommandId, picker::{self, Choice}};

const ROOT: &str = "composer.more";
const ACCESS: &str = "composer.more.access";
const MODEL: &str = "composer.more.model";
const WORKFLOW: &str = "composer.more.workflow";
const ROOT_SCROLL: &str = "composer.more.scroll";
const CHILD_SCROLL: &str = "composer.more.child.scroll";
const VISIBLE_ROWS: usize = 6;

fn active_page(app: &App) -> Option<&'static str> {
    match app.shell.picker? {
        ROOT => Some(ROOT),
        page @ (ACCESS | MODEL | WORKFLOW) => Some(if local(app, &app.sessions.active) && can_open_child(app, page) { page } else { ROOT }),
        _ => None,
    }
}

const CATEGORIES: [(&str, &str, Icon); 3] = [
    (MODEL, "Model", Icon::Sparkles),
    (ACCESS, "Access", Icon::Shield),
    (WORKFLOW, "Workflow", Icon::GitFork),
];

struct Category {
    page: &'static str,
    label: &'static str,
    icon: Icon,
    enabled: bool,
}

fn categories(app: &App) -> impl Iterator<Item = Category> + '_ {
    CATEGORIES.into_iter().filter_map(|(page, label, icon)| {
        let enabled = can_open_child(app, page);
        (enabled || page == WORKFLOW).then_some(Category { page, label, icon, enabled })
    })
}

fn can_open_child(app: &App, page: &str) -> bool {
    match page {
        MODEL => models::has_model_choices(app),
        ACCESS => {
            let modes = app.services.harnesses.traits(harness::current(app).unwrap_or_default()).approval_modes;
            harness::ACCESS.iter().any(|(id, ..)| modes.contains(id))
        }
        WORKFLOW => harness::is_omp(app),
        _ => false,
    }
}

fn shortcuts_enabled(app: &App) -> bool {
    !(app.chat.composing || app.shell.palette.is_open() || app.shell.windows.overlay.is_some())
}

pub(in crate::chat) fn close_more(app: &mut App) {
    if active_page(app).is_some() { picker::close(app); }
}

pub(in crate::chat) fn toggle_more(app: &mut App) -> Task<AppMessage> {
    if !crate::shell::chat_first::composer_visible(app) || !shortcuts_enabled(app) {
        return Task::none();
    }
    let key = app.sessions.active.clone();
    if !local(app, &key) && !button_bars::has_more_composer(app) { return Task::none(); }
    if active_page(app).is_some() {
        close_more(app);
        Task::none()
    } else {
        open(app, &key, ROOT)
    }
}

pub(super) fn open(app: &mut App, key: &DraftKey, page: &'static str) -> Task<AppMessage> {
    if key != &app.sessions.active || !shortcuts_enabled(app) { return Task::none(); }
    let current = active_page(app);
    if current == Some(page) { return Task::none(); }
    let selected = if page == ROOT {
        current.and_then(|from| categories(app).position(|category| category.page == from))
    } else {
        if current.is_none() || !local(app, key) || !can_open_child(app, page) { return Task::none(); }
        None
    };
    let Some(state) = composer(app, key) else { return Task::none() };
    state.more_selected = selected;
    app.shell.picker = Some(page);
    reveal(page, selected.unwrap_or(0))
}

pub(super) fn select(app: &mut App, key: &DraftKey, index: usize) -> Task<AppMessage> {
    if key != &app.sessions.active || !shortcuts_enabled(app) { return Task::none(); }
    let Some(page) = active_page(app) else { return Task::none() };
    let Some(state) = composer(app, key) else { return Task::none() };
    state.more_selected = Some(index);
    reveal(page, index)
}

fn row_height() -> f32 { (ts(T::Body) + ts(T::Caption)) * 1.4 + 2.0 * sp(Sp::Xs) }

fn scroll_id(page: &str) -> &'static str { if page == ROOT { ROOT_SCROLL } else { CHILD_SCROLL } }

fn reveal(page: &str, index: usize) -> Task<AppMessage> {
    let y = index as f32 * (row_height() + sp(Sp::Xs));
    operation::scroll_to(scroll_id(page), operation::AbsoluteOffset { x: None, y: Some(y) })
}

pub(super) fn controls<'a>(app: &'a App, state: &'a State, local: bool, busy: bool, mic: Option<DictationAction>, own: impl Fn(Message) -> AppMessage + 'a) -> Element<'a, AppMessage> {
    width_responsive(move |available| {
        let gap = sp(Sp::Xs);
        let pad = kit::button_padding(ButtonKind::Ghost, gap);
        let effort = if local { models::effort_dropdown(app) } else { None };
        let effort_space = if effort.is_some() { 8.0 * ts(T::Caption) + gap } else { 0.0 };
        let fixed = ts(T::Heading) * tokens().icon.scale + 2.0 * ts(T::Body) + 2.0 * (pad.left + pad.right) + 5.0 * gap
            + measure_text_width("More", ts(T::Caption), tokens().font(T::Caption));
        let selector_width = (available - fixed - effort_space) / 2.0;
        let inline = local && selector_width >= 10.0 * ts(T::Label);
        let page = active_page(app);
        let dismiss = AppMessage::Shell(Msg::PickerClosed);
        let more: Option<Element<'a, AppMessage>> = (local || button_bars::has_more_composer(app)).then(|| {
            let kind = ButtonKind::Tab { active: page.is_some() };
            let anchor = button(plain("More", T::Caption)).padding(pad).style(kit::button(kind))
                .on_press(if page.is_some() { dismiss.clone() } else { own(Message::MoreOpen(ROOT)) });
            let anchor = if page.is_some() { anchor.into() } else {
                let map = &app.shell.keymap;
                let hint = map.chord_for(&CommandId::from_static(ROOT)).map_or_else(|| "More actions".to_owned(), |chord| format!("More actions ({})", chord.label(map.platform())));
                tip(anchor, hint, iced::widget::tooltip::Position::Top)
            };
            let (popup, child) = page.map_or((None, None), |page| {
                let (root, child) = menu(app, page, state.more_selected, local, mic.as_ref(), &own);
                (Some(root), child)
            });
            popover(anchor, popup).adjacent(child).own_width().on_dismiss(dismiss).into()
        });
        let mut controls = row![].spacing(gap).align_y(iced::Alignment::Center).width(Fill);
        if local { controls = controls.push(attachment_picker(app, &own)); }
        if inline {
            let fit = |chip| container(chip).max_width(selector_width).clip(true);
            controls = controls.push(models::model_chip(app).map(fit)).push(harness::access_chip(app).map(fit));
        }
        let actions = controls.push(effort).push(more).wrap();
        let toolbar = row![actions, submit_button(state, busy && local, &own)].spacing(gap).align_y(iced::Alignment::Center).width(Fill);
        let mut pinned = button_bars::pinned_composer(app).peekable();
        if pinned.peek().is_none() { return toolbar.into(); }
        column![row(pinned).spacing(gap).width(Fill).wrap(), toolbar].spacing(gap).into()
    })
}

struct Row<'a> {
    title: std::borrow::Cow<'a, str>,
    detail: Option<String>,
    icon: Option<Icon>,
    tone: Tone,
    current: bool,
    submenu: Option<&'static str>,
    on: Option<AppMessage>,
    hint: Option<String>,
}

impl<'a> Row<'a> {
    fn new(title: impl Into<std::borrow::Cow<'a, str>>, icon: Option<Icon>, on: Option<AppMessage>) -> Self {
        Self { title: title.into(), detail: None, icon, tone: Tone::Muted, current: false, submenu: None, on, hint: None }
    }

    fn view(self, selected: bool) -> Element<'a, AppMessage> {
        let kind = ButtonKind::Row { selected };
        let title = plain(self.title, T::Body).wrapping(text::Wrapping::None);
        let detail = self.detail.map(|detail| label(detail, T::Caption, Tone::Muted).wrapping(text::Wrapping::None));
        let content = row![self.icon.map(|glyph| tinted(glyph, T::Body, self.tone)), column![title].push(detail).width(Fill),
            self.current.then(|| tinted(Icon::Check, T::Caption, Tone::Accent)),
            self.submenu.map(|_| tinted(Icon::ChevronRight, T::Caption, Tone::Muted))].spacing(sp(Sp::S)).align_y(iced::Alignment::Center);
        let button = button(content).width(Fill).height(row_height()).clip(true)
            .padding(kit::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)])).style(kit::button(kind)).on_press_maybe(self.on);
        match self.hint {
            Some(hint) => tip(button, hint, iced::widget::tooltip::Position::Top),
            None => button.into(),
        }
    }
}

fn choices(app: &App, page: &str) -> Option<Vec<Choice>> {
    match page {
        ACCESS => harness::access_choices(app).map(|(_, choices)| choices),
        MODEL => models::model_choices(app).map(|(_, choices)| choices),
        WORKFLOW => workflows::workflow_choices(app).1,
        _ => None,
    }
}

fn menu<'a>(app: &'a App, page: &'static str, selected: Option<usize>, local: bool, mic: Option<&DictationAction>, own: &impl Fn(Message) -> AppMessage) -> (Element<'a, AppMessage>, Option<Element<'a, AppMessage>>) {
    let mut root = Vec::new();
    if local {
        root.extend(categories(app).map(|category| {
            let submenu = category.enabled.then_some(category.page);
            Row {
                submenu,
                hint: (!category.enabled).then(|| harness::OMP_ONLY.to_owned()),
                ..Row::new(category.label, Some(category.icon), submenu.map(|page| own(Message::MoreOpen(page))))
            }
        }));
        let rules = harness::is_omp(app).then(|| picker::picked(AppMessage::Workflows(workflows::Msg::Open)));
        root.push(Row { hint: rules.is_none().then(|| harness::OMP_ONLY.to_owned()), ..Row::new("Rules", None, rules) });
    }
    if let Some((glyph, title, tone, on)) = mic {
        root.push(Row { tone: *tone, ..Row::new(*title, Some(*glyph), on.clone().map(picker::picked)) });
    }
    root.extend(button_bars::more_composer(app).map(|(def, action)| {
        let hint = Some(match action.disabled {
            Some(reason) => format!("{}\n{reason}", action.hint),
            None => action.hint.to_owned(),
        });
        Row { tone: action.tone, hint, ..Row::new(def.label.as_str(), action.icon, action.on.map(picker::picked)) }
    }));
    let keyboard = shortcuts_enabled(app);
    let root_selected = if page == ROOT { selected } else { root.iter().position(|item| item.submenu == Some(page)) };
    let child = choices(app, page).map(|choices| {
        let items = choices.into_iter().map(|choice| Row {
            hint: choice.detail.clone(), detail: choice.detail, current: choice.current,
            ..Row::new(choice.label, None, choice.on.map(picker::picked))
        }).collect();
        panel(items, page, selected, keyboard, own)
    });
    (panel(root, ROOT, root_selected, keyboard && child.is_none(), own), child)
}

fn panel<'a>(items: Vec<Row<'a>>, page: &'static str, selected: Option<usize>, keyboard: bool, own: &impl Fn(Message) -> AppMessage) -> Element<'a, AppMessage> {
    let selected = selected.filter(|i| items.get(*i).is_some_and(|row| row.on.is_some()));
    let selected = selected.or_else(|| if page == ROOT { None } else { items.iter().position(|row| row.on.is_some()) });
    let navigation = keyboard.then(|| {
        let enabled: Vec<_> = items.iter().enumerate().filter_map(|(index, row)| row.on.as_ref().map(|_| (index, own(Message::MoreSelect(index))))).collect();
        let active = selected.or_else(|| enabled.first().map(|(index, _)| *index)).map(|index| &items[index]);
        MenuNavigation {
            enabled, selected,
            activate: active.and_then(|item| item.on.clone()),
            opens_child: active.is_some_and(|item| item.submenu.is_some()),
            back: (page != ROOT).then(|| own(Message::MoreOpen(ROOT))),
        }
    });
    let children = column(items.into_iter().enumerate().map(|(index, item)| item.view(selected == Some(index)))).spacing(sp(Sp::Xs));
    let panel = container(scrollable(children).id(scroll_id(page)).height(iced::Length::Shrink))
        .width(width(LayoutRole::NavWidth)).max_height(VISIBLE_ROWS as f32 * (row_height() + sp(Sp::Xs)) + sp(Sp::Xs))
        .padding(kit::surface_padding(Surface::Popup, sp(Sp::Xs))).style(kit::container(Surface::Popup));
    Element::new(MenuKeys { child: panel.into(), navigation })
}

// The popup gets these events before the editor, so Enter and Escape never send or stop work.
struct MenuKeys<'a> {
    child: Element<'a, AppMessage>,
    navigation: Option<MenuNavigation>,
}

struct MenuNavigation {
    enabled: Vec<(usize, AppMessage)>,
    selected: Option<usize>,
    activate: Option<AppMessage>,
    opens_child: bool,
    back: Option<AppMessage>,
}

impl MenuNavigation {
    fn keyboard(&self, event: &Event) -> Option<Option<AppMessage>> {
        let Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key), modifiers, repeat, .. }) = event else { return None };
        let keys = &self.enabled;
        let last = keys.len().saturating_sub(1);
        let selected = self.selected.and_then(|index| keys.iter().position(|(i, _)| *i == index));
        let selection = |position: usize| keys.get(position).map(|(_, message)| message.clone());
        Some(match (*key, *modifiers) {
            (Named::ArrowDown | Named::Tab, Modifiers::NONE) => selection(selected.map_or(0, |i| if i == last { 0 } else { i + 1 })),
            (Named::ArrowUp, Modifiers::NONE) | (Named::Tab, Modifiers::SHIFT) => selection(selected.and_then(|i| i.checked_sub(1)).unwrap_or(last)),
            (Named::Home, Modifiers::NONE) => selection(0),
            (Named::End, Modifiers::NONE) => selection(last),
            (Named::Enter | Named::Space, Modifiers::NONE) => self.activate.clone().filter(|_| !repeat),
            (Named::ArrowRight, Modifiers::NONE) => self.activate.clone().filter(|_| self.opens_child && !repeat),
            (Named::ArrowLeft, Modifiers::NONE) => self.back.clone().filter(|_| !repeat),
            (Named::Escape, Modifiers::NONE | Modifiers::SHIFT) => (!repeat).then(|| self.back.clone().unwrap_or(AppMessage::Shell(Msg::PickerClosed))),
            _ => return None,
        })
    }
}

impl Widget<AppMessage, Theme, Renderer> for MenuKeys<'_> {
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(&[self.child.as_widget()]); }
    fn size(&self) -> Size<iced::Length> { self.child.as_widget().size() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.child.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, AppMessage>, viewport: &iced::Rectangle) {
        if let Some(message) = self.navigation.as_ref().and_then(|navigation| navigation.keyboard(event)) {
            if let Some(message) = message { shell.publish(message); }
            shell.capture_event();
        } else {
            self.child.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &iced::Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &iced::Rectangle) {
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &iced::Rectangle, translation: iced::Vector) -> Option<iced::advanced::overlay::Element<'b, AppMessage, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::TestApp;
    use crate::chat;
    use iced::keyboard::key::{Code, Physical};
    use omgui_settings::app::{Bar, Button, PINNED_COMPOSER_BAR, Place, Profile};

    fn render(app: &App) -> iced_test::Simulator<'_, AppMessage> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(320.0, 540.0), chat::view_composer(app, None))
    }

    fn shortcut() -> keyboard::Event {
        keyboard::Event::KeyPressed {
            key: Key::Character("m".into()), modified_key: Key::Character("M".into()), physical_key: Physical::Code(Code::KeyM),
            location: keyboard::Location::Standard, modifiers: Modifiers::COMMAND | Modifiers::SHIFT, repeat: false, text: None,
        }
    }

    fn more_key(test: &mut TestApp, key: Named) {
        let mut ui = render(&test.app);
        assert_eq!(ui.tap_key(Key::Named(key)), iced::event::Status::Captured);
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    }

    #[test]
    fn compact_composer_pins_actions_and_runs_unpinned_actions_from_the_keyboard() {
        let mut test = App::test("fake");
        let button = |id: &str, label: &str, step: &str| Button {
            id: id.into(), label: label.into(), steps: vec![step.into()], icon: None, tooltip: None, keys: None,
            icon_only: false, script: None, file: None,
        };
        let mut broken = button("broken", "Broken command", "insert: Wrong");
        broken.steps.clear();
        broken.script = Some("let =".into());
        let profile = Profile {
            chat_first: true,
            bars: vec![
                Bar { id: PINNED_COMPOSER_BAR.into(), place: Place::Composer, buttons: vec!["pin".into()] },
                Bar { id: "review-tools".into(), place: Place::Composer, buttons: vec!["pin".into(), "review".into(), "broken".into()] },
            ],
            buttons: vec![button("pin", "Pin draft", "insert: Pinned"), button("review", "Review draft", "insert: Reviewed"), broken],
            ..Profile::default()
        };
        test.app.profiles.store.save("default", &profile).unwrap();
        test.send(AppMessage::Shell(Msg::CheckProfile));
        let mut ui = render(&test.app);
        assert!(ui.find("Review draft").is_err());
        let pinned = ui.find("Pin draft").unwrap();
        ui.click("Pin draft").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert_eq!(chat::draft_text(&test.app, None), "Pinned");

        test.send(AppMessage::Key(shortcut()));
        let mut ui = render(&test.app);
        assert_eq!(ui.find("Pin draft").unwrap(), pinned);
        assert!(ui.find("Review draft").is_ok());
        assert!(ui.find("Broken command").is_ok());
        drop(ui);

        more_key(&mut test, Named::End);
        more_key(&mut test, Named::Enter);
        assert_eq!(chat::draft_text(&test.app, None), "PinnedReviewed");
        assert!(render(&test.app).find("Review draft").is_err());

        test.send(AppMessage::Key(shortcut()));
        more_key(&mut test, Named::Escape);
        assert!(render(&test.app).find("Review draft").is_err());
        assert_eq!(chat::draft_text(&test.app, None), "PinnedReviewed");
    }

    #[test]
    fn cascade_navigation_restores_the_parent_row_and_runs_the_child_choice() {
        let mut test = App::test("omp");
        test.app.profiles.profile.chat_first = true;
        test.send(AppMessage::Key(shortcut()));
        let mut ui = render(&test.app);
        ui.click("Workflow").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }

        more_key(&mut test, Named::ArrowLeft);
        assert!(render(&test.app).find("Edit workflows…").is_err());
        more_key(&mut test, Named::ArrowRight);
        assert!(render(&test.app).find("Edit workflows…").is_ok(), "Right reopens the parent row after Left");
        more_key(&mut test, Named::Escape);
        assert!(render(&test.app).find("Workflow").is_ok(), "Escape closes only the child");

        more_key(&mut test, Named::ArrowUp);
        more_key(&mut test, Named::ArrowRight);
        assert!(render(&test.app).find("Ask and remember").is_ok(), "Up from Workflow selects Access");
        more_key(&mut test, Named::Tab);
        more_key(&mut test, Named::Enter);
        assert_eq!(harness::access_options(&test.app).1, "always-ask-cached");
        assert!(render(&test.app).find("Access").is_err(), "choosing an item dismisses both panels");
    }

    #[test]
    fn long_model_child_scrolls_without_moving_the_parent() {
        use omgui_contracts::harness::HarnessModel;

        let mut test = App::test("fake");
        test.app.profiles.profile.chat_first = true;
        test.send(AppMessage::Models(models::Msg::Listed {
            harness: "fake".to_owned(),
            result: Ok((0..12).map(|i| HarnessModel {
                id: format!("provider/model-{i}"), name: format!("Choice {i}"), provider: "provider".to_owned(), efforts: Vec::new(),
            }).collect()),
        }));
        test.send(AppMessage::Key(shortcut()));
        let mut ui = render(&test.app);
        ui.click("Model").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }

        let mut ui = render(&test.app);
        let parent = ui.find("Model").unwrap().visible_bounds().unwrap();
        let first = ui.find("Choice 0").unwrap().visible_bounds().unwrap();
        assert!(ui.find("Choice 11").unwrap().visible_bounds().is_none());
        ui.point_at(first.center());
        ui.simulate([Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -1000.0 } })]);
        assert_eq!(ui.find("Model").unwrap().visible_bounds(), Some(parent));
        ui.click("Choice 11").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert_eq!(models::current(&test.app).model.as_deref(), Some("provider/model-11"));
    }

    #[test]
    fn compact_composer_commits_ime_text_without_submitting_or_opening_more() {
        let mut test = App::test("fake");
        test.app.profiles.profile.chat_first = true;
        test.send(AppMessage::Chat(chat::Msg::Composing(true)));
        test.send(AppMessage::Key(shortcut()));
        assert!(test.app.shell.picker.is_none());

        let mut ui = render(&test.app);
        let editor = test.app.chat.convs.get(&None).unwrap().composer.editor.clone();
        let bounds = ui.find(editor).unwrap().bounds();
        ui.point_at(bounds.center());
        ui.simulate([
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            Event::InputMethod(iced::advanced::input_method::Event::Opened),
            Event::InputMethod(iced::advanced::input_method::Event::Preedit("に".into(), None)),
        ]);
        ui.tap_key(Key::Named(Named::Enter));
        ui.simulate([Event::InputMethod(iced::advanced::input_method::Event::Commit("日本語".into()))]);
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(!messages.iter().any(|m| matches!(m, AppMessage::Chat(chat::Msg::Composer(_, Message::Submit)))));
        for message in messages { test.send(message); }
        test.send(AppMessage::Chat(chat::Msg::Composing(false)));
        assert_eq!(chat::draft_text(&test.app, None), "日本語");
        assert!(test.app.sessions.active.is_none());
    }
}
