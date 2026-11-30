//! The model picker: a searchable popup of the session's models grouped by provider, with the roles each serves; picking a role row makes the session follow that role.

use iced::event::{self, Event as RuntimeEvent};
use iced::keyboard::{self, key::Named};
use iced::widget::operation::{self, RelativeOffset};
use iced::widget::{Column, Space, column, container, row, scrollable};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_settings::models::selector::{Catalog, ModelRef};
use crate::kit::icons::Icon;
use crate::kit::style::{self, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use crate::kit::widgets::{icon_button, label, two_line_row};

const SEARCH_ID: &str = "loa-model-picker-search";
const LIST_ID: &str = "loa-model-picker-list";

/// One line of the filtered list: an index into the catalog's roles or models.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Row { Role(usize), Model(usize) }

#[derive(Clone, Debug)]
pub enum Message {
    Query(String),
    Up,
    Down,
    /// Picks the selected row.
    Submit,
    Pick(usize),
    Close,
}

/// What the app acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Switch the session to `model`, following `role` (or none).
    Pick { model: ModelRef, role: Option<String> },
    Close,
}

/// `current` is the session's model, selected first; `haystacks` the lowercase search text per model (ids, names
/// and roles); `provider_rank` each model's provider order, by first appearance in the catalog.
#[derive(Clone, Debug)]
pub struct State { catalog: Catalog, current: Option<ModelRef>, haystacks: Vec<String>, provider_rank: Vec<usize>, query: String, rows: Vec<Row>, selected: usize }

impl State {
    /// Opens the picker; the task focuses the search field.
    pub fn open(catalog: Catalog, current: Option<ModelRef>) -> (Self, Task<Message>) {
        let mut providers: Vec<&str> = Vec::new();
        let provider_rank = catalog.models.iter().map(|m| providers.iter().position(|p| *p == m.model.provider).unwrap_or_else(|| { providers.push(&m.model.provider); providers.len() - 1 })).collect();
        let haystacks = catalog.models.iter().map(|m| {
            let roles = catalog.roles.iter().filter(|r| r.model == m.model).map(|r| r.role.as_str());
            [m.model.provider.as_str(), m.provider_name.as_str(), m.model.id.as_str(), m.name.as_str()].into_iter().chain(roles).collect::<Vec<_>>().join(" ").to_lowercase()
        }).collect();
        let mut state = Self { catalog, current, haystacks, provider_rank, query: String::new(), rows: Vec::new(), selected: 0 };
        state.refilter();
        state.selected = state.current.as_ref().and_then(|c| state.rows.iter().position(|r| matches!(r, Row::Model(m) if state.catalog.models[*m].model == *c))).unwrap_or(0);
        (state, operation::focus(SEARCH_ID))
    }

