use super::engine::{ContainerId, ContainerSummary, Engine, Lifecycle, Logs, Port};
use crate::docs::raster::{Canvas, Color, Fonts, TextStyle};
use crate::feed::FrameFeed;
use crate::pixels::encode_png;
use async_trait::async_trait;
use bytes::Bytes;
use omgui_contracts_base::surface::{
    Document, Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, Rect, StreamInfo, Surface, SurfaceInfo,
};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::now_us;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(super) const WIDTH: u32 = 1120;
pub(super) const HEIGHT: u32 = 640;
const INSET: f32 = 24.0;
const BODY_Y: f32 = 64.0;
const CELL_WIDTH: f32 = 10.0;
const LINE_HEIGHT: f32 = 18.0;
const COLS: u16 = 107;
const ROWS: u16 = 30;
const HISTORY: usize = 2000;
const ROW_Y: f32 = 110.0;
const ROW_HEIGHT: f32 = 58.0;
const VISIBLE_CONTAINERS: usize = 9;
const BUTTON_HEIGHT: f32 = 36.0;
const RETRY_BUTTON: (f32, f32, f32) = (998.0, 14.0, 98.0);
const SHELL_BUTTON: (f32, f32, f32) = (INSET, BODY_Y, 140.0);
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const PAINT_INTERVAL: Duration = Duration::from_millis(80);
const INPUT_LIMIT: usize = 8 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) enum ViewKind {
    Containers,
    Logs(ContainerId),
    Shell(ContainerId),
}

/// Only an originating view can consume this intent, after the caller obtains approval.
pub struct PendingInput {
    origin: Weak<Shared>,
    seq: u64,
    title: &'static str,
    detail: String,
    action: Action,
}

impl PendingInput {
    pub fn title(&self) -> &str { self.title }
    pub fn detail(&self) -> &str { &self.detail }
}

enum Action {
    Lifecycle { id: ContainerId, action: RowAction },
    Attach { generation: u64 },
    Write { generation: u64, bytes: Bytes },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowAction { Start, Stop, Restart, Remove }

impl RowAction {
    fn label(self) -> &'static str {
        match self { Self::Start => "Start", Self::Stop => "Stop", Self::Restart => "Restart", Self::Remove => "Remove" }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Start => "Start Docker container",
            Self::Stop => "Stop Docker container",
            Self::Restart => "Restart Docker container",
            Self::Remove => "Remove Docker container",
        }
    }

    fn operation(self) -> Lifecycle {
        match self { Self::Start => Lifecycle::Start, Self::Stop => Lifecycle::Stop, Self::Restart => Lifecycle::Restart, Self::Remove => Lifecycle::Remove }
    }

    fn available(self, state: &str) -> bool {
        let active = matches!(state, "running" | "restarting" | "paused");
        match self {
            Self::Start => matches!(state, "created" | "exited"),
            Self::Stop => active,
            Self::Restart => active || matches!(state, "created" | "exited"),
            Self::Remove => !active && state != "removing",
        }
    }
}

fn row_actions(state: &str) -> [(f32, f32, RowAction); 3] {
    let primary = if RowAction::Stop.available(state) { RowAction::Stop } else { RowAction::Start };
    [(808.0, 84.0, primary), (901.0, 89.0, RowAction::Restart), (999.0, 97.0, RowAction::Remove)]
}

fn over_button(x: f32, y: f32, bounds: (f32, f32, f32)) -> bool {
    let (left, top, width) = bounds;
    (left..left + width).contains(&x) && (top..top + BUTTON_HEIGHT).contains(&y)
}

#[derive(Clone, Default)]
struct InventoryPage {
    rows: Arc<Vec<ContainerSummary>>,
    offset: usize,
}

impl InventoryPage {
    fn row(&self, index: usize) -> Option<&ContainerSummary> {
        self.rows.get(self.offset + index)
    }
}

