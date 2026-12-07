mod highlight;
mod input;
mod more;
mod working;

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use iced::Alignment::Center;
use iced::widget::text_editor::{self, Action, Content, Cursor, Edit, Position};
use iced::widget::{self as w, button, column, container, row, space};
use iced::{Border, ContentFit, Element, Length, Padding, Subscription, Task, Theme};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Attachment, Feature, HarnessSession, Prompt, QueueKind};
use omgui_session::rewind::DraftAttachments;
use omgui_settings::app::Place;
use omgui_util::error::{Errc, Error};

use super::Key;
use crate::app::{App, Message as AppMessage};
use crate::kit::icons::{Icon, colored, icon, muted};
use crate::kit::style::{self as kit, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, RadiusRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{input as field_input, label, plain, popover, scrollable, tip, width_responsive};
use crate::sessions;
use crate::settings::{self, harness};
use iced::widget::tooltip::Position::Top;
use input::{EditKind, History, KeyContext, Popup, PopupKind, Queue, Snapshot, Trigger};
pub use working::Activity;

const MAX_EDITOR_HEIGHT: f32 = 240.0;
const MAX_ITEMS: usize = 50;
const VISIBLE_POPUP_ROWS: usize = 8;
const GHOST_DELAY: Duration = Duration::from_millis(300);
pub const SEND_LABEL: &str = "Send (Enter)";
pub const STOP_LABEL: &str = "Stop (Esc)";
pub const REMOVE_QUEUED_LABEL: &str = "Remove queued message";
pub const SEND_NOW_LABEL: &str = "Send now";
pub const NOT_QUEUED_LABEL: &str = "That message isn't queued anymore";
pub const DICTATION_LABEL: &str = "Dictate";
pub const DICTATION_STOP_LABEL: &str = "Stop dictation";
pub const DICTATION_STARTING: &str = "Starting microphone…";
pub const DICTATION_LISTENING: &str = "Listening…";
pub const DICTATION_TRANSCRIBING: &str = "Transcribing…";
const ATTACH_PICKER: &str = "composer.attach";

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
    MoreOpen(&'static str),
    MoreSelect(usize),
    Queue(u64, Option<String>),
    MentionPressed,
    UploadFile,
    FileChosen(u64, Result<Option<PathBuf>, String>),
    DictationStart,
    DictationStop(String),
    DictationStarted(String, Result<(), Error>),
    DictationStopped(String, Result<String, Error>),
    PasteImage,
    ImagePasted(Result<Option<(PathBuf, u32, u32)>, String>),
    RemoveImage(u32),
    Predicted(u64, String, Option<String>),
    PredictDue(u64),
    GhostAccept,
    GhostDismiss,
    RemoveQueued(QueueKind, String),
    PromoteQueued(Weak<dyn HarnessSession>, String),
    QueueCall(Result<bool, String>),
}

#[derive(Clone, Debug)]
struct Image {
    n: u32,
    path: PathBuf,
    size: Option<(u32, u32)>,
}

#[derive(Debug)]
pub(super) struct Draft {
    text: String,
    cursor: Cursor,
    images: Vec<Image>,
    mentions: Vec<String>,
    next_image: u32,
}

impl Draft {
    pub(super) fn is_empty(&self) -> bool { self.text.is_empty() }

    pub(super) fn prepend(&mut self, earlier: Draft) {
        if earlier.text.is_empty() {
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

pub struct State {
    content: Content,
    history: History,
    queue: Queue,
    // Explicit bindings on this editor revision, separate from candidates held for queued prompts.
    selected_mentions: Vec<String>,
    mentions: Vec<String>,
    popup: Option<Popup>,
    more_selected: Option<usize>,
    dismissed: Option<Trigger>,
    images: Vec<Image>,
    next_image: u32,
    // Includes unresolved legacy tokens and tokens in a recovered submission awaiting a receipt.
    reserved_images: HashSet<u32>,
    ghost: Option<Ghost>,
    ghost_gen: u64,
    file_picker: Option<u64>,
    pub(super) editor: w::Id,
}

/// A predicted suffix painted at the end of the draft but not yet accepted.
#[derive(Debug)]
struct Ghost {
    suffix: String,
    at: Position,
}

impl Default for State {
    fn default() -> Self {
        Self {
            content: Content::new(), history: History::default(), queue: Queue::default(), selected_mentions: Vec::new(), mentions: Vec::new(), popup: None,
            more_selected: None, dismissed: None, images: Vec::new(), next_image: 0, reserved_images: HashSet::new(), ghost: None, ghost_gen: 0, file_picker: None, editor: w::Id::unique(),
        }
    }
}

impl State {
    pub fn draft(&self) -> String { self.ghost_free() }

    pub(super) fn draft_attachments(&self, text: &str) -> DraftAttachments {
        let mentions = input::resolve(text, |path| self.selected_mentions.iter().any(|known| known == path))
            .into_iter().map(|file| file.path.to_string_lossy().into_owned()).collect();
        let images = self.images.iter().filter(|image| text.contains(&highlight::image_token(image.n)))
            .map(|image| (image.n, image.path.clone())).collect();
        DraftAttachments { mentions, images }
    }

    fn select_mention(&mut self, path: String) {
        if !self.mentions.contains(&path) { self.mentions.push(path.clone()); }
        if !self.selected_mentions.contains(&path) { self.selected_mentions.push(path); }
    }

    pub(super) fn restore_attachments(&mut self, files: DraftAttachments) {
        self.file_picker = None;
        for mention in files.mentions {
            self.select_mention(mention);
        }
        for (n, path) in files.images {
            self.next_image = self.next_image.max(n);
            if !self.images.iter().any(|image| image.n == n) {
                self.images.push(Image { n, path, size: None });
            }
        }
    }

    pub(crate) fn has_restorable_text(&self) -> bool { self.history.texts().any(|text| !text.is_empty()) }

    pub(super) fn is_idle(&self) -> bool { self.draft().is_empty() && self.queue.items.is_empty() }

    fn snapshot(&self) -> Snapshot { Snapshot { text: self.content.text(), cursor: self.content.cursor(), mentions: self.selected_mentions.clone() } }

    fn focus(&self) -> Task<AppMessage> { w::operation::focus(self.editor.clone()) }

    pub(super) fn take_draft(&mut self) -> Draft {
        self.clear_ghost();
        self.unqueue();
        let (text, cursor) = (self.content.text(), self.content.cursor());
        let draft = if self.queue.items.is_empty() {
            Draft { text, cursor, images: std::mem::take(&mut self.images), mentions: std::mem::take(&mut self.mentions), next_image: std::mem::take(&mut self.next_image) }
        } else {
            Draft { text, cursor, images: self.images.clone(), mentions: self.mentions.clone(), next_image: self.next_image }
        };
        self.selected_mentions.clear();
        self.content = Content::new();
        self.reset_editing();
        draft
    }

    pub(super) fn prepend(&mut self, draft: Draft) {
        self.clear_ghost();
        let images = std::mem::take(&mut self.images);
        let mut current = Draft { text: self.content.text(), cursor: self.content.cursor(), images, mentions: std::mem::take(&mut self.mentions), next_image: self.next_image };
        current.prepend(draft);
        self.content = Content::with_text(&current.text);
        self.content.move_to(current.cursor);
        self.selected_mentions.clone_from(&current.mentions);
        (self.images, self.mentions, self.next_image) = (current.images, current.mentions, current.next_image);
        self.reset_editing();
    }

    fn reset_editing(&mut self) {
        self.file_picker = None;
        self.history.clear();
        (self.popup, self.dismissed) = (None, None);
    }

    fn replace(&mut self, text: &str) {
        self.content = Content::with_text(text);
        let line = self.content.line_count().saturating_sub(1);
        let column = self.content.line(line).map_or(0, |l| l.text.len());
        self.content.move_to(Cursor { position: Position { line, column }, selection: None });
    }

    pub(super) fn set_text(&mut self, text: &str) {
        self.file_picker = None;
        self.clear_ghost();
        self.history.break_group();
        self.history.begin(EditKind::Other, self.snapshot());
        self.replace(text);
    }

    pub(super) fn give_back(&mut self, text: &str) -> Task<AppMessage> {
        self.file_picker = None;
        self.clear_ghost();
        let typed = self.content.text();
        let text = if typed.trim().is_empty() { text.to_owned() } else { format!("{text}\n\n{}", typed.trim_end()) };
        self.history.break_group();
        self.history.begin(EditKind::Other, self.snapshot());
        self.replace(&text);
        self.focus()
    }

    pub(super) fn restore_draft(&mut self, recovered: &str, files: DraftAttachments, submitted: &str, workspace_files: &[String]) -> Task<AppMessage> {
        self.clear_ghost();
        let mut existing = self.snapshot();
        let incoming: BTreeSet<_> = highlight::image_tokens(recovered).chain(highlight::image_tokens(submitted))
            .map(|(_, n)| n).chain(files.images.keys().copied()).collect();
        let occupied = self.occupied_images(&existing.text);
        let mut used = occupied.clone();
        used.extend(&incoming);
        // Pending submissions use the journal's numbers. Move the editor's conflicting
        // tokens everywhere they can be restored, including edits no longer on screen.
        for n in incoming.iter().copied().filter(|n| occupied.contains(n)) {
            let previous = self.images.iter_mut().find(|image| image.n == n);
            if previous.as_ref().map(|image| &image.path) == files.images.get(&n) { continue }
            let free = free_image(self.next_image, &used);
            used.insert(free);
            self.next_image = free;
            if let Some(image) = previous { image.n = free; }
            let (old, new) = (highlight::image_token(n), highlight::image_token(free));
            existing.rename_image(&old, &new);
            self.history.rename_image(&old, &new);
            for item in &mut self.queue.items { item.text = item.text.replace(&old, &new); }
        }
        self.reserved_images.extend(highlight::image_tokens(submitted).map(|(_, n)| n));
        existing.mentions = input::resolve(&existing.text, |path| self.selected_mentions.iter().chain(workspace_files).any(|m| m == path))
            .into_iter().map(|a| a.path.to_string_lossy().into_owned()).collect();
        self.selected_mentions.clone_from(&existing.mentions);
        self.restore_attachments(files);
        self.images.sort_by_key(|image| image.n);
        if self.content.text() != existing.text {
            self.content = Content::with_text(&existing.text);
            self.content.move_to(existing.cursor);
        }
        if recovered.is_empty() { return Task::none() }
        let text = if existing.text.is_empty() { recovered.to_owned() } else { format!("{recovered}\n\n{}", existing.text) };
        self.history.break_group();
        self.history.begin(EditKind::Other, existing);
        self.replace(&text);
        self.focus()
    }

    pub(super) fn finish_image_delivery(&mut self) {
        self.reserved_images.clear();
        self.prune_images();
    }

    fn prune_images(&mut self) {
        let text = self.draft();
        let drafts = std::iter::once(text.as_str()).chain(self.history.texts()).chain(self.queue.items.iter().map(|item| item.text.as_str()));
        let retained: HashSet<_> = drafts.flat_map(highlight::image_tokens).map(|(_, n)| n).collect();
        self.images.retain(|image| retained.contains(&image.n) || self.reserved_images.contains(&image.n));
        self.next_image = self.images.iter().map(|image| image.n).max().unwrap_or_default();
    }

    fn occupied_images(&self, text: &str) -> HashSet<u32> {
        let drafts = std::iter::once(text).chain(self.history.texts()).chain(self.queue.items.iter().map(|item| item.text.as_str()));
        self.reserved_images.iter().copied().chain(self.images.iter().map(|image| image.n))
            .chain(drafts.flat_map(highlight::image_tokens).map(|(_, n)| n)).collect()
    }

    fn after_word(&self) -> bool {
        let cursor = self.content.cursor();
        let line = self.content.line(cursor.position.line);
        cursor.selection.is_none() && line.and_then(|l| l.text.get(..cursor.position.column)?.chars().next_back()).is_some_and(|c| !c.is_whitespace())
    }

    fn at_end(&self) -> bool {
        let cursor = self.content.cursor();
        cursor.selection.is_none()
            && self.content.line(cursor.position.line).is_some_and(|line| line.text.len() == cursor.position.column)
            && cursor.position.line + 1 == self.content.line_count()
    }

    /// The draft without its predicted suffix.
    fn ghost_free(&self) -> String {
        let mut text = self.content.text();
        let keep = self.ghost.as_ref().and_then(|ghost| text.strip_suffix(ghost.suffix.as_str())).map_or(text.len(), str::len);
        text.truncate(keep);
        text
    }

    fn can_predict(&self) -> bool {
        self.ghost.is_none() && self.popup.is_none() && self.at_end() && !self.content.is_empty()
    }

    fn show_ghost(&mut self, generation: u64, text: &str, suffix: String) -> bool {
        if generation != self.ghost_gen || !self.can_predict() || self.content.text() != text || suffix.is_empty() || suffix.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
            return false;
        }
        let at = self.content.cursor().position;
        self.content.perform(Action::Edit(Edit::Paste(Arc::new(suffix.clone()))));
        self.content.move_to(Cursor { position: at, selection: None });
        self.ghost = Some(Ghost { suffix, at });
        true
    }

    fn clear_ghost(&mut self) -> Option<(String, String)> {
        self.ghost_gen += 1;
        let ghost = self.ghost.take()?;
        let end = Position { line: ghost.at.line, column: ghost.at.column + ghost.suffix.len() };
        self.content.move_to(Cursor { position: end, selection: Some(ghost.at) });
        self.content.perform(Action::Edit(Edit::Delete));
        self.content.move_to(Cursor { position: ghost.at, selection: None });
        Some((self.content.text(), ghost.suffix))
    }

    fn accept_ghost(&mut self) -> Option<(String, String)> {
        self.ghost.as_ref()?;
        let draft = self.ghost_free();
        let cursor = Cursor { position: self.ghost.as_ref()?.at, selection: None };
        self.history.begin(EditKind::Other, Snapshot { text: draft.clone(), cursor, mentions: self.selected_mentions.clone() });
        let ghost = self.ghost.take()?;
        self.content.perform(Action::Move(text_editor::Motion::DocumentEnd));
        Some((draft, ghost.suffix))
    }

    fn ghost_span(&self) -> Option<(usize, usize, usize)> {
        self.ghost.as_ref().map(|ghost| (ghost.at.line, ghost.at.column, ghost.at.column + ghost.suffix.len()))
    }

    fn insert_word(&mut self, word: &str) {
        let text = if self.after_word() { format!(" {word} ") } else { format!("{word} ") };
        self.history.break_group();
        self.edit(Action::Edit(Edit::Paste(Arc::new(text))));
        self.history.break_group();
    }

    fn edit(&mut self, action: Action) {
        let kind = match &action {
            Action::Edit(edit) => edit_kind(edit),
            Action::Scroll { .. } => return self.content.perform(action),
            _ => {
                self.history.break_group();
                return self.content.perform(action);
            }
        };
        if self.history.continues(kind) {
            self.content.perform(action);
            self.history.extend(kind);
            return;
        }
        let before = self.snapshot();
        let line_count = self.content.line_count();
        self.content.perform(action);
        let moved = self.content.cursor() != before.cursor || self.content.line_count() != line_count;
        if !moved && self.content.text() == before.text { self.history.break_group() } else { self.history.begin(kind, before) }
    }

    fn step(&mut self, step: fn(&mut History, Snapshot) -> Option<Snapshot>) {
        let current = self.snapshot();
        let Some(target) = step(&mut self.history, current) else { return };
        self.content = Content::with_text(&target.text);
        self.content.move_to(target.cursor);
        self.selected_mentions = target.mentions;
    }

    fn remove_image(&mut self, n: u32) {
        let token = highlight::image_token(n);
        let before = self.snapshot();
        if before.text.contains(&token) {
            let text = before.text.replace(&format!("{token} "), "").replace(&token, "");
            self.history.break_group();
            self.history.begin(EditKind::Other, before);
            self.replace(&text);
        }
    }

    pub(super) fn unqueue(&mut self) {
        self.clear_ghost();
        let queued: Vec<String> = self.queue.items.drain(..).map(|m| m.text).collect();
        if queued.is_empty() {
            return;
        }
        let before = self.snapshot();
        self.file_picker = None;
        let text = queued.into_iter().chain((!before.text.trim().is_empty()).then(|| before.text.clone())).collect::<Vec<_>>().join("\n\n");
        self.history.break_group();
        self.history.begin(EditKind::Other, before);
        self.replace(&text);
        self.popup = None;
    }

    fn prompt(&mut self, message: &str, files: &[String], recovered: bool) -> Prompt {
        let mut attachments = input::resolve(message, |path| {
            if recovered { self.selected_mentions.iter().any(|name| name == path) }
            else { self.mentions.iter().chain(files).any(|name| name == path) }
        });
        let mentions = attachments.iter().map(|file| file.path.to_string_lossy().into_owned()).collect();
        let images = self.images.iter().filter(|image| message.contains(&highlight::image_token(image.n)))
            .map(|image| (image.n, image.path.clone())).collect();
        for image in &self.images {
            if message.contains(&highlight::image_token(image.n)) && !attachments.iter().any(|a| a.path == image.path) {
                attachments.push(Attachment { path: image.path.clone(), mime: omgui_util::text::mime_of(&image.path).map(str::to_owned) });
            }
        }
        if recovered {
            self.reserved_images.extend(highlight::image_tokens(message).map(|(_, n)| n));
        }
        self.prune_images();
        if !recovered && self.queue.items.is_empty() && self.content.is_empty() && self.history.texts().next().is_none() {
            self.mentions.clear();
        }
        Prompt { text: message.to_owned(), attachments, editor_files: DraftAttachments { mentions, images }, by: String::new() }
    }

    fn accept(&mut self, row: Option<usize>) {
        let Some(popup) = self.visible_popup() else { return };
        let Some((name, _)) = popup.matches.get(row.unwrap_or(popup.selected)) else { return };
        let trigger = popup.trigger.clone();
        let before = self.snapshot();
        let replacement = match trigger.kind {
            PopupKind::Command => format!("/{name} "),
            PopupKind::File => {
                let path = name.clone();
                let token = input::token(&path);
                self.select_mention(path);
                format!("{token} ")
            }
        };
        self.history.break_group();
        let at = |column| Position { line: trigger.line, column };
        self.content.move_to(Cursor { position: at(trigger.end), selection: Some(at(trigger.start)) });
        self.content.perform(Action::Edit(Edit::Paste(Arc::new(replacement))));
        self.history.begin(EditKind::Other, before);
        (self.popup, self.dismissed) = (None, None);
    }

    fn trigger(&self) -> Option<Trigger> {
        let cursor = self.content.cursor();
        let line = self.content.line(cursor.position.line).filter(|_| cursor.selection.is_none())?;
        input::detect(cursor.position.line, &line.text, cursor.position.column)
    }

    fn visible_popup(&self) -> Option<&Popup> { self.popup.as_ref().filter(|p| !p.matches.is_empty()) }

    fn can_send(&self) -> bool { self.content.lines().any(|line| !line.text.trim().is_empty()) }

    pub(super) fn keyword(&self) -> bool { self.content.lines().any(|line| highlight::has_keyword(&line.text)) }
}

fn own(key: &Key, msg: Message) -> AppMessage { AppMessage::Chat(super::Msg::Composer(key.clone(), msg)) }

fn local(app: &App, key: &Key) -> bool { key.as_ref().is_none_or(|id| app.sessions.get(id.as_str()).is_none_or(sessions::Session::is_local)) }

fn composer<'a>(app: &'a mut App, key: &Key) -> Option<&'a mut State> { app.chat.convs.get_mut(key).map(|c| &mut c.composer) }

fn harness(app: &App, key: &Key) -> Option<Arc<dyn HarnessSession>> {
    key.as_ref().and_then(|id| app.sessions.get(id.as_str())).and_then(|session| session.harness.clone())
}

fn dictation_live(app: &App, key: Option<&SessionId>) -> bool {
    let Some(session) = key.and_then(|id| app.sessions.get(id.as_str())) else { return false };
    session.events.is_some() && session.harness.as_ref().is_some_and(|harness| app.services.harnesses.has(harness.harness(), Feature::SessionExtras))
}

fn rejected(error: &Error) -> bool { matches!(error.code, Errc::Rejected | Errc::Busy) }

fn start_dictation(app: &mut App, key: &Key) -> Task<AppMessage> {
    if !dictation_live(app, key.as_ref()) {
        return Task::none();
    }
    if super::audio::mic_busy(app) {
        app.notify("The microphone is in use by another session");
        return Task::none();
    }
    let Some(id) = key.clone() else { return Task::none() };
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let Some(harness) = session.harness.clone().filter(|_| session.dictation.is_none()) else { return Task::none() };
    let capture = omgui_util::text::unique("dictation");
    session.dictation = Some(sessions::Dictation { capture: capture.clone(), state: "starting".into(), ..Default::default() });
    let started = capture.clone();
    let key = Some(id);
    Task::perform(async move { harness.dictation_start(capture).await }, move |result| own(&key, Message::DictationStarted(started, result)))
}

fn stop_dictation(app: &mut App, key: &Key, capture: String) -> Task<AppMessage> {
    if !dictation_live(app, key.as_ref()) {
        return Task::none();
    }
    let Some(id) = key.clone() else { return Task::none() };
    let Some(session) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
    let Some(harness) = session.harness.clone() else { return Task::none() };
    let Some(dictation) = session.dictation.as_mut().filter(|d| d.capture == capture && d.confirmed && !d.stopping) else { return Task::none() };
    dictation.stopping = true;
    dictation.cancelled = dictation.state == "starting";
    let key = Some(id);
    Task::perform(async move { harness.dictation_stop().await }, move |result| own(&key, Message::DictationStopped(capture, result)))
}

fn dictation_started(app: &mut App, key: &Key, capture: &str, result: Result<(), Error>) {
    let Some(session) = key.as_ref().and_then(|id| app.sessions.get_mut(id.as_str())) else { return };
    let Some(dictation) = session.dictation.as_mut().filter(|d| d.capture == capture) else { return };
    match result {
        Ok(()) => {
            dictation.confirmed = true;
            if dictation.state == "starting" && !dictation.stopping {
                dictation.state = "recording".into();
            }
        }
        Err(error) if rejected(&error) => {
            let cancelled = dictation.cancelled;
            session.dictation.take_if(|d| d.capture == capture);
            if !cancelled {
                app.notify(error.msg);
            }
        }
        Err(_) => {}
    }
}

fn dictation_stopped(app: &mut App, key: &Key, capture: &str, result: Result<String, Error>) {
    let Some(session) = key.as_ref().and_then(|id| app.sessions.get_mut(id.as_str())) else { return };
    let Some(dictation) = session.dictation.as_mut().filter(|d| d.capture == capture) else { return };
    // the terminal dictation_end frame, not this reply, retires the capture
    if let Err(error) = result {
        dictation.stopping = false;
        if rejected(&error) {
            app.notify(error.msg);
        }
    }
}

fn refresh_popup(app: &mut App, key: &Key) {
    let local = local(app, key);
    let Some(state) = composer(app, key) else { return };
    let Some(trigger) = state.trigger().filter(|_| local) else { return (state.popup, state.dismissed) = (None, None) };
    if state.dismissed.as_ref().is_some_and(|d| d.same_anchor(&trigger)) {
        state.popup = None;
        return;
    }
    state.dismissed = None;
    let previous = state.popup.take().filter(|p| p.trigger.same_anchor(&trigger));
    let selected = previous.as_ref().filter(|p| p.trigger.query == trigger.query).map_or(0, |p| p.selected);
    let rows: Vec<(String, String)> = match trigger.kind {
        PopupKind::Command => {
            let mut rows: Vec<(String, String)> = crate::commands::slash_rows(app).map(|(name, about)| (name.to_owned(), about.to_owned())).collect();
            let dom = key.as_ref().and_then(|id| app.sessions.get(id.as_str())).map(|s| &s.dom);
            for (name, about) in dom.map(sessions::harness_commands).unwrap_or_default() {
                if !rows.iter().any(|(known, _)| *known == name) { rows.push((name, about)) }
            }
            rows
        }
        PopupKind::File => {
            if previous.is_none() {
                let _ = crate::panels::files::refresh(app);
            }
            crate::panels::files::paths(app).into_iter().map(|path| (path, String::new())).collect()
        }
    };
    let hits = crate::kit::text::filter(&trigger.query, rows.iter().map(|(name, _)| name.as_str()), MAX_ITEMS);
    let matches: Vec<(String, String)> = hits.into_iter().map(|i| rows[i].clone()).collect();
    if let Some(state) = composer(app, key) {
        state.popup = Some(Popup { selected: selected.min(matches.len().saturating_sub(1)), trigger, matches });
    }
}

pub(super) fn release(app: &mut App, key: &Key) -> Task<AppMessage> {
    if sessions::busy(app, key.as_ref()) { return Task::none() }
    let active = key == &app.sessions.active;
    let Some(state) = composer(app, key) else { return Task::none() };
    if !active && state.queue.items.iter().find(|item| !item.text.trim().is_empty())
        .is_some_and(|item| crate::commands::is_slash(&item.text))
    {
        return Task::none();
    }
    let Some(next) = state.queue.pop_sendable() else { return Task::none() };
    dispatch_text(app, key, next.text.trim(), true, false)
}

pub(super) fn stop(app: &mut App, key: &Key) -> Task<AppMessage> {
    if !local(app, key) || !sessions::busy(app, key.as_ref()) {
        return Task::none();
    }
    if let Some(state) = composer(app, key) { state.unqueue() }
    if let Some(session) = key.as_ref().and_then(|id| app.sessions.get_mut(id.as_str())) { session.stop = true }
    key.as_ref().map_or_else(Task::none, |id| sessions::interrupt(app, id))
}

pub(crate) fn send_text(app: &mut App, key: &Key, text: &str) -> Task<AppMessage> {
    dispatch_text(app, key, text, false, false)
}

fn dispatch_text(app: &mut App, key: &Key, text: &str, queued: bool, recovered: bool) -> Task<AppMessage> {
    if crate::panels::btw::blocked_start(app, key.as_ref(), text) {
        if queued && let Some(state) = composer(app, key) { state.queue.push_front(text.to_owned()) }
        return Task::none();
    }
    if !local(app, key) && let Some(id) = key.clone() {
        return sessions::send(app, id, Prompt { text: text.to_owned(), ..Prompt::default() });
    }
    let native_title = recovered && key.as_ref().and_then(|id| app.sessions.get(id.as_str()))
        .and_then(|session| session.harness_id()).is_some_and(|h| app.services.harnesses.has(h, Feature::NativeTitles));
    if let Some((command, args)) = crate::commands::find_slash(app, text)
        && !(native_title && command.id == "sessions.rename")
    {
        if recovered && let Some(id) = key { sessions::rewind::remember_draft(app, id); }
        let task = (command.run)(app, args);
        // A directly submitted gated command leaves the busy queue alone; a queued one keeps draining it.
        return if queued || command.when.is_none() { Task::batch([task, release(app, key)]) } else { task };
    }
    let files = crate::panels::files::paths(app);
    let Some(prompt) = composer(app, key).map(|s| s.prompt(text, &files, recovered)) else { return Task::none() };
    match key.clone() {
        Some(id) if recovered => sessions::send_recovered(app, id, prompt),
        Some(id) => sessions::send(app, id, prompt),
        None => sessions::start_from_center(app, Some(prompt)),
    }
}

fn submit(app: &mut App, key: &Key) -> Task<AppMessage> {
    let message = composer(app, key).map(|state| state.content.text().trim().to_owned()).filter(|m| !m.is_empty());
    let Some(message) = message else { return Task::none() };
    if crate::panels::btw::blocked_start(app, key.as_ref(), &message) { return Task::none() }
    let recovered = key.as_ref().is_some_and(|id| sessions::rewind::has_draft(app, id));
    if recovered && let Some(id) = key {
        if let Err(reason) = sessions::can_send(app, Some(id)) {
            app.notify(reason);
            return Task::none();
        }
        if sessions::busy(app, Some(id)) {
            app.notify("Wait for the current turn to finish before sending the recovered draft");
            return Task::none();
        }
    }
    if let Some(state) = composer(app, key) {
        state.content = Content::new();
        state.reset_editing();
    }
    let task = if recovered { dispatch_text(app, key, &message, false, true) } else { script_prompt(app, key, &message) };
    if let Some(state) = composer(app, key) && state.content.is_empty() { state.selected_mentions.clear(); }
    task
}

pub(crate) fn script_prompt(app: &mut App, key: &Key, text: &str) -> Task<AppMessage> {
    let text = text.trim();
    if text.is_empty() { return Task::none() }
    if crate::panels::btw::blocked_start(app, key.as_ref(), text) { return Task::none() }
    let busy = sessions::busy(app, key.as_ref());
    let steer = busy && sessions::steerable(app, key.as_ref());
    let plain = !text.starts_with(['!', '/']);
    let immediate = crate::commands::find_slash(app, text).is_some_and(|(command, _)| command.when.is_some());
    if busy && (!steer || !plain) && !immediate {
        if let Some(state) = composer(app, key) { state.queue.push(text.to_owned()); }
        return Task::none();
    }
    send_text(app, key, text)
}

pub(crate) fn script_insert(app: &mut App, key: &Key, text: &str) -> Task<AppMessage> {
    if text.is_empty() { return Task::none() }
    let Some(state) = composer(app, key) else { return Task::none() };
    state.clear_ghost();
    state.edit(Action::Move(text_editor::Motion::DocumentEnd));
    update(app, key.clone(), Message::Edit(Action::Edit(Edit::Paste(Arc::new(text.to_owned())))))
}

/// Drops the ghost and invalidates pending predictions, e.g. when IME composing starts.
pub(super) fn drop_ghost(app: &mut App) {
    let key = app.sessions.active.clone();
    let Some(state) = composer(app, &key) else { return };
    state.clear_ghost();
}

pub(super) fn file_dropped(app: &mut App, key: &Key, path: PathBuf) -> Task<AppMessage> {
    let editor = attach_file(app, key, path);
    focus_attachment(app, key, editor)
}

pub(super) use more::{close_more, toggle_more};

fn focus_attachment(app: &mut App, key: &Key, editor: Option<w::Id>) -> Task<AppMessage> {
    let Some(editor) = editor.filter(|_| key == &app.sessions.active) else { return Task::none() };
    crate::shell::picker::close(app);
    w::operation::focus(editor)
}

fn attach_file(app: &mut App, key: &Key, path: PathBuf) -> Option<w::Id> {
    if !local(app, key) {
        app.notify("This conversation takes text only".to_owned());
        return None;
    }
    if is_image(&path) {
        let size = image::image_dimensions(&path).ok();
        return attach_image(app, key, path, size);
    }
    let path = path.to_string_lossy().into_owned();
    insert(app, key, &input::token(&path), |state| state.select_mention(path.clone()))
}

fn free_image(last: u32, used: &HashSet<u32>) -> u32 {
    let mut n = last.wrapping_add(1).max(1);
    while used.contains(&n) { n = n.wrapping_add(1).max(1); }
    n
}

fn attach_image(app: &mut App, key: &Key, path: PathBuf, size: Option<(u32, u32)>) -> Option<w::Id> {
    let state = composer(app, key)?;
    let n = free_image(state.next_image, &state.occupied_images(&state.draft()));
    insert(app, key, &highlight::image_token(n), |state| {
        state.next_image = n;
        state.images.push(Image { n, path, size });
    })
}

fn insert(app: &mut App, key: &Key, word: &str, prepare: impl FnOnce(&mut State)) -> Option<w::Id> {
    let state = composer(app, key)?;
    state.clear_ghost();
    state.insert_word(word);
    prepare(state);
    let editor = state.editor.clone();
    refresh_popup(app, key);
    if let Some(id) = key { sessions::rewind::remember_draft(app, id); }
    Some(editor)
}

pub fn is_image(path: &Path) -> bool { omgui_util::text::mime_of(path).is_some_and(omgui_contracts::harness::is_inline_image) }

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
    let path = dir.join(format!("{}.png", sessions::new_session_id()));
    pixels.save_with_format(&path, image::ImageFormat::Png).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some((path, w, h)))
}

