//! The Terminal and Remote shell tabs: sub tabs, each an `alacritty_terminal` emulator on a PTY (a local login shell
//! or a Remote host's shell), with key presses and pastes encoded as xterm does.

mod canvas;
mod pty;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::selection::Selection;
use alacritty_terminal::term::{ClipboardType, Config, Term, TermMode, test::TermSize, viewport_to_point};
use alacritty_terminal::vte::ansi::Processor;
use bytes::Bytes;
use iced::keyboard::{Key, Modifiers, key::Named};
use iced::widget::{button, center, column, container, row, rule, text};
use iced::{Element, Fill, Font, Subscription, Task, clipboard};
use loa_remote::ShellRead;
use loa_util::LockExt;
use tokio::sync::mpsc;

use self::canvas::{CanvasEvent, Metrics, TermPalette};
use self::pty::{GridSize, PtyChannel};
use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size, width};
use crate::kit::widgets::label;

const TAB: &str = "terminal";
pub const SHELL_TAB: &str = "remote-shell";
pub struct Listener(std::sync::mpsc::Sender<TermEvent>);
impl EventListener for Listener { fn send_event(&self, event: TermEvent) { let _ = self.0.send(event); } }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportCell { pub col: usize, pub row: usize }
/// Where a terminal runs: the login shell in a folder, or on a host the SSH layer knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target { Local(PathBuf), Remote(String) }
impl Target {
    fn title(&self) -> String {
        match self {
            Target::Local(cwd) => cwd.file_name().map_or_else(|| cwd.display().to_string(), |n| n.to_string_lossy().into_owned()),
            Target::Remote(host) => host.clone(),
        }
    }
}

/// `Failed`: opening or driving the PTY failed; the screen stays for reading.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status { Connecting, Running, Failed(String) }

#[derive(Debug, Clone)]
pub enum Msg {
    /// A local shell in the current folder, in the Terminal tab or (`true`) the Remote shell tab.
    NewTab(bool),
    Select(u64),
    Close(u64),
    Canvas(u64, CanvasEvent),
    Paste(u64, Option<String>),
    /// The opened channel, moved out of the cloneable message exactly once.
    Opened(u64, Arc<Mutex<Option<PtyChannel>>>),
    /// Program output, or why opening, reading or writing failed; the write side reports `Closed` once its tab is gone.
    Output(u64, Result<ShellRead, String>),
}

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Input { Bytes(Bytes), Resize(GridSize) }
/// A sub tab. Dropping `input` ends the write loop, which hangs up; `pending` is the input queued before the channel
/// opened; `_reader` aborts the read loop when the tab is dropped.
pub struct Tab {
    id: u64, target: Target, title: String, status: Status,
    term: Term<Listener>, parser: Processor, events: std::sync::mpsc::Receiver<TermEvent>, size: GridSize,
    cache: iced::widget::canvas::Cache, drawn_with: Cell<Option<TermPalette>>,
    input: mpsc::UnboundedSender<Input>, pending: Option<mpsc::UnboundedReceiver<Input>>, _reader: Option<iced::task::Handle>,
}

fn dimensions(s: GridSize) -> TermSize { TermSize::new(usize::from(s.cols.max(2)), usize::from(s.rows.max(1))) }

impl Tab {
    fn send(&self, input: Input) { let _ = self.input.send(input); }
    /// Resizes, reflowing text; false when nothing changed.
    fn resize(&mut self, size: GridSize) -> bool {
        if size == self.size { return false }
        if (size.cols, size.rows) != (self.size.cols, self.size.rows) { self.term.resize(dimensions(size)) }
        self.size = size;
        true
    }
    fn point(&self, cell: ViewportCell) -> Point {
        let (row, col) = (cell.row.min(self.term.screen_lines().saturating_sub(1)), cell.col.min(self.term.columns().saturating_sub(1)));
        viewport_to_point(self.term.grid().display_offset(), Point::new(row, Column(col)))
    }
    fn selection_text(&self) -> Option<String> { self.term.selection_to_string().filter(|t| !t.is_empty()) }

