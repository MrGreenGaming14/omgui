//! The message composer: editor with `/` and `@` popups, highlighting, images, queue, per-session
//! drafts and the working indicator. Its pickers read the owning features' data when drawn.

mod highlight;
mod input;
mod working;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::Alignment::Center;
use iced::advanced::input_method;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::text_editor::{self, Action, Content, Cursor, Edit, Position};
use iced::widget::{button, column, container, row, space, text, text_input, tooltip};
use iced::{Background, Border, Color, ContentFit, Element, Length, Padding, Subscription, Task, Theme};
use loa_bus::SessionId;
use loa_contracts::harness::{Attachment, Prompt};
use loa_core::{ElementKind, SessionMode, attr};

use crate::app::{App, Message as AppMessage};
use crate::kit::icons::{Icon, colored, icon, muted};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{popover, width_responsive};
use crate::shell::workspace::{self, Chip};
use crate::{live, settings};
use input::{EditKind, History, KeyContext, Popup, PopupKind, Queue, Snapshot, Trigger};
pub use working::Activity;

pub const EDITOR_ID: &str = "loa-composer-editor";
pub const WORKSPACE_CHIP_ID: &str = "loa-composer-workspace";
const MAX_EDITOR_HEIGHT: f32 = 240.0;
const MAX_ITEMS: usize = 50;
const VISIBLE_POPUP_ROWS: usize = 8;
pub const SEND_LABEL: &str = "Send (Enter)";
pub const STOP_LABEL: &str = "Stop (Esc)";
pub const REMOVE_QUEUED_LABEL: &str = "Remove queued message";
pub const MENTION_LABEL: &str = "Mention a file (@)";
/// `type` of the `<ext>` where adapters record the harness's slash commands.
pub const COMMANDS_EXT: &str = crate::sessions::transcript::COMMANDS_EXT;

#[derive(Clone, Debug)]
pub enum Message {
    Edit(Action),
    Submit,
    Send,
    Interrupt,
    Undo,
    Redo,
    PopupStep(isize),
    PopupAccept(Option<usize>),
    PopupClose,
    Queue(u64, Option<String>),
    /// Opens or closes the picker menu with this id.
    Toggle(&'static str),
    /// A picker row: closes the menu, then runs the message.
    Picked(Box<AppMessage>),
    PickerClosed,
    Composing(bool),
    MentionPressed,
    PasteImage,
    ImagePasted(Result<Option<(PathBuf, u32, u32)>, String>),
    RemoveImage(u32),
    Shimmer(i64),
    Access(String),
    Folder(PathBuf),
    Browse,
}

/// An image pasted or dropped since the last send, shown as `[Image #n]` in the text.
#[derive(Clone, Debug)]
struct Image {
    n: u32,
    path: PathBuf,
    size: Option<(u32, u32)>,
    shown: bool,
}

/// What the composer holds unsent.
#[derive(Debug)]
pub struct Draft {
    text: String,
    cursor: Cursor,
    images: Vec<Image>,
    mentions: Vec<String>,
    next_image: u32,
}

impl Draft {
    pub fn is_empty(&self) -> bool { self.text.is_empty() }

    /// Puts `earlier` ahead of this draft with a blank line between; the cursor stays in this draft's text.
    pub fn prepend(&mut self, earlier: Draft) {
        if earlier.is_empty() {
            return;
        }
        let offset = self.next_image;
        let (mut text, mut images) = (earlier.text, earlier.images);
        images.sort_by_key(|image| std::cmp::Reverse(image.n));
        for image in &mut images {
            text = text.replace(&highlight::image_token(image.n), &highlight::image_token(image.n + offset));
            image.n += offset;
        }
        self.images.extend(images);
        self.images.sort_by_key(|image| image.n);
        for mention in earlier.mentions {
            if !self.mentions.contains(&mention) {
                self.mentions.push(mention);
            }
        }
        self.next_image += earlier.next_image;
        let lines = text.matches('\n').count();
        if self.text.is_empty() {
            let end = Position { line: lines, column: text.rsplit('\n').next().map_or(0, str::len) };
            self.cursor = if offset == 0 { earlier.cursor } else { Cursor { position: end, selection: None } };
            self.text = text;
            return;
        }
        let shift = |position: Position| Position { line: position.line + lines + 2, ..position };
        self.cursor = Cursor { position: shift(self.cursor.position), selection: self.cursor.selection.map(shift) };
        self.text = format!("{text}\n\n{}", self.text);
    }
}

/// A `/` command offered in the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub name: String,
    pub description: String,
}

#[derive(Default)]
pub struct State {
    content: Content,
    history: History,
    composing: bool,
    can_send: bool,
    /// A prompt went out (or a session is starting for it) and its turn hasn't run yet.
    pub sending: bool,
    queue: Queue,
    /// The `/` commands: the app's, then the active session's harness's.
    commands: Vec<Command>,
    files: Vec<String>,
    mentions: Vec<String>,
    popup: Option<Popup>,
    dismissed: Option<Trigger>,
    /// The picker whose menu is open.
    pub open: Option<&'static str>,
    keyword: bool,
    shimmer: u8,
    now: i64,
    /// The main window lost focus.
    pub blurred: bool,
    images: Vec<Image>,
    next_image: u32,
    /// The session the composer shows, `None` for the center without one.
    shown: Option<SessionId>,
    /// The unsent content of the sessions not shown.
    pub drafts: HashMap<Option<SessionId>, Draft>,
    /// The draft of a session replaced by the next one that starts, until it does.
    carried: Option<Draft>,
    /// Sessions closing for another, with the one that takes over their draft (`None`: the next that starts).
    pub successors: HashMap<SessionId, Option<SessionId>>,
    /// The width of the chip bar above the editor, as last laid out; the project chip takes at most a third.
    bar_width: Cell<f32>,
}