pub(super) fn update(app: &mut App, key: Key, msg: Message) -> Task<AppMessage> {
    match msg {
        Message::MoreOpen(page) => return more::open(app, &key, page),
        Message::MoreSelect(index) => return more::select(app, &key, index),
        _ => {}
    }
    let focus = matches!(msg, Message::Send | Message::PopupAccept(Some(_)) | Message::MentionPressed);
    let refresh = matches!(msg, Message::Edit(_) | Message::Undo | Message::Redo | Message::MentionPressed | Message::RemoveImage(_));
    if matches!(&msg, Message::Edit(action) if !matches!(action, Action::Scroll { .. })) {
        crate::shell::picker::close(app);
    }
    let edited = matches!(msg, Message::Edit(Action::Edit(_)) | Message::Undo | Message::Redo | Message::PopupAccept(_)
        | Message::MentionPressed | Message::GhostAccept | Message::DictationStopped(..)
        | Message::RemoveImage(_));
    let is_local = local(app, &key);
    let composing = app.chat.composing;
    let Some(state) = composer(app, &key) else { return Task::none() };
    let editor = state.editor.clone();
    let quiet = matches!(msg, Message::Predicted(..) | Message::PredictDue(..) | Message::GhostAccept | Message::UploadFile | Message::FileChosen(..) | Message::PasteImage | Message::ImagePasted(_) | Message::DictationStarted(..) | Message::DictationStopped(..));
    let typing = matches!(&msg, Message::Edit(Action::Edit(_)));
    let positional = matches!(&msg, Message::Edit(action) if !matches!(action, Action::Edit(_)));
    let cleared = (!quiet && !positional).then(|| state.clear_ghost()).flatten();
    let mut feedback = None;
    let mut due = None;
    let task = match msg {
        Message::Edit(action) => {
            state.edit(action);
            if positional {
                let at = state.ghost.as_ref().map(|ghost| ghost.at);
                let cursor = state.content.cursor();
                state.clear_ghost();
                if let Some(at) = at {
                    let clamp = |position: Position| match position.line.cmp(&at.line) {
                        Ordering::Less => position,
                        Ordering::Equal => Position { line: at.line, column: position.column.min(at.column) },
                        Ordering::Greater => at,
                    };
                    let selection = cursor.selection.map(clamp);
                    state.content.move_to(Cursor { position: clamp(cursor.position), selection });
                }
            } else if typing && let Some((draft, suffix)) = cleared && state.draft() != draft {
                feedback = Some((draft, suffix, false));
            }
            Task::none()
        }
        Message::GhostDismiss => Task::none(),
        Message::GhostAccept => {
            feedback = state.accept_ghost().map(|(draft, suffix)| (draft, suffix, true));
            Task::none()
        }
        Message::Predicted(generation, text, suggestion) => {
            if !composing && let Some(suffix) = suggestion {
                state.show_ghost(generation, &text, suffix);
            }
            Task::none()
        }
        Message::PredictDue(generation) => {
            due = Some(generation);
            Task::none()
        }
        Message::Submit | Message::Send => submit(app, &key),
        Message::Interrupt => stop(app, &key),
        Message::Undo => {
            state.step(History::undo);
            Task::none()
        }
        Message::Redo => {
            state.step(History::redo);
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
        Message::MoreOpen(_) | Message::MoreSelect(_) => unreachable!(),
        Message::Queue(id, text) => {
            state.queue.edit(id, text);
            state.prune_images();
            Task::none()
        }
        Message::MentionPressed => {
            let mention = if state.after_word() { " @" } else { "@" };
            state.edit(Action::Edit(Edit::Paste(Arc::new(mention.to_owned()))));
            Task::none()
        }
        Message::UploadFile if !is_local => Task::none(),
        Message::UploadFile => {
            static NEXT_PICKER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let ticket = NEXT_PICKER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            state.file_picker = Some(ticket);
            let cwd = app.shell.workspace.cwd.clone();
            let key = key.clone();
            Task::perform(async move { crate::kit::dialogs::open_file(cwd, "*").await }, move |result| own(&key, Message::FileChosen(ticket, result)))
        }
        Message::FileChosen(ticket, result) => {
            if state.file_picker != Some(ticket) { return Task::none() }
            state.file_picker = None;
            match result {
                Ok(Some(path)) => {
                    let _ = attach_file(app, &key, path);
                    Task::none()
                }
                Ok(None) => Task::none(),
                Err(error) => {
                    app.notify(format!("Can't upload the file: {error}"));
                    Task::none()
                }
            }
        }
        Message::DictationStart => start_dictation(app, &key),
        Message::DictationStop(capture) => stop_dictation(app, &key, capture),
        Message::DictationStarted(capture, result) => {
            dictation_started(app, &key, &capture, result);
            Task::none()
        }
        Message::DictationStopped(capture, result) => {
            dictation_stopped(app, &key, &capture, result);
            Task::none()
        }
        Message::PasteImage if !is_local => Task::none(),
        Message::PasteImage => {
            let dir = app.services.dirs.data.join("pasted");
            let read = async move { tokio::task::spawn_blocking(move || read_clipboard_image(&dir)).await.unwrap_or_else(|error| Err(error.to_string())) };
            let key = key.clone();
            Task::perform(read, move |pasted| own(&key, Message::ImagePasted(pasted)))
        }
        Message::ImagePasted(Ok(Some((path, w, h)))) => {
            let editor = attach_image(app, &key, path, Some((w, h)));
            focus_attachment(app, &key, editor)
        }
        Message::ImagePasted(Ok(None)) => Task::none(),
        Message::ImagePasted(Err(error)) => {
            app.notify(format!("Can't paste the image: {error}"));
            Task::none()
        }
        Message::RemoveImage(n) => {
            state.remove_image(n);
            Task::none()
        }
        Message::RemoveQueued(kind, text) => {
            let Some(harness) = harness(app, &key) else { return Task::none() };
            Task::perform(async move { harness.remove_queued(text, kind).await.map_err(|e| e.msg) }, {
                let key = key.clone();
                move |result| own(&key, Message::QueueCall(result))
            })
        }
        Message::PromoteQueued(binding, text) => {
            let Some(session) = key.as_ref().and_then(|id| app.sessions.get(id.as_str())) else { return Task::none() };
            let Some(harness) = promotion_binding(session).filter(|current| binding.ptr_eq(&Arc::downgrade(current))).cloned() else {
                return Task::none();
            };
            Task::perform(async move { harness.promote_queued(text).await.map_err(|e| e.msg) }, {
                let key = key.clone();
                move |result| own(&key, Message::QueueCall(result))
            })
        }
        Message::QueueCall(Ok(true)) => Task::none(),
        Message::QueueCall(Ok(false)) => {
            app.notify(NOT_QUEUED_LABEL.to_owned());
            Task::none()
        }
        Message::QueueCall(Err(error)) => {
            app.notify(error);
            Task::none()
        }
    };
    if edited && let Some(id) = &key {
        sessions::rewind::remember_draft(app, id);
    }
    if refresh {
        refresh_popup(app, &key);
    }
    let mut tasks = vec![task];
    if let Some((draft, suffix, accepted)) = feedback {
        tasks.push(feedback_task(app, &key, draft, suffix, accepted));
    }
    if typing {
        tasks.push(schedule(app, &key));
    }
    if let Some(generation) = due {
        tasks.push(predict(app, &key, generation));
    }
    let task = Task::batch(tasks);
    if focus { Task::batch([task, w::operation::focus(editor)]) } else { task }
}

fn settled(app: &App, key: &Key) -> Option<Arc<dyn HarnessSession>> {
    let id = key.as_ref()?;
    let harness = app.sessions.get(id.as_str())?.harness.clone()?;
    app.services.harnesses.has(harness.harness(), Feature::SessionExtras).then_some(harness)
}

fn schedule(app: &mut App, key: &Key) -> Task<AppMessage> {
    if app.chat.composing || settled(app, key).is_none() {
        return Task::none();
    }
    let Some(state) = composer(app, key) else { return Task::none() };
    if !state.can_predict() {
        return Task::none();
    }
    state.ghost_gen += 1;
    let generation = state.ghost_gen;
    let key = key.clone();
    Task::perform(
        async move {
            tokio::time::sleep(GHOST_DELAY).await;
            generation
        },
        move |generation| own(&key, Message::PredictDue(generation)),
    )
}

fn predict(app: &mut App, key: &Key, generation: u64) -> Task<AppMessage> {
    if app.chat.composing {
        return Task::none();
    }
    let Some(harness) = settled(app, key) else { return Task::none() };
    let Some(state) = composer(app, key) else { return Task::none() };
    if generation != state.ghost_gen || !state.can_predict() {
        return Task::none();
    }
    let text = state.content.text();
    if text.trim().is_empty() {
        return Task::none();
    }
    let cursor = text.encode_utf16().count() as u32;
    let key = key.clone();
    Task::perform(
        async move {
            let suggestion = harness.predict_word(text.clone(), cursor).await.ok().flatten();
            (text, suggestion)
        },
        move |(text, suggestion)| own(&key, Message::Predicted(generation, text, suggestion)),
    )
}

fn feedback_task(app: &App, key: &Key, draft: String, suggestion: String, accepted: bool) -> Task<AppMessage> {
    let Some(harness) = settled(app, key) else { return Task::none() };
    let cursor = draft.encode_utf16().count() as u32;
    Task::perform(async move { drop(harness.predict_word_feedback(draft, cursor, suggestion, accepted).await) }, |()| AppMessage::Tick)
}

pub(super) fn subscription(app: &App) -> Subscription<AppMessage> {
    let keyword = app.chat.convs.values().any(|c| c.composer.keyword());
    let working = app.chat.convs.keys().any(|key| indicator(app, key.as_ref()).is_some());
    let tick = working::tick_every(!crate::shell::windows::main_blurred(app), keyword, working);
    Subscription::batch(tick.map(|every| working::ticks(every).map(|now| AppMessage::Chat(super::Msg::Shimmer(now)))))
}

pub(super) fn phase_at(now: i64) -> u8 { working::phase_at(now) }

fn activity(app: &App, key: Option<&SessionId>) -> Activity {
    key.and_then(|id| app.sessions.get(id.as_str())).filter(|_| sessions::running(app, key)).map_or(Activity::Idle, |s| Activity::of(&s.dom))
}

fn indicator(app: &App, key: Option<&SessionId>) -> Option<String> {
    let status = || key.and_then(|id| app.sessions.get(id.as_str())).and_then(|s| s.dom.root()).and_then(|r| r.str_attr(omgui_core::attr::STATUS)).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let background = || {
        use omgui_core::{ElementKind, JobKind, JobStatus, attr};
        let session = key.and_then(|id| app.sessions.get(id.as_str()))?;
        session.harness.as_ref()?;
        let job = session.dom.iter().find(|node| node.kind == ElementKind::Job
            && node.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str())
            && node.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()))?;
        let name = crate::panels::agents::job_label(job);
        Some(match job.str_attr(attr::CURRENT_TOOL).filter(|tool| !tool.is_empty()) {
            Some(tool) => format!("{name} · {tool}"),
            None => format!("{name} working…"),
        })
    };
    match (sessions::busy(app, key), activity(app, key)) {
        (false, _) => background().or_else(status),
        (_, Activity::Waiting) => None,
        (_, Activity::Working { label, .. }) if label != working::WORKING => Some(label),
        (_, Activity::Working { .. }) => background().or_else(status).or_else(|| Some(working::WORKING.to_owned())),
        (true, Activity::Idle) if sessions::running(app, key) => status().or_else(|| Some(working::WORKING.to_owned())),
        (true, Activity::Idle) => Some(working::STARTING.to_owned()),
    }
}

