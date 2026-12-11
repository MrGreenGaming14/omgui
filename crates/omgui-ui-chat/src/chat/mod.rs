pub mod audio;
pub mod composer;
pub mod preferences;
pub mod transcript;
mod todos;

use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;

use iced::advanced::input_method;
use iced::keyboard::key::Named;
use iced::widget::{column, container, operation, sensor, space, stack};
use iced::{Element, Fill, Padding, Subscription, Task};
use omgui_bus::SessionId;
use omgui_core::{Node, current_todos};
use omgui_contracts_harness::Prompt;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::style::{self, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use omgui_ui_kit::widgets::label;
use omgui_ui_session::sessions::{self, Change, Source};
use omgui_ui_core::shell::keymap::{ChordKey::{Char as C, Named as N}, PRIMARY};

pub type Key = Option<SessionId>;

#[derive(Clone, Debug)]
pub enum Msg {
    Transcript(Key, transcript::Message),
    Composer(Key, composer::Message),
    ToggleTodos(Key),
    Audio(audio::Msg),
    Shimmer(i64),
    Composing(bool),
    /// A conversation's floating composer overlay was measured; its transcript keeps that height clear at the bottom.
    ComposerHeight(Key, f32),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Default)]
struct Conv {
    transcript: transcript::State,
    composer: composer::State,
    todos_open: bool,
    /// Measured height of the floating composer and todo panel; `None` until they first lay out.
    composer_height: Option<f32>,
}

#[derive(Default)]
pub struct State {
    convs: HashMap<Key, Conv>,
    carried: Option<composer::Draft>,
    pending: bool,
    shown: Key,
    composing: bool,
    shimmer: u8,
    now: i64,
    bar_width: Cell<f32>,
    line_length: Option<u16>,
    /// Expand activity groups and their nested thoughts/tool calls by default.
    expand_activity: bool,
    predictions: bool,
    alternatives: bool,
    audio: audio::State,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn chat(&self) -> &State;
    fn chat_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn chat(&self) -> &State { self.state() }
    fn chat_mut(&mut self) -> &mut State { self.state_mut() }
}


impl State {
    /// The configured chat transcript line length in characters; `None` uses the theme default.
    pub fn line_length(&self) -> Option<u16> { self.line_length }
    /// Whether activity groups and their nested thoughts/tool calls expand by default.
    pub fn expand_activity(&self) -> bool { self.expand_activity }
    /// Whether finished turns ask for a predicted next prompt, and for alternatives.
    pub fn prompt_predictions(&self) -> (bool, bool) { (self.predictions, self.alternatives) }
}