impl State {
    pub fn text(&self) -> String { self.content.text() }

    fn snapshot(&self) -> Snapshot { Snapshot { text: self.content.text(), cursor: self.content.cursor() } }

    fn take_draft(&mut self) -> Draft {
        let (text, cursor) = (self.content.text(), self.content.cursor());
        let draft = if self.queue.items.is_empty() {
            Draft { text, cursor, images: std::mem::take(&mut self.images), mentions: std::mem::take(&mut self.mentions), next_image: std::mem::take(&mut self.next_image) }
        } else {
            Draft { text, cursor, images: self.images.clone(), mentions: self.mentions.clone(), next_image: self.next_image }
        };
        self.content = Content::new();
        self.reset_editing();
        draft
    }

    fn restore_draft(&mut self, draft: Draft) {
        if self.queue.items.is_empty() {
            (self.images, self.mentions, self.next_image) = (Vec::new(), Vec::new(), 0);
        }
        self.content = Content::new();
        self.prepend_draft(draft);
    }

    fn prepend_draft(&mut self, draft: Draft) {
        let images = std::mem::take(&mut self.images);
        let mut current = Draft { text: self.content.text(), cursor: self.content.cursor(), images, mentions: std::mem::take(&mut self.mentions), next_image: self.next_image };
        current.prepend(draft);
        self.content = Content::with_text(&current.text);
        self.content.move_to(current.cursor);
        (self.images, self.mentions, self.next_image) = (current.images, current.mentions, current.next_image);
        self.reset_editing();
    }

    /// Puts `draft` ahead of what `to` holds, in the editor when it shows `to`.
    fn hand_over(&mut self, to: Option<SessionId>, draft: Draft) {
        if self.shown == to {
            return self.prepend_draft(draft);
        }
        let merged = match self.drafts.remove(&to) {
            Some(mut own) => {
                own.prepend(draft);
                own
            }
            None => draft,
        };
        self.drafts.insert(to, merged);
    }

    fn reset_editing(&mut self) {
        self.text_changed();
        self.history.clear();
        (self.popup, self.dismissed, self.composing) = (None, None, false);
    }

    fn replace(&mut self, text: &str) {
        self.content = Content::with_text(text);
        let line = self.content.line_count().saturating_sub(1);
        let column = self.content.line(line).map_or(0, |l| l.text.len());
        self.content.move_to(Cursor { position: Position { line, column }, selection: None });
        self.text_changed();
    }

    fn set_text(&mut self, text: &str) -> Task<AppMessage> {
        self.history.break_group();
        self.history.begin(EditKind::Other, self.snapshot());
        self.replace(text);
        iced::widget::operation::focus(EDITOR_ID)
    }

    fn text_changed(&mut self) {
        self.can_send = !self.content.is_empty() && self.content.lines().any(|line| !line.text.trim().is_empty());
        self.keyword = self.content.lines().any(|line| highlight::has_keyword(&line.text));
        for image in &mut self.images {
            let token = highlight::image_token(image.n);
            image.shown = self.content.lines().any(|line| line.text.contains(&token));
        }
    }

    fn after_word(&self) -> bool {
        let cursor = self.content.cursor();
        let line = self.content.line(cursor.position.line);
        cursor.selection.is_none() && line.and_then(|l| l.text.get(..cursor.position.column)?.chars().next_back()).is_some_and(|c| !c.is_whitespace())
    }

    fn insert_word(&mut self, word: &str) {
        let text = if self.after_word() { format!(" {word} ") } else { format!("{word} ") };
        self.history.break_group();
        self.edit(Action::Edit(Edit::Paste(Arc::new(text))));
        self.history.break_group();
    }

    /// Applies an editor action; `true` when an `@` popup opened and wants the files.
    fn edit(&mut self, action: Action) -> bool {
        if !matches!(action, Action::Scroll { .. }) {
            self.open = None;
        }
        let kind = match &action {
            Action::Scroll { .. } => {
                self.content.perform(action);
                return self.refresh_popup();
            }
            Action::Edit(edit) => edit_kind(edit),
            _ => {
                self.history.break_group();
                self.content.perform(action);
                return self.refresh_popup();
            }
        };
        if self.history.continues(kind) {
            self.content.perform(action);
            self.history.extend(kind);
        } else {
            let before = self.snapshot();
            let line_count = self.content.line_count();
            self.content.perform(action);
            let moved = self.content.cursor() != before.cursor || self.content.line_count() != line_count;
            if !moved && self.content.text() == before.text { self.history.break_group() } else { self.history.begin(kind, before) }
        }
        self.text_changed();
        self.refresh_popup()
    }

    fn step(&mut self, step: fn(&mut History, Snapshot) -> Option<Snapshot>) -> bool {
        let current = self.snapshot();
        let Some(target) = step(&mut self.history, current) else { return false };
        self.content = Content::with_text(&target.text);
        self.content.move_to(target.cursor);
        self.text_changed();
        self.refresh_popup()
    }

    fn remove_image(&mut self, n: u32) -> bool {
        let token = highlight::image_token(n);
        let before = self.snapshot();
        if before.text.contains(&token) {
            let text = before.text.replace(&format!("{token} "), "").replace(&token, "");
            self.history.break_group();
            self.history.begin(EditKind::Other, before);
            self.replace(&text);
        }
        self.refresh_popup()
    }

    /// Moves queued messages back into the editor, ahead of what is typed.
    fn unqueue(&mut self) {
        let queued: Vec<String> = self.queue.items.drain(..).map(|m| m.text).collect();
        if queued.is_empty() {
            return;
        }
        let before = self.snapshot();
        let text = queued.into_iter().chain((!before.text.trim().is_empty()).then(|| before.text.clone())).collect::<Vec<_>>().join("\n\n");
        self.history.break_group();
        self.history.begin(EditKind::Other, before);
        self.replace(&text);
        self.popup = None;
    }