pub(super) fn view<'a>(app: &'a App, key: Option<&SessionId>, state: &'a State) -> Element<'a, AppMessage> {
    view_layout(app, key, state, ComposerLayout::Standard)
}

pub(super) fn compact_view<'a>(app: &'a App, key: Option<&SessionId>, state: &'a State) -> Element<'a, AppMessage> {
    view_layout(app, key, state, ComposerLayout::Compact)
}

enum ComposerLayout {
    Standard,
    Compact,
}

fn view_layout<'a>(app: &'a App, key: Option<&SessionId>, state: &'a State, layout: ComposerLayout) -> Element<'a, AppMessage> {
    let (editor_lines, inset) = match layout {
        ComposerLayout::Standard => (2.6, sp(Sp::M)),
        ComposerLayout::Compact => (2.1, sp(Sp::S)),
    };
    let owned: Key = key.cloned();
    let local = local(app, &owned);
    let own = move |msg: Message| own(&owned, msg);
    let is_busy = sessions::busy(app, key);
    let chat = &app.chat;
    let ctx = KeyContext { popup_open: state.visible_popup().is_some(), composing: chat.composing, busy: is_busy && local, selection: state.content.cursor().selection.is_some(), ghost: state.ghost.is_some() };
    let placeholder = match harness::current(app) {
        _ if is_busy => "Queue a message…".to_owned(),
        _ if !local => "Message this session".to_owned(),
        Some(h) => format!("Ask {} anything. Type / for commands", app.services.harnesses.label(h)),
        None => "Ask anything. Type / for commands".to_owned(),
    };
    let bind = own.clone();
    let editor = iced::widget::text_editor(&state.content).id(state.editor.clone()).placeholder(placeholder).on_action({ let own = own.clone(); move |a| own(Message::Edit(a)) }).height(Length::Shrink);
    let editor = editor.min_height(editor_lines * ts(T::Body)).max_height(MAX_EDITOR_HEIGHT).padding(kit::editor_bare_padding(sp(Sp::S))).size(ts(T::Body)).font(tokens().font(T::Body)).style(kit::editor_flat);
    let confirming = crate::shell::confirming_script(app);
    let editor = editor.key_binding(move |press| if confirming { None } else { input::bind(press, ctx, &bind) });
    let phase = if state.keyword() && !crate::kit::motion::reduced() { chat.shimmer } else { 0 };
    let editor = editor.highlight_with::<highlight::Highlighter>(highlight::Settings { phase, ghost: state.ghost_span() }, highlight::format);
    let compact = matches!(layout, ComposerLayout::Compact);
    let selectors = move || row![].push(harness::chip(app, compact)).push(sessions::plan::chip(app, compact))
        .spacing(sp(Sp::Xs)).align_y(Center).width(Length::Fill);
    let dictation = key.and_then(|id| app.sessions.get(id.as_str())).and_then(|session| session.dictation.as_ref());
    let dictation_ready = local && dictation_live(app, key);
    let mic = dictation_ready.then(|| dictation_action(dictation, &own));
    let dictation_line = dictation.map(|dictation| {
        let mut line = row![muted(Icon::Mic, ts(T::Caption)), label(dictation_phase(&dictation.state), T::Caption, Tone::Muted)].spacing(sp(Sp::Xs)).align_y(Center);
        if !dictation.preview.is_empty() {
            line = line.push(label(&dictation.preview, T::Caption, Tone::Muted));
        }
        container(line).width(Length::Fill).padding(Padding { bottom: sp(Sp::S), ..Padding::new(sp(Sp::M)) }).into()
    });
    let controls: Element<'a, AppMessage> = match layout {
        ComposerLayout::Standard => {
            let controls = if local {
                let chips = [settings::models::model_chip(app), settings::workflows::chip(app), settings::models::effort_chip(app), harness::access_chip(app), settings::workflows::rules(app)];
                row![attachment_picker(app, &own)].spacing(sp(Sp::Xs)).align_y(Center).extend(chips.into_iter().flatten())
            } else {
                row![].align_y(Center)
            };
            let controls = controls.extend(crate::shell::button_bars::controls(app, Place::Composer)).width(Length::Fill).wrap();
            let mic = mic.map(|(glyph, hint, tone, press)| {
                tip(button(icon(glyph, ts(T::Body)).style(kit::tint(tone))).padding(kit::button_padding(ButtonKind::Ghost, sp(Sp::Xs))).style(kit::button(ButtonKind::Ghost)).on_press_maybe(press), hint, Top)
            });
            row![controls].push(mic).push(submit_button(state, is_busy && local, &own))
                .align_y(Center).spacing(sp(Sp::Xs)).width(Length::Fill).into()
        }
        ComposerLayout::Compact => more::controls(app, state, local, is_busy, mic, own.clone()),
    };
    let controls = container(controls).padding(Padding { top: sp(Sp::Xs), ..Padding::new(inset) });
    let editor = container(editor).padding(Padding { bottom: 0.0, ..Padding::new(inset) });
    let text = state.draft();
    let shown: Vec<&Image> = state.images.iter().filter(|image| text.contains(&highlight::image_token(image.n))).collect();
    let images = (!shown.is_empty()).then(|| image_cards(shown, &own, &layout));
    let started = match activity(app, key) {
        Activity::Working { started, .. } => started,
        _ => None,
    };
    // Reduce motion stops the shimmer ticks that refresh `chat.now`; the 1 s busy tick still redraws, so read the clock here.
    let now = if crate::kit::motion::reduced() { omgui_util::time::now_ms() } else { chat.now };
    let trailer = sessions::running(app, key).then(|| working::trailer(started, now));
    let working = indicator(app, key).map(|label| working::view(label, trailer, chat.shimmer).map({ let own = own.clone(); move |m| own(m) }));
    let audio = super::audio::view(app, key).map(|audio| container(audio).padding(Padding::from([sp(Sp::Xs), sp(Sp::M)])).into());
    let frame = container(column![slot(working), slot(images), editor, slot(dictation_line), slot(audio), controls]).width(Length::Fill).padding(kit::surface_padding(Surface::Composer, Padding::ZERO)).style(kit::container(Surface::Composer));
    let queue = key.as_ref().and_then(|id| app.sessions.get(id.as_str())).filter(|session| !session.queue.is_empty());
    let queue = if queue.is_some() || !state.queue.items.is_empty() { Some(queue_view(state, own.clone(), queue)) } else { None };
    let popup = state.visible_popup().filter(|_| app.shell.picker.is_none()).map(|popup| popup_view(popup, &own));
    if compact {
        return popover(column![slot(queue), local.then(|| selectors().wrap()), frame].spacing(sp(Sp::Xs)), popup).into();
    }
    let bar = width_responsive(move |available| {
        app.chat.bar_width.set(available);
        selectors().push(settings::projects::chip(app)).push(crate::shell::workspace::chip(app)).wrap().into()
    });
    let bar: Element<'a, AppMessage> = if local { bar.into() } else { space().into() };
    popover(column![slot(queue), bar, frame].spacing(sp(Sp::S)), popup).into()
}

