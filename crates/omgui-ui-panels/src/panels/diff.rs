use std::path::PathBuf;
use iced::widget::{Id, button, column, container, operation, row, rule, scrollable, sensor, space, text};
use iced::{Alignment, Element, Fill, Task};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track_tokio};
use omgui_ui_kit::patch::{FileDiff, Row, Tag, parse, row_height, row_view, sized};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, muted};
use omgui_ui_kit::style::{self as kit, ButtonKind, Tone};
use omgui_ui_kit::theme::{LineRole, SpaceRole as Sp, TextRole as T, line, sp, text_size as ts, tokens};
use omgui_ui_kit::widgets::{label, plain};

const OVERSCAN: usize = 20;
const FILE_LIST_HEIGHT: f32 = 140.0;
const READING: &str = "Reading changes…";

pub struct State { root: PathBuf, files: Vec<FileDiff>, selected: usize, split: bool, rows: Vec<Row>, offset: f32, height: f32, collapsed: bool, note: Option<String>, scroll: Id }

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn diff(&self) -> &State;
    fn diff_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn diff(&self) -> &State { self.state() }
    fn diff_mut(&mut self) -> &mut State { self.state_mut() }
}

impl Default for State {
    fn default() -> Self { Self { root: PathBuf::new(), files: Vec::new(), selected: 0, split: false, rows: Vec::new(), offset: 0.0, height: 1200.0, collapsed: false, note: Some(READING.into()), scroll: Id::unique() } }
}
#[derive(Clone, Debug)]
pub enum Msg { Mounted, Select(usize), Split(bool), Toggle, Scrolled(f32, f32), Read(Option<Result<Vec<FileDiff>, String>>) }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}

fn file_row_height() -> f32 { ts(T::Label) * line(LineRole::Code) + 2.0 * sp(Sp::Xs) }
fn on(m: Msg) -> Message { Message::from(m) }
pub fn refresh(app: &mut App) -> Task<Message> {
    let cwd = app.shell.workspace.cwd.clone();
    let s = app.diff_mut();
    if s.root != cwd { (s.root, s.note, s.files, s.rows) = (cwd.clone(), Some(READING.into()), Vec::new(), Vec::new()) }
    let read = async move {
        let mut command = tokio::process::Command::new("git");
        command.no_window().args(["diff", "--no-color", "--no-ext-diff", "HEAD"]).current_dir(&cwd);
        if let Err(error) = track_tokio(&mut command, Owner::Job("Working-tree diff".into())) {
            return Some(Err(error.to_string()));
        }
        let output = command.output().await.ok()?;
        let patch = output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())?;
        Some(tokio::task::spawn_blocking(move || parse(&patch)).await.unwrap_or_else(|error| Err(error.to_string())))
    };
    Task::perform(read, |read| on(Msg::Read(read)))
}
fn select(s: &mut State, index: usize) -> Task<Message> {
    (s.selected, s.collapsed, s.offset) = (index, false, 0.0);
    s.rows = s.files.get(index).map_or_else(Vec::new, |f| f.rows(s.split));
    operation::snap_to(s.scroll.clone(), scrollable::RelativeOffset::START)
}

fn apply_read(s: &mut State, files: Option<Vec<FileDiff>>) -> Task<Message> {
    let (note, files) = match files {
        Some(files) => (None, files),
        None => {
            let folder = omgui_ui_core::shell::workspace::describe(&s.root).path;
            (Some(format!("No git changes to show: {folder} isn't a git repository with a commit")), Vec::new())
        }
    };
    if s.note == note && s.files == files { return Task::none() }
    (s.note, s.files) = (note, files);
    select(s, 0)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let s = app.diff_mut();
    match msg {
        Msg::Mounted => {
            let scroll = if s.offset > 0.0 {
                operation::scroll_to(s.scroll.clone(), operation::AbsoluteOffset { x: None, y: Some(s.offset) })
            } else { Task::none() };
            return scroll.chain(refresh(app));
        }
        Msg::Select(i) if i < s.files.len() && i != s.selected => return select(s, i),
        Msg::Split(split) if split != s.split => {
            let fraction = s.offset / (s.rows.len().max(1) as f32 * row_height());
            s.split = split;
            s.rows = s.files.get(s.selected).map_or_else(Vec::new, |f| f.rows(split));
            s.offset = fraction * s.rows.len() as f32 * row_height();
        }
        Msg::Select(_) | Msg::Split(_) => {}
        Msg::Toggle => s.collapsed = !s.collapsed,
        Msg::Scrolled(offset, height) => (s.offset, s.height) = (offset, height),
        Msg::Read(Some(Err(error))) => app.notify(format!("Can't read the working tree diff: {error}")),
        Msg::Read(Some(Ok(files))) => return apply_read(s, Some(files)),
        Msg::Read(None) => return apply_read(s, None),
    }
    Task::none()
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != "diff" { return None }
    Some(view(app.diff()))
}