    /// The prompt for `message`, with its mentioned files and images attached.
    fn prompt(&mut self, message: &str) -> Prompt {
        let mut attachments = input::resolve(message, |path| self.mentions.iter().chain(&self.files).any(|m| m == path));
        for image in &self.images {
            if message.contains(&highlight::image_token(image.n)) && !attachments.iter().any(|a| a.path == image.path) {
                attachments.push(Attachment { path: image.path.clone(), mime: loa_util::text::mime_of(&image.path).map(str::to_owned) });
            }
        }
        if self.queue.items.is_empty() && self.content.is_empty() {
            self.mentions.clear();
            self.images.clear();
            self.next_image = 0;
        }
        Prompt { text: message.to_owned(), attachments, by: String::new() }
    }

    fn accept(&mut self, row: Option<usize>) {
        let Some(popup) = self.visible_popup() else { return };
        let Some(&index) = popup.matches.get(row.unwrap_or(popup.selected)) else { return };
        let trigger = popup.trigger.clone();
        let replacement = match trigger.kind {
            PopupKind::Command => format!("/{} ", self.commands[index].name),
            PopupKind::File => {
                let path = self.files[index].clone();
                let token = input::token(&path);
                if !self.mentions.contains(&path) {
                    self.mentions.push(path);
                }
                format!("{token} ")
            }
        };
        let before = self.snapshot();
        self.history.break_group();
        let at = |column| Position { line: trigger.line, column };
        self.content.move_to(Cursor { position: at(trigger.end), selection: Some(at(trigger.start)) });
        self.content.perform(Action::Edit(Edit::Paste(Arc::new(replacement))));
        self.text_changed();
        self.history.begin(EditKind::Other, before);
        (self.popup, self.dismissed) = (None, None);
    }

    /// Opens, updates or closes the popup for the word under the cursor; `true` when a file popup just opened.
    fn refresh_popup(&mut self) -> bool {
        let cursor = self.content.cursor();
        let line = self.content.line(cursor.position.line).filter(|_| cursor.selection.is_none());
        let Some(trigger) = line.and_then(|l| input::detect(cursor.position.line, &l.text, cursor.position.column)) else {
            (self.popup, self.dismissed) = (None, None);
            return false;
        };
        if self.dismissed.as_ref().is_some_and(|d| d.same_anchor(&trigger)) {
            self.popup = None;
            return false;
        }
        self.dismissed = None;
        let previous = self.popup.take().filter(|p| p.trigger.same_anchor(&trigger));
        let files = previous.is_none() && trigger.kind == PopupKind::File;
        let selected = previous.filter(|p| p.trigger.query == trigger.query).map_or(0, |p| p.selected);
        let matches = self.matches(&trigger);
        self.popup = Some(Popup { selected: selected.min(matches.len().saturating_sub(1)), trigger, matches });
        files
    }

    fn refilter(&mut self) {
        let Some(trigger) = self.popup.as_ref().map(|p| p.trigger.clone()) else { return };
        let matches = self.matches(&trigger);
        if let Some(p) = &mut self.popup {
            (p.selected, p.matches) = (p.selected.min(matches.len().saturating_sub(1)), matches);
        }
    }

    fn matches(&self, trigger: &Trigger) -> Vec<usize> {
        match trigger.kind {
            PopupKind::Command => crate::kit::text::filter(&trigger.query, self.commands.iter().map(|c| c.name.as_str()), MAX_ITEMS),
            PopupKind::File => crate::kit::text::filter(&trigger.query, self.files.iter().map(String::as_str), MAX_ITEMS),
        }
    }

    fn visible_popup(&self) -> Option<&Popup> { self.popup.as_ref().filter(|p| !p.matches.is_empty()) }
}

fn own(msg: Message) -> AppMessage { AppMessage::Sessions(crate::sessions::Msg::Composer(msg)) }

/// Whether a turn runs or is starting for the shown session.
pub fn busy(app: &App) -> bool { app.sessions.composer.sending || app.live.active().is_some_and(|s| s.harness.is_some() && s.busy()) }

/// The `/` commands: the app's, then the harness's own from the latest list its adapter recorded.
pub fn refresh_commands(app: &mut App) {
    let mut commands: Vec<Command> = crate::commands::slash_rows().map(|(name, description)| Command { name: name.to_owned(), description: description.to_owned() }).collect();
    let listed = app.live.active().and_then(|s| s.dom.iter().filter(|node| node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some(COMMANDS_EXT)).max_by_key(|node| node.id));
    if let Some(listed) = listed {
        let harness = listed.str_attr(attr::HARNESS).unwrap_or("harness");
        let json = serde_json::from_str::<serde_json::Value>(&listed.text).unwrap_or_default();
        let list = json.get("commands").or_else(|| json.get("availableCommands")).and_then(serde_json::Value::as_array);
        for command in list.into_iter().flatten() {
            let Some(name) = command.get("name").and_then(serde_json::Value::as_str) else { continue };
            if !commands.iter().any(|known| known.name == name) {
                let description = command.get("description").and_then(serde_json::Value::as_str).unwrap_or_default();
                commands.push(Command { name: name.to_owned(), description: format!("{harness}: {description}") });
            }
        }
    }
    let state = &mut app.sessions.composer;
    state.commands = commands;
    state.refilter();
}

