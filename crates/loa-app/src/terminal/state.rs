//! The terminal tab: sub tabs, each an `alacritty_terminal` emulator on a PTY [`crate::terminal::open`] opened, with
//! key presses and pastes encoded as xterm does.

use crate::terminal::{GridSize, PtyChannel, Reader, Writer};
use crate::terminal::{canvas::{CanvasEvent, Metrics, TerminalCanvas, TermPalette}, local::LocalShell};
use crate::kit::icons::Icon;
use loa_remote::{RemoteService, ShellRead};
use loa_util::error::Result;
use alacritty_terminal::{Term, event::{Event as TermEvent, EventListener, WindowSize}, grid::{Dimensions, Scroll}, index::{Column, Point, Side}, selection::{Selection, SelectionType}};
use alacritty_terminal::{term::{ClipboardType, Config, TermMode, test::TermSize, viewport_to_point}, vte::ansi::Processor};
use bytes::Bytes;
use iced::{task::Handle, widget::{button, canvas, center, column, container, row, rule, text}, Element, Fill, Task, clipboard};
use iced::keyboard::{Key, Modifiers, key::Named};
use crate::kit::{icons::tinted, style::{self as kit, ButtonKind, Tone}, theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, width}, widgets::label};
use loa_util::LockExt;
use std::{cell::Cell as StdCell, sync::{Arc, Mutex}};
use tokio::sync::mpsc;

/// Forwards the terminal's events to the pane, which drains them after each chunk.
pub struct Listener(std::sync::mpsc::Sender<TermEvent>);
impl EventListener for Listener { fn send_event(&self, event: TermEvent) { let _ = self.0.send(event); } }

/// A visible cell: row 0 is the top visible line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportCell { pub col: usize, pub row: usize }

/// One terminal's screen, scrollback, modes and selection.
pub struct Emulator { pub term: Term<Listener>, parser: Processor, events: std::sync::mpsc::Receiver<TermEvent>, size: GridSize }
fn dimensions(s: GridSize) -> TermSize { TermSize::new(usize::from(s.cols.max(2)), usize::from(s.rows.max(1))) }
/// The grid as `alacritty_terminal` reports it to programs that ask for the text area size.
fn window_size(s: GridSize) -> WindowSize { WindowSize { num_lines: s.rows, num_cols: s.cols, cell_width: s.cell_width, cell_height: s.cell_height } }