fn submit_button<'a>(state: &State, stopping: bool, own: &impl Fn(Message) -> AppMessage) -> Element<'a, AppMessage> {
    let (glyph, size, on_press, hint) = if stopping { (Icon::Square, ts(T::Caption), Some(own(Message::Interrupt)), STOP_LABEL) } else { (Icon::ArrowUp, ts(T::Heading), state.can_send().then(|| own(Message::Send)), SEND_LABEL) };
    let tint = kit::tint(if on_press.is_some() { Tone::OnAccent } else { Tone::Faint });
    let action = button(icon(glyph, size).style(tint)).width(2.0 * ts(T::Body)).height(2.0 * ts(T::Body)).padding(kit::button_padding(ButtonKind::Accent, ts(T::Body) - size / 2.0));
    let button = tip(action.style(kit::button(ButtonKind::Accent)).on_press_maybe(on_press), hint, Top);
    container(button).padding(Padding::ZERO.right(sp(Sp::L)).bottom(sp(Sp::L))).into()
}

fn attachment_picker<'a>(app: &App, own: &impl Fn(Message) -> AppMessage) -> Element<'a, AppMessage> {
    use crate::shell::{Msg, picker};

    let open = app.shell.picker == Some(ATTACH_PICKER);
    let mention = button(icon(Icon::Plus, ts(T::Heading)).style(kit::tint(Tone::Muted))).padding(kit::button_padding(ButtonKind::Ghost, sp(Sp::Xs))).style(kit::button(ButtonKind::Ghost));
    let anchor = container(mention.on_press(picker::toggle_message(ATTACH_PICKER))).id(ATTACH_PICKER);
    let anchor = if open { anchor.into() } else { tip(anchor, "Add an attachment", Top) };
    let menu = open.then(|| {
        let action = |content, message| {
            button(content).width(Length::Fill).padding(sp(Sp::S))
                .style(kit::button(ButtonKind::Row { selected: false })).on_press(picker::picked(own(message)))
        };
        let mention = action(row![plain("@ mention", T::Body)].spacing(sp(Sp::S)).align_y(Center), Message::MentionPressed);
        let upload = action(row![muted(Icon::Paperclip, ts(T::Body)), plain("Upload File", T::Body)].spacing(sp(Sp::S)).align_y(Center), Message::UploadFile);
        container(column![mention, upload]).width(width(LayoutRole::NavWidth)).padding(sp(Sp::Xs)).style(kit::container(Surface::Popup)).into()
    });
    popover(anchor, menu).own_width().on_dismiss(AppMessage::Shell(Msg::PickerClosed)).into()
}