/// The composer follows the active session: the old one keeps the editor as its draft and the new one's draft comes back.
/// Shown again while idle, its queued messages move back into the editor.
pub fn follow(app: &mut App) {
    let shown = app.live.active.clone();
    let starting = app.live.starting.is_some();
    let idle = !busy(app);
    let state = &mut app.sessions.composer;
    if shown != state.shown {
        let left = std::mem::replace(&mut state.shown, shown);
        if left.is_some() || !state.sending || starting {
            state.sending = false;
            state.unqueue();
            let draft = state.take_draft();
            if !draft.is_empty() {
                state.drafts.insert(left, draft);
            }
            if let Some(draft) = state.drafts.remove(&state.shown) {
                state.restore_draft(draft);
            }
        }
    } else if idle {
        state.unqueue();
    }
    refresh_commands(app);
}

/// A session started: the draft carried from the session it replaces lands in it.
pub fn started(app: &mut App, id: &SessionId) {
    let state = &mut app.sessions.composer;
    if let Some(draft) = state.carried.take() {
        state.hand_over(Some(id.clone()), draft);
    }
}

/// A start failed: the composer is idle and the carried draft goes back to the center.
pub fn start_failed(app: &mut App) {
    let state = &mut app.sessions.composer;
    state.sending = false;
    if let Some(draft) = state.carried.take() {
        state.hand_over(None, draft);
    }
}

/// Session `id` closed: its draft moves to its successor, if one was named.
pub fn closed(app: &mut App, id: &SessionId) {
    let state = &mut app.sessions.composer;
    let draft = state.drafts.remove(&Some(id.clone()));
    match (state.successors.remove(id), draft) {
        (Some(Some(successor)), Some(draft)) => state.hand_over(Some(successor), draft),
        (Some(None), Some(mut draft)) => {
            if let Some(earlier) = state.carried.take() {
                draft.prepend(earlier);
            }
            state.carried = Some(draft);
        }
        _ => {}
    }
}

/// The turn ended, or a submit could not start one: the next queued message goes out.
pub fn release(app: &mut App) -> Task<AppMessage> {
    let state = &mut app.sessions.composer;
    state.sending = false;
    let Some(next) = state.queue.pop_sendable() else { return Task::none() };
    let text = next.text.trim().to_owned();
    send_text(app, &text)
}

/// A prompt that couldn't be sent goes back into the editor, ahead of anything typed since.
pub fn give_back(app: &mut App, text: &str) -> Task<AppMessage> {
    let state = &mut app.sessions.composer;
    state.sending = false;
    let typed = state.content.text();
    let text = if typed.trim().is_empty() { text.to_owned() } else { format!("{text}\n\n{}", typed.trim_end()) };
    state.set_text(&text).map(|never: AppMessage| never)
}

/// Interrupts the turn; queued messages go back into the editor.
pub fn stop(app: &mut App) -> Task<AppMessage> {
    if !busy(app) && !app.live.active().is_some_and(crate::live::Session::busy) {
        return Task::none();
    }
    app.sessions.composer.unqueue();
    live::interrupt(app)
}

/// Runs `text`: a `/` command of the app's runs here, anything else goes to the active session or starts one.
fn send_text(app: &mut App, text: &str) -> Task<AppMessage> {
    if let Some((command, args)) = crate::commands::find_slash(text) {
        // Not a turn: the composer is ready again and a message queued behind the command goes out.
        let task = (command.run)(app, args);
        return Task::batch([task, release(app)]);
    }
    let prompt = app.sessions.composer.prompt(text);
    app.sessions.composer.sending = true;
    match app.live.active.clone() {
        Some(id) => live::send(app, id, prompt),
        None => live::start(app, Some(prompt)),
    }
}

fn submit(app: &mut App) -> Task<AppMessage> {
    let state = &mut app.sessions.composer;
    let Some(message) = Some(state.content.text().trim().to_owned()).filter(|m| !m.is_empty()) else { return Task::none() };
    state.content = Content::new();
    state.text_changed();
    state.history.clear();
    (state.popup, state.dismissed) = (None, None);
    if busy(app) {
        app.sessions.composer.queue.push(message);
        return Task::none();
    }
    send_text(app, &message)
}

/// A file dropped on a window: an image gets a card, anything else is mentioned by path.
pub fn file_dropped(app: &mut App, path: PathBuf) -> Task<AppMessage> {
    if is_image(&path) {
        let size = image::image_dimensions(&path).ok();
        return attach_image(app, path, size);
    }
    let state = &mut app.sessions.composer;
    let path = path.to_string_lossy().into_owned();
    if !state.mentions.contains(&path) {
        state.mentions.push(path.clone());
    }
    state.insert_word(&input::token(&path));
    iced::widget::operation::focus(EDITOR_ID)
}

fn attach_image(app: &mut App, path: PathBuf, size: Option<(u32, u32)>) -> Task<AppMessage> {
    let state = &mut app.sessions.composer;
    state.next_image += 1;
    let n = state.next_image;
    state.images.push(Image { n, path, size, shown: false });
    state.insert_word(&highlight::image_token(n));
    iced::widget::operation::focus(EDITOR_ID)
}

/// Whether a dropped file is an image the composer attaches as a card.
pub fn is_image(path: &Path) -> bool { loa_util::text::mime_of(path).is_some_and(|mime| mime.starts_with("image/") && mime != "image/svg+xml") }

/// The clipboard's image saved as a PNG in `dir`; `None` when it holds none.
fn read_clipboard_image(dir: &Path) -> Result<Option<(PathBuf, u32, u32)>, String> {
    let Ok(mut clipboard) = arboard::Clipboard::new() else { return Ok(None) };
    let image = match clipboard.get_image() {
        Ok(image) => image,
        Err(arboard::Error::ContentNotAvailable | arboard::Error::ConversionFailure) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let (w, h) = (u32::try_from(image.width).map_err(|e| e.to_string())?, u32::try_from(image.height).map_err(|e| e.to_string())?);
    let pixels = image::RgbaImage::from_raw(w, h, image.bytes.into_owned()).ok_or("the clipboard image has the wrong size")?;
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let path = dir.join(format!("{}.png", live::new_session_id()));
    pixels.save_with_format(&path, image::ImageFormat::Png).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some((path, w, h)))
}