#[derive(Default)]
struct Inventory {
    page: InventoryPage,
    status: InventoryStatus,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum InventoryStatus { #[default] Loading, Ready, Unavailable }

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LogStatus { #[default] Connecting, Following, Ended, Unavailable }

#[derive(Default)]
struct LogView {
    text: LogText,
    status: LogStatus,
}

struct Shell {
    id: ContainerId,
    generation: u64,
    connection: ShellConnection,
    terminal: vt100::Parser,
}

enum ShellConnection {
    Detached(&'static str),
    Connecting,
    Attached(mpsc::Sender<ShellWrite>),
}
struct ShellWrite {
    bytes: Bytes,
    seq: u64,
    replied: oneshot::Sender<Result<()>>,
}

enum Pane {
    Inventory(Inventory),
    Logs(Box<LogView>),
    Shell(Box<Shell>),
    Closed,
}

#[derive(Default)]
enum Hits {
    #[default]
    None,
    Inventory(InventoryPage),
    RetryLogs,
    Attach(u64),
}

#[derive(PartialEq, Eq)]
enum Hit {
    Row { id: ContainerId, name: String, action: RowAction },
    RetryLogs,
    Attach(u64),
}

impl Hits {
    fn at(&self, x: f32, y: f32) -> Option<Hit> {
        match self {
            Self::Inventory(page) if (ROW_Y..ROW_Y + ROW_HEIGHT * VISIBLE_CONTAINERS as f32).contains(&y) => {
                let n = ((y - ROW_Y) / ROW_HEIGHT) as usize;
                let y = y - ROW_Y - ROW_HEIGHT * n as f32;
                let row = page.row(n)?;
                let (_, _, action) = row_actions(&row.state).into_iter().find(|&(left, width, action)| {
                    action.available(&row.state) && over_button(x, y, (left, 8.0, width))
                })?;
                Some(Hit::Row { id: row.id.clone(), name: container_name(row).to_owned(), action })
            }
            Self::RetryLogs if over_button(x, y, RETRY_BUTTON) => Some(Hit::RetryLogs),
            Self::Attach(generation) if over_button(x, y, SHELL_BUTTON) => Some(Hit::Attach(*generation)),
            _ => None,
        }
    }
}

struct State {
    pane: Pane,
    rev: u64,
    input_seq: u64,
    feed: Option<FrameFeed>,
    rendered: Option<(u64, Bytes)>,
    hits: Hits,
    press: [Option<Hit>; 2],
}

impl State {
    fn click(&mut self, x: f32, y: f32, pressed: bool, agent: bool) -> Option<Hit> {
        let hit = self.hits.at(x, y);
        let held = &mut self.press[usize::from(agent)];
        if pressed {
            *held = hit;
            return None;
        }
        // A scroll, refresh, or other viewer may have changed the row under the pointer.
        if held.take() == hit { hit } else { None }
    }
}

struct Shared {
    engine: Engine,
    fonts: Fonts,
    info: SurfaceInfo,
    state: Mutex<State>,
    paint: Arc<tokio::sync::Mutex<()>>,
    cancel: CancellationToken,
    dirty: Notify,
    refresh: Notify,
}

impl Shared {
    fn ensure_open(&self) -> Result<()> {
        if self.cancel.is_cancelled() { return Err(closed()); }
        Ok(())
    }

    fn changed(&self, state: &mut State, seq: u64) {
        state.rev += 1;
        state.input_seq = state.input_seq.max(seq);
        self.dirty.notify_one();
    }

    async fn frame(self: &Arc<Self>, republish: bool) -> Result<Bytes> {
        let paint = self.paint.clone().lock_owned().await;
        self.ensure_open()?;
        {
            let state = self.state.locked();
            if let Some((rev, png)) = &state.rendered && *rev == state.rev {
                if republish && let Some(feed) = &state.feed { feed.republish_keyframe(); }
                return Ok(png.clone());
            }
        }
        let shared = self.clone();
        let (_paint, rev, captured_us, input_seq, hits, png) = tokio::task::spawn_blocking(move || {
            shared.ensure_open()?;
            let (rev, input_seq, captured_us, hits, data) = {
                let state = shared.state.locked();
                shared.ensure_open()?;
                let (hits, canvas) = render(&shared.fonts, &shared.info.name, &state.pane);
                (state.rev, state.input_seq, now_us(), hits, canvas.into_rgba().data)
            };
            let png = encode_png(WIDTH, HEIGHT, &data)?;
            Ok::<_, Error>((paint, rev, captured_us, input_seq, hits, Bytes::from(png)))
        }).await.map_err(|_| Error::new(Errc::Internal, "Could not render the Docker surface"))??;
        let mut state = self.state.locked();
        let feed = state.feed.as_ref().ok_or_else(closed)?;
        feed.publish(Frame {
            seq: 0, captured_us, input_seq, width: WIDTH, height: HEIGHT,
            region: Rect { x: 0, y: 0, width: WIDTH, height: HEIGHT },
            encoding: Encoding::Png, keyframe: true, data: png.clone(),
        });
        state.hits = hits;
        state.rendered = Some((rev, png.clone()));
        Ok(png)
    }

    fn scroll(&self, input: &Input, seq: u64) {
        let mut state = self.state.locked();
        let extent = if matches!(state.pane, Pane::Inventory(_)) { ROW_HEIGHT } else { LINE_HEIGHT };
        let rows = match input {
            Input::Scroll { dy, .. } if dy.is_finite() && *dy != 0.0 => {
                (dy.abs() / extent).ceil().min(HISTORY as f32).copysign(*dy) as isize
            }
            Input::Key { key, pressed: true, modifiers, .. } if modifiers.shift && key == "PageUp" => -(ROWS as isize),
            Input::Key { key, pressed: true, modifiers, .. } if modifiers.shift && key == "PageDown" => ROWS as isize,
            _ => return,
        };
        let changed = match &mut state.pane {
            Pane::Inventory(inventory) => {
                let page = &mut inventory.page;
                let old = page.offset;
                page.offset = old.saturating_add_signed(rows).min(page.rows.len().saturating_sub(VISIBLE_CONTAINERS));
                old != page.offset
            }
            Pane::Logs(logs) => logs.text.scroll(rows),
            Pane::Shell(shell) => {
                let screen = shell.terminal.screen_mut();
                let old = screen.scrollback();
                screen.set_scrollback(old.saturating_add_signed(-rows));
                old != screen.scrollback()
            }
            Pane::Closed => false,
        };
        if changed { self.changed(&mut state, seq); }
    }

    async fn write(&self, generation: u64, bytes: Bytes, seq: u64) -> Result<()> {
        let recv = {
            let state = self.state.locked();
            self.ensure_open()?;
            let Pane::Shell(shell) = &state.pane else { return Err(expired()); };
            let ShellConnection::Attached(sender) = &shell.connection else { return Err(expired()); };
            if generation != shell.generation { return Err(expired()); }
            let (replied, recv) = oneshot::channel();
            sender.try_send(ShellWrite { bytes, seq, replied }).map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Error::new(Errc::Busy, "The Docker shell input queue is full"),
                mpsc::error::TrySendError::Closed(_) => Error::new(Errc::Closed, "The Docker shell disconnected"),
            })?;
            recv
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(closed()),
            result = recv => result.map_err(|_| Error::new(Errc::Closed, "The Docker shell disconnected"))?,
        }
    }
}

pub struct View { shared: Arc<Shared> }

impl View {
    pub(super) fn new(mut info: SurfaceInfo, kind: ViewKind, engine: Engine, fonts: Fonts) -> Arc<Self> {
        (info.width, info.height) = (WIDTH, HEIGHT);
        let (pane, logs) = match kind {
            ViewKind::Containers => (Pane::Inventory(Inventory::default()), None),
            ViewKind::Logs(id) => (Pane::Logs(Box::default()), Some(id)),
            ViewKind::Shell(id) => (Pane::Shell(Box::new(Shell {
                id, generation: 0, connection: ShellConnection::Detached("A shell requires approval before connecting."),
                terminal: terminal(),
            })), None),
        };
        let inventory = matches!(pane, Pane::Inventory(_));
        let shared = Arc::new(Shared {
            engine, info, fonts, cancel: CancellationToken::new(),
            paint: Arc::default(), dirty: Notify::new(), refresh: Notify::new(),
            state: Mutex::new(State {
                pane, rev: 0, input_seq: 0, feed: Some(FrameFeed::new(3)), rendered: None,
                hits: Hits::None, press: [None, None],
            }),
        });
        if inventory { tokio::spawn(poll_inventory(shared.clone())); }
        if let Some(id) = logs { tokio::spawn(follow_logs(shared.clone(), id)); }
        tokio::spawn(paint_frames(shared.clone()));
        Arc::new(Self { shared })
    }

    pub fn close(&self) {
        let mut state = self.shared.state.locked();
        if state.feed.take().is_none() { return; }
        self.shared.cancel.cancel();
        state.pane = Pane::Closed;
        state.rendered = None;
        state.hits = Hits::None;
        state.press = [None, None];
    }

    fn pending(&self, seq: u64, title: &'static str, detail: String, action: Action) -> PendingInput {
        PendingInput { origin: Arc::downgrade(&self.shared), seq, title, detail, action }
    }

    pub async fn plan_input(&self, event: InputEvent, agent: bool) -> Result<Option<PendingInput>> {
        let shared = &self.shared;
        shared.ensure_open()?;
        if let Input::MouseButton { x, y, button: MouseButton::Left, pressed, .. } = &event.input {
            let hit = shared.state.locked().click(*x, *y, *pressed, agent);
            return match hit {
                Some(Hit::Row { id, name, action }) => {
                    let detail = format!("{} container {name:?} ({id}) on the local Docker Engine.", action.label());
                    Ok(Some(self.pending(event.seq, action.title(), detail, Action::Lifecycle { id, action })))
                }
                Some(Hit::Attach(generation)) => Ok(Some(self.pending(event.seq, "Open Docker shell",
                    format!("Start an interactive shell on the local Docker Engine for {:?}.", shared.info.name),
                    Action::Attach { generation }))),
                Some(Hit::RetryLogs) => {
                    let mut state = shared.state.locked();
                    if let Pane::Logs(logs) = &mut state.pane && matches!(logs.status, LogStatus::Ended | LogStatus::Unavailable) {
                        logs.status = LogStatus::Connecting;
                        shared.changed(&mut state, event.seq);
                        shared.refresh.notify_one();
                    }
                    Ok(None)
                }
                None => Ok(None),
            };
        }
        if is_scroll(&event.input) {
            shared.scroll(&event.input, event.seq);
            return Ok(None);
        }
        let (generation, bytes) = {
            let state = shared.state.locked();
            let Pane::Shell(shell) = &state.pane else { return Ok(None); };
            if !matches!(event.input, Input::Text { .. } | Input::Key { pressed: true, .. }) { return Ok(None); }
            let screen = shell.terminal.screen();
            let Some(bytes) = terminal_input(&event.input, screen)? else { return Ok(None); };
            if !matches!(shell.connection, ShellConnection::Attached(_)) {
                return fail(Errc::PermissionDenied, "Open and approve the Docker shell before typing");
            }
            (shell.generation, bytes)
        };
        if agent {
            let input = match &event.input {
                Input::Text { text } => format!("text {text:?}"),
                Input::Key { key, modifiers, .. } => format!("{}{}{}{} key {key:?}",
                    if modifiers.ctrl { "Ctrl+" } else { "" }, if modifiers.alt { "Alt+" } else { "" },
                    if modifiers.shift { "Shift+" } else { "" }, if modifiers.meta { "Meta+" } else { "" }),
                _ => unreachable!(),
            };
            return Ok(Some(self.pending(event.seq, "Send Docker shell input",
                format!("Send {input} to {:?} on the local Docker Engine.", shared.info.name),
                Action::Write { generation, bytes })));
        }
        shared.write(generation, bytes, event.seq).await?;
        Ok(None)
    }

    pub async fn approve(&self, pending: PendingInput) -> Result<()> {
        let shared = &self.shared;
        shared.ensure_open()?;
        if !pending.origin.ptr_eq(&Arc::downgrade(shared)) { return Err(expired()); }
        match pending.action {
            Action::Lifecycle { id, action } => {
                {
                    let state = shared.state.locked();
                    let Pane::Inventory(inventory) = &state.pane else { return Err(expired()); };
                    if inventory.status != InventoryStatus::Ready
                        || !inventory.page.rows.iter().any(|row| row.id == id && action.available(&row.state))
                    { return Err(expired()); }
                }
                request(&shared.cancel, "Could not change Docker container state", shared.engine.lifecycle(&id, action.operation())).await?;
                let mut state = shared.state.locked();
                shared.ensure_open()?;
                shared.changed(&mut state, pending.seq);
                shared.refresh.notify_one();
                Ok(())
            }
            Action::Attach { generation } => {
                let (id, generation) = {
                    let mut state = shared.state.locked();
                    shared.ensure_open()?;
                    let Pane::Shell(shell) = &mut state.pane else { return Err(expired()); };
                    if generation != shell.generation || !matches!(shell.connection, ShellConnection::Detached(_)) {
                        return Err(expired());
                    }
                    shell.generation += 1;
                    shell.connection = ShellConnection::Connecting;
                    let started = (shell.id.clone(), shell.generation);
                    shared.changed(&mut state, pending.seq);
                    started
                };
                let (ready, reply) = oneshot::channel();
                tokio::spawn(run_shell(shared.clone(), id, generation, ready));
                reply.await.map_err(|_| closed())?
            }
            Action::Write { generation, bytes } => shared.write(generation, bytes, pending.seq).await,
        }
    }
}

impl Drop for View {
    fn drop(&mut self) { self.close(); }
}

#[async_trait]
impl Surface for View {
    fn info(&self) -> SurfaceInfo { self.shared.info.clone() }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        let state = self.shared.state.locked();
        let rx = state.feed.as_ref().ok_or_else(closed)?.subscribe();
        self.shared.dirty.notify_one();
        Ok(rx)
    }

    async fn request_keyframe(&self) -> Result<()> { self.shared.frame(true).await.map(drop) }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.shared.ensure_open()?;
        // Peer/video forwarding sees only the Surface interface, not the approval path.
        if is_scroll(&event.input) { self.shared.scroll(&event.input, event.seq); }
        Ok(())
    }