    fn update(&mut self, msg: Msg) -> Task<Message> {
        let id = self.id;
        match msg {
            Msg::Opened(_, channel) => {
                let (Some(PtyChannel { reader, writer }), Some(pending)) = (channel.locked().take(), self.pending.take()) else { return Task::none() };
                self.status = Status::Running;
                let (read, handle) = Task::run(pty::read_stream(reader), move |o| Message::Terminal(Msg::Output(id, o))).abortable();
                self._reader = Some(handle.abort_on_drop());
                let closed = move |r: loa_util::error::Result<()>| Message::Terminal(Msg::Output(id, r.map(|()| ShellRead::Closed { exit_status: None }).map_err(|e| e.to_string())));
                return Task::batch([read, Task::perform(write_loop(writer, pending), closed)]);
            }
            Msg::Output(_, Ok(ShellRead::Data(bytes))) => return self.output(&bytes),
            // The first failure is the one worth reading.
            Msg::Output(_, Err(error)) if !matches!(self.status, Status::Failed(_)) => self.status = Status::Failed(error),
            Msg::Canvas(_, event) => return self.canvas(event),
            Msg::Paste(_, Some(text)) => {
                self.send(Input::Bytes(encode_paste(&text, *self.term.mode()).into()));
                self.term.scroll_display(Scroll::Bottom);
                self.cache.clear();
            }
            _ => {}
        }
        Task::none()
    }

    /// Feeds output and acts on what the program asked for: replies, titles, clipboard.
    fn output(&mut self, bytes: &[u8]) -> Task<Message> {
        self.parser.advance(&mut self.term, bytes);
        self.cache.clear();
        let events: Vec<TermEvent> = self.events.try_iter().collect();
        Task::batch(events.into_iter().filter_map(|event| {
            match event {
                TermEvent::PtyWrite(reply) => self.send(Input::Bytes(reply.into())),
                TermEvent::Title(title) => self.title = title,
                TermEvent::ResetTitle => self.title = self.target.title(),
                TermEvent::ClipboardStore(ClipboardType::Clipboard, t) => return Some(clipboard::write(t)),
                TermEvent::ClipboardStore(ClipboardType::Selection, t) => return Some(clipboard::write_primary(t)),
                TermEvent::TextAreaSizeRequest(format) => {
                    let s = self.size;
                    self.send(Input::Bytes(format(WindowSize { num_lines: s.rows, num_cols: s.cols, cell_width: s.cell_width, cell_height: s.cell_height }).into()));
                }
                _ => {}
            }
            None
        }))
    }

    fn canvas(&mut self, event: CanvasEvent) -> Task<Message> {
        let (id, mode) = (self.id, *self.term.mode());
        match event {
            CanvasEvent::Key { key, modifiers, text } => match key_action(&key, modifiers, text.as_deref(), mode) {
                Some(KeyAction::Send(bytes)) => {
                    self.send(Input::Bytes(bytes));
                    self.term.scroll_display(Scroll::Bottom);
                }
                Some(KeyAction::Copy) => return self.selection_text().map_or_else(Task::none, clipboard::write),
                Some(KeyAction::Paste) => return clipboard::read().map(move |t| Message::Terminal(Msg::Paste(id, t))),
                Some(KeyAction::Scroll(scroll)) => self.term.scroll_display(scroll),
                None => {}
            },
            // Full screen programs (less, vim) get arrow keys for the wheel.
            CanvasEvent::Scroll(lines) if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !mode.intersects(TermMode::MOUSE_MODE) => {
                let key = [0x1b, if mode.contains(TermMode::APP_CURSOR) { b'O' } else { b'[' }, if lines > 0 { b'A' } else { b'B' }];
                self.send(Input::Bytes(key.repeat(lines.unsigned_abs() as usize).into()));
            }
            CanvasEvent::Scroll(lines) => self.term.scroll_display(Scroll::Delta(lines)),
            CanvasEvent::SelectStart { cell, side, kind } => self.term.selection = Some(Selection::new(kind, self.point(cell), side)),
            CanvasEvent::SelectUpdate { cell, side } => {
                let point = self.point(cell);
                if let Some(s) = self.term.selection.as_mut() { s.update(point, side) }
            }
            CanvasEvent::SelectEnd => return self.selection_text().map_or_else(Task::none, clipboard::write_primary),
            CanvasEvent::Resized(_) => {}
        }
        self.cache.clear();
        Task::none()
    }
}