pub fn update(app: &mut App, msg: Message) -> Task<AppMessage> {
    let focus = matches!(msg, Message::Send | Message::PopupAccept(Some(_)) | Message::MentionPressed);
    let state = &mut app.sessions.composer;
    if matches!(msg, Message::Picked(_) | Message::PickerClosed) {
        state.open = None;
    }
    let mut wants_files = false;
    let task = match msg {
        Message::Edit(action) => {
            wants_files = state.edit(action);
            Task::none()
        }
        Message::Submit | Message::Send => submit(app),
        Message::Interrupt => stop(app),
        Message::Undo => {
            wants_files = state.step(History::undo);
            Task::none()
        }
        Message::Redo => {
            wants_files = state.step(History::redo);
            Task::none()
        }
        Message::PopupStep(by) => {
            state.popup.iter_mut().for_each(|p| p.step(by));
            Task::none()
        }
        Message::PopupAccept(row) => {
            state.accept(row);
            Task::none()
        }
        Message::PopupClose => {
            state.dismissed = state.popup.take().map(|p| p.trigger);
            Task::none()
        }
        Message::Queue(id, text) => {
            state.queue.edit(id, text);
            Task::none()
        }
        Message::Toggle(picker) => {
            state.open = (state.open != Some(picker)).then_some(picker);
            Task::none()
        }
        Message::Picked(message) => app.update(*message),
        Message::PickerClosed => Task::none(),
        Message::Composing(composing) => {
            state.composing = composing;
            Task::none()
        }
        Message::MentionPressed => {
            let mention = if state.after_word() { " @" } else { "@" };
            wants_files = state.edit(Action::Edit(Edit::Paste(Arc::new(mention.to_owned()))));
            Task::none()
        }
        Message::PasteImage => {
            let dir = app.services.dirs.data.join("pasted");
            let read = async move { tokio::task::spawn_blocking(move || read_clipboard_image(&dir)).await.unwrap_or_else(|error| Err(error.to_string())) };
            Task::perform(read, |pasted| own(Message::ImagePasted(pasted)))
        }
        Message::ImagePasted(Ok(Some((path, w, h)))) => attach_image(app, path, Some((w, h))),
        Message::ImagePasted(Ok(None)) => Task::none(),
        Message::ImagePasted(Err(error)) => {
            app.notify(format!("Can't paste the image: {error}"));
            Task::none()
        }
        Message::RemoveImage(n) => {
            wants_files = state.remove_image(n);
            Task::none()
        }
        Message::Shimmer(now) => {
            state.now = now;
            if !state.blurred {
                state.shimmer = working::phase_at(now);
            }
            Task::none()
        }
        Message::Access(id) => live::set_access(app, id),
        Message::Folder(path) => workspace::switch_folder(app, path),
        Message::Browse => workspace::browse(app),
    };
    if wants_files {
        let _ = crate::panels::files::refresh(app);
        let files = crate::panels::files::paths(app);
        let state = &mut app.sessions.composer;
        state.files = files;
        state.refilter();
    }
    if focus { Task::batch([task, iced::widget::operation::focus(EDITOR_ID)]) } else { task }
}

pub fn subscription(app: &App) -> Subscription<AppMessage> {
    let state = &app.sessions.composer;
    let events = iced::event::listen_with(|event, _, _| match event {
        iced::Event::InputMethod(input_method::Event::Preedit(content, _)) => Some(own(Message::Composing(!content.is_empty()))),
        iced::Event::InputMethod(input_method::Event::Closed) => Some(own(Message::Composing(false))),
        _ => None,
    });
    let mut subscriptions = vec![events];
    if state.open.is_some() {
        subscriptions.push(iced::event::listen_with(|event, _, _| match event {
            iced::Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(Named::Escape), .. }) => Some(own(Message::PickerClosed)),
            _ => None,
        }));
    }
    let working = indicator(app).is_some();
    let tick = match (!state.blurred, state.keyword) {
        (true, true) => Some(working::EVERY_STEP),
        (true, false) => working.then_some(working::FRAME),
        (false, _) => working.then_some(working::UNFOCUSED),
    };
    subscriptions.extend(tick.map(|every| working::ticks(every).map(|now| own(Message::Shimmer(now)))));
    Subscription::batch(subscriptions)
}

/// What the shown session's agent is doing; nothing while no harness runs it.
fn activity(app: &App) -> Activity {
    app.live.active().filter(|s| s.harness.is_some()).map_or(Activity::Idle, |s| Activity::of(&s.dom))
}

/// The working indicator's label; hidden while idle or waiting on a decision.
fn indicator(app: &App) -> Option<String> {
    let running = app.live.active().is_some_and(|s| s.harness.is_some() && s.busy());
    match (busy(app), activity(app)) {
        (false, _) | (_, Activity::Waiting) => None,
        (_, Activity::Working { label, .. }) => Some(label),
        (true, Activity::Idle) if running => Some(working::WORKING.to_owned()),
        (true, Activity::Idle) => Some(working::STARTING.to_owned()),
    }
}

/// A picker row: label, note, check on the current one; `on` runs when picked, none makes it inert.
pub struct Choice {
    pub label: String,
    pub detail: Option<String>,
    pub current: bool,
    pub on: Option<AppMessage>,
}