    async fn document(&self) -> Result<Document> { fail(Errc::Unsupported, "Docker tiles are pixel surfaces") }

    async fn screenshot(&self) -> Result<Bytes> { self.shared.frame(false).await }

    async fn negotiate(&self, accepted: &[Encoding]) -> Result<Option<StreamInfo>> {
        self.shared.ensure_open()?;
        if !accepted.contains(&Encoding::Png) { return fail(Errc::Unsupported, "Docker tiles stream PNG frames"); }
        Ok(self.stream())
    }

    fn stream(&self) -> Option<StreamInfo> {
        Some(StreamInfo { encoding: Encoding::Png, encoder: "PNG".into(), hardware: false })
    }
}

fn closed() -> Error { Error::new(Errc::Closed, "The Docker surface closed") }
fn expired() -> Error { Error::new(Errc::Conflict, "The Docker surface changed before this action was approved") }

fn is_scroll(input: &Input) -> bool {
    matches!(input, Input::Scroll { .. }) || matches!(input, Input::Key { key, pressed: true, modifiers, .. }
        if modifiers.shift && matches!(key.as_str(), "PageUp" | "PageDown"))
}

async fn request<T>(cancel: &CancellationToken, failed: &'static str, run: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(closed()),
        result = tokio::time::timeout(REQUEST_TIMEOUT, run) => match result {
            Ok(result) => result.map_err(|error| Error::new(error.code, failed)),
            Err(_) => fail(Errc::Timeout, failed),
        },
    }
}