impl Emulator {
    pub fn new(size: GridSize) -> Self {
        let (sender, events) = std::sync::mpsc::channel();
        let term = Term::new(Config { scrolling_history: 10_000, ..Config::default() }, &dimensions(size), Listener(sender));
        Self { term, parser: Processor::new(), events, size }
    }
    pub fn advance(&mut self, bytes: &[u8]) { self.parser.advance(&mut self.term, bytes) }
    /// Replies the program expects, title changes, clipboard stores, raised by output so far.
    pub fn take_events(&mut self) -> Vec<TermEvent> { self.events.try_iter().collect() }
    pub fn size(&self) -> GridSize { self.size }
    /// Resizes, reflowing text; false when nothing changed.
    pub fn resize(&mut self, size: GridSize) -> bool {
        if size == self.size { return false }
        if (size.cols, size.rows) != (self.size.cols, self.size.rows) { self.term.resize(dimensions(size)) }
        self.size = size;
        true
    }
    fn point(&self, cell: ViewportCell) -> Point {
        let (row, col) = (cell.row.min(self.term.screen_lines().saturating_sub(1)), cell.col.min(self.term.columns().saturating_sub(1)));
        viewport_to_point(self.term.grid().display_offset(), Point::new(row, Column(col)))
    }
    pub fn select_start(&mut self, kind: SelectionType, cell: ViewportCell, side: Side) { self.term.selection = Some(Selection::new(kind, self.point(cell), side)) }
    pub fn select_update(&mut self, cell: ViewportCell, side: Side) {
        let point = self.point(cell);
        if let Some(s) = self.term.selection.as_mut() { s.update(point, side) }
    }
    pub fn selection_text(&self) -> Option<String> { self.term.selection_to_string().filter(|t| !t.is_empty()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(u64);

/// Where a terminal runs: a local program, or the login shell on a host the SSH layer knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target { Local(LocalShell), Remote { host: String } }
impl Target {
    fn title(&self) -> String {
        match self {
            Target::Local(s) => s.cwd.file_name().map_or_else(|| s.cwd.display().to_string(), |n| n.to_string_lossy().into_owned()),
            Target::Remote { host } => host.clone(),
        }
    }
}

/// `Failed`: opening or driving the PTY failed; the screen stays for reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status { Connecting, Running, Failed(String) }

/// The app sends [`Message::NewTab`], [`Message::Select`] and [`Message::Close`]; the rest come from the tab's widgets and tasks.
#[derive(Debug, Clone)]
pub enum Message {
    NewTab,
    Select(TabId),
    Close(TabId),
    Canvas(TabId, CanvasEvent),
    Paste(TabId, Option<String>),
    /// The opened channel, moved out of the cloneable message exactly once.
    Opened(TabId, Arc<Mutex<Option<PtyChannel>>>),
    /// Program output, or why opening, reading or writing failed; the write side reports `Closed` once its tab is gone.
    Output(TabId, Result<ShellRead, String>),
}

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Input { Bytes(Bytes), Resize(GridSize) }

/// A sub tab. Dropping `input` ends the write loop, which hangs up; `pending` is the input queued before the channel opened;
/// `_reader` aborts the read loop when the tab is dropped.
struct Tab {
    id: TabId, target: Target, title: String, status: Status, emulator: Emulator, cache: canvas::Cache, drawn_with: StdCell<Option<TermPalette>>,
    input: mpsc::UnboundedSender<Input>, pending: Option<mpsc::UnboundedReceiver<Input>>, _reader: Option<Handle>,
}
impl Tab {
    /// Input is dropped only after the write loop ended, when it has nowhere to go.
    fn send(&self, input: Input) { let _ = self.input.send(input); }
    /// Messages for this tab; a channel that arrives for a closed tab hangs up as it drops.
    fn update(&mut self, message: Message) -> Task<Message> {
        let id = self.id;
        match message {
            Message::Opened(_, channel) => {
                let (Some(PtyChannel { reader, writer }), Some(pending)) = (channel.locked().take(), self.pending.take()) else { return Task::none() };
                self.status = Status::Running;
                let (read, handle) = Task::run(read_stream(reader), move |o| Message::Output(id, o)).abortable();
                self._reader = Some(handle.abort_on_drop());
                return Task::batch([read, Task::perform(write_loop(writer, pending), move |r| Message::Output(id, r.map(|()| ShellRead::Closed { exit_status: None }).map_err(|e| e.to_string())))]);
            }
            Message::Output(_, Ok(ShellRead::Data(bytes))) => return self.output(&bytes),
            // The first failure is the one worth reading.
            Message::Output(_, Err(error)) if !matches!(self.status, Status::Failed(_)) => self.status = Status::Failed(error),
            Message::Canvas(_, event) => return self.canvas(event),
            Message::Paste(_, Some(text)) => {
                self.send(Input::Bytes(encode_paste(&text, *self.emulator.term.mode()).into()));
                self.emulator.term.scroll_display(Scroll::Bottom);
                self.cache.clear();
            }
            _ => {}
        }
        Task::none()
    }
    /// Feeds output and acts on what the program asked for: replies, titles, clipboard.
    fn output(&mut self, bytes: &[u8]) -> Task<Message> {
        self.emulator.advance(bytes);
        self.cache.clear();
        Task::batch(self.emulator.take_events().into_iter().filter_map(|event| {
            match event {
                TermEvent::PtyWrite(reply) => self.send(Input::Bytes(reply.into())),
                TermEvent::Title(title) => self.title = title,
                TermEvent::ResetTitle => self.title = self.target.title(),
                TermEvent::ClipboardStore(ClipboardType::Clipboard, t) => return Some(clipboard::write(t)),
                TermEvent::ClipboardStore(ClipboardType::Selection, t) => return Some(clipboard::write_primary(t)),
                TermEvent::TextAreaSizeRequest(format) => self.send(Input::Bytes(format(window_size(self.emulator.size())).into())),
                _ => {}
            }
            None
        }))
    }
    fn canvas(&mut self, event: CanvasEvent) -> Task<Message> {
        let (id, mode, emulator) = (self.id, *self.emulator.term.mode(), &mut self.emulator);
        match event {
            CanvasEvent::Key { key, modifiers, text } => match key_action(&key, modifiers, text.as_deref(), mode) {
                Some(KeyAction::Send(bytes)) => {
                    let _ = self.input.send(Input::Bytes(bytes));
                    emulator.term.scroll_display(Scroll::Bottom);
                }
                Some(KeyAction::Copy) => return emulator.selection_text().map_or_else(Task::none, clipboard::write),
                Some(KeyAction::Paste) => return clipboard::read().map(move |t| Message::Paste(id, t)),
                Some(KeyAction::Scroll(scroll)) => emulator.term.scroll_display(scroll),
                None => {}
            },
            // Full screen programs (less, vim) get arrow keys for the wheel.
            CanvasEvent::Scroll(lines) if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !mode.intersects(TermMode::MOUSE_MODE) => {
                let key = [0x1b, if mode.contains(TermMode::APP_CURSOR) { b'O' } else { b'[' }, if lines > 0 { b'A' } else { b'B' }];
                let _ = self.input.send(Input::Bytes(key.repeat(lines.unsigned_abs() as usize).into()));
            }
            CanvasEvent::Scroll(lines) => emulator.term.scroll_display(Scroll::Delta(lines)),
            CanvasEvent::SelectStart { cell, side, kind } => emulator.select_start(kind, cell, side),
            CanvasEvent::SelectUpdate { cell, side } => emulator.select_update(cell, side),
            CanvasEvent::SelectEnd => return emulator.selection_text().map_or_else(Task::none, clipboard::write_primary),
            CanvasEvent::Resized(_) => {}
        }
        self.cache.clear();
        Task::none()
    }
}

pub struct State { tabs: Vec<Tab>, active: Option<TabId>, next_id: u64, metrics: Metrics, grid: GridSize, new_tab: LocalShell, remote: Option<Arc<RemoteService>> }
impl State {
    /// An empty tab on local PTYs; `new_tab` is what the + button opens.
    pub fn new(metrics: Metrics, new_tab: LocalShell) -> Self {
        Self { tabs: Vec::new(), active: None, next_id: 1, metrics, grid: GridSize::default(), new_tab, remote: None }
    }
    /// Opens remote targets through `remote`'s SSH shells.
    pub fn with_remote(self, remote: Arc<RemoteService>) -> Self { Self { remote: Some(remote), ..self } }
    pub fn set_new_tab(&mut self, shell: LocalShell) { self.new_tab = shell }
    /// Opens a terminal on `target` in a new sub tab and shows it.
    pub fn open(&mut self, target: Target) -> (TabId, Task<Message>) {
        let id = TabId(self.next_id);
        self.next_id += 1;
        let (input, pending) = mpsc::unbounded_channel();
        let open = crate::terminal::open(target.clone(), self.grid, self.remote.clone());
        let tab = Tab { id, title: target.title(), target, status: Status::Connecting, emulator: Emulator::new(self.grid), cache: canvas::Cache::new(), drawn_with: StdCell::new(None), input, pending: Some(pending), _reader: None };
        self.tabs.push(tab);
        self.active = Some(id);
        (id, Task::perform(open, move |r| match r {
            Ok(channel) => Message::Opened(id, Arc::new(Mutex::new(Some(channel)))),
            Err(e) => Message::Output(id, Err(e.to_string())),
        }))
    }
    pub fn tabs(&self) -> impl Iterator<Item = TabId> + '_ { self.tabs.iter().map(|t| t.id) }
    pub fn is_empty(&self) -> bool { self.tabs.is_empty() }
    pub fn target(&self, id: TabId) -> Option<&Target> { self.tab(id).map(|t| &t.target) }
    fn tab(&self, id: TabId) -> Option<&Tab> { self.tabs.iter().find(|t| t.id == id) }
    fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> { self.tabs.iter_mut().find(|t| t.id == id) }
    /// Shows a sub tab, bringing its grid to the pane's size.
    fn show(&mut self, id: TabId) {
        let grid = self.grid;
        let Some(tab) = self.tab_mut(id) else { return };
        if tab.emulator.resize(grid) {
            tab.send(Input::Resize(grid));
            tab.cache.clear();
        }
        self.active = Some(id);
    }
    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::NewTab => return self.open(Target::Local(self.new_tab.clone())).1,
            Message::Select(id) => self.show(id),
            Message::Canvas(id, CanvasEvent::Resized(grid)) => {
                self.grid = grid;
                self.show(id);
            }
            // Dropping the tab hangs up its program; its neighbour becomes active.
            Message::Close(id) | Message::Output(id, Ok(ShellRead::Closed { .. })) => {
                let Some(index) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
                self.tabs.remove(index);
                if self.active == Some(id) {
                    self.active = self.tabs.get(index).or(self.tabs.last()).map(|t| t.id);
                    if let Some(next) = self.active { self.show(next) }
                }
            }
            Message::Canvas(id, _) | Message::Paste(id, _) | Message::Opened(id, _) | Message::Output(id, _) => {
                return self.tab_mut(id).map_or_else(Task::none, |tab| tab.update(message));
            }
        }
        Task::none()
    }
    pub fn view(&self) -> Element<'_, Message> {
        let pad = [sp(Sp::Xs), sp(Sp::S)];
        let ghost = |icon, on| button(tinted(icon, T::Caption, Tone::Muted)).padding(sp(Sp::Xs)).style(kit::button(ButtonKind::Ghost)).on_press(on);
        let tabs = self.tabs.iter().map(|tab| {
            let title = container(label(tab.title.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None)).max_width(width(LayoutRole::LabelColumn)).clip(true);
            let style = kit::button(ButtonKind::Tab { active: self.active == Some(tab.id) });
            button(row![title, ghost(Icon::X, Message::Close(tab.id))].spacing(sp(Sp::Xs)).align_y(iced::Center)).padding(pad).style(style).on_press(Message::Select(tab.id)).into()
        });
        let bar = row(tabs).push(ghost(Icon::Plus, Message::NewTab)).spacing(sp(Sp::Xs)).align_y(iced::Center);
        let body: Element<'_, Message> = match self.active.and_then(|id| self.tab(id)) {
            None => {
                let open = button(label(format!("Open a terminal in {}", Target::Local(self.new_tab.clone()).title()), T::Label, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(ButtonKind::Secondary));
                center(column![label("No terminal open", T::Label, Tone::Muted), open.on_press(Message::NewTab)].spacing(sp(Sp::S)).align_x(iced::Center)).into()
            }
            Some(tab) => {
                let screen = canvas(TerminalCanvas { tab: tab.id, emulator: &tab.emulator, cache: &tab.cache, drawn_with: &tab.drawn_with, metrics: self.metrics }).width(Fill).height(Fill);
                let line = match &tab.status {
                    Status::Running => None,
                    Status::Connecting => Some((format!("Connecting to {}…", tab.title), Tone::Muted)),
                    Status::Failed(error) => Some((error.clone(), Tone::Danger)),
                };
                column![screen].push(line.map(|(s, tone)| container(label(s, T::Caption, tone)).padding(pad))).into()
            }
        };
        container(column![container(bar).padding(pad).width(Fill), rule::horizontal(1).style(kit::rule), container(body).padding(pad)]).width(Fill).height(Fill).into()
    }
}