type DictationAction = (Icon, &'static str, Tone, Option<AppMessage>);

fn dictation_action(dictation: Option<&sessions::Dictation>, own: &impl Fn(Message) -> AppMessage) -> DictationAction {
    match dictation {
        Some(dictation) => (Icon::MicOff, DICTATION_STOP_LABEL, Tone::Accent, (dictation.confirmed && !dictation.stopping).then(|| own(Message::DictationStop(dictation.capture.clone())))),
        None => (Icon::Mic, DICTATION_LABEL, Tone::Muted, Some(own(Message::DictationStart))),
    }
}

fn slot(content: Option<Element<'_, AppMessage>>) -> Element<'_, AppMessage> { content.unwrap_or_else(|| space().into()) }

fn dictation_phase(state: &str) -> &'static str {
    match state {
        "starting" => DICTATION_STARTING,
        "recording" => DICTATION_LISTENING,
        _ => DICTATION_TRANSCRIBING,
    }
}

fn image_cards<'a>(images: Vec<&'a Image>, own: &impl Fn(Message) -> AppMessage, layout: &ComposerLayout) -> Element<'a, AppMessage> {
    let bold = iced::Font { weight: iced::font::Weight::Bold, ..tokens().font(T::Caption) };
    let cards = images.into_iter().map(|image| {
        let color = highlight::image_color(image.n);
        let remove = button(muted(Icon::X, ts(T::Caption))).padding(sp(Sp::Xs) / 2.0).style(kit::button(ButtonKind::Ghost)).on_press(own(Message::RemoveImage(image.n)));
        let header = row![colored(Icon::Image, ts(T::Body), color), plain(format!("#{}", image.n), T::Caption).font(bold).color(color), space::horizontal(), remove].spacing(sp(Sp::Xs)).align_y(Center);
        let thumbnail = iced::widget::image(iced::widget::image::Handle::from_path(&image.path)).width(Length::Fill).height(sp(Sp::Xl) * 2.5).content_fit(ContentFit::Contain);
        let size = image.size.map_or_else(String::new, |(w, h)| format!("{w}x{h}"));
        let card = column![header, thumbnail, plain(size, T::Caption).color(color)].spacing(sp(Sp::Xs)).align_x(Center);
        container(card).width(width(LayoutRole::NavWidth) / 2.0).padding(sp(Sp::S)).style(move |theme: &Theme| container::Style { border: Border { color, width: 1.0, radius: crate::kit::theme::for_theme(theme).radius(RadiusRole::Row).into() }, ..container::Style::default() }).into()
    });
    let cards = row(cards).spacing(sp(Sp::S));
    let (cards, inset): (Element<'a, AppMessage>, _) = match layout {
        ComposerLayout::Standard => (cards.into(), sp(Sp::M)),
        ComposerLayout::Compact => (cards.width(Length::Fill).wrap().into(), sp(Sp::S)),
    };
    container(cards).padding(Padding { bottom: 0.0, ..Padding::new(inset) }).into()
}