/// A ghost chip with a menu of `choices` that floats from it; `compact` for the bar above the editor.
pub fn picker<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, two_line: bool, choices: Vec<Choice>) -> Element<'a, AppMessage> {
    let menu_width = if two_line { width(LayoutRole::ListWidth) } else { width(LayoutRole::NavWidth) };
    let rows = choices.into_iter().map(|c| option_row(c.label, c.detail, c.current, two_line, c.on.map(|on| own(Message::Picked(Box::new(on))))));
    let menu = container(column(rows).spacing(sp(Sp::Xs))).padding(sp(Sp::Xs)).width(menu_width).style(kit::container(Surface::Popup));
    picker_with(app, id, glyph, label, compact, menu.into())
}

/// A ghost chip whose open menu is `menu`; its rows close the menu with [`picked`].
pub fn picker_with<'a>(app: &'a App, id: &'static str, glyph: Icon, label: String, compact: bool, menu: Element<'a, AppMessage>) -> Element<'a, AppMessage> {
    let size = if compact { ts(T::Caption) } else { ts(T::Body) };
    let (label_size, font) = (if compact { ts(T::Caption) } else { ts(T::Label) }, tokens().font(if compact { T::Caption } else { T::Label }));
    // The project chip takes at most a third of the bar.
    let label = if id == "project" { ellipsize_text(&label, app.sessions.composer.bar_width.get() / 3.0 - 2.0 * size - 3.0 * sp(Sp::S), label_size, font, EllipsisMode::End) } else { label };
    let content = row![icon(glyph, size).style(kit::tint(Tone::Muted)), text(label).size(label_size).wrapping(text::Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
    toggle(app, id, content.into(), compact, menu)
}

/// The message a custom menu row sends: closes the menu, then runs `message`.
pub fn picked(message: AppMessage) -> AppMessage { own(Message::Picked(Box::new(message))) }

fn toggle<'a>(app: &'a App, id: &'static str, content: Element<'a, AppMessage>, compact: bool, menu: Element<'a, AppMessage>) -> Element<'a, AppMessage> {
    let open = app.sessions.composer.open == Some(id);
    let chevron = icon(if open { Icon::ChevronUp } else { Icon::ChevronDown }, ts(T::Caption)).style(kit::tint(Tone::Faint));
    let content = row![content, chevron].spacing(if compact { sp(Sp::Xs) } else { sp(Sp::S) }).align_y(Center);
    let padding = if compact { [sp(Sp::Xs) / 2.0, sp(Sp::Xs)] } else { [sp(Sp::Xs), sp(Sp::S)] };
    let button = button(content).padding(padding).style(kit::button(ButtonKind::Tab { active: open })).on_press(own(Message::Toggle(id)));
    popover(button, open.then_some(menu)).own_width().on_dismiss(own(Message::PickerClosed)).into()
}

fn option_row<'a>(label: String, detail: Option<String>, current: bool, two_line: bool, pick: Option<AppMessage>) -> Element<'a, AppMessage> {
    let detail = detail.map(|d| text(d).size(ts(T::Caption)).style(kit::text(Tone::Muted)));
    let label = text(label).size(ts(T::Body));
    let content = if two_line { row![column![label].push(detail).spacing(sp(Sp::Xs)).width(Length::Fill)] } else { row![label].push(detail).push(space::horizontal()) };
    let content = content.push(current.then(|| icon(Icon::Check, ts(T::Body)))).spacing(sp(Sp::S)).align_y(Center);
    button(content).padding(sp(Sp::S)).width(Length::Fill).style(kit::button(ButtonKind::Row { selected: false })).on_press_maybe(pick).into()
}

/// `content` with `label` as a tooltip above it.
pub fn tip<'a>(content: impl Into<Element<'a, AppMessage>>, label: impl text::IntoFragment<'a>) -> Element<'a, AppMessage> {
    let tip = container(text(label).size(ts(T::Caption))).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::container(Surface::Popup));
    tooltip(content, tip, tooltip::Position::Top).into()
}

/// `medium` reads `Medium`.
pub fn capitalized(label: &str) -> String {
    let mut chars = label.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn access_chip(app: &App) -> Option<Element<'_, AppMessage>> {
    let (options, current) = live::access_options(app);
    if options.is_empty() {
        return None;
    }
    let label = options.iter().find(|(id, ..)| *id == current).map_or("Permissions", |(_, label, _)| *label).to_owned();
    let choices = options.iter().map(|(id, label, detail)| Choice { label: (*label).to_owned(), detail: Some((*detail).to_owned()), current: *id == current, on: Some(own(Message::Access((*id).to_owned()))) }).collect();
    Some(picker(app, "access", Icon::Shield, label, false, true, choices))
}

fn mode_chip(app: &App) -> Element<'_, AppMessage> {
    let mode = app.live.active().map_or(SessionMode::Normal, live::Session::mode);
    let choices = SessionMode::ALL.iter().map(|m| Choice { label: m.as_str().to_owned(), detail: None, current: *m == mode, on: Some(AppMessage::Run(format!("composer.mode.{}", m.as_str()))) }).collect();
    picker(app, "mode", Icon::FileText, capitalized(mode.as_str()), true, false, choices)
}