    /// The rows under their headings, "Roles" first, as (title, first row index, rows).
    fn groups(&self) -> Vec<(&str, usize, &[Row])> {
        let mut groups: Vec<(&str, usize, &[Row])> = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let title = match *row { Row::Role(_) => "Roles", Row::Model(m) => self.catalog.models[m].provider_display_name(), };
            match groups.last_mut() { Some(g) if g.0 == title => g.2 = &self.rows[g.1..=i], _ => groups.push((title, i, &self.rows[i..=i])), }
        }
        groups
    }

    /// Keeps the selected row in view after a move.
    pub fn scroll(&self) -> Task<Message> {
        let y = if self.rows.len() < 2 { 0.0 } else { self.selected as f32 / (self.rows.len() - 1) as f32 };
        operation::snap_to(LIST_ID, RelativeOffset { x: None, y: Some(y) })
    }

    /// Arrow keys move the selection, also while the search field has focus; Esc is the app's.
    pub fn subscription(&self) -> Subscription<Message> {
        event::listen_with(|event, _, _| match event {
            RuntimeEvent::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowUp), .. }) => Some(Message::Up),
            RuntimeEvent::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::ArrowDown), .. }) => Some(Message::Down),
            _ => None,
        })
    }

    pub fn view(&self) -> Element<'_, Message> {
        let search = crate::settings::field("Search models", &self.query, Message::Query).id(SEARCH_ID).on_submit(Message::Submit);
        let groups = self.groups().into_iter().map(|(title, start, rows)| {
            let rows = rows.iter().enumerate().map(|(offset, row)| self.row_view(start + offset, *row));
            column![label(title, TextRole::Caption, Tone::Muted)].extend(rows).spacing(sp(SpaceRole::Xs) / 2.0).into()
        });
        let empty = self.rows.is_empty().then(|| label("No models match", TextRole::Label, Tone::Muted));
        let list = Column::with_children(groups).push(empty).spacing(sp(SpaceRole::S));
        let head = row![label("Model for this session", TextRole::Body, Tone::Normal), Space::new().width(Fill), icon_button(Icon::X, "Close", Some(Message::Close))].align_y(Alignment::Center);
        let list = scrollable(list).id(LIST_ID).height(width(LayoutRole::ListWidth)).style(style::scrollbar(false));
        let body = column![head, search, list].spacing(sp(SpaceRole::S));
        container(body).padding(sp(SpaceRole::S)).width(width(LayoutRole::PopupWidth)).style(style::container(Surface::Popup)).into()
    }

    fn row_view(&self, index: usize, row: Row) -> Element<'_, Message> {
        let (title, detail) = match row {
            Row::Role(r) => (self.catalog.roles[r].role.as_str(), self.catalog.roles[r].model.selector()),
            Row::Model(m) => {
                let info = &self.catalog.models[m];
                let roles = self.catalog.roles.iter().filter(|r| r.model == info.model).map(|r| r.role.as_str()).collect::<Vec<_>>().join(", ");
                let current = if self.current.as_ref() == Some(&info.model) { " · current" } else { "" };
                (info.display_name(), if roles.is_empty() { format!("{}{current}", info.model.id) } else { format!("{} · {roles}{current}", info.model.id) })
            }
        };
        two_line_row(title, detail, index == self.selected, Message::Pick(index))
    }

    fn pick(&self, index: usize) -> Option<Event> {
        Some(match *self.rows.get(index)? {
            Row::Role(r) => Event::Pick { model: self.catalog.roles[r].model.clone(), role: Some(self.catalog.roles[r].role.clone()) },
            Row::Model(m) => Event::Pick { model: self.catalog.models[m].model.clone(), role: None },
        })
    }

    /// The rows every whitespace separated query term appears in (case-insensitively).
    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        let matches = |hay: &str| query.split_whitespace().all(|t| hay.contains(t));
        let roles = self.catalog.roles.iter().enumerate().filter(|(_, r)| matches(&format!("{} {}", r.role, r.model).to_lowercase()));
        let mut models: Vec<usize> = (0..self.haystacks.len()).filter(|&i| matches(&self.haystacks[i])).collect();
        models.sort_by_key(|&i| self.provider_rank[i]);
        self.rows = roles.map(|(i, _)| Row::Role(i)).chain(models.into_iter().map(Row::Model)).collect();
    }

    pub fn update(&mut self, m: Message) -> Option<Event> {
        match m {
            Message::Query(query) => {
                self.query = query;
                self.refilter();
                self.selected = 0;
            }
            Message::Up => self.selected = self.selected.saturating_sub(1),
            Message::Down => self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1)),
            Message::Submit => return self.pick(self.selected),
            Message::Pick(index) => return self.pick(index),
            Message::Close => return Some(Event::Close),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loa_settings::models::selector::{ModelInfo, RoleAssignment};

    fn catalog() -> Catalog {
        let info = |provider: &str, provider_name: &str, id: &str| ModelInfo { model: ModelRef::new(provider, id), name: String::new(), provider_name: provider_name.into() };
        let role = |role: &str, id: &str| RoleAssignment { role: role.into(), model: ModelRef::new("anthropic", id) };
        let models = vec![info("anthropic", "Anthropic", "claude-sonnet"), info("openai", "OpenAI", "gpt-5"), info("anthropic", "Anthropic", "claude-haiku"), info("openai", "OpenAI", "gpt-5-mini")];
        Catalog { models, roles: vec![role("default", "claude-sonnet"), role("smol", "claude-haiku")] }
    }

    fn pick(provider: &str, id: &str, role: Option<&str>) -> Option<Event> { Some(Event::Pick { model: ModelRef::new(provider, id), role: role.map(Into::into) }) }

    #[test]
    fn searches_and_picks_reduce_to_events() {
        // (current, messages, group titles afterwards, last event)
        let cases: Vec<(Option<ModelRef>, Vec<Message>, Vec<&str>, Option<Event>)> = vec![
            (None, vec![Message::Up], vec!["Roles", "Anthropic", "OpenAI"], None),
            (None, std::iter::repeat_n(Message::Down, 10).chain([Message::Submit]).collect(), vec!["Roles", "Anthropic", "OpenAI"], pick("openai", "gpt-5-mini", None)),
            (None, vec![Message::Pick(1)], vec!["Roles", "Anthropic", "OpenAI"], pick("anthropic", "claude-haiku", Some("smol"))),
            (Some(ModelRef::new("openai", "gpt-5")), vec![Message::Submit], vec!["Roles", "Anthropic", "OpenAI"], pick("openai", "gpt-5", None)),
            (None, vec![Message::Query("OPENAI mini".into()), Message::Submit], vec!["OpenAI"], pick("openai", "gpt-5-mini", None)),
            (None, vec![Message::Query("nothing like this".into()), Message::Submit], vec![], None),
            (None, vec![Message::Close], vec!["Roles", "Anthropic", "OpenAI"], Some(Event::Close)),
        ];
        for (i, (current, messages, groups, event)) in cases.into_iter().enumerate() {
            let (mut s, _) = State::open(catalog(), current);
            let last = messages.into_iter().map(|m| s.update(m)).last().flatten();
            assert_eq!((s.groups().into_iter().map(|g| g.0).collect::<Vec<_>>(), last), (groups, event), "case {i}");
        }
    }
}