pub fn boot(app: &mut App) { app.chat_mut().convs.entry(None).or_default(); }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Composer(key, msg) => composer::update(app, key, msg),
        Msg::ToggleTodos(key) => {
            if let Some(conv) = app.chat_mut().convs.get_mut(&key) {
                conv.todos_open = !conv.todos_open;
            }
            Task::none()
        }
        Msg::Audio(msg) => audio::update(app, msg),
        Msg::Transcript(key, msg) => match msg {
            transcript::Message::Copy(_) if app.shell.palette.is_open() || app.shell.windows.overlay.is_some() => Task::none(),
            transcript::Message::OpenMcpApp(node) => key.map_or_else(Task::none, |id| (omgui_ui_session::hooks::workbench(app).open_mcp_app)(app, id, node)),
            transcript::Message::Rewind(node) => key.map_or_else(Task::none, |id| sessions::rewind(app, &id, node)),
            transcript::Message::Link(link) => {
                let local = key.as_ref().and_then(|id| app.sessions().get(id.as_str())).filter(|session| session.is_local());
                let cwd = local.and_then(sessions::Session::cwd_attr).map(std::path::Path::new);
                match local.and_then(|_| transcript::file_link(&link, cwd)) {
                    Some(Ok((file, in_session))) => {
                        let os = in_session && app.shell.modifiers.command();
                        (omgui_ui_session::hooks::workbench(app).open_ref)(app, file, os)
                    }
                    Some(Err(error)) => {
                        app.notify(format!("Can't open the file: {error}"));
                        Task::none()
                    }
                    None => {
                        app.open_link(&link);
                        Task::none()
                    }
                }
            }
            msg => {
                let (chat, sessions) = app.states_mut::<State, omgui_ui_session::sessions::State>();
                let Some(conv) = chat.convs.get_mut(&key) else { return Task::none() };
                let session = key.as_ref().and_then(|id| sessions.get_mut(id.as_str()));
                let task = match msg {
                    transcript::Message::Find(message) => {
                        let Some(session) = session.as_ref() else { return Task::none() };
                        conv.transcript.update_find(message, &session.dom)
                    }
                    message => conv.transcript.update(message),
                };
                if let Some(session) = session {
                    session.scroll = conv.transcript.saved_scroll();
                }
                task.map(move |m| Message::from(Msg::Transcript(key.clone(), m)))
            }
        },
        Msg::Shimmer(now) => {
            app.chat_mut().now = now;
            if !omgui_ui_core::shell::windows::main_blurred(app) {
                app.chat_mut().shimmer = composer::phase_at(now);
            }
            Task::none()
        }
        Msg::Composing(composing) => {
            app.chat_mut().composing = composing;
            if composing {
                composer::drop_ghost(app);
                composer::close_more(app);
            }
            Task::none()
        }
        Msg::ComposerHeight(key, height) => {
            if let Some(conv) = app.chat_mut().convs.get_mut(&key) { conv.composer_height = Some(height) }
            Task::none()
        }
    }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let ime = iced::event::listen_with(|event, _, _| match event {
        iced::Event::InputMethod(input_method::Event::Preedit(content, _)) => Some(Message::from(Msg::Composing(!content.is_empty()))),
        iced::Event::InputMethod(input_method::Event::Closed) => Some(Message::from(Msg::Composing(false))),
        _ => None,
    });
    Subscription::batch([ime, composer::subscription(app)])
}

pub fn view_composer<'a>(app: &'a App, key: Option<&SessionId>) -> Element<'a, Message> {
    let Some(conv) = app.chat().convs.get(&key.cloned()) else { return space().into() };
    let input = sessions::can_send(app, key);
    let tasks = composer_todos(app, key, input.is_ok());
    composer_opt(app, key, conv, input, &tasks, false).unwrap_or_else(|| space().into())
}

fn composer_todos<'a>(app: &'a App, key: Option<&SessionId>, available: bool) -> Vec<&'a Node> {
    if !available { return Vec::new() }
    key.and_then(|id| app.sessions().get(id.as_str())).map_or_else(Vec::new, |session| current_todos(&session.dom))
}

fn compact_composer(app: &App) -> bool {
    let profile = &app.profiles().profile;
    profile.composer_style.compact(profile.chat_first)
}

fn composer_opt<'a>(app: &'a App, key: Option<&SessionId>, conv: &'a Conv, input: Result<(), String>, tasks: &[&'a Node], pinned: bool) -> Option<Element<'a, Message>> {
    match input {
        Ok(()) => {
            let panel = todos::view(tasks, conv.todos_open, || Msg::ToggleTodos(key.cloned()).into());
            let composer = if pinned {
                composer::pinned_view(app, key, &conv.composer)
            } else if compact_composer(app) {
                composer::compact_view(app, key, &conv.composer)
            } else {
                composer::view(app, key, &conv.composer)
            };
            Some(column![column![panel], composer].spacing(if tasks.is_empty() { 0.0 } else { sp(SpaceRole::Xs) }).into())
        }
        Err(reason) if reason.is_empty() => None,
        Err(reason) => Some(container(label(reason, TextRole::Body, Tone::Muted)).center_x(Fill).padding(sp(SpaceRole::M)).into()),
    }
}