fn promotion_binding(session: &sessions::Session) -> Option<&Arc<dyn HarnessSession>> {
    if session.binding_send_block().is_some() { return None }
    session.harness.as_ref().filter(|harness| harness.state() != omgui_contracts::harness::SessionState::Closed)
}

fn queue_view<'a>(state: &'a State, own: impl Fn(Message) -> AppMessage + Clone + 'a, omp: Option<&'a sessions::Session>) -> Element<'a, AppMessage> {
    let local = own.clone();
    let rows = state.queue.items.iter().map(move |item| {
        let (id, edit) = (item.id, local.clone());
        let input = field_input("Empty message is skipped", &item.text, T::Label, sp(Sp::Xs)).on_input(move |text| edit(Message::Queue(id, Some(text)))).width(Length::Fill);
        let remove = button(muted(Icon::X, ts(T::Body))).padding(kit::button_padding(ButtonKind::Row { selected: false }, sp(Sp::Xs))).style(kit::button(ButtonKind::Row { selected: false })).on_press(local(Message::Queue(id, None)));
        row![label("Queued", T::Caption, Tone::Muted), input, tip(remove, REMOVE_QUEUED_LABEL, Top)].spacing(sp(Sp::S)).align_y(Center).into()
    });
    let omp_rows = omp.into_iter().flat_map(move |session| {
        let binding = promotion_binding(session).map(Arc::downgrade);
        queued_rows(QueueKind::Steering, &session.queue.steering, None, own.clone())
            .chain(queued_rows(QueueKind::FollowUp, &session.queue.follow_up, binding, own.clone()))
    });
    let list = container(scrollable(column(rows.chain(omp_rows)).spacing(sp(Sp::Xs)))).max_height(width(LayoutRole::BarHeight) * 7.0);
    container(list).padding(kit::surface_padding(Surface::Popup, sp(Sp::S))).style(kit::container(Surface::Popup)).width(Length::Fill).into()
}

fn queued_rows<'a>(kind: QueueKind, texts: &'a [String], binding: Option<Weak<dyn HarnessSession>>, own: impl Fn(Message) -> AppMessage + Clone + 'a) -> impl Iterator<Item = Element<'a, AppMessage>> + 'a {
    let mut seen = HashSet::new();
    texts.iter().map(move |text| {
        let first = seen.insert(text.as_str());
        queued_row(text, kind, first, binding.as_ref(), &own)
    })
}