/// Reads until the program ends or the channel fails.
fn read_stream(reader: Reader) -> impl futures::Stream<Item = Result<ShellRead, String>> + Send {
    futures::stream::unfold(Some(reader), |reader| async move {
        let mut reader = reader?;
        let read = reader.read().await.map_err(|e| e.to_string());
        let more = matches!(read, Ok(ShellRead::Data(_)));
        Some((read, more.then_some(reader)))
    })
}

/// Forwards input until the tab drops its sender, then hangs up.
async fn write_loop(mut writer: Writer, mut input: mpsc::UnboundedReceiver<Input>) -> Result<()> {
    while let Some(item) = input.recv().await {
        match item { Input::Bytes(b) => writer.write(b).await?, Input::Resize(s) => writer.resize(s).await? }
    }
    writer.close().await
}

#[derive(Debug, Clone)]
pub enum KeyAction { Send(Bytes), Copy, Paste, Scroll(Scroll) }

/// A named key: fixed bytes (plain, Ctrl), `ESC [ x` (`ESC O x` in app cursor mode), `ESC O x` or `ESC [ n ~`; modifiers add `;m`.
enum Seq { Text(&'static [u8], &'static [u8]), Cursor(u8), Ss3(u8), Tilde(u8) }

const NAMED: &[(Named, Seq)] = {
    use {Named::*, Seq::*};
    &[
        (Enter, Text(b"\r", b"\r")), (Backspace, Text(b"\x7f", b"\x08")), (Named::Tab, Text(b"\t", b"\t")), (Escape, Text(b"\x1b", b"\x1b")), (Space, Text(b" ", b"\0")),
        (ArrowUp, Cursor(b'A')), (ArrowDown, Cursor(b'B')), (ArrowRight, Cursor(b'C')), (ArrowLeft, Cursor(b'D')), (Home, Cursor(b'H')), (End, Cursor(b'F')),
        (F1, Ss3(b'P')), (F2, Ss3(b'Q')), (F3, Ss3(b'R')), (F4, Ss3(b'S')),
        (Insert, Tilde(2)), (Delete, Tilde(3)), (PageUp, Tilde(5)), (PageDown, Tilde(6)), (F5, Tilde(15)), (F6, Tilde(17)), (F7, Tilde(18)), (F8, Tilde(19)),
        (F9, Tilde(20)), (F10, Tilde(21)), (F11, Tilde(23)), (F12, Tilde(24)),
    ]
};