pub fn view_transcript<'a>(app: &'a App, key: Option<&SessionId>, inset: f32) -> Element<'a, Message> {
    let tiles = &app.shell.tiles;
    let composer_shown = app.shell.windows.is_detached("composer") || tiles.find("composer").is_some_and(|(pane, index)| {
        tiles.grid.maximized().is_none_or(|m| m == pane) && tiles.grid.get(pane).is_some_and(|tabs| tabs.active == index)
    });
    view_transcript_with_composer(app, key, inset, composer_shown)
}

pub fn view_transcript_with_composer<'a>(app: &'a App, key: Option<&SessionId>, inset: f32, composer_shown: bool) -> Element<'a, Message> {
    let Some(conv) = app.chat().convs.get(&key.cloned()) else { return space().into() };
    let Some(id) = key else { return space().into() };
    let Some(session) = app.sessions().get(id.as_str()) else { return space().into() };
    let tasks = composer_todos(app, key, composer_shown && sessions::can_send(app, key).is_ok());
    transcript(app, conv, id, session, inset, &tasks)
}

fn transcript<'a>(app: &'a App, conv: &'a Conv, id: &SessionId, session: &'a sessions::Session, inset: f32, tasks: &[&Node]) -> Element<'a, Message> {
    let profile = &app.profiles().profile;
    let quiet = profile.transcript_style.compact(profile.chat_first);
    let cards = matches!(session.source, Source::Local | Source::Remote(_));
    let owned = id.clone();
    let apps = sessions::mcp_app_results(session);
    // File links resolve on this machine, so only local sessions get a root.
    let root = session.cwd_attr().map(std::path::Path::new).filter(|path| session.is_local() && path.is_absolute());
    let transcript = conv.transcript.view(&session.dom, inset, quiet, root, sessions::rewindable(app, session), &apps, tasks, move |m| Message::from(Msg::Transcript(Some(owned.clone()), m)), move |node| {
        if cards { (omgui_ui_session::hooks::decisions(app).card)(app, id, node) } else { container(label("Decision", TextRole::Caption, Tone::Muted)).into() }
    });
    let auth = sessions::mcp_auth::view(app, session, id);
    let recovery = sessions::rewind::view(session, id);
    if auth.is_some() || recovery.is_some() {
        column![auth, recovery, container(transcript).height(Fill)].into()
    } else {
        transcript
    }
}

pub fn view<'a>(app: &'a App, key: Option<&SessionId>) -> Element<'a, Message> {
    let Some(conv) = app.chat().convs.get(&key.cloned()) else { return space().into() };
    let input = sessions::can_send(app, key);
    let floating = input.is_ok();
    let tasks = composer_todos(app, key, floating);
    let composer = composer_opt(app, key, conv, input, &tasks, false);
    let Some(id) = key else { return composer.unwrap_or_else(|| space().into()) };
    let Some(session) = app.sessions().get(id.as_str()) else { return composer.unwrap_or_else(|| space().into()) };
    // Until the overlay reports its height, fall back to the theme's estimate.
    let inset = if floating { conv.composer_height.unwrap_or_else(|| width(LayoutRole::ComposerInset)) } else { 0.0 };
    let transcript = transcript(app, conv, id, session, inset, &tasks);
    match (composer, floating) {
        (None, _) => transcript,
        (Some(line), false) => column![container(transcript).height(Fill), line].into(),
        (Some(composer), true) => {
            let composer = container(container(composer).width(Fill).max_width(width(LayoutRole::ComposerWidth)));
            let composer = composer.center_x(Fill).padding(Padding::from([sp(SpaceRole::M), sp(SpaceRole::Xl)]).top(sp(SpaceRole::Xl))).style(style::composer_fade);
            let owned = id.clone();
            let measured = move |size: iced::Size| Message::from(Msg::ComposerHeight(Some(owned.clone()), size.height));
            let composer = sensor(composer).key(id.clone()).on_show(measured.clone()).on_resize(measured);
            let overlay = container(composer).align_bottom(Fill).padding(Padding::ZERO.right(omgui_ui_kit::widgets::scrollbar_width()));
            stack![container(transcript).height(Fill), overlay].into()
        }
    }
}