pub struct Pane { tabs: Vec<Tab>, active: Option<u64>, grid: GridSize, metrics: Metrics }

impl Pane {
    fn new(role: T) -> Self { Self { tabs: Vec::new(), active: None, grid: GridSize::default(), metrics: Metrics::measure(Font::MONOSPACE, text_size(role)) } }
    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> { self.tabs.iter_mut().find(|t| t.id == id) }
    fn show(&mut self, id: u64) {
        let grid = self.grid;
        let Some(tab) = self.tab_mut(id) else { return };
        if tab.resize(grid) {
            tab.send(Input::Resize(grid));
            tab.cache.clear();
        }
        self.active = Some(id);
    }
}

pub struct State { local: Pane, remote: Pane, next: u64, cwd: PathBuf }
impl Default for State { fn default() -> Self { Self { local: Pane::new(T::Label), remote: Pane::new(T::Mono), next: 1, cwd: PathBuf::new() } } }
pub const COMMANDS: &[Command] = &[];

pub fn boot(app: &mut App) -> Task<Message> {
    app.terminal.cwd = app.cwd().clone();
    Task::none()
}

/// Opens a terminal on `target` in a new sub tab of the Terminal tab (or the Remote shell tab) and shows it.
fn open(app: &mut App, remote: bool, target: Target) -> Task<Message> {
    let service = app.tools.remote_service();
    let state = &mut app.terminal;
    let id = state.next;
    state.next += 1;
    let pane = if remote { &mut state.remote } else { &mut state.local };
    let (input, pending) = mpsc::unbounded_channel();
    let (sender, events) = std::sync::mpsc::channel();
    let term = Term::new(Config { scrolling_history: 10_000, ..Config::default() }, &dimensions(pane.grid), Listener(sender));
    let opening = pty::open(target.clone(), pane.grid, service);
    pane.tabs.push(Tab {
        id, title: target.title(), target, status: Status::Connecting, term, parser: Processor::new(), events, size: pane.grid,
        cache: iced::widget::canvas::Cache::new(), drawn_with: Cell::new(None), input, pending: Some(pending), _reader: None,
    });
    pane.active = Some(id);
    Task::perform(opening, move |r| Message::Terminal(match r {
        Ok(channel) => Msg::Opened(id, Arc::new(Mutex::new(Some(channel)))),
        Err(e) => Msg::Output(id, Err(e.to_string())),
    }))
}

pub fn open_remote(app: &mut App, host: String) -> Task<Message> {
    let shown = crate::shell::open_tab(app, SHELL_TAB);
    Task::batch([shown, open(app, true, Target::Remote(host))])
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let id = match &msg {
        Msg::NewTab(remote) => {
            let cwd = app.terminal.cwd.clone();
            return open(app, *remote, Target::Local(cwd));
        }
        Msg::Select(id) | Msg::Close(id) | Msg::Canvas(id, _) | Msg::Paste(id, _) | Msg::Opened(id, _) | Msg::Output(id, _) => *id,
    };
    let state = &mut app.terminal;
    let pane = if state.local.tabs.iter().any(|t| t.id == id) { &mut state.local } else { &mut state.remote };
    match msg {
        Msg::Select(id) => pane.show(id),
        Msg::Canvas(id, CanvasEvent::Resized(grid)) => {
            pane.grid = grid;
            pane.show(id);
        }
        // Dropping the tab hangs up its program; its neighbour becomes active.
        Msg::Close(id) | Msg::Output(id, Ok(ShellRead::Closed { .. })) => {
            let Some(index) = pane.tabs.iter().position(|t| t.id == id) else { return Task::none() };
            pane.tabs.remove(index);
            if pane.active == Some(id) {
                pane.active = pane.tabs.get(index).or(pane.tabs.last()).map(|t| t.id);
                if let Some(next) = pane.active { pane.show(next) }
            }
        }
        msg => return pane.tab_mut(id).map_or_else(Task::none, |tab| tab.update(msg)),
    }
    Task::none()
}