async fn paint_frames(shared: Arc<Shared>) {
    loop {
        tokio::select! { biased; _ = shared.cancel.cancelled() => return, _ = shared.dirty.notified() => {} }
        if shared.state.locked().feed.as_ref().is_some_and(|feed| feed.viewers() > 0) {
            let _ = shared.frame(false).await;
            tokio::select! { biased; _ = shared.cancel.cancelled() => return, _ = tokio::time::sleep(PAINT_INTERVAL) => {} }
        }
    }
}

fn same_rows(a: &[ContainerSummary], b: &[ContainerSummary]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| {
        // Port bindings can change independently of the displayed runtime status.
        a.id == b.id && a.names == b.names && a.image == b.image && a.state == b.state && a.status == b.status
            && a.ports.len() == b.ports.len() && a.ports.iter().zip(&b.ports).all(|(a, b)| {
                a.ip == b.ip && a.private_port == b.private_port && a.public_port == b.public_port && a.protocol == b.protocol
            })
    })
}

async fn poll_inventory(shared: Arc<Shared>) {
    loop {
        let result = request(&shared.cancel, "Could not list Docker containers", shared.engine.containers()).await;
        {
            let mut state = shared.state.locked();
            if shared.cancel.is_cancelled() { return; }
            let Pane::Inventory(inventory) = &mut state.pane else { unreachable!() };
            let old_status = inventory.status;
            let mut changed = false;
            match result {
                Ok(rows) => {
                    inventory.status = InventoryStatus::Ready;
                    if !same_rows(&inventory.page.rows, &rows) {
                        inventory.page.offset = inventory.page.offset.min(rows.len().saturating_sub(VISIBLE_CONTAINERS));
                        inventory.page.rows = Arc::new(rows);
                        changed = true;
                    }
                }
                Err(_) => inventory.status = InventoryStatus::Unavailable,
            }
            if changed || old_status != inventory.status { shared.changed(&mut state, 0); }
        }
        tokio::select! {
            biased;
            _ = shared.cancel.cancelled() => return,
            _ = shared.refresh.notified() => {},
            _ = tokio::time::sleep(POLL_INTERVAL) => {},
        }
    }
}

async fn follow_logs(shared: Arc<Shared>, id: ContainerId) {
    loop {
        let status = match request(&shared.cancel, "Could not open Docker logs",
            shared.engine.follow_logs(&id, Logs { tail: Some(350), since: None })).await {
            Ok(mut stream) => {
                if !update_logs(&shared, |logs| {
                    logs.text = LogText::default();
                    logs.status = LogStatus::Following;
                }) { return; }
                loop {
                    let chunk = tokio::select! {
                        biased;
                        _ = shared.cancel.cancelled() => return,
                        result = stream.next() => result,
                    };
                    match chunk {
                        Ok(Some(bytes)) => {
                            if !update_logs(&shared, |logs| logs.text.push(&bytes)) { return; }
                            tokio::task::consume_budget().await;
                        }
                        Ok(None) => break LogStatus::Ended,
                        Err(_) => break LogStatus::Unavailable,
                    }
                }
            }
            Err(_) => LogStatus::Unavailable,
        };
        if !update_logs(&shared, |logs| { logs.text.end(); logs.status = status; }) { return; }
        tokio::select! { biased; _ = shared.cancel.cancelled() => return, _ = shared.refresh.notified() => {} }
    }
}