/// A Chat with its own session, independent of the workspace's session selection.
pub fn view_pinned<'a>(app: &'a App, session: &SessionId) -> Element<'a, Message> {
    let key = Some(session);
    let Some(conv) = app.chat().convs.get(&key.cloned()) else { return space().into() };
    let input = sessions::can_send(app, key);
    let tasks = composer_todos(app, key, input.is_ok());
    let transcript = view_transcript_with_composer(app, key, 0.0, input.is_ok());
    let composer = composer_opt(app, key, conv, input, &tasks, true);
    column![container(transcript).height(Fill), composer].height(Fill).into()
}

fn ensure(app: &mut App, key: &Key) {
    if app.chat().convs.contains_key(key) {
        return;
    }
    let mut conv = Conv::default();
    conv.transcript.set_line_length(app.chat().line_length, None);
    conv.transcript.set_expand_activity(app.chat().expand_activity, None);
    if let Some(session) = key.as_ref().and_then(|id| app.sessions().get(id.as_str())) { conv.transcript.load(&session.dom) }
    app.chat_mut().convs.insert(key.clone(), conv);
}

pub fn restore_scroll(app: &mut App) -> Task<Message> {
    let key = app.sessions().active.clone();
    let Some(saved) = app.sessions().active().map(|s| s.scroll) else { return Task::none() };
    let Some(conv) = app.chat_mut().convs.get_mut(&key) else { return Task::none() };
    conv.transcript.restore(saved).map(move |m| Message::from(Msg::Transcript(key.clone(), m)))
}

#[doc(hidden)]
pub fn active_saved_scroll(app: &App) -> Option<f32> {
    app.chat().convs.get(&app.sessions().active).and_then(|c| c.transcript.saved_scroll())
}

fn shown(app: &mut App, key: &Key) -> Task<Message> {
    ensure(app, key);
    let left = std::mem::replace(&mut app.chat_mut().shown, key.clone());
    if left == *key { return Task::none() }
    composer::close_more(app);
    restore_scroll(app)
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let chat = changed_composer(app, change);
    if matches!(change, Change::Activated(_) | Change::Loaded(_) | Change::Closed(_)) {
        Task::batch([chat, audio::changed(app, change)])
    } else {
        chat
    }
}

fn changed_composer(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(key) => {
            let scroll = shown(app, key);
            let queued = if key.is_some() && !sessions::busy(app, key.as_ref()) { composer::release(app, key) } else { Task::none() };
            return Task::batch([scroll, queued]);
        }
        Change::Loaded(id) => {
            let key = Some(id.clone());
            ensure(app, &key);
            let (chat, sessions) = app.states_mut::<State, omgui_ui_session::sessions::State>();
            if let (Some(conv), Some(session)) = (chat.convs.get_mut(&key), sessions.get(id.as_str())) {
                conv.transcript.load(&session.dom);
                // A resync derives no turn changes, so the prediction may be for a turn that is gone.
                conv.composer.prediction = None;
            }
            if app.sessions().is_active(id.as_str()) { return shown(app, &key) }
        }
        Change::Patch(id, patch) => {
            let (chat, sessions) = app.states_mut::<State, omgui_ui_session::sessions::State>();
            if let (Some(conv), Some(session)) = (chat.convs.get_mut(&Some(id.clone())), sessions.get(id.as_str())) {
                conv.transcript.apply(patch, &session.dom);
                if matches!(patch.op, omgui_core::Op::Insert { kind: omgui_core::ElementKind::Ext, .. })
                    && let Some(node) = session.dom.get(patch.node)
                {
                    let task = match node.str_attr(omgui_core::attr::TYPE) {
                        Some("set_editor_text") => {
                            conv.composer.set_text(&node.text);
                            Task::none()
                        }
                        Some("restore_editor_text") => conv.composer.give_back(&node.text),
                        _ => return Task::none(),
                    };
                    sessions::rewind::remember_draft(app, id);
                    return task;
                }
            }
        }
        Change::Closed(id) => drop(app.chat_mut().convs.remove(&Some(id.clone()))),
        Change::TurnStarted { session, .. } => if let Some(conv) = app.chat_mut().convs.get_mut(&Some(session.clone())) { conv.composer.prediction = None },
        Change::TurnEnded { session, turn, status: omgui_core::TurnStatus::Done } => return composer::request_prediction(app, session, *turn),
        _ => {}
    }
    Task::none()
}