/// The folder chip: the folder and git branch; its menu lists recent folders, then Browse and Files.
fn folder_chip(app: &App) -> Element<'_, AppMessage> {
    let cwd = app.live.active().and_then(live::Session::cwd).unwrap_or_else(|| app.live.cwd.clone());
    let current = workspace::chip(&cwd);
    width_responsive(move |available| {
        let font = tokens().font(T::Label);
        let size = ts(T::Label);
        let (path, branch) = fit_folder_parts(&current, available, size, font);
        let mut chip = row![icon(Icon::Folder, ts(T::Body)).style(kit::tint(Tone::Muted)), text(path).size(size).font(font).wrapping(text::Wrapping::None)].spacing(sp(Sp::S)).align_y(Center);
        if let Some(branch) = branch {
            chip = chip.push(icon(Icon::GitFork, size).style(kit::tint(Tone::Faint))).push(text(branch).size(size).font(font).style(kit::text(Tone::Faint)).wrapping(text::Wrapping::None));
        }
        let folders = std::iter::once(cwd.clone()).chain(app.shell.workspace.recent.iter().filter(|f| **f != cwd).cloned());
        let mut choices: Vec<Choice> = folders.map(|folder| {
            let shown = workspace::chip(&folder);
            Choice { label: shown.path, detail: shown.branch, current: folder == cwd, on: Some(own(Message::Folder(folder))) }
        }).collect();
        choices.push(Choice { label: "Choose another folder…".to_owned(), detail: None, current: false, on: Some(own(Message::Browse)) });
        choices.push(Choice { label: "Show in Files".to_owned(), detail: None, current: false, on: Some(AppMessage::Run("tab.files".into())) });
        let rows = choices.into_iter().map(|c| option_row(c.label, c.detail, c.current, false, c.on.map(picked)));
        let menu = container(column(rows).spacing(sp(Sp::Xs))).padding(sp(Sp::Xs)).width(width(LayoutRole::ListWidth)).style(kit::container(Surface::Popup));
        let open = app.sessions.composer.open == Some("folder");
        let chip = toggle(app, "folder", chip.into(), false, menu.into());
        let chip = if open { chip } else { tip(chip, current.full.clone()) };
        container(chip).id(WORKSPACE_CHIP_ID).max_width(available).clip(true).into()
    })
}

fn fit_folder_parts(chip: &Chip, available: f32, size: f32, font: iced::Font) -> (String, Option<String>) {
    let budget = (available - 2.0 * sp(Sp::S) - sp(Sp::S) - ts(T::Caption) - ts(T::Body) - sp(Sp::S) - if chip.branch.is_some() { 2.0 * sp(Sp::S) + size } else { 0.0 }).max(0.0);
    let path_w = measure_text_width(&chip.path, size, font);
    let branch_w = chip.branch.as_deref().map_or(0.0, |b| measure_text_width(b, size, font));
    if path_w + branch_w <= budget {
        return (chip.path.clone(), chip.branch.clone());
    }
    match chip.branch.as_deref() {
        None => (ellipsize_text(&chip.path, budget, size, font, EllipsisMode::Path), None),
        Some(branch) => {
            let path_budget = (budget - branch_w.min(budget * 0.35)).min(path_w).max(0.0);
            let path = ellipsize_text(&chip.path, path_budget, size, font, EllipsisMode::Path);
            let rest = (budget - measure_text_width(&path, size, font)).max(0.0);
            (path, Some(ellipsize_text(branch, rest, size, font, EllipsisMode::End)))
        }
    }
}

pub fn view(app: &App) -> Element<'_, AppMessage> {
    let state = &app.sessions.composer;
    let is_busy = busy(app);
    let ctx = KeyContext { popup_open: state.visible_popup().is_some(), composing: state.composing, busy: is_busy, selection: state.content.cursor().selection.is_some() };
    let harness = app.live.active().and_then(live::Session::harness_id).or(app.live.harness.as_deref());
    let placeholder = match harness {
        _ if is_busy => "Queue a message…".to_owned(),
        Some(h) => format!("Ask {} anything. Type / for commands", app.services.harnesses.label(h)),
        None => "Ask anything. Type / for commands".to_owned(),
    };
    let editor = iced::widget::text_editor(&state.content).id(EDITOR_ID).placeholder(placeholder).on_action(|a| own(Message::Edit(a))).height(Length::Shrink);
    let editor = editor.min_height(2.6 * ts(T::Body)).max_height(MAX_EDITOR_HEIGHT).padding(sp(Sp::S)).size(ts(T::Body)).style(editor_style);
    let editor = editor.key_binding(move |press| input::bind(press, ctx));
    let phase = if state.keyword { state.shimmer } else { 0 };
    let editor = editor.highlight_with::<highlight::Highlighter>(highlight::Settings { phase }, highlight::format);
    let (glyph, size, on_press, label) = if is_busy { (Icon::Square, ts(T::Caption), Some(own(Message::Interrupt)), STOP_LABEL) } else { (Icon::ArrowUp, ts(T::Heading), state.can_send.then(|| own(Message::Send)), SEND_LABEL) };
    let tint = kit::tint(if on_press.is_some() { Tone::OnAccent } else { Tone::Faint });
    let action = button(icon(glyph, size).style(tint)).width(2.0 * ts(T::Body)).height(2.0 * ts(T::Body)).padding(ts(T::Body) - size / 2.0);
    let mention = button(icon(Icon::Plus, ts(T::Heading)).style(kit::tint(Tone::Muted))).padding(sp(Sp::Xs)).style(kit::button(ButtonKind::Ghost));
    let controls = row![tip(mention.on_press(own(Message::MentionPressed)), MENTION_LABEL)].spacing(sp(Sp::Xs)).align_y(Center);
    let chips = [settings::harness::chip(app), settings::models::model_chip(app), settings::workflows::chip(app), settings::models::effort_chip(app), access_chip(app), settings::workflows::rules(app)];
    let controls = controls.extend(chips.into_iter().flatten()).push(space::horizontal()).push(tip(action.style(kit::button(ButtonKind::Accent)).on_press_maybe(on_press), label));
    let controls = container(controls).padding(Padding { top: sp(Sp::Xs), ..Padding::new(sp(Sp::M)) });
    let editor = container(editor).padding(Padding { bottom: 0.0, ..Padding::new(sp(Sp::M)) });
    let images = state.images.iter().any(|image| image.shown).then(|| image_cards(state));
    let started = match activity(app) {
        Activity::Working { started, .. } => started,
        _ => None,
    };
    let running = app.live.active().is_some_and(|s| s.harness.is_some() && s.busy());
    let working = indicator(app).map(|label| working::view(label, running.then(|| working::trailer(started, state.now)), state.shimmer).map(own));
    let frame = container(column![slot(working), slot(images), editor, controls]).width(Length::Fill).style(kit::container(Surface::Raised));
    let queue = (!state.queue.items.is_empty()).then(|| queue_view(state));
    let popup = state.visible_popup().filter(|_| state.open.is_none()).map(|popup| popup_view(state, popup));
    let bar = width_responsive(move |available| {
        app.sessions.composer.bar_width.set(available);
        row![].push(settings::projects::chip(app)).push(mode_chip(app)).push(folder_chip(app)).spacing(sp(Sp::Xs)).align_y(Center).into()
    });
    popover(column![slot(queue), bar, frame].spacing(sp(Sp::S)), popup).into()
}