/// Shift plus these keys act on the pane: paste and the scrollback.
const SHIFTED: &[(Named, KeyAction)] = {
    use KeyAction::Scroll as S;
    &[(Named::Insert, KeyAction::Paste), (Named::PageUp, S(Scroll::PageUp)), (Named::PageDown, S(Scroll::PageDown)), (Named::Home, S(Scroll::Top)), (Named::End, S(Scroll::Bottom))]
};

/// Ctrl plus these characters send the byte; Ctrl plus a letter sends its alphabet index.
const CONTROL: &[(&str, u8)] = &[("@ 2", 0), ("[3", 0x1b), ("\\4", 0x1c), ("]5", 0x1d), ("^6", 0x1e), ("_-7", 0x1f), ("?8", 0x7f)];

/// Pane shortcuts first (Ctrl+Shift+C/V or Cmd+C/V, then [`SHIFTED`]), else the bytes for the program; `text` is what the key typed.
pub fn key_action(key: &Key, m: Modifiers, text: Option<&str>, mode: TermMode) -> Option<KeyAction> {
    let clip = if cfg!(target_os = "macos") { m.logo() && !m.control() } else { m.control() && m.shift() && !m.alt() };
    match key {
        Key::Character(c) if clip && c.eq_ignore_ascii_case("c") => return Some(KeyAction::Copy),
        Key::Character(c) if clip && c.eq_ignore_ascii_case("v") => return Some(KeyAction::Paste),
        Key::Named(n) if m.shift() && !m.control() && !m.alt() && let Some((_, action)) = SHIFTED.iter().find(|(k, _)| k == n) => return Some(action.clone()),
        _ => {}
    }
    let text = text.filter(|t| !t.is_empty());
    // The xterm modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let param = 1 + u8::from(m.shift()) + 2 * u8::from(m.alt()) + 4 * u8::from(m.control());
    let letter = |ss3: bool, x: u8| if param == 1 { Bytes::from(vec![0x1b, if ss3 { b'O' } else { b'[' }, x]) } else { Bytes::from(format!("\x1b[1;{param}{}", x as char)) };
    let alt = |b: Bytes| if m.alt() { Bytes::from([&b"\x1b"[..], &b].concat()) } else { b };
    let bytes = match key {
        Key::Named(Named::Tab) if m.shift() => Bytes::from_static(b"\x1b[Z"),
        Key::Named(named) => match NAMED.iter().find(|(k, _)| k == named)?.1 {
            Seq::Text(plain, ctrl) => alt(Bytes::from_static(if m.control() { ctrl } else { plain })),
            Seq::Cursor(x) => letter(mode.contains(TermMode::APP_CURSOR), x),
            Seq::Ss3(x) => letter(true, x),
            Seq::Tilde(n) => Bytes::from(if param == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{param}~") }),
        },
        Key::Character(c) => {
            let control = match c.to_ascii_lowercase().as_bytes() {
                [b @ b'a'..=b'z'] => Some(b - b'a' + 1),
                [b] => CONTROL.iter().find(|(keys, _)| keys.as_bytes().contains(b)).map(|&(_, byte)| byte),
                _ => None,
            };
            alt(control.filter(|_| m.control()).map_or_else(|| Bytes::from(text.unwrap_or(c.as_str()).to_owned()), |b| Bytes::from(vec![b])))
        }
        Key::Unidentified => alt(Bytes::from(text?.to_owned())),
    };
    Some(KeyAction::Send(bytes))
}

/// Pasted text: bracketed (`ESC [ 200 ~`..`ESC [ 201 ~`, escapes removed) when the mode is on, else with line feeds as Enter's CRs.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        return [b"\x1b[200~".to_vec(), text.bytes().filter(|&b| b != 0x1b).collect(), b"\x1b[201~".to_vec()].concat();
    }
    text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