pub fn subscription(_app: &App) -> Subscription<Message> { Subscription::none() }

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    match id {
        TAB => Some(view(&app.terminal.local, &app.terminal.cwd, false)),
        SHELL_TAB => Some(view(&app.terminal.remote, &app.terminal.cwd, true)),
        _ => None,
    }
}

fn view<'a>(pane: &'a Pane, cwd: &Path, remote: bool) -> Element<'a, Message> {
    let pad = [sp(Sp::Xs), sp(Sp::S)];
    let ghost = |icon, on| button(tinted(icon, T::Caption, Tone::Muted)).padding(sp(Sp::Xs)).style(kit::button(ButtonKind::Ghost)).on_press(Message::Terminal(on));
    let tabs = pane.tabs.iter().map(|tab| {
        let title = container(label(tab.title.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None)).max_width(width(LayoutRole::LabelColumn)).clip(true);
        let style = kit::button(ButtonKind::Tab { active: pane.active == Some(tab.id) });
        button(row![title, ghost(Icon::X, Msg::Close(tab.id))].spacing(sp(Sp::Xs)).align_y(iced::Center)).padding(pad).style(style).on_press(Message::Terminal(Msg::Select(tab.id))).into()
    });
    let bar = row(tabs).push(ghost(Icon::Plus, Msg::NewTab(remote))).spacing(sp(Sp::Xs)).align_y(iced::Center);
    let body: Element<'a, Message> = match pane.active.and_then(|id| pane.tabs.iter().find(|t| t.id == id)) {
        None => {
            let open = button(label(format!("Open a terminal in {}", Target::Local(cwd.to_path_buf()).title()), T::Label, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(ButtonKind::Secondary));
            center(column![label("No terminal open", T::Label, Tone::Muted), open.on_press(Message::Terminal(Msg::NewTab(remote)))].spacing(sp(Sp::S)).align_x(iced::Center)).into()
        }
        Some(tab) => {
            let screen = iced::widget::canvas(canvas::TerminalCanvas { tab, metrics: pane.metrics }).width(Fill).height(Fill);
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

/// New terminals open in `cwd`; an open one there is selected, else one opens when any is open.
pub fn follow(app: &mut App, cwd: PathBuf) -> Task<Message> {
    app.terminal.cwd = cwd.clone();
    let pane = &app.terminal.local;
    if pane.tabs.is_empty() { return Task::none(); }
    match pane.tabs.iter().find(|t| t.target == Target::Local(cwd.clone())).map(|t| t.id) {
        Some(id) => update(app, Msg::Select(id)),
        None => open(app, false, Target::Local(cwd)),
    }
}

async fn write_loop(mut writer: pty::Writer, mut input: mpsc::UnboundedReceiver<Input>) -> loa_util::error::Result<()> {
    while let Some(item) = input.recv().await { match item { Input::Bytes(b) => writer.write(b).await?, Input::Resize(s) => writer.resize(s).await? } }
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
    if mode.contains(TermMode::BRACKETED_PASTE) { return [b"\x1b[200~".to_vec(), text.bytes().filter(|&b| b != 0x1b).collect(), b"\x1b[201~".to_vec()].concat(); }
    text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn pastes_are_bracketed_or_carriage_returns() {
        for (text, mode, want) in [("a\nb\r\nc", TermMode::empty(), &b"a\rb\rc"[..]), ("make\x1b\ntest", TermMode::BRACKETED_PASTE, b"\x1b[200~make\ntest\x1b[201~")] {
            assert_eq!(encode_paste(text, mode), want);
        }
    }
}