fn slot(content: Option<Element<'_, AppMessage>>) -> Element<'_, AppMessage> { content.unwrap_or_else(|| space().into()) }

fn image_cards(state: &State) -> Element<'_, AppMessage> {
    let bold = iced::Font { weight: iced::font::Weight::Bold, ..iced::Font::DEFAULT };
    let cards = state.images.iter().filter(|image| image.shown).map(|image| {
        let color = highlight::image_color(image.n);
        let remove = button(muted(Icon::X, ts(T::Caption))).padding(sp(Sp::Xs) / 2.0).style(kit::button(ButtonKind::Ghost)).on_press(own(Message::RemoveImage(image.n)));
        let header = row![colored(Icon::Image, ts(T::Body), color), text(format!("#{}", image.n)).size(ts(T::Caption)).font(bold).color(color), space::horizontal(), remove].spacing(sp(Sp::Xs)).align_y(Center);
        let thumbnail = iced::widget::image(iced::widget::image::Handle::from_path(&image.path)).width(Length::Fill).height(sp(Sp::Xl) * 2.5).content_fit(ContentFit::Contain);
        let size = image.size.map_or_else(String::new, |(w, h)| format!("{w}x{h}"));
        let card = column![header, thumbnail, text(size).size(ts(T::Caption)).color(color)].spacing(sp(Sp::Xs)).align_x(Center);
        container(card).width(width(LayoutRole::NavWidth) / 2.0).padding(sp(Sp::S)).style(move |_: &Theme| container::Style { border: Border { color, width: 1.0, radius: 8.0.into() }, ..container::Style::default() }).into()
    });
    container(row(cards).spacing(sp(Sp::S))).padding(Padding { bottom: 0.0, ..Padding::new(sp(Sp::M)) }).into()
}

fn queue_view(state: &State) -> Element<'_, AppMessage> {
    let rows = state.queue.items.iter().map(|item| {
        let id = item.id;
        let input = text_input("Empty message is skipped", &item.text).on_input(move |text| own(Message::Queue(id, Some(text)))).size(ts(T::Label)).width(Length::Fill);
        let remove = button(muted(Icon::X, ts(T::Body))).padding(sp(Sp::Xs)).style(kit::button(ButtonKind::Row { selected: false })).on_press(own(Message::Queue(id, None)));
        row![text("Queued").size(ts(T::Caption)).style(kit::text(Tone::Muted)), input, tip(remove, REMOVE_QUEUED_LABEL)].spacing(sp(Sp::S)).align_y(Center).into()
    });
    container(column(rows).spacing(sp(Sp::Xs))).padding(sp(Sp::S)).style(kit::container(Surface::Popup)).width(Length::Fill).into()
}

fn popup_view<'a>(state: &'a State, popup: &'a Popup) -> Element<'a, AppMessage> {
    let first = popup.selected.saturating_sub(VISIBLE_POPUP_ROWS - 1);
    let rows = popup.matches.iter().enumerate().skip(first).take(VISIBLE_POPUP_ROWS).map(|(n, &index)| {
        let label = match popup.trigger.kind {
            PopupKind::Command => {
                let command = &state.commands[index];
                row![text(format!("/{}", command.name)).size(ts(T::Body)), text(&command.description).size(ts(T::Caption)).style(kit::text(Tone::Muted))].spacing(sp(Sp::M))
            }
            PopupKind::File => row![muted(Icon::FileText, ts(T::Body)), text(&state.files[index]).size(ts(T::Body))].spacing(sp(Sp::S)),
        };
        let style = kit::button(ButtonKind::Row { selected: n == popup.selected });
        button(label.align_y(Center)).padding(sp(Sp::S)).style(style).width(Length::Fill).on_press(own(Message::PopupAccept(Some(n)))).into()
    });
    let title = if popup.trigger.kind == PopupKind::Command { "Commands" } else { "Files" };
    let header = container(text(title).size(ts(T::Caption)).style(kit::text(Tone::Muted))).padding([sp(Sp::Xs), sp(Sp::S)]);
    container(column![header, column(rows).spacing(sp(Sp::Xs))].spacing(sp(Sp::Xs))).padding(sp(Sp::Xs)).style(kit::container(Surface::Popup)).width(Length::Fill).into()
}

fn edit_kind(edit: &Edit) -> EditKind {
    match edit {
        Edit::Insert(c) => EditKind::Insert { whitespace: c.is_whitespace() },
        Edit::Paste(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c != '\n' && c != '\r' => EditKind::Insert { whitespace: c.is_whitespace() },
                _ => EditKind::Other,
            }
        }
        Edit::Backspace | Edit::Delete => EditKind::Delete,
        _ => EditKind::Other,
    }
}

fn editor_style(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    text_editor::Style { background: Background::Color(Color::TRANSPARENT), border: Border::default(), ..kit::editor(theme, status) }
}