fn update_logs(shared: &Shared, update: impl FnOnce(&mut LogView)) -> bool {
    let mut state = shared.state.locked();
    if shared.cancel.is_cancelled() { return false; }
    let Pane::Logs(logs) = &mut state.pane else { unreachable!() };
    update(logs);
    shared.changed(&mut state, 0);
    true
}

fn terminal() -> vt100::Parser { vt100::Parser::new(ROWS, COLS, HISTORY) }

async fn run_shell(shared: Arc<Shared>, id: ContainerId, generation: u64, ready: oneshot::Sender<Result<()>>) {
    let stream = match request(&shared.cancel, "Could not open the Docker shell", shared.engine.shell(&id, ROWS, COLS)).await {
        Ok(stream) => stream,
        Err(error) => {
            detach(&shared, generation, "Could not open the Docker shell.");
            let _ = ready.send(Err(error));
            return;
        }
    };
    let (tx, mut rx) = mpsc::channel::<ShellWrite>(8);
    {
        let mut state = shared.state.locked();
        if shared.cancel.is_cancelled() { let _ = ready.send(Err(closed())); return; }
        let Pane::Shell(shell) = &mut state.pane else { unreachable!() };
        shell.terminal = terminal();
        shell.connection = ShellConnection::Attached(tx);
        shared.changed(&mut state, 0);
    }
    let _ = ready.send(Ok(()));
    let (mut reader, mut writer) = tokio::io::split(stream);
    let read = async {
        let mut bytes = [0; 8192];
        loop {
            match reader.read(&mut bytes).await {
                Ok(0) => return "The Docker shell exited.",
                Ok(len) => {
                    let mut state = shared.state.locked();
                    if shared.cancel.is_cancelled() { return "The Docker surface closed."; }
                    let Pane::Shell(shell) = &mut state.pane else { unreachable!() };
                    shell.terminal.process(&bytes[..len]);
                    shared.changed(&mut state, 0);
                }
                Err(_) => return "The Docker shell disconnected.",
            }
            tokio::task::consume_budget().await;
        }
    };
    let write = async {
        while let Some(ShellWrite { bytes, seq, replied }) = rx.recv().await {
            let result = tokio::time::timeout(WRITE_TIMEOUT, writer.write_all(&bytes)).await;
            let error = match result {
                Ok(Ok(())) => {
                    let mut state = shared.state.locked();
                    if shared.cancel.is_cancelled() { let _ = replied.send(Err(closed())); break; }
                    let Pane::Shell(shell) = &mut state.pane else { unreachable!() };
                    shell.terminal.screen_mut().set_scrollback(0);
                    shared.changed(&mut state, seq);
                    let _ = replied.send(Ok(()));
                    continue;
                }
                Ok(Err(_)) => Error::new(Errc::Io, "Could not send Docker shell input"),
                Err(_) => Error::new(Errc::Timeout, "Could not send Docker shell input"),
            };
            let _ = replied.send(Err(error));
            break;
        }
        "The Docker shell disconnected."
    };
    let status = tokio::select! {
        _ = shared.cancel.cancelled() => return,
        status = read => status,
        status = write => status,
    };
    detach(&shared, generation, status);
}

fn detach(shared: &Shared, generation: u64, status: &'static str) {
    let mut state = shared.state.locked();
    if shared.cancel.is_cancelled() { return; }
    let Pane::Shell(shell) = &mut state.pane else { unreachable!() };
    if shell.generation == generation {
        shell.connection = ShellConnection::Detached(status);
        shared.changed(&mut state, 0);
    }
}

#[derive(Default)]
struct LogText {
    lines: VecDeque<String>,
    current: String,
    cols: u16,
    back: usize,
    carry: [u8; 3],
    carry_len: usize,
}

impl LogText {
    fn push(&mut self, mut bytes: &[u8]) {
        while self.carry_len != 0 && !bytes.is_empty() {
            let n = self.carry_len;
            let width = match self.carry[0] {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            let take = bytes.len().min(width - n);
            let mut joined = [0; 4];
            joined[..n].copy_from_slice(&self.carry[..n]);
            joined[n..n + take].copy_from_slice(&bytes[..take]);
            self.decode(&joined[..n + take]);
            bytes = &bytes[take..];
        }
        if !bytes.is_empty() { self.decode(bytes); }
    }

    fn decode(&mut self, bytes: &[u8]) {
        self.carry_len = 0;
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            for c in chunk.valid().chars() {
                match c {
                    '\n' => self.new_line(),
                    '\r' => {},
                    '\t' => for _ in 0..(4 - self.cols % 4) { self.print(' '); },
                    c if c.is_control() => self.print('\u{fffd}'),
                    c => self.print(c),
                }
            }
            let invalid = chunk.invalid();
            if !invalid.is_empty() {
                if chunks.peek().is_none() && std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none()) {
                    self.carry[..invalid.len()].copy_from_slice(invalid);
                    self.carry_len = invalid.len();
                } else {
                    self.print('\u{fffd}');
                }
            }
        }
    }

    fn end(&mut self) {
        if self.carry_len != 0 { self.print('\u{fffd}'); self.carry_len = 0; }
    }

    fn print(&mut self, c: char) {
        if self.cols == COLS { self.new_line(); }
        self.current.push(c);
        self.cols += 1;
    }

    fn new_line(&mut self) {
        let reusable = if self.lines.len() == HISTORY { self.lines.pop_front() } else { None };
        let mut next = reusable.unwrap_or_default();
        next.clear();
        self.lines.push_back(std::mem::replace(&mut self.current, next));
        self.cols = 0;
        if self.back != 0 { self.back = (self.back + 1).min(self.max_scrollback()); }
    }

    fn max_scrollback(&self) -> usize { (self.lines.len() + 1).saturating_sub(usize::from(ROWS)) }

    fn scroll(&mut self, rows: isize) -> bool {
        let old = self.back;
        self.back = old.saturating_add_signed(-rows).min(self.max_scrollback());
        old != self.back
    }

    fn visible(&self) -> impl Iterator<Item = &str> {
        let end = self.lines.len() + 1 - self.back;
        let start = end.saturating_sub(usize::from(ROWS));
        (start..end).map(|i| self.lines.get(i).map_or(self.current.as_str(), String::as_str))
    }
}