fn hand_over(app: &mut App, key: &Key, draft: composer::Draft) {
    ensure(app, key);
    if let Some(conv) = app.chat_mut().convs.get_mut(key) { conv.composer.prepend(draft) }
}

pub fn starting(app: &mut App, from_center: bool, has_prompt: bool) {
    app.chat_mut().pending = from_center && (has_prompt || app.chat().convs.get(&None).is_some_and(|c| !c.composer.is_idle())
        || app.harness().default.as_deref().and_then(|harness| omgui_ui_session::harness::launch_mode(app, harness)).is_some());
}

pub fn pending_center_send(app: &App) -> bool { app.chat().pending }

pub fn started(app: &mut App, id: &SessionId) {
    let key = Some(id.clone());
    if std::mem::take(&mut app.chat_mut().pending) {
        ensure(app, &key);
        let center = app.chat_mut().convs.get_mut(&None).map(|c| std::mem::take(&mut c.composer)).unwrap_or_default();
        if let Some(conv) = app.chat_mut().convs.get_mut(&key) {
            let mut earlier = std::mem::replace(&mut conv.composer, center);
            if !earlier.is_idle() { conv.composer.prepend(earlier.take_draft()) }
        }
    }
    if let Some(draft) = app.chat_mut().carried.take() { hand_over(app, &key, draft) }
}

pub fn audio_start_failed(app: &mut App, id: &SessionId) { audio::start_failed(app, id) }

pub fn start_failed(app: &mut App) {
    app.chat_mut().pending = false;
    if let Some(draft) = app.chat_mut().carried.take() { hand_over(app, &None, draft) }
}

pub fn succeeded(app: &mut App, old: &SessionId, new: Option<&SessionId>) {
    let Some(mut draft) = app.chat_mut().convs.get_mut(&Some(old.clone())).map(|c| c.composer.take_draft()).filter(|d| !d.is_empty()) else { return };
    match new {
        Some(new) => hand_over(app, &Some(new.clone()), draft),
        None => {
            if let Some(earlier) = app.chat_mut().carried.take() { draft.prepend(earlier) }
            app.chat_mut().carried = Some(draft);
        }
    }
}

pub fn has_editor_history(app: &App, id: &SessionId) -> bool {
    app.chat().convs.get(&Some(id.clone())).is_some_and(|conv| conv.composer.has_restorable_text())
}

#[doc(hidden)]
pub fn recovered_editor(app: &App, id: &SessionId) -> Option<(String, omgui_session::rewind::DraftAttachments)> {
    let editor = &app.chat().convs.get(&Some(id.clone()))?.composer;
    let text = editor.draft();
    let files = editor.draft_attachments(&text);
    Some((text, files))
}

