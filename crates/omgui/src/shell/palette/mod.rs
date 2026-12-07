use iced::keyboard::{self, key::Named};
use iced::widget::{Column, button, column, container, mouse_area, opaque, operation, rich_text, row, rule, space, span, text};
use iced::{Element, Fill, Font, Padding, Subscription, Task, font};
use crate::kit::icons::tinted;
use crate::kit::icons::Icon;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::{Matcher, highlight_runs};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, pad_x, pad_y, sp, tokens, width};
use crate::kit::widgets::{badge, icon_button, input_bare, label, scroll_target, scrollable, text_button};
use std::{borrow::Cow, cmp::Reverse, ops::Range};

const ROW_HEIGHT: f32 = 35.0;
const HEADER_HEIGHT: f32 = 35.0;
const MAX_LIST_HEIGHT: f32 = 360.0;
const MAX_RECENT: usize = 32;
const INPUT_ID: &str = "omgui-palette-search";
const LIST_ID: &str = "omgui-palette-list";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommandId(Cow<'static, str>);

impl CommandId {
    pub const fn from_static(id: &'static str) -> Self { Self(Cow::Borrowed(id)) }
    pub fn new(id: impl Into<String>) -> Self { Self(Cow::Owned(id.into())) }
    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: CommandId,
    pub title: String,
    pub section: String,
    pub keys: Option<String>,
    pub enabled: bool,
    panel: Option<Panel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Panel {
    icon: Icon,
    status: &'static str,
    tone: Tone,
}

impl Command {
    pub fn new(id: CommandId, title: impl Into<String>, section: impl Into<String>) -> Self {
        Self { id, title: title.into(), section: section.into(), keys: None, enabled: true, panel: None }
    }
    pub fn keys(self, keys: impl Into<String>) -> Self { Self { keys: Some(keys.into()), ..self } }
    pub fn enabled(self, enabled: bool) -> Self { Self { enabled, ..self } }
    pub(crate) fn panel(self, icon: Icon, status: &'static str, tone: Tone) -> Self {
        Self { panel: Some(Panel { icon, status, tone }), ..self }
    }
}

#[derive(Debug, Clone)]
struct Row { command: usize, starts_section: bool, runs: Vec<(Range<usize>, bool)> }
impl Row {
    fn height(&self) -> f32 { ROW_HEIGHT + if self.starts_section { HEADER_HEIGHT } else { 0.0 } }
}

#[derive(Debug)]
enum Mode {
    Commands,
    Shortcuts,
    Panels { arrange: Option<CommandId> },
}

#[derive(Debug)]
pub struct State {
    commands: Vec<Command>,
    recent: Vec<CommandId>,
    open: bool,
    query: String,
    mode: Mode,
    rows: Vec<Row>,
    selected: Option<usize>,
    scroll_offset: f32,
    matcher: Matcher,
}

#[derive(Debug, Clone)]
pub enum Message {
    Open,
    OpenShortcuts,
    OpenPanels { commands: Vec<Command>, arrange: Option<CommandId> },
    Close,
    Toggle,
    QueryChanged(String),
    SelectNext,
    SelectPrevious,
    Submit,
    Activate(usize),
    ArrangePanels,
    Scrolled(f32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Run(CommandId),
    Closed,
}

impl State {
    pub fn new() -> Self {
        let (commands, recent, rows, query) = Default::default();
        Self { commands, recent, open: false, query, mode: Mode::Commands, rows, selected: None, scroll_offset: 0.0, matcher: Matcher::new() }
    }
    pub fn set_commands(&mut self, commands: Vec<Command>) {
        self.commands = commands;
        self.refilter();
    }
    pub fn commands(&self) -> &[Command] { &self.commands }
    pub fn is_open(&self) -> bool { self.open }
    pub fn shortcuts_only(&self) -> bool { matches!(self.mode, Mode::Shortcuts) }
    pub fn entries(&self) -> impl Iterator<Item = &Command> { self.rows.iter().map(|r| &self.commands[r.command]) }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Event>) {
        let open = self.open;
        match message {
            Message::Open => (self.open(Mode::Commands), None),
            Message::OpenShortcuts => (self.open(Mode::Shortcuts), None),
            Message::OpenPanels { commands, arrange } => {
                self.commands = commands;
                (self.open(Mode::Panels { arrange }), None)
            }
            Message::Toggle if !open => (self.open(Mode::Commands), None),
            Message::Close | Message::Toggle => {
                self.open = false;
                (Task::none(), open.then_some(Event::Closed))
            }
            Message::Scrolled(y) => {
                self.scroll_offset = y;
                (Task::none(), None)
            }
            _ if !open => (Task::none(), None),
            Message::QueryChanged(query) => {
                self.query = query;
                self.refilter();
                (self.scroll_to(0.0), None)
            }
            Message::SelectNext => (self.step(true), None),
            Message::SelectPrevious => (self.step(false), None),
            Message::Submit => (Task::none(), self.selected.and_then(|i| self.run(i))),
            Message::Activate(i) => (Task::none(), self.run(i)),
            Message::ArrangePanels => {
                let Mode::Panels { arrange: Some(id) } = &self.mode else { return (Task::none(), None) };
                self.open = false;
                (Task::none(), Some(Event::Run(id.clone())))
            }
        }
    }
    pub fn subscription(&self) -> Subscription<Message> {
        if !self.open { return Subscription::none() }
        iced::event::listen_with(|event, status, _| {
            let iced::Event::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(named), modifiers, .. }) = event else { return None };
            if modifiers.control() || modifiers.alt() || modifiers.logo() { return None }
            match named {
                Named::ArrowUp => Some(Message::SelectPrevious),
                Named::ArrowDown => Some(Message::SelectNext),
                Named::Enter => Some(Message::Submit),
                // The shell handles Escape when the focused control leaves it unhandled.
                Named::Escape if status == iced::event::Status::Captured => Some(Message::Close),
                _ => None,
            }
        })
    }
    pub fn view(&self) -> Element<'_, Message> {
        if !self.open { return space().into() }
        let panels = matches!(self.mode, Mode::Panels { .. });
        let placeholder = match &self.mode {
            Mode::Commands => "Type a command",
            Mode::Shortcuts => "Search keyboard shortcuts",
            Mode::Panels { .. } => "Search panels",
        };
        let input = input_bare(placeholder, &self.query, T::Body, pad_y(Sp::S)).id(INPUT_ID).on_input(Message::QueryChanged);
        let search = container(row![tinted(Icon::Search, T::Body, Tone::Muted), input].spacing(sp(Sp::S)).align_y(iced::Center)).padding(pad_x(Sp::M));
        let results: Element<'_, Message> = if self.rows.is_empty() {
            container(label(if panels { "No matching panels" } else { "No matching commands" }, T::Body, Tone::Muted)).padding(sp(Sp::M)).into()
        } else {
            let mut list = Column::with_capacity(self.rows.len() * 2);
            for (i, r) in self.rows.iter().enumerate() {
                let command = &self.commands[r.command];
                if r.starts_section {
                    let head = container(label(&command.section, T::Caption, Tone::Muted)).height(HEADER_HEIGHT);
                    list = list.push(head.padding(Padding::ZERO.left(sp(Sp::M)).bottom(sp(Sp::S))).align_y(iced::Bottom));
                }
                list = list.push(container(self.row_view(i, r, command)).padding(pad_x(Sp::Xs)));
            }
            let list = scrollable(list).id(LIST_ID).height(self.list_height()).on_scroll(|v| Message::Scrolled(v.absolute_offset().y));
            container(list).width(Fill).padding(Padding::ZERO.bottom(sp(Sp::Xs))).into()
        };
        let header = panels.then(|| {
            let title = row![tinted(Icon::PanelRight, T::Heading, Tone::Accent), label("Panels", T::Heading, Tone::Normal).width(Fill), icon_button(Icon::X, "Close panels", Some(Message::Close))]
                .spacing(sp(Sp::S)).align_y(iced::Center);
            container(title).padding([sp(Sp::Xs), sp(Sp::M)])
        });
        let footer = match &self.mode {
            Mode::Panels { arrange } => {
                let hint = if arrange.is_some() { "↑ ↓ Move · Enter Open" } else { "Layout locked · Focus open panels" };
                let action = arrange.as_ref().map(|_| text_button("Add, split, or replace…", ButtonKind::Secondary, Some(Message::ArrangePanels)));
                Some(column![
                    rule::horizontal(1).style(style::rule),
                    container(row![label(hint, T::Caption, Tone::Muted).width(Fill), action].spacing(sp(Sp::S)).align_y(iced::Center))
                        .padding([sp(Sp::Xs), sp(Sp::M)]),
                ])
            }
            _ => None,
        };
        let card = container(column![header, search, rule::horizontal(1).style(style::rule), results, footer])
            .padding(Padding::new(1.0)).width(width(LayoutRole::PopupWidth)).style(style::container(Surface::Popup));
        let backdrop = container(opaque(card)).width(Fill).height(Fill).center_x(Fill).padding(Padding::ZERO.top(sp(Sp::Xl) * if panels { 2.0 } else { 5.0 }));
        let backdrop = if panels { backdrop.style(style::container(Surface::Scrim)) } else { backdrop };
        opaque(mouse_area(backdrop).on_press(Message::Close))
    }
    fn row_view<'a>(&'a self, index: usize, r: &'a Row, command: &'a Command) -> Element<'a, Message> {
        let t = tokens();
        let font = t.font(T::Body);
        let bold = Font { weight: font::Weight::Bold, ..font };
        let spans: Vec<text::Span<'a, (), Font>> = r.runs.iter().map(|(range, hit)| if *hit { span(&command.title[range.clone()]).font(bold) } else { span(&command.title[range.clone()]) }).collect();
        let icon = command.panel.map(|panel| tinted(panel.icon, T::Body, if command.enabled { Tone::Accent } else { Tone::Muted }));
        let content = row![icon, rich_text(spans).size(t.text(T::Body)).font(font).line_height(text::LineHeight::Relative(t.line_height)), space::horizontal()]
            .height(Fill).align_y(iced::Center).spacing(sp(Sp::M));
        let content = if let Some(panel) = command.panel {
            content.push(badge(panel.status, panel.tone))
        } else {
            content.push(command.keys.as_deref().map(|h| label(h, T::Caption, Tone::Muted)))
        };
        if !command.enabled {
            return container(content).style(|t| container::Style { text_color: Some(Tone::Muted.color(t)), ..Default::default() }).width(Fill).height(ROW_HEIGHT).padding(pad_x(Sp::S)).into();
        }
        let selected = self.selected == Some(index);
        button(content).width(Fill).height(ROW_HEIGHT).padding(pad_x(Sp::S)).on_press(Message::Activate(index)).style(style::button(ButtonKind::Row { selected })).into()
    }
    fn open(&mut self, mode: Mode) -> Task<Message> {
        (self.mode, self.open) = (mode, true);
        self.query.clear();
        self.refilter();
        Task::batch([operation::focus(INPUT_ID), self.scroll_to(0.0)])
    }
    fn scroll_to(&mut self, y: f32) -> Task<Message> {
        self.scroll_offset = y;
        operation::scroll_to(LIST_ID, operation::AbsoluteOffset { x: None, y: Some(y) })
    }
    fn run(&mut self, index: usize) -> Option<Event> {
        let id = self.rows.get(index).map(|r| &self.commands[r.command]).filter(|c| c.enabled)?.id.clone();
        self.open = false;
        self.recent.retain(|r| *r != id);
        self.recent.insert(0, id.clone());
        self.recent.truncate(MAX_RECENT);
        Some(Event::Run(id))
    }
    fn step(&mut self, forward: bool) -> Task<Message> {
        let n = self.rows.len();
        let start = self.selected.map_or(if forward { 0 } else { n.saturating_sub(1) }, |i| if forward { i + 1 } else { i + n - 1 });
        let mut order = (0..n).map(|k| if forward { (start + k) % n } else { (start + n - k) % n });
        let Some(next) = order.find(|&i| self.commands[self.rows[i].command].enabled) else { return Task::none() };
        self.selected = Some(next);
        let top: f32 = self.rows[..next].iter().map(Row::height).sum();
        scroll_target(self.scroll_offset, self.list_height(), top, top + self.rows[next].height()).map_or_else(Task::none, |y| self.scroll_to(y))
    }
    fn list_height(&self) -> f32 { self.rows.iter().map(Row::height).sum::<f32>().min(MAX_LIST_HEIGHT) }
    fn refilter(&mut self) {
        self.matcher.set_query(&self.query);
        let shortcuts_only = self.shortcuts_only();
        let mut ranked: Vec<_> = (self.commands.iter().enumerate())
            .filter(|(_, c)| !shortcuts_only || c.keys.is_some())
            .filter_map(|(i, c)| {
                let found = self.matcher.matches(&c.title)?;
                let recency = self.recent.iter().position(|r| *r == c.id).unwrap_or(usize::MAX);
                Some(((found.class, Reverse(found.score), recency, i), found.indices))
            })
            .collect();
        ranked.sort_unstable_by_key(|(key, _)| *key);
        let mut sections: Vec<&str> = Vec::new();
        let mut keyed: Vec<(usize, usize, Vec<usize>)> = ranked.into_iter().map(|((.., i), indices)| {
            let section = self.commands[i].section.as_str();
            let rank = sections.iter().position(|s| *s == section).unwrap_or_else(|| { sections.push(section); sections.len() - 1 });
            (rank, i, indices)
        }).collect();
        keyed.sort_by_key(|(rank, ..)| *rank);
        let mut previous = None;
        self.rows = keyed
            .into_iter()
            .map(|(rank, command, indices)| {
                let entry = &self.commands[command];
                Row { runs: highlight_runs(&entry.title, &indices), command, starts_section: previous.replace(rank) != Some(rank) }
            })
            .collect();
        self.selected = self.rows.iter().position(|r| self.commands[r.command].enabled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(commands: Vec<Command>) -> State {
        let mut state = State::new();
        state.set_commands(commands);
        state.open = true;
        state
    }

    fn listed(state: &mut State, messages: Vec<Message>) -> Vec<String> {
        messages.into_iter().for_each(|m| drop(state.update(m)));
        state.rows.iter().map(|r| format!("{}{}", if r.starts_section { "# " } else { "" }, state.commands[r.command].title)).collect()
    }

    #[test]
    fn filtering_ranks_groups_sections_and_prefers_recent() {
        let commands = [("find", "Find in files", "File"), ("tree", "File tree", "View"), ("open", "Open file", "File"), ("format", "Format imports", "File"), ("panel", "Toggle panel", "View"), ("term", "Toggle terminal", "View")];
        let mut state = palette(commands.iter().map(|(i, t, s)| Command::new(CommandId::from_static(i), *t, *s)).collect());
        let q = |s: &str| Message::QueryChanged(s.into());
        let cases: Vec<(Vec<Message>, Vec<&str>)> = vec![
            (vec![q("fi")], vec!["# Find in files", "Open file", "Format imports", "# File tree"]),
            (vec![q("tog")], vec!["# Toggle panel", "Toggle terminal"]),
            (vec![q("terminal"), Message::Submit, Message::Open, q("tog")], vec!["# Toggle terminal", "Toggle panel"]),
            (vec![q("pan")], vec!["# Toggle panel"]),
            (vec![q("zzz")], vec![]),
            (vec![Message::Close, Message::OpenShortcuts], vec![]),
        ];
        for (messages, want) in cases { assert_eq!(listed(&mut state, messages), want) }
        listed(&mut state, vec![Message::Open, q("tp")]);
        let matched: Vec<usize> = state.rows[0].runs.iter().filter(|(_, hit)| *hit).map(|(range, _)| range.start).collect();
        assert_eq!(matched, [0, 7]);
    }

    #[test]
    fn navigation_skips_disabled_wraps_scrolls_and_closes() {
        let mut state = palette((0..20).map(|i| Command::new(CommandId::new(format!("c{i}")), format!("Command {i:02}"), "S").enabled(i != 1)).collect());
        for (steps, message, want, offset) in [(10, Message::SelectNext, 11, 12.0), (11, Message::SelectPrevious, 19, 20.0)] {
            listed(&mut state, vec![message; steps]);
            assert_eq!((state.rows[state.selected.unwrap()].command, state.scroll_offset), (want, HEADER_HEIGHT + offset * ROW_HEIGHT - MAX_LIST_HEIGHT));
        }
        assert_eq!(state.update(Message::Activate(1)).1, None, "disabled rows do not run");
        assert_eq!(state.update(Message::Toggle).1, Some(Event::Closed));
        assert_eq!((state.update(Message::Close).1, state.update(Message::Submit).1), (None, None));
    }

    #[test]
    fn shortcuts_mode_lists_keyed_commands_and_clicks_run_rows() {
        let toggle = CommandId::from_static("panel.toggle");
        let panel = Command::new(toggle.clone(), "Toggle panel", "View").keys("Ctrl+B");
        let keys = Command::new(CommandId::from_static("keys"), "Sessions", "Keys").keys("1–9").enabled(false);
        let mut state = palette(vec![Command::new(CommandId::from_static("a"), "Alpha", "S"), panel, keys]);
        listed(&mut state, vec![Message::OpenShortcuts]);
        assert_eq!(state.entries().map(|c| c.keys.clone()).collect::<Vec<_>>(), [Some("Ctrl+B".into()), Some("1–9".into())]);
        let mut ui = iced_test::simulator(state.view());
        ui.click("Ctrl+B").unwrap();
        ui.click("1–9").unwrap();
        assert_eq!(ui.into_messages().filter_map(|m| state.update(m).1).collect::<Vec<_>>(), [Event::Run(toggle)]);
        listed(&mut state, vec![Message::Open]);
        assert!(!state.shortcuts_only() && state.entries().count() == 3);
    }
}