fn terminal_input(input: &Input, screen: &vt100::Screen) -> Result<Option<Bytes>> {
    match input {
        Input::Text { text } if !text.is_empty() => {
            if text.len() > INPUT_LIMIT || text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
                return fail(Errc::InvalidArgument, "Docker shell text is limited to 8 KiB and cannot include terminal controls");
            }
            let paste = screen.bracketed_paste() && text.chars().nth(1).is_some();
            let mut bytes = Vec::with_capacity(text.len() + usize::from(paste) * 12);
            if paste { bytes.extend_from_slice(b"\x1b[200~"); }
            for (i, b) in text.bytes().enumerate() {
                match b {
                    b'\n' if i > 0 && text.as_bytes()[i - 1] == b'\r' => {},
                    b'\n' => bytes.push(b'\r'),
                    b => bytes.push(b),
                }
            }
            if paste { bytes.extend_from_slice(b"\x1b[201~"); }
            Ok(Some(Bytes::from(bytes)))
        }
        Input::Key { key, modifiers, pressed: true, .. } => Ok(terminal_key(key, *modifiers, screen.application_cursor())),
        _ => Ok(None),
    }
}

fn terminal_key(key: &str, m: Modifiers, app_cursor: bool) -> Option<Bytes> {
    if m.meta { return None; }
    let mods = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let ordinary: &[u8] = match key {
        "Enter" => b"\r",
        "Escape" => b"\x1b",
        "Backspace" if m.ctrl => b"\x08",
        "Backspace" => b"\x7f",
        "Tab" if m.shift => b"\x1b[Z",
        "Tab" => b"\t",
        _ => {
            let (base, suffix, ss3) = match key {
                "ArrowUp" => ("", 'A', app_cursor), "ArrowDown" => ("", 'B', app_cursor),
                "ArrowRight" => ("", 'C', app_cursor), "ArrowLeft" => ("", 'D', app_cursor),
                "Home" => ("", 'H', app_cursor), "End" => ("", 'F', app_cursor),
                "F1" => ("", 'P', true), "F2" => ("", 'Q', true), "F3" => ("", 'R', true), "F4" => ("", 'S', true),
                "Insert" => ("2", '~', false), "Delete" => ("3", '~', false),
                "PageUp" => ("5", '~', false), "PageDown" => ("6", '~', false),
                "F5" => ("15", '~', false), "F6" => ("17", '~', false), "F7" => ("18", '~', false),
                "F8" => ("19", '~', false), "F9" => ("20", '~', false), "F10" => ("21", '~', false),
                "F11" => ("23", '~', false), "F12" => ("24", '~', false),
                _ => {
                    let mut chars = key.chars();
                    let c = chars.next()?;
                    if chars.next().is_some() || c.is_control() { return None; }
                    let mut bytes = Vec::with_capacity(5);
                    if m.alt { bytes.push(0x1b); }
                    if m.ctrl {
                        let c = match c.to_ascii_uppercase() {
                            ' ' | '@' | '2' => 0, 'A'..='Z' | '['..='_' => c.to_ascii_uppercase() as u8 & 31,
                            '3' => 27, '4' => 28, '5' => 29, '6' => 30, '7' => 31, '?' | '8' => 127,
                            _ => return None,
                        };
                        bytes.push(c);
                    } else {
                        let mut encoded = [0; 4];
                        bytes.extend_from_slice(c.encode_utf8(&mut encoded).as_bytes());
                    }
                    return Some(Bytes::from(bytes));
                }
            };
            return Some(Bytes::from(if mods != 1 {
                format!("\x1b[{};{mods}{suffix}", if base.is_empty() { "1" } else { base })
            } else {
                format!("\x1b{}{base}{suffix}", if ss3 { 'O' } else { '[' })
            }));
        }
    };
    if !m.alt { return Some(Bytes::from_static(ordinary)); }
    let mut bytes = Vec::with_capacity(ordinary.len() + 1);
    bytes.push(0x1b);
    bytes.extend_from_slice(ordinary);
    Some(Bytes::from(bytes))
}

const BG: Color = Color([16, 22, 32, 255]);
const PANEL: Color = Color([29, 38, 52, 255]);
const LINE: Color = Color([46, 59, 77, 255]);
const FG: Color = Color([233, 240, 250, 255]);
const MUTED: Color = Color([173, 187, 205, 255]);
const BLUE: Color = Color([150, 197, 255, 255]);
const GREEN: Color = Color([126, 225, 177, 255]);
const RED: Color = Color([255, 173, 168, 255]);

fn style(size: f32, bold: bool, color: Color) -> TextStyle { TextStyle { size, bold, color } }