#[doc(hidden)]
pub fn rewind_draft(app: &mut App, id: &SessionId, text: &str, files: omgui_session::rewind::DraftAttachments, submitted: &str) -> Task<Message> {
    let key = Some(id.clone());
    ensure(app, &key);
    let workspace_files = composer::workspace_files(app, &key);
    let focus = app.chat_mut().convs.get_mut(&key).map_or_else(Task::none, |conv| {
        conv.composer.restore_draft(text, files, submitted, &workspace_files)
    });
    if app.sessions().is_active(id.as_str()) { focus } else { Task::none() }
}

pub fn finish_image_delivery(app: &mut App, id: &SessionId) {
    if let Some(conv) = app.chat_mut().convs.get_mut(&Some(id.clone())) { conv.composer.finish_image_delivery(); }
}

#[doc(hidden)]
pub fn replace_recovered_draft(app: &mut App, id: &SessionId, text: &str, files: omgui_session::rewind::DraftAttachments) {
    if let Some(conv) = app.chat_mut().convs.get_mut(&Some(id.clone())) {
        if conv.composer.draft() != text { conv.composer.set_text(text); }
        conv.composer.restore_attachments(files);
    }
}

pub fn unsent(app: &mut App, key: Option<&SessionId>, text: &str) -> Task<Message> {
    unsent_prompt(app, key, Prompt { text: text.to_owned(), ..Default::default() })
}

pub fn unsent_prompt(app: &mut App, key: Option<&SessionId>, prompt: Prompt) -> Task<Message> {
    let key = key.cloned().filter(|k| app.chat().convs.contains_key(&Some(k.clone())));
    let files = composer::workspace_files(app, &key);
    ensure(app, &key);
    let task = app.chat_mut().convs.get_mut(&key).map_or_else(Task::none, |c| {
        c.composer.unqueue();
        c.composer.restore_draft(&prompt.text, prompt.editor_files, "", &files)
    });
    if let Some(id) = key { sessions::rewind::remember_draft(app, &id); }
    task
}

pub fn release(app: &mut App, id: &SessionId) -> Task<Message> { composer::release(app, &Some(id.clone())) }

pub fn interrupt(app: &mut App) -> Task<Message> {
    let key = sessions::focused_chat(app).map(SessionId::from).or_else(|| app.sessions().active.clone());
    composer::stop(app, &key)
}

pub fn file_dropped(app: &mut App, path: PathBuf) -> Task<Message> {
    let key = app.sessions().active.clone();
    composer::file_dropped(app, &key, path)
}

pub fn draft_text(app: &App, key: Option<&SessionId>) -> String { app.chat().convs.get(&key.cloned()).map(|c| c.composer.draft()).unwrap_or_default() }

pub fn bar_width(app: &App) -> f32 { app.chat().bar_width.get() }
pub fn set_line_length(app: &mut App, length: Option<u16>) {
    if app.chat().line_length == length { return }
    app.chat_mut().line_length = length;
    let (chat, sessions) = app.states_mut::<State, omgui_ui_session::sessions::State>();
    for (key, conv) in &mut chat.convs {
        let dom = key.as_ref().and_then(|id| sessions.get(id.as_str())).map(|s| &s.dom);
        conv.transcript.set_line_length(length, dom);
    }
}
pub fn set_expand_activity(app: &mut App, on: bool) {
    if app.chat().expand_activity == on { return }
    app.chat_mut().expand_activity = on;
    let (chat, sessions) = app.states_mut::<State, omgui_ui_session::sessions::State>();
    for (key, conv) in &mut chat.convs {
        let dom = key.as_ref().and_then(|id| sessions.get(id.as_str())).map(|s| &s.dom);
        conv.transcript.set_expand_activity(on, dom);
    }
}

pub fn set_prompt_predictions(app: &mut App, on: bool, alternatives: bool) {
    (app.chat_mut().predictions, app.chat_mut().alternatives) = (on, alternatives);
    if !on { app.chat_mut().convs.values_mut().for_each(|conv| conv.composer.prediction = None) }
}