#[cfg(test)]
#[test]
fn keys_encode_per_xterm() {
    let (none, app, no, ctrl, shift) = (TermMode::empty(), TermMode::APP_CURSOR, Modifiers::empty(), Modifiers::CTRL, Modifiers::SHIFT);
    let clip = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL | Modifiers::SHIFT };
    let (ch, named, send) = (|c: &str| Key::Character(c.into()), Key::Named, |b: &[u8]| KeyAction::Send(Bytes::copy_from_slice(b)));
    let cases = [
        (ch("c"), ctrl, None, none, send(&[0x03])),
        (ch("["), ctrl, None, none, send(&[0x1b])),
        (ch("b"), Modifiers::ALT, Some("b"), none, send(b"\x1bb")),
        (ch("é"), no, Some("é"), none, send("é".as_bytes())),
        (named(Named::Backspace), no, None, none, send(b"\x7f")),
        (named(Named::Tab), shift, None, none, send(b"\x1b[Z")),
        (named(Named::ArrowUp), no, None, app, send(b"\x1bOA")),
        (named(Named::ArrowUp), ctrl, None, app, send(b"\x1b[1;5A")),
        (named(Named::F5), shift, None, none, send(b"\x1b[15;2~")),
        (ch("C"), clip, None, none, KeyAction::Copy),
        (named(Named::PageUp), shift, None, none, KeyAction::Scroll(Scroll::PageUp)),
    ];
    for (key, m, text, mode, want) in cases { assert_eq!(format!("{:?}", key_action(&key, m, text, mode)), format!("{:?}", Some(want)), "{key:?} {m:?}") }
}

#[cfg(test)]
mod tests;