fn render(fonts: &Fonts, name: &str, pane: &Pane) -> (Hits, Canvas) {
    let mut canvas = Canvas::new(WIDTH, HEIGHT, BG);
    text(&mut canvas, fonts, style(24.0, true, FG), INSET, 16.0, 720.0, name);
    canvas.fill_rect(INSET, 56.0, WIDTH as f32 - 2.0 * INSET, 1.0, LINE);
    let hits = match pane {
        Pane::Inventory(inventory) => draw_inventory(&mut canvas, fonts, inventory),
        Pane::Logs(logs) => {
            let (state, color) = match logs.status {
                LogStatus::Connecting => ("Connecting…", MUTED),
                LogStatus::Following if logs.text.back != 0 => ("Scrollback", BLUE),
                LogStatus::Following => ("Live", GREEN),
                LogStatus::Ended => ("Log stream ended", MUTED),
                LogStatus::Unavailable => ("Logs unavailable", RED),
            };
            canvas.draw_text(fonts, style(15.0, true, color), 800.0, 25.0, state);
            let retry = matches!(logs.status, LogStatus::Ended | LogStatus::Unavailable);
            if retry { button(&mut canvas, fonts, RETRY_BUTTON, "Retry", true, false); }
            for (r, line) in logs.text.visible().enumerate() {
                let row = BODY_Y + r as f32 * LINE_HEIGHT;
                for (c, ch) in line.chars().enumerate().filter(|(_, c)| !c.is_whitespace()) {
                    let mut char_buf = [0; 4];
                    canvas.draw_text(fonts, style(15.0, false, FG), INSET + c as f32 * CELL_WIDTH, row, ch.encode_utf8(&mut char_buf));
                }
            }
            if retry { Hits::RetryLogs } else { Hits::None }
        }
        Pane::Shell(shell) => match &shell.connection {
            ShellConnection::Detached(reason) => {
                button(&mut canvas, fonts, SHELL_BUTTON, "Open Shell", true, false);
                canvas.draw_text(fonts, style(16.0, false, MUTED), 182.0, 74.0, reason);
                if shell.generation != 0 { draw_terminal(&mut canvas, fonts, shell, 48.0, false); }
                Hits::Attach(shell.generation)
            }
            ShellConnection::Connecting => {
                canvas.draw_text(fonts, style(16.0, false, MUTED), INSET, BODY_Y, "Connecting after approval…");
                Hits::None
            }
            ShellConnection::Attached(_) => {
                let (status, color) = if shell.terminal.screen().scrollback() == 0 { ("Connected", GREEN) } else { ("Scrollback", BLUE) };
                canvas.draw_text(fonts, style(15.0, true, color), 980.0, 25.0, status);
                draw_terminal(&mut canvas, fonts, shell, 0.0, true);
                Hits::None
            }
        },
        Pane::Closed => Hits::None,
    };
    (hits, canvas)
}

fn container_name(row: &ContainerSummary) -> &str {
    row.names.first().map(|name| name.trim_start_matches('/')).filter(|name| !name.is_empty()).unwrap_or_else(|| row.id.as_ref())
}

fn draw_inventory(canvas: &mut Canvas, fonts: &Fonts, inventory: &Inventory) -> Hits {
    let page = &inventory.page;
    let count = page.rows.len();
    let ready = inventory.status == InventoryStatus::Ready;
    let header = style(14.0, true, MUTED);
    for (x, label) in [(INSET, "CONTAINER / IMAGE"), (390.0, "STATUS"), (590.0, "PORTS"), (808.0, "ACTIONS")] {
        canvas.draw_text(fonts, header, x, 83.0, label);
    }
    let right = match inventory.status {
        InventoryStatus::Ready if count > 0 => format!("{}–{} of {count}", page.offset + 1, (page.offset + VISIBLE_CONTAINERS).min(count)),
        InventoryStatus::Ready => "No containers".into(),
        InventoryStatus::Loading => "Loading…".into(),
        InventoryStatus::Unavailable => "Inventory unavailable".into(),
    };
    let x = WIDTH as f32 - INSET - fonts.text_width(&right, 15.0, true);
    canvas.draw_text(fonts, style(15.0, true, if inventory.status == InventoryStatus::Unavailable { RED } else { MUTED }), x, 25.0, &right);
    for (i, row) in page.rows.iter().skip(page.offset).take(VISIBLE_CONTAINERS).enumerate() {
        let y = ROW_Y + i as f32 * ROW_HEIGHT;
        canvas.fill_rect(INSET, y, WIDTH as f32 - 2.0 * INSET, 1.0, LINE);
        text(canvas, fonts, style(17.0, true, FG), INSET, y + 7.0, 350.0, container_name(row));
        text(canvas, fonts, style(14.0, false, MUTED), INSET, y + 29.0, 350.0, &row.image);
        let color = if row.state == "running" { GREEN } else { MUTED };
        text(canvas, fonts, style(16.0, true, color), 390.0, y + 7.0, 185.0, &row.state);
        text(canvas, fonts, style(14.0, false, MUTED), 390.0, y + 29.0, 185.0, &row.status);
        if let Some(port) = row.ports.first() {
            text(canvas, fonts, style(14.0, false, FG), 590.0, y + 7.0, 208.0, &port_label(port));
            if let Some(second) = row.ports.get(1) {
                let mut label = port_label(second);
                if row.ports.len() > 2 { label.push_str(&format!("  +{}", row.ports.len() - 2)); }
                text(canvas, fonts, style(14.0, false, MUTED), 590.0, y + 29.0, 208.0, &label);
            }
        } else {
            canvas.draw_text(fonts, header, 590.0, y + 7.0, "—");
        }
        for (x, width, action) in row_actions(&row.state) {
            button(canvas, fonts, (x, y + 8.0, width), action.label(), ready && action.available(&row.state), action == RowAction::Remove);
        }
    }
    if ready { Hits::Inventory(page.clone()) } else { Hits::None }
}