fn queued_row<'a>(text: &'a str, kind: QueueKind, first: bool, binding: Option<&Weak<dyn HarnessSession>>, own: &(impl Fn(Message) -> AppMessage + Clone + 'a)) -> Element<'a, AppMessage> {
    let caption = match kind { QueueKind::Steering => "Steering", QueueKind::FollowUp => "Follow-up" };
    let mut line = row![label(caption, T::Caption, Tone::Muted), plain(text, T::Label).width(Length::Fill)].spacing(sp(Sp::S)).align_y(Center);
    if first {
        if let Some(binding) = binding {
            line = line.push(button(plain(SEND_NOW_LABEL, T::Caption)).padding(kit::button_padding(ButtonKind::Ghost, sp(Sp::Xs))).style(kit::button(ButtonKind::Ghost)).on_press(own(Message::PromoteQueued(binding.clone(), text.to_owned()))));
        }
        let remove = button(muted(Icon::X, ts(T::Body))).padding(kit::button_padding(ButtonKind::Row { selected: false }, sp(Sp::Xs))).style(kit::button(ButtonKind::Row { selected: false })).on_press(own(Message::RemoveQueued(kind, text.to_owned())));
        line = line.push(tip(remove, REMOVE_QUEUED_LABEL, Top));
    }
    line.into()
}

fn popup_view<'a>(popup: &'a Popup, own: &impl Fn(Message) -> AppMessage) -> Element<'a, AppMessage> {
    let first = popup.selected.saturating_sub(VISIBLE_POPUP_ROWS - 1);
    let rows = popup.matches.iter().enumerate().skip(first).take(VISIBLE_POPUP_ROWS).map(|(n, (name, about))| {
        let content = match popup.trigger.kind {
            PopupKind::Command => row![plain(format!("/{name}"), T::Body), label(about, T::Caption, Tone::Muted)].spacing(sp(Sp::M)),
            PopupKind::File => row![muted(Icon::FileText, ts(T::Body)), plain(name, T::Body)].spacing(sp(Sp::S)),
        };
        let kind = ButtonKind::Row { selected: n == popup.selected };
        button(content.align_y(Center)).padding(kit::button_padding(kind, sp(Sp::S))).style(kit::button(kind)).width(Length::Fill).on_press(own(Message::PopupAccept(Some(n)))).into()
    });
    let title = if popup.trigger.kind == PopupKind::Command { "Commands" } else { "Files" };
    let header = container(label(title, T::Caption, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::S)]);
    container(column![header, column(rows).spacing(sp(Sp::Xs))].spacing(sp(Sp::Xs))).padding(kit::surface_padding(Surface::Popup, sp(Sp::Xs))).style(kit::container(Surface::Popup)).width(Length::Fill).into()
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

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_contracts::harness::Answer;
    use crate::app::tests::TestApp;
    use iced_test::selector::Candidate;
    use omgui_contracts::harness::{Capabilities, HarnessModel};
    use omgui_core::SessionMode;
    use omgui_harness::testing::ScriptedAdapter;

    fn render_composer(app: &App, layout: ComposerLayout, width: f32) -> iced_test::Simulator<'_, AppMessage> {
        let key = &app.sessions.active;
        let state = &app.chat.convs.get(key).unwrap().composer;
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(width, 540.0), view_layout(app, key.as_ref(), state, layout))
    }

    fn click_composer(test: &mut TestApp, width: f32, label: &str) {
        let mut ui = render_composer(&test.app, ComposerLayout::Compact, width);
        ui.click(label).unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    }

    #[test]
    fn narrow_composer_keeps_effort_below_the_editor_and_applies_it() {
        let mut test = App::test("fake");
        let capabilities = Capabilities::builder().features(&[Feature::PlanMode]).build();
        let adapter = test.harness.clone().capabilities(capabilities).models(&[("example/model", &["low", "high"])]).effort();
        test.app.services.harnesses.add_adapter(Arc::new(adapter), "Fixture harness", true, None, None);
        test.send(AppMessage::Models(settings::models::Msg::Listed { harness: "fake".into(), result: Ok(vec![HarnessModel {
            id: "example/model".into(), name: "Example Model".into(), provider: "example".into(), efforts: vec!["low".into(), "high".into()],
        }]) }));
        let choose = settings::models::set_model(&mut test.app, "example/model");
        test.run(choose);
        let id = test.session("Read the brief");
        let target = |title: &'static str| move |candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. } if content == title => Some(bounds),
            _ => None,
        };
        for layout in [ComposerLayout::Compact, ComposerLayout::Standard] {
            let mut ui = render_composer(&test.app, layout, 230.0);
            let editor = ui.find(|candidate: Candidate<'_>| match candidate {
                Candidate::Focusable { bounds, .. } => Some(bounds),
                _ => None,
            }).unwrap();
            let harness = ui.find(target("Fixture harness")).unwrap();
            let mode = ui.find(target("Normal")).unwrap();
            let effort = ui.find(target("Effort")).unwrap();
            assert!(harness.y < editor.y && mode.y < editor.y);
            assert!(effort.y >= editor.y + editor.height && effort.x + effort.width <= 230.0);
        }
        click_composer(&mut test, 230.0, "Normal");
        click_composer(&mut test, 230.0, "Plan");
        test.until("the active session is in Plan mode", |app| app.sessions.get(&id).is_some_and(|s| s.mode() == SessionMode::Plan));
        click_composer(&mut test, 230.0, "Effort");
        click_composer(&mut test, 230.0, "High");
        test.until("the live adapter records high effort", |app| {
            app.sessions.get(&id).and_then(|s| s.dom.root()).and_then(|root| root.str_attr(omgui_core::attr::EFFORT)) == Some("high")
        });
    }

    #[test]
    fn center_plan_survives_launch_failure_and_does_not_leak_to_unrelated_sessions() {
        let mut test = App::test("first");
        let adapter = ScriptedAdapter::new("planner").capabilities(Capabilities::builder().features(&[Feature::PlanMode]).build());
        test.app.services.harnesses.add_adapter(Arc::new(adapter.clone()), "Planning harness", true, None, None);
        click_composer(&mut test, 320.0, "first");
        click_composer(&mut test, 320.0, "Planning harness");
        click_composer(&mut test, 320.0, "Normal");
        click_composer(&mut test, 320.0, "Plan");
        assert!(adapter.seen().configs.is_empty(), "configuration must not start a session");

        let temp = tempfile::tempdir().unwrap();
        let blocked = temp.path().join("blocked");
        let services = &mut test.app.services;
        let store = services.library.store().with_root(&blocked).unwrap();
        std::fs::remove_dir(&blocked).unwrap();
        std::fs::write(&blocked, "block journal creation").unwrap();
        let unavailable = omgui_session::library::Library::new(store, services.node.bus_key(), Arc::new(services.peer.authorizer()));
        let library = std::mem::replace(&mut services.library, Arc::new(unavailable));
        test.prompt("Plan this draft.");
        assert!(test.app.sessions.active.is_none());
        assert_eq!(super::super::draft_text(&test.app, None).trim(), "Plan this draft.");
        test.app.services.library = library;

        test.command("session.new");
        let unrelated = test.app.sessions.active.clone().unwrap();
        assert_eq!(adapter.seen().configs[0].mode, Some(SessionMode::Normal));
        let close = sessions::close(&mut test.app, unrelated.as_str(), false);
        test.run(close);
        test.prompt("");
        let seen = adapter.seen();
        assert_eq!(seen.configs[1].mode, Some(SessionMode::Plan));
        assert!(seen.prompts.iter().any(|prompt| prompt == "Plan this draft."));

        let drafted = test.app.sessions.active.clone().unwrap();
        let close = sessions::close(&mut test.app, drafted.as_str(), false);
        test.run(close);
        test.prompt("Next draft.");
        assert_eq!(adapter.seen().configs[2].mode, Some(SessionMode::Normal));
    }

    #[test]
    fn center_plan_wraps_the_first_prompt_when_the_app_enforces_plan_mode() {
        let mut test = App::test("omp");
        click_composer(&mut test, 320.0, "Normal");
        click_composer(&mut test, 320.0, "Plan");
        let id = test.session("Investigate without edits.");
        let seen = test.harness.seen();
        assert_eq!(seen.configs[0].mode, Some(SessionMode::Normal), "OMP has no native Plan mode");
        assert_eq!(seen.prompts, [omgui_session::plan::wrap_prompt("Investigate without edits.")]);
        assert_eq!(test.app.sessions.get(&id).unwrap().mode(), SessionMode::Plan);
    }

    #[test]
    fn unrestricted_access_cannot_turn_a_draft_or_live_omp_session_into_a_plan() {
        let mut test = App::test("omp");
        let access = harness::set_access(&mut test.app, "yolo".into());
        test.run(access);
        test.command("composer.mode.plan");
        let id = test.session("Normal request");
        assert_eq!(test.app.sessions.get(&id).unwrap().mode(), SessionMode::Normal);
        test.command("composer.mode.plan");
        assert_eq!(test.app.sessions.get(&id).unwrap().mode(), SessionMode::Normal);
        assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("Ask first")));
    }

    fn open_upload(app: &mut App, key: &Key) -> u64 {
        drop(app.update(crate::shell::picker::picked(own(key, Message::UploadFile))));
        composer(app, key).unwrap().file_picker.unwrap()
    }

    #[test]
    fn upload_selection_follows_the_original_draft_across_tabs() {
        let mut test = App::test("omp");
        let first = Some(SessionId::from(test.session("first")));
        let second = Some(SessionId::from(test.session("second")));
        test.send(AppMessage::Shell(crate::shell::Msg::OpenRecent(first.as_ref().unwrap().to_string())));
        let ticket = open_upload(&mut test.app, &first);
        test.send(own(&first, Message::Edit(Action::Edit(Edit::Insert('x')))));
        test.send(AppMessage::Shell(crate::shell::Msg::OpenRecent(second.as_ref().unwrap().to_string())));
        test.send(crate::shell::picker::toggle_message(ATTACH_PICKER));
        test.send(own(&first, Message::FileChosen(ticket, Ok(Some("my notes.txt".into())))));
        let state = composer(&mut test.app, &first).unwrap();
        assert_eq!(state.draft(), "x @\"my notes.txt\" ");
        assert_eq!(state.draft_attachments(&state.draft()).mentions, ["my notes.txt"]);
        assert!(composer(&mut test.app, &second).unwrap().draft().is_empty());
        assert_eq!(test.app.shell.picker, Some(ATTACH_PICKER));
    }

    #[test]
    fn upload_completion_leaves_a_new_picker_open_in_the_same_tab() {
        let mut test = App::test("omp");
        let key = Some(SessionId::from(test.session("first")));
        for picker in ["project", ATTACH_PICKER] {
            let ticket = open_upload(&mut test.app, &key);
            test.send(crate::shell::picker::toggle_message(picker));
            let task = test.app.update(own(&key, Message::FileChosen(ticket, Ok(Some("notes.txt".into())))));
            assert_eq!(task.units(), 0);
            assert_eq!(test.app.shell.picker, Some(picker));
        }
        assert_eq!(composer(&mut test.app, &key).unwrap().draft(), "@notes.txt @notes.txt ");
    }

    #[test]
    fn cancelling_an_upload_preserves_the_prediction_and_the_active_picker() {
        let mut test = App::test("omp");
        let first = Some(SessionId::from(test.session("first")));
        let state = composer(&mut test.app, &first).unwrap();
        state.set_text("draft");
        assert!(state.show_ghost(state.ghost_gen, "draft", " prediction".into()));
        let generation = state.ghost_gen;
        let ticket = open_upload(&mut test.app, &first);
        let second = Some(SessionId::from(test.session("second")));
        test.send(crate::shell::picker::toggle_message(ATTACH_PICKER));
        test.send(own(&first, Message::FileChosen(ticket, Ok(None))));
        let state = composer(&mut test.app, &first).unwrap();
        assert!(state.file_picker.is_none());
        assert_eq!(state.ghost_gen, generation);
        assert_eq!(state.content.text(), "draft prediction");
        assert_eq!(state.draft(), "draft");
        assert!(composer(&mut test.app, &second).unwrap().draft().is_empty());
        assert_eq!(test.app.shell.picker, Some(ATTACH_PICKER));
    }

    #[test]
    fn sending_a_center_or_session_draft_invalidates_its_picker() {
        let mut test = App::test("omp");
        let center = open_upload(&mut test.app, &None);
        let key = Some(SessionId::from(test.session("center prompt")));
        test.send(own(&None, Message::FileChosen(center, Ok(Some("old.png".into())))));
        assert!(composer(&mut test.app, &None).unwrap().draft().is_empty());
        let session = open_upload(&mut test.app, &key);
        test.prompt("session prompt");
        test.send(own(&key, Message::Edit(Action::Edit(Edit::Insert('x')))));
        test.send(own(&key, Message::FileChosen(session, Ok(Some("old.png".into())))));
        let state = composer(&mut test.app, &key).unwrap();
        assert_eq!(state.draft(), "x");
        assert!(state.images.is_empty());
    }

    #[test]
    fn a_replacement_picker_accepts_only_its_own_image() {
        let mut test = App::test("omp");
        let key = Some(SessionId::from(test.session("first")));
        let stale = open_upload(&mut test.app, &key);
        let image = PathBuf::from("current.png");
        let current = open_upload(&mut test.app, &key);
        test.send(own(&key, Message::FileChosen(stale, Ok(None))));
        test.send(own(&key, Message::FileChosen(current, Ok(Some(image.clone())))));
        let state = composer(&mut test.app, &key).unwrap();
        assert_eq!(state.draft_attachments(&state.draft()).images, [(1, image)].into());
        let stale = open_upload(&mut test.app, &key);
        let _ = crate::chat::rewind_draft(&mut test.app, key.as_ref().unwrap(), "restored", DraftAttachments::default(), "");
        test.send(own(&key, Message::FileChosen(stale, Ok(Some("old.txt".into())))));
        assert_eq!(composer(&mut test.app, &key).unwrap().draft(), "restored\n\n[Image #1] ");
    }

    #[test]
    fn reopening_the_same_session_does_not_reuse_its_pending_picker() {
        let mut test = App::test("omp");
        let id = test.session("first");
        let key = Some(SessionId::from(id.clone()));
        let stale = open_upload(&mut test.app, &key);
        let close = sessions::close(&mut test.app, &id, false);
        test.run(close);
        test.send(AppMessage::Shell(crate::shell::Msg::OpenRecent(id)));
        let current = open_upload(&mut test.app, &key);
        test.send(own(&key, Message::FileChosen(stale, Ok(Some("old.png".into())))));
        let state = composer(&mut test.app, &key).unwrap();
        assert!(state.draft().is_empty());
        assert_eq!(state.file_picker, Some(current));
    }

    #[test]
    fn recovered_mentions_require_an_original_binding_or_an_explicit_file_selection() {
        let mut state = State::default();
        let visible = vec!["local.png".to_owned(), "original.png".to_owned()];
        // The peer's text names a visible file that the host used earlier.
        state.select_mention("local.png".into());
        let text = "@local.png @original.png";
        let files = DraftAttachments { mentions: vec!["original.png".into()], ..Default::default() };
        let _ = state.restore_draft(text, files, "", &visible);
        let prompt = state.prompt(text, &visible, true);
        assert_eq!(prompt.editor_files.mentions, ["original.png"]);
        assert_eq!(prompt.attachments.iter().map(|a| a.path.as_path()).collect::<Vec<_>>(), [Path::new("original.png")]);
        // Accept the very same filename in the visible file picker.
        state.popup = Some(Popup { selected: 0, trigger: Trigger { kind: PopupKind::File, line: 0, start: 0, end: 10, query: "local.png".into() },
            matches: vec![("local.png".into(), String::new())] });
        state.accept(None);
        let text = state.draft();
        assert_eq!(state.prompt(&text, &visible, true).editor_files.mentions, ["local.png", "original.png"]);
        state.step(History::undo);
        let text = state.draft();
        assert_eq!(state.prompt(&text, &visible, true).editor_files.mentions, ["original.png"]);
        state.step(History::redo);
        let text = state.draft();
        assert_eq!(state.draft_attachments(&text).mentions, ["local.png", "original.png"]);
    }

    #[test]
    fn releasing_the_final_queued_prompt_keeps_an_image_reachable_by_redo() {
        let mut test = App::test("omp");
        let key = Some(SessionId::from(test.session("first")));
        composer(&mut test.app, &key).unwrap().queue.push("queued followup".into());
        let file = PathBuf::from("history.png");
        let drop = file_dropped(&mut test.app, &key, file.clone());
        test.run(drop);
        let undo = update(&mut test.app, key.clone(), Message::Undo);
        test.run(undo);
        assert!(composer(&mut test.app, &key).unwrap().draft().is_empty());
        let send = release(&mut test.app, &key);
        test.run(send);
        assert!(test.harness.seen().prompts.iter().any(|text| text == "queued followup"));
        let redo = update(&mut test.app, key.clone(), Message::Redo);
        test.run(redo);
        let state = composer(&mut test.app, &key).unwrap();
        let text = state.draft();
        assert_eq!(state.prompt(&text, &[], false).editor_files.images, [(1, file)].into());
    }

    #[test]
    fn pending_submission_reserves_its_image_while_a_redo_restores_the_local_image() {
        let mut state = State::default();
        state.restore_attachments(DraftAttachments { images: [(1, "local.png".into())].into(), ..Default::default() });
        let text = "Edit [Image #1] 中 [Image #1]";
        state.set_text(text);
        state.content.move_to(Cursor { position: Position { line: 0, column: text.len() }, selection: Some(Position { line: 0, column: 16 }) });
        state.step(History::undo);

        // The pending text owns #1 and reserves #2 through #9. Its editor is empty,
        // leaving the redo branch available when recovery is first shown.
        let pending = (1..=9).map(highlight::image_token).collect::<Vec<_>>().join(" ");
        let files = DraftAttachments { images: [(1, "submitted.png".into())].into(), ..Default::default() };
        let _ = state.restore_draft("", files, &pending, &[]);
        state.step(History::redo);
        let restored = state.snapshot();
        assert_eq!(restored.text, "Edit [Image #10] 中 [Image #10]");
        assert_eq!(restored.cursor.position.column, restored.text.len());
        assert_eq!(restored.cursor.selection.unwrap().column, 17);
        assert_eq!(state.draft_attachments(&restored.text).images, [(10, "local.png".into())].into());
        assert_eq!(state.draft_attachments(&pending).images, [(1, "submitted.png".into())].into());
    }

    #[test]
    fn settling_a_delivery_keeps_images_in_the_editor_history_and_queue() {
        let mut state = State::default();
        let bindings = (1..=4).map(|n| (n, PathBuf::from(format!("{n}.png")))).collect();
        let _ = state.restore_draft("", DraftAttachments { images: bindings, ..Default::default() }, "[Image #1]", &[]);
        state.set_text("[Image #2]");
        state.set_text("[Image #3]");
        state.queue.push("[Image #4]".into());
        state.finish_image_delivery();
        assert!(state.prompt("literal [Image #1]", &[], false).attachments.is_empty());
        assert_eq!(state.draft_attachments(&state.draft()).images, [(3, "3.png".into())].into());
        state.step(History::undo);
        assert_eq!(state.draft_attachments(&state.draft()).images, [(2, "2.png".into())].into());
        let queued = state.queue.pop_sendable().unwrap();
        assert_eq!(state.prompt(&queued.text, &[], false).editor_files.images, [(4, "4.png".into())].into());
        assert!(state.prompt("literal [Image #4]", &[], false).attachments.is_empty());
        state.step(History::redo);
        assert_eq!(state.draft_attachments(&state.draft()).images, [(3, "3.png".into())].into());
    }

    #[test]
    fn queued_followup_promotion_requires_the_current_access_binding() {
        let mut test = App::test("omp");
        let access = harness::set_access(&mut test.app, "yolo".into());
        test.run(access);
        let id = SessionId::from(test.session("first"));
        test.prompt("ask");
        test.until("the turn is waiting", |app| app.sessions.active().unwrap().dom.iter().any(|n| n.is_waiting_decision()));
        let session = test.app.sessions.active().unwrap();
        let old = Arc::downgrade(promotion_binding(session).unwrap());
        let decision = session.dom.iter().find(|n| n.is_waiting_decision()).unwrap().id;
        let queue = |app: &mut App| app.sessions.get_mut(id.as_str()).unwrap().queue.follow_up.push("follow-up".into());
        queue(&mut test.app);
        let action = |binding| own(&Some(id.clone()), Message::PromoteQueued(binding, "follow-up".into()));
        let stale = action(old.clone());
        test.send(action(old.clone()));
        assert_eq!(test.harness.seen().promoted, ["follow-up"]);

        let access = harness::set_access(&mut test.app, "always-ask".into());
        test.run(access);
        let session = test.app.sessions.active().unwrap();
        assert!(session.busy() && session.restart_for_access);
        assert!(promotion_binding(session).is_none());
        test.send(stale.clone());
        assert_eq!(test.harness.seen().promoted, ["follow-up"]);
        test.send(own(&Some(id.clone()), Message::RemoveQueued(QueueKind::FollowUp, "follow-up".into())));
        assert_eq!(test.harness.seen().removed, [(QueueKind::FollowUp, "follow-up".into())]);

        let answer = Answer { values: vec![omgui_core::answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() };
        let complete = crate::decisions::answer(&mut test.app, id.clone(), decision, answer);
        test.run(complete);
        test.until("the old process detaches", |app| app.sessions.active().unwrap().harness.is_none());
        test.prompt("resume");
        test.until("the resumed turn settles", |app| app.sessions.active().is_some_and(|s| s.harness.is_some() && !s.busy()));
        queue(&mut test.app);
        let current = Arc::downgrade(promotion_binding(test.app.sessions.active().unwrap()).unwrap());
        assert!(!old.ptr_eq(&current));
        test.send(stale);
        assert_eq!(test.harness.seen().promoted, ["follow-up"]);
        test.send(action(current));
        assert_eq!(test.harness.seen().promoted, ["follow-up", "follow-up"]);
    }

    #[test]
    fn reduce_motion_leaves_the_composer_without_shimmer_subscriptions() {
        let mut test = App::test("omp");
        composer(&mut test.app, &None).unwrap().set_text("ultrathink");
        crate::kit::motion::set_preference(Some(false));
        assert_eq!(subscription(&test.app).units(), 1, "the keyword shimmer ticks");
        crate::kit::motion::set_preference(Some(true));
        assert_eq!(subscription(&test.app).units(), 0, "Reduce motion schedules no ticks");
        crate::kit::motion::set_preference(None);
    }
}
