mod canvas;
mod pty;

#[cfg(target_os = "linux")]
pub use self::pty::{PTY_BOOTSTRAP_FLAG, terminal_bootstrap};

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
use iced::{Element, Fill, Task, clipboard};
use omgui_remote::ShellRead;
use omgui_util::LockExt;
use tokio::sync::mpsc;

use self::canvas::{CanvasEvent, Metrics, TermPalette};
use self::pty::{GridSize, PtyChannel};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self as kit, ButtonKind, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, generation, sp, text_size, tokens, width};
use omgui_ui_kit::widgets::label;

const TAB: &str = "terminal";
pub const SHELL_TAB: &str = "remote-shell";
pub struct Listener(std::sync::mpsc::Sender<TermEvent>);
impl EventListener for Listener { fn send_event(&self, event: TermEvent) { let _ = self.0.send(event); } }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportCell { pub col: usize, pub row: usize }
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target { Local(PathBuf), Remote(String) }
impl Target {
    fn title(&self) -> String {
        match self {
            Target::Local(cwd) => local_title(cwd),
            Target::Remote(host) => host.clone(),
        }
    }
}

fn local_title(cwd: &Path) -> String {
    cwd.file_name().map_or_else(|| cwd.display().to_string(), |name| name.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status { Connecting, Running, Failed(String) }

#[derive(Debug, Clone)]
pub enum Msg {
    NewTab(bool),
    Select(u64),
    Close(u64),
    Canvas(u64, CanvasEvent),
    Paste(u64, Option<String>),
    Opened(u64, Arc<Mutex<Option<PtyChannel>>>),
    Output(u64, Result<ShellRead, String>),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[cfg_attr(test, derive(Debug, PartialEq))]
enum Input { Bytes(Bytes), Resize(GridSize) }
pub struct Tab {
    id: u64, target: Target, title: String, status: Status,
    term: Term<Listener>, parser: Processor, events: std::sync::mpsc::Receiver<TermEvent>, size: GridSize,
    cache: iced::widget::canvas::Cache, drawn_with: Cell<Option<TermPalette>>,
    input: mpsc::UnboundedSender<Input>, pending: Option<mpsc::UnboundedReceiver<Input>>, _reader: Option<iced::task::Handle>,
    _writer: Option<iced::task::Handle>,
}

fn dimensions(s: GridSize) -> TermSize { TermSize::new(usize::from(s.cols.max(2)), usize::from(s.rows.max(1))) }

impl Tab {
    fn send(&self, input: Input) { let _ = self.input.send(input); }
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
                let (read, handle) = Task::run(pty::read_stream(reader), move |o| Message::from(Msg::Output(id, o))).abortable();
                self._reader = Some(handle.abort_on_drop());
                let closed = move |r: omgui_util::error::Result<()>| Message::from(Msg::Output(id, r.map(|()| ShellRead::Closed { exit_status: None }).map_err(|e| e.to_string())));
                let write = Task::perform(write_loop(writer, pending), closed);
                if cfg!(target_os = "linux") && matches!(self.target, Target::Local(_)) {
                    let (write, handle) = write.abortable();
                    self._writer = Some(handle.abort_on_drop());
                    return Task::batch([read, write]);
                }
                return Task::batch([read, write]);
            }
            Msg::Output(_, Ok(ShellRead::Data(bytes))) => return self.output(&bytes),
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
                Some(KeyAction::Paste) => return clipboard::read().map(move |t| Message::from(Msg::Paste(id, t))),
                Some(KeyAction::Scroll(scroll)) => self.term.scroll_display(scroll),
                None => {}
            },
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

pub struct Pane { tabs: Vec<Tab>, active: Option<u64>, grid: GridSize, metrics: Metrics, generation: u64 }

impl Pane {
    fn new(role: T) -> Self {
        Self { tabs: Vec::new(), active: None, grid: GridSize::default(), metrics: Metrics::measure(tokens().font(T::Mono), text_size(role)), generation: generation() }
    }
    fn refresh_metrics(&mut self, role: T) {
        let g = generation();
        if self.generation != g {
            self.generation = g;
            self.metrics = Metrics::measure(tokens().font(T::Mono), text_size(role));
            for tab in &mut self.tabs { tab.cache.clear() }
        }
    }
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

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn terminal(&self) -> &State;
    fn terminal_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn terminal(&self) -> &State { self.state() }
    fn terminal_mut(&mut self) -> &mut State { self.state_mut() }
}

impl Default for State { fn default() -> Self { Self { local: Pane::new(T::Label), remote: Pane::new(T::Mono), next: 1, cwd: PathBuf::new() } } }

pub fn boot(app: &mut App) -> Task<Message> {
    app.terminal_mut().cwd = app.shell.workspace.cwd.clone();
    Task::none()
}

fn open(app: &mut App, remote: bool, target: Target) -> Task<Message> {
    let service = omgui_ui_session::hooks::remote_service(app);
    let state = app.terminal_mut();
    if remote { state.remote.refresh_metrics(T::Mono) } else { state.local.refresh_metrics(T::Label) }
    let id = state.next;
    state.next += 1;
    let pane = if remote { &mut state.remote } else { &mut state.local };
    let (input, pending) = mpsc::unbounded_channel();
    let (sender, events) = std::sync::mpsc::channel();
    let term = Term::new(Config { scrolling_history: 10_000, ..Config::default() }, &dimensions(pane.grid), Listener(sender));
    let opening = pty::open(id, target.clone(), pane.grid, service);
    pane.tabs.push(Tab {
        id, title: target.title(), target, status: Status::Connecting, term, parser: Processor::new(), events, size: pane.grid,
        cache: iced::widget::canvas::Cache::new(), drawn_with: Cell::new(None), input, pending: Some(pending), _reader: None, _writer: None,
    });
    pane.active = Some(id);
    Task::perform(opening, move |r| Message::from(match r {
        Ok(channel) => Msg::Opened(id, Arc::new(Mutex::new(Some(channel)))),
        Err(e) => Msg::Output(id, Err(e.to_string())),
    }))
}

pub fn open_remote(app: &mut App, host: String) -> Task<Message> {
    let shown = omgui_ui_core::shell::open_tab(app, SHELL_TAB);
    Task::batch([shown, open(app, true, Target::Remote(host))])
}

pub fn interrupt(app: &mut App, id: u64) {
    let state = app.terminal_mut();
    let tab = state.local.tab_mut(id).or_else(|| state.remote.tab_mut(id));
    let Some(tab) = tab.filter(|tab| tab.status == Status::Running) else {
        app.notify("Can't interrupt: the terminal tab is no longer running.");
        return;
    };
    if tab.input.send(Input::Bytes(Bytes::from_static(b"\x03"))).is_err() {
        app.notify("Can't interrupt: the terminal input channel is closed.");
    }
}

/// Close Linux terminal tabs immediately; allow local PTYs time to exit before runtime shutdown.
pub fn close_for_quit(app: &mut App) -> impl Future<Output = ()> + use<> {
    let needs_grace = if cfg!(target_os = "linux") {
        let state = app.terminal_mut();
        let local = state.local.tabs.iter().chain(&state.remote.tabs).any(|tab| matches!(tab.target, Target::Local(_)));
        state.local.tabs.clear();
        state.local.active = None;
        state.remote.tabs.clear();
        state.remote.active = None;
        local
    } else {
        false
    };
    async move {
        if needs_grace { tokio::time::sleep(std::time::Duration::from_secs(1)).await; }
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let cwd = app.terminal().cwd.clone();
    {
        let state = app.terminal_mut();
        state.local.refresh_metrics(T::Label);
        state.remote.refresh_metrics(T::Mono);
    }
    let id = match &msg {
        Msg::NewTab(remote) => return open(app, *remote, Target::Local(cwd)),
        Msg::Select(id) | Msg::Close(id) | Msg::Canvas(id, _) | Msg::Paste(id, _) | Msg::Opened(id, _) | Msg::Output(id, _) => *id,
    };
    let state = app.terminal_mut();
    let pane = if state.local.tabs.iter().any(|t| t.id == id) { &mut state.local } else { &mut state.remote };
    match msg {
        Msg::Select(id) => pane.show(id),
        Msg::Canvas(id, CanvasEvent::Resized(grid)) => {
            pane.grid = grid;
            pane.show(id);
        }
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

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    match id {
        TAB => Some(view(&app.terminal().local, &app.terminal().cwd, false)),
        SHELL_TAB => Some(view(&app.terminal().remote, &app.terminal().cwd, true)),
        _ => None,
    }
}

fn view<'a>(pane: &'a Pane, cwd: &Path, remote: bool) -> Element<'a, Message> {
    let pad = [sp(Sp::Xs), sp(Sp::S)];
    let ghost = |icon, on| button(tinted(icon, T::Caption, Tone::Muted)).padding(sp(Sp::Xs)).style(kit::button(ButtonKind::Ghost)).on_press(Message::from(on));
    let tabs = pane.tabs.iter().map(|tab| {
        let title = container(label(tab.title.as_str(), T::Label, Tone::Normal).wrapping(text::Wrapping::None)).max_width(width(LayoutRole::LabelColumn)).clip(true);
        let style = kit::button(ButtonKind::Tab { active: pane.active == Some(tab.id) });
        button(row![title, ghost(Icon::X, Msg::Close(tab.id))].spacing(sp(Sp::Xs)).align_y(iced::Center)).padding(pad).style(style).on_press(Message::from(Msg::Select(tab.id))).into()
    });
    let bar = row(tabs).push(ghost(Icon::Plus, Msg::NewTab(remote))).spacing(sp(Sp::Xs)).align_y(iced::Center);
    let body: Element<'a, Message> = match pane.active.and_then(|id| pane.tabs.iter().find(|t| t.id == id)) {
        None => {
            let open = button(label(format!("Open a terminal in {}", Target::Local(cwd.to_path_buf()).title()), T::Label, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::button(ButtonKind::Secondary));
            center(column![label("No terminal open", T::Label, Tone::Muted), open.on_press(Message::from(Msg::NewTab(remote)))].spacing(sp(Sp::S)).align_x(iced::Center)).into()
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

pub fn follow(app: &mut App, cwd: PathBuf) -> Task<Message> {
    app.terminal_mut().cwd = cwd.clone();
    let pane = &app.terminal().local;
    if pane.tabs.is_empty() { return Task::none(); }
    match pane.tabs.iter().find(|t| t.target == Target::Local(cwd.clone())).map(|t| t.id) {
        Some(id) => update(app, Msg::Select(id)),
        None => open(app, false, Target::Local(cwd)),
    }
}

async fn write_loop(mut writer: pty::Writer, mut input: mpsc::UnboundedReceiver<Input>) -> omgui_util::error::Result<()> {
    while let Some(item) = input.recv().await { match item { Input::Bytes(b) => writer.write(b).await?, Input::Resize(s) => writer.resize(s).await? } }
    writer.close().await
}

#[derive(Debug, Clone)]
pub enum KeyAction { Send(Bytes), Copy, Paste, Scroll(Scroll) }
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

const SHIFTED: &[(Named, KeyAction)] = {
    use KeyAction::Scroll as S;
    &[(Named::Insert, KeyAction::Paste), (Named::PageUp, S(Scroll::PageUp)), (Named::PageDown, S(Scroll::PageDown)), (Named::Home, S(Scroll::Top)), (Named::End, S(Scroll::Bottom))]
};

const CONTROL: &[(&str, u8)] = &[("@ 2", 0), ("[3", 0x1b), ("\\4", 0x1c), ("]5", 0x1d), ("^6", 0x1e), ("_-7", 0x1f), ("?8", 0x7f)];
pub fn key_action(key: &Key, m: Modifiers, text: Option<&str>, mode: TermMode) -> Option<KeyAction> {
    let clip = if cfg!(target_os = "macos") { m.logo() && !m.control() } else { m.control() && m.shift() && !m.alt() };
    match key {
        Key::Character(c) if clip && c.eq_ignore_ascii_case("c") => return Some(KeyAction::Copy),
        Key::Character(c) if clip && c.eq_ignore_ascii_case("v") => return Some(KeyAction::Paste),
        Key::Named(n) if m.shift() && !m.control() && !m.alt() && let Some((_, action)) = SHIFTED.iter().find(|(k, _)| k == n) => return Some(action.clone()),
        _ => {}
    }
    let text = text.filter(|t| !t.is_empty());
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
