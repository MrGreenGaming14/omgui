use super::StateAccess;
use iced::widget::{column, row};
use iced::{Element, Length, Task};
use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_kit::style::Tone;
use omgui_ui_kit::theme::{SpaceRole, StyleKey, StyleState, TextRole, generation, inspector, sp, tokens};
use omgui_ui_kit::widgets::{collapsible, label, labeled, pick};
use std::cell::RefCell;

pub struct State {
    open: bool,
    key: StyleKey,
    state: StyleState,
    cached: RefCell<Option<Inspection>>,
}

impl Default for State {
    fn default() -> Self {
        Self { open: false, key: StyleKey { component: "button", part: "tab" }, state: StyleState::Base, cached: RefCell::default() }
    }
}

struct Inspection {
    selection: (u64, StyleKey, StyleState),
    components: Vec<&'static str>,
    recipes: Vec<&'static str>,
    fields: Vec<inspector::Field>,
}

impl Inspection {
    fn new(app: &App, selection: (u64, StyleKey, StyleState)) -> Self {
        let (_, key, state) = selection;
        let set = tokens();
        let mut components: Vec<_> = set.styles.keys().map(|key| key.component).collect();
        components.sort_unstable();
        components.dedup();
        let mut recipes: Vec<_> = set.styles.keys().filter(|k| k.component == key.component).map(|k| k.part).collect();
        recipes.sort_unstable();
        let fields = inspector::inspect(&set, &app.shell.appearance, key, state.into());
        Self { selection, components, recipes, fields }
    }
}

#[derive(Clone, Debug)]
enum Msg {
    Toggle,
    Component(&'static str),
    Recipe(&'static str),
    State(StyleState),
}

impl FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> {
        let state = &mut app.appearance_mut().inspector;
        match self {
            Self::Toggle => state.open = !state.open,
            Self::Component(component) => {
                if let Some(&key) = tokens().styles.keys().filter(|key| key.component == component).min_by_key(|key| key.part) {
                    state.key = key;
                }
            }
            Self::Recipe(part) => state.key.part = part,
            Self::State(next) => state.state = next,
        }
        Task::none()
    }
}

pub(super) fn view(app: &App) -> Element<'_, Message> {
    let state = &app.appearance().inspector;
    collapsible("Theme inspector", state.open, Message::from(Msg::Toggle), || body(app, state))
}

fn body<'a>(app: &App, state: &State) -> Element<'a, Message> {
    // Profile changes and theme rescans refresh the generation even when the resulting values
    // are equal, since their provenance can still have changed.
    let selection = (generation(), state.key, state.state);
    let mut cached = state.cached.borrow_mut();
    if cached.as_ref().is_none_or(|inspection| inspection.selection != selection) {
        *cached = Some(Inspection::new(app, selection));
    }
    let inspection = cached.as_ref().unwrap();
    let rows = column(inspection.fields.iter().map(|field| field_row(field.name, field.value.clone(), field.source.clone()))).spacing(sp(SpaceRole::Xs));
    column![
        labeled("Component", pick(inspection.components.clone(), Some(state.key.component), "Component", |choice| Message::from(Msg::Component(choice)))),
        labeled("Recipe", pick(inspection.recipes.clone(), Some(state.key.part), "Recipe", |choice| Message::from(Msg::Recipe(choice)))),
        labeled("State", pick(StyleState::ALL, Some(state.state), "State", |choice| Message::from(Msg::State(choice)))),
        label("Resolved recipe values. Widgets can supply their own defaults or ignore fields they don’t draw; padding is applied from base.", TextRole::Caption, Tone::Muted),
        field_row("Field", "Value".into(), "Source".into()),
        rows,
    ].spacing(sp(SpaceRole::S)).into()
}

fn field_row<'a>(name: &'static str, value: String, source: String) -> Element<'a, Message> {
    row![
        label(name, TextRole::Caption, Tone::Muted).width(Length::FillPortion(3)),
        label(value, TextRole::Caption, Tone::Normal).width(Length::FillPortion(3)),
        label(source, TextRole::Caption, Tone::Muted).width(Length::FillPortion(7)),
    ].spacing(sp(SpaceRole::S)).into()
}