fn port_label(port: &Port) -> String {
    let internal = format!("{}/{}", port.private_port, port.protocol);
    match (port.public_port, port.ip.as_deref().filter(|ip| !ip.is_empty())) {
        (Some(p), Some(ip)) if ip.contains(':') => format!("[{ip}]:{p} → {internal}"),
        (Some(p), Some(ip)) => format!("{ip}:{p} → {internal}"),
        (Some(p), None) => format!("{p} → {internal}"),
        (None, _) => internal,
    }
}

fn button(canvas: &mut Canvas, fonts: &Fonts, bounds: (f32, f32, f32), label: &str, enabled: bool, danger: bool) {
    let (x, y, width) = bounds;
    canvas.fill_rect(x, y, width, BUTTON_HEIGHT, if enabled { PANEL } else { BG });
    canvas.stroke_rect(x, y, width, BUTTON_HEIGHT, 1.0, LINE);
    let color = if !enabled { Color([110, 123, 143, 255]) } else if danger { RED } else { BLUE };
    let x = x + (width - fonts.text_width(label, 15.0, true)) / 2.0;
    canvas.draw_text(fonts, style(15.0, true, color), x, y + 9.0, label);
}

fn text(canvas: &mut Canvas, fonts: &Fonts, style: TextStyle, x: f32, y: f32, width: f32, text: &str) {
    // Bound work on daemon-provided labels before measuring and truncating by pixels.
    let end = text.char_indices().nth(160).map_or(text.len(), |(i, _)| i);
    let prefix = &text[..end];
    if end == text.len() && fonts.text_width(prefix, style.size, style.bold) <= width {
        canvas.draw_text(fonts, style, x, y, prefix);
        return;
    }
    let ellipsis = fonts.text_width("…", style.size, style.bold);
    let boundary = |mut i| {
        while !prefix.is_char_boundary(i) { i -= 1; }
        i
    };
    let (mut low, mut high) = (0, prefix.len() + 1);
    while high - low > 1 {
        let mid = (low + high) / 2;
        if fonts.text_width(&prefix[..boundary(mid)], style.size, style.bold) + ellipsis <= width {
            low = mid;
        } else {
            high = mid;
        }
    }
    let used = canvas.draw_text(fonts, style, x, y, &prefix[..boundary(low)]);
    canvas.draw_text(fonts, style, x + used, y, "…");
}

fn draw_terminal(canvas: &mut Canvas, fonts: &Fonts, shell: &Shell, top: f32, active: bool) {
    let screen = shell.terminal.screen();
    let (cr, cc) = screen.cursor_position();
    let show_cursor = active && screen.scrollback() == 0 && !screen.hide_cursor();
    let visible = ROWS.min(((HEIGHT as f32 - BODY_Y - top) / LINE_HEIGHT) as u16);
    let start = if screen.scrollback() == 0 { cr.saturating_add(1).saturating_sub(visible) } else { 0 };
    for row in start..start + visible {
        let y = BODY_Y + top + f32::from(row - start) * LINE_HEIGHT;
        // Paint backgrounds before glyphs (wide glyphs overdraw a continuation cell).
        for col in 0..COLS {
            let Some(cell) = screen.cell(row, col) else { continue; };
            let bg = if cell.inverse() { terminal_color(cell.fgcolor(), FG) } else { terminal_color(cell.bgcolor(), BG) };
            if bg != BG { canvas.fill_rect(INSET + f32::from(col) * CELL_WIDTH, y, CELL_WIDTH, LINE_HEIGHT, bg); }
        }
        for col in 0..COLS {
            let Some(cell) = screen.cell(row, col) else { continue; };
            let x = INSET + f32::from(col) * CELL_WIDTH;
            let mut fg = if cell.inverse() { terminal_color(cell.bgcolor(), BG) } else { terminal_color(cell.fgcolor(), FG) };
            if cell.has_contents() && !cell.is_wide_continuation() {
                if cell.dim() { for channel in &mut fg.0[..3] { *channel = (*channel as u16 * 2 / 3) as u8; } }
                canvas.draw_text(fonts, style(15.0, cell.bold(), fg), x, y, cell.contents());
                if cell.underline() {
                    canvas.fill_rect(x, y + LINE_HEIGHT - 2.0, if cell.is_wide() { 2.0 * CELL_WIDTH } else { CELL_WIDTH }, 1.0, fg);
                }
            }
            if show_cursor && row == cr && col == cc { canvas.stroke_rect(x, y, CELL_WIDTH, LINE_HEIGHT, 1.0, BLUE); }
        }
    }
}

fn terminal_color(color: vt100::Color, default: Color) -> Color {
    const ANSI: [[u8; 3]; 16] = [
        [0, 0, 0], [205, 49, 49], [13, 188, 121], [229, 229, 16], [66, 120, 236], [188, 63, 188], [17, 168, 205], [229, 229, 229],
        [102, 102, 102], [241, 76, 76], [35, 209, 139], [245, 245, 67], [104, 154, 255], [214, 112, 214], [41, 184, 219], [255, 255, 255],
    ];
    let [r, g, b] = match color {
        vt100::Color::Default => return default,
        vt100::Color::Rgb(r, g, b) => [r, g, b],
        vt100::Color::Idx(i @ 0..=15) => ANSI[usize::from(i)],
        vt100::Color::Idx(i @ 16..=231) => {
            let n = i - 16;
            let channel = |v| if v == 0 { 0 } else { 55 + 40 * v };
            [channel(n / 36), channel(n / 6 % 6), channel(n % 6)]
        }
        vt100::Color::Idx(i) => [8 + 10 * (i - 232); 3],
    };
    Color([r, g, b, 255])
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