fn view(s: &State) -> Element<'_, Message> {
    let note = |t| container(label(t, T::Body, Tone::Muted)).padding(sp(Sp::S));
    let content: Element<'_, Message> = if let Some(file) = s.files.get(s.selected) {
        let body: Element<'_, Message> = match (s.collapsed, file.binary) {
            (true, _) => space().into(),
            (_, true) => note("Binary file").into(),
            _ => body(s, file),
        };
        column![toolbar(s, file), rule::horizontal(1).style(kit::rule), (s.files.len() > 1).then(|| file_list(s)), body].into()
    } else {
        note(s.note.as_deref().unwrap_or("No changes")).into()
    };
    sensor(content).key("diff").on_show(|_| on(Msg::Mounted)).into()
}
fn toolbar<'a>(s: &'a State, file: &'a FileDiff) -> Element<'a, Message> {
    let kind = ButtonKind::Row { selected: false };
    let flat = |content: Element<'a, Message>, msg| button(content).padding(kit::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)])).style(kit::button(kind)).on_press(on(msg));
    let chevron = muted(if s.collapsed { Icon::ChevronRight } else { Icon::ChevronDown }, ts(T::Body));
    let counts = [label(format!("+{}", file.count(Tag::Insert)), T::Caption, Tone::Ok), label(format!("-{}", file.count(Tag::Delete)), T::Caption, Tone::Danger)].map(Element::from);
    let head = row![flat(chevron.into(), Msg::Toggle), flat(plain(file.path(), T::Body).wrapping(text::Wrapping::None).into(), Msg::Toggle), space::horizontal()];
    let switch = flat(label(if s.split { "Unified" } else { "Split" }, T::Caption, Tone::Muted).into(), Msg::Split(!s.split));
    head.extend(counts).push(switch).spacing(sp(Sp::Xs)).padding([sp(Sp::Xs), sp(Sp::S)]).align_y(Alignment::Center).into()
}
fn file_list(s: &State) -> Element<'_, Message> {
    let small = |t: String, tone| label(t, T::Label, tone).line_height(line(LineRole::Code));
    let padding = kit::button_padding(ButtonKind::Row { selected: false }, [sp(Sp::Xs), sp(Sp::S)]);
    let height = file_row_height() - 2.0 * sp(Sp::Xs) + padding.y();
    let entries = s.files.iter().enumerate().map(|(i, f)| {
        let line = row![small(f.marker().into(), Tone::Muted).font(tokens().font(T::Mono)), small(f.path().into(), Tone::Normal).wrapping(text::Wrapping::None).width(Fill), small(format!("+{}", f.count(Tag::Insert)), Tone::Ok), small(format!("-{}", f.count(Tag::Delete)), Tone::Danger)];
        let style = kit::button(ButtonKind::Row { selected: i == s.selected });
        button(line.spacing(sp(Sp::S))).width(Fill).height(height).padding(padding).style(style).on_press(on(Msg::Select(i))).into()
    });
    scrollable(column(entries)).height((s.files.len() as f32 * height).min(FILE_LIST_HEIGHT)).style(kit::scrollbar_iced).into()
}
fn body<'a>(s: &'a State, file: &'a FileDiff) -> Element<'a, Message> {
    let first = (s.offset / row_height()).floor().max(0.0) as usize;
    let shown = (s.height / row_height()).ceil().max(1.0) as usize;
    let range = first.saturating_sub(OVERSCAN).min(s.rows.len())..(first + shown + OVERSCAN).min(s.rows.len());
    let (above, below) = (range.start as f32 * row_height(), (s.rows.len() - range.end) as f32 * row_height());
    let rows = s.rows[range].iter().map(|r| sized(row_view(file, *r, file.digits())));
    let content = column![space().height(above), column(rows), space().height(below)].width(Fill);
    scrollable(content).id(s.scroll.clone()).height(Fill).style(kit::scrollbar_iced).on_scroll(|v| on(Msg::Scrolled(v.absolute_offset().y, v.bounds().height))).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_diff_keeps_the_selected_file_and_scroll() {
        let files: Vec<_> = ["first.rs", "second.rs"].into_iter().map(|path| FileDiff { new_path: Some(path.into()), ..Default::default() }).collect();
        let mut state = State::default();
        let _ = apply_read(&mut state, Some(files.clone()));
        let _ = select(&mut state, 1);
        state.offset = 42.0;

        let _ = apply_read(&mut state, Some(files));

        assert_eq!((state.selected, state.offset), (1, 42.0));
    }

    #[test]
    fn revealing_the_diff_requests_one_refresh() {
        let state = State::default();
        let mut ui = iced_test::Simulator::new(view(&state));
        let redraw = iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));
        let _ = ui.simulate([redraw.clone(), redraw]);
        let refreshes = ui.into_messages().into_iter().filter(|m| matches!(m.feature::<Msg>(), Some(Msg::Mounted))).count();
        assert_eq!(refreshes, 1);
    }
}