/// The actual text editor for a visible session. A pane without an editable
/// composer falls back to its tab rather than stealing focus into another pane.
pub fn focus_editor(app: &App, key: Option<&SessionId>) -> Option<Task<Message>> {
    sessions::can_send(app, key).ok()?;
    let editor = &app.chat().convs.get(&key.cloned())?.composer.editor;
    Some(operation::focus(editor.clone()))
}

fn find_target(app: &App) -> Option<&SessionId> {
    use omgui_ui_core::shell::windows::Detached;

    let shell = &app.shell;
    if shell.windows.overlay.is_some() { return None }
    let primary_target = || {
        if shell.screen.is_some() { return None }
        let parent = app.sessions().active.as_ref()?;
        app.sessions().active()?;
        match sessions::subagents::selected(app, parent.as_str()) {
            Some(child) => sessions::subagents::open_transcript(app, parent.as_str(), &child.id, child.delegated).map(|(key, _)| key),
            None => Some(parent),
        }
    };
    let primary = |tab| shell.tiles.rendered(tab) || shell.windows.is_detached(tab);
    let detached = shell.windows.focused.and_then(|focused| {
        shell.windows.detached.iter().find(|(window, _)| *window == focused).map(|(_, what)| what)
    });
    if let Some(Detached::Transcript(id)) = detached {
        return app.sessions().get(id.as_str()).map(|_| id);
    }
    if let Some(id) = sessions::focused_chat(app) {
        // Pinned tabs for the active session show a placeholder when the primary UI owns it.
        if app.sessions().is_active(id) && (primary("chat") || primary("composer")) { return None }
        return app.sessions().open.get_key_value(id).map(|(key, _)| key);
    }
    if let Some(Detached::Tab(tab)) = detached {
        return if tab == "chat" { primary_target() } else { None };
    }
    let tiles = &shell.tiles;
    let focused_tab = tiles.grid.maximized().or(tiles.focus)
        .and_then(|pane| tiles.grid.get(pane))
        .and_then(|stack| stack.tabs.get(stack.active))
        .map(String::as_str);
    if !matches!(focused_tab, None | Some("chat" | "composer"))
        || focused_tab.is_some_and(|tab| shell.windows.is_detached(tab))
        || shell.windows.is_detached("chat") || !tiles.rendered("chat")
    {
        return None;
    }
    primary_target()
}

pub const COMMANDS: &[Command] = &[
    Command::new("session.interrupt", "Interrupt session", "Commands", |app, _| interrupt(app)).keys(&[(N(Named::Escape), iced::keyboard::Modifiers::empty())]),
    Command::new("transcript.find", "Search transcript", "Commands", |app, _| {
        let Some(id) = find_target(app).cloned() else { return Task::none() };
        update(app, Msg::Transcript(Some(id), transcript::Message::Find(transcript::FindMessage::Open)))
    })
    .shown(|app| find_target(app).is_some())
    .keys(&[(C('f'), PRIMARY)]),
    Command::new("composer.steer.", "", "", composer::steer_active).slash_only()
        .when(composer::can_steer_active).slash(composer::STEER, composer::STEER_ABOUT),
    Command::new("composer.focus", "Focus the composer", "Commands", |app, _| {
        let pinned = sessions::focused_chat(app).map(SessionId::from);
        if pinned.is_none() { app.shell.screen = None }
        let target = pinned.or_else(|| app.sessions().active.clone());
        let Some(conv) = target.and_then(|id| app.chat().convs.get(&Some(id))) else {
            app.notify("Start or open a session to type a prompt");
            return Task::none();
        };
        operation::focus(conv.composer.editor.clone())
    })
    .keys(&[(C('l'), PRIMARY)]),
    Command::new("composer.more", "Open composer More actions", "Commands", |app, _| {
        if sessions::focused_chat(app).is_some() { Task::none() } else { composer::toggle_more(app) }
    })
        .keys(&[(C('m'), PRIMARY.union(iced::keyboard::Modifiers::SHIFT))]),
];
