use crate::chat::StateAccess as _;
use crate::sessions::StateAccess as _;
use crate::settings::harness::StateAccess as _;
use std::sync::Arc;

use iced::futures::stream;
use iced::widget::{button, column, progress_bar, row};
use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{
    AudioCommand, AudioEvent, AudioResponse, Feature,
    HarnessSession, LivePhase, LiveRole, SessionState,
};
use omgui_util::error::{Errc, Error};
use tokio::sync::broadcast::error::RecvError;

use super::Key;
use crate::app::{App, Message};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::label;
use crate::sessions::{self, Change};

#[derive(Clone, Debug)]
pub enum Msg {
    Start(Key),
    Stop(SessionId),
    Mute(SessionId),
    Reply { token: String, command: AudioCommand, result: Result<AudioResponse, Error> },
    Event { token: String, event: AudioEvent },
    Lagged { token: String },
    Released { harness: usize, error: Option<String> },
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<Pending>,
    capture: Option<Capture>,
    /// Sessions closed while their dictation was live; the microphone stays taken until that harness is torn down.
    closing: Vec<Closing>,
}

/// A closed session's harness, kept alive so its microphone guard cannot be confused with a later harness.
struct Closing {
    _harness: Arc<dyn HarnessSession>,
    key: usize,
}

struct Pending {
    from: Key,
    id: SessionId,
}

struct Capture {
    id: SessionId,
    key: usize,
    token: String,
    harness: Arc<dyn HarnessSession>,
    stopping: bool,
    closed: bool,
    _events: iced::task::Handle,
    live: LivePhase,
    muted: bool,
    levels: (f32, f32),
    turns: Vec<LiveTurn>,
}

struct LiveTurn {
    turn: u64,
    role: LiveRole,
    text: String,
    is_final: bool,
}

fn own(msg: Msg) -> Message { Message::from(super::Msg::Audio(msg)) }

fn available(app: &App, key: Option<&SessionId>) -> bool {
    let harness = match key {
        Some(id) => {
            let Some(session) = app.sessions().get(id.as_str()).filter(|session| session.is_local()) else { return false };
            if let Some(harness) = &session.harness {
                return harness.state() != SessionState::Closed && harness.supports_live_voice();
            }
            session.harness_id()
        }
        None => app.harness().default.as_deref(),
    };
    harness.is_some_and(|h| app.services.harnesses.has(h, Feature::LiveVoice))
}

/// The app-wide microphone guard: one omp process owns the microphone at a time.
pub(super) fn mic_busy(app: &App) -> bool {
    held(app) || app.chat().audio.pending.is_some()
}

fn held(app: &App) -> bool {
    app.chat().audio.capture.is_some()
        || !app.chat().audio.closing.is_empty()
        || app.sessions().open.values().any(|session| session.dictation.is_some())
}

fn can_start(app: &App) -> bool { !mic_busy(app) && app.sessions().starting.is_none() }

pub(crate) fn dictation_closing(app: &mut App, harness: &Arc<dyn HarnessSession>) {
    let key = instance(harness);
    if !app.chat().audio.closing.iter().any(|closing| closing.key == key) {
        app.chat_mut().audio.closing.push(Closing { _harness: Arc::clone(harness), key });
    }
}

/// Identifies one harness instance: a session's guard never outlives the process it belongs to.
pub(crate) fn instance(harness: &Arc<dyn HarnessSession>) -> usize { Arc::as_ptr(harness) as *const () as usize }

/// Whether this harness instance is the one currently recording.
pub(crate) fn owns(app: &App, harness: &Arc<dyn HarnessSession>) -> bool {
    let key = instance(harness);
    app.chat().audio.capture.as_ref().is_some_and(|capture| capture.key == key)
}

pub(crate) fn released(harness: usize, error: Option<String>) -> Message {
    Message::from(super::Msg::Audio(Msg::Released { harness, error }))
}

fn start(app: &mut App, key: Key) -> Task<Message> {
    if key != app.sessions().active || !available(app, key.as_ref()) {
        return Task::none();
    }
    if !can_start(app) {
        if held(app) { app.notify("The microphone is in use by another session") }
        return Task::none();
    }
    let task = match &key {
        Some(id) if app.sessions().get(id.as_str()).is_some_and(|s| s.harness.is_some()) => return begin(app, id.clone()),
        Some(id) => sessions::resume(app, id.clone(), None),
        None => sessions::start(app, None),
    };
    if let Some(id) = app.sessions().starting.clone() {
        app.chat_mut().pending = key.is_none();
        app.chat_mut().audio.pending = Some(Pending { from: key, id });
    }
    task
}

fn begin(app: &mut App, id: SessionId) -> Task<Message> {
    let Some(harness) = app.sessions().get(id.as_str()).filter(|s| s.is_local()).and_then(|s| s.harness.clone()) else { return Task::none() };
    if !harness.supports_live_voice() {
        app.notify("This omp version does not support live voice");
        return Task::none();
    }
    let Some(events) = harness.audio_events() else { return Task::none() };
    let key = instance(&harness);
    let token = sessions::new_session_id();
    let stream = stream::unfold(events, |mut events| async move {
        match events.recv().await {
            Ok(event) => Some((Ok(event), events)),
            Err(RecvError::Lagged(_)) => Some((Err(()), events)),
            Err(RecvError::Closed) => None,
        }
    });
    let event_token = token.clone();
    let (read, handle) = Task::run(stream, move |event| own(match event {
        Ok(event) => Msg::Event { token: event_token.clone(), event },
        Err(()) => Msg::Lagged { token: event_token.clone() },
    })).abortable();
    let capture = Capture {
        id, key, token, harness, stopping: false, closed: false, _events: handle.abort_on_drop(),
        live: LivePhase::Connecting, muted: false, levels: (0.0, 0.0), turns: Vec::new(),
    };
    match issue(&capture, AudioCommand::StartLive) {
        Ok(task) => {
            app.chat_mut().audio.capture = Some(capture);
            Task::batch([task, read])
        }
        Err(error) => {
            app.notify(error.msg);
            Task::none()
        }
    }
}

fn issue(capture: &Capture, command: AudioCommand) -> Result<Task<Message>, Error> {
    let reply = capture.harness.audio_request(command.clone())?;
    let token = capture.token.clone();
    Ok(Task::perform(reply, move |result| own(Msg::Reply { token: token.clone(), command: command.clone(), result })))
}

fn stop(app: &mut App) -> Task<Message> {
    let Some(capture) = app.chat_mut().audio.capture.as_mut().filter(|c| !c.stopping) else { return Task::none() };
    capture.stopping = true;
    let closed = capture.closed;
    match issue(capture, AudioCommand::StopLive) {
        Ok(task) => task,
        Err(error) => {
            // The request never reached omp: keep the microphone until teardown, and allow a retry.
            capture.stopping = closed;
            if !closed { app.notify(error.msg) }
            Task::none()
        }
    }
}

fn finish(app: &mut App, error: Option<String>) -> Task<Message> {
    app.chat_mut().audio.capture = None;
    if let Some(error) = error { app.notify(error); }
    Task::none()
}

pub(super) fn start_failed(app: &mut App, id: &SessionId) {
    app.chat_mut().audio.pending.take_if(|pending| pending.id == *id);
}

pub(super) fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(key) => {
            if app.chat().audio.capture.as_ref().is_some_and(|c| key.as_ref() != Some(&c.id)) {
                return stop(app);
            }
            if app.chat().audio.pending.as_ref().is_some_and(|p| key != &p.from && key.as_ref() != Some(&p.id)) {
                app.chat_mut().audio.pending = None;
            }
        }
        Change::Closed(id) => {
            start_failed(app, id);
            if let Some(capture) = app.chat_mut().audio.capture.as_mut().filter(|c| c.id == *id) {
                // Harness shutdown is asynchronous: hold the microphone until omp confirms it.
                capture.closed = true;
                return stop(app);
            }
        }
        Change::Loaded(_) => {}
        _ => return Task::none(),
    }
    let (chat, sessions) = app.states_mut::<super::State, crate::sessions::State>();
    if let Some(pending) = chat.audio.pending.take_if(|p| sessions.is_active(p.id.as_str()) && sessions.get(p.id.as_str()).is_some_and(|s| s.harness.is_some())) {
        return begin(app, pending.id);
    }
    Task::none()
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Start(key) => start(app, key),
        Msg::Stop(id) if app.chat().audio.capture.as_ref().is_some_and(|c| c.id == id) => stop(app),
        Msg::Stop(_) => Task::none(),
        Msg::Mute(id) => {
            let Some(capture) = app.chat().audio.capture.as_ref().filter(|c| c.id == id && !c.stopping) else { return Task::none() };
            match issue(capture, AudioCommand::MuteLive(!capture.muted)) {
                Ok(task) => task,
                Err(error) => { app.notify(error.msg); Task::none() }
            }
        }
        Msg::Event { token, event } => {
            if let Some(capture) = app.chat_mut().audio.capture.as_mut().filter(|c| c.token == token) {
                match event {
                    AudioEvent::Closed => {
                        // A stop we asked for, or a closing session, ends without a notice.
                        let error = (!capture.closed && !capture.stopping).then(|| "omp closed the audio session".to_owned());
                        return finish(app, error);
                    }
                    AudioEvent::LivePhase { phase } => {
                        capture.live = phase;
                        if phase == LivePhase::Muted { capture.muted = true; }
                        if phase == LivePhase::Listening { capture.muted = false; }
                    }
                    AudioEvent::LiveLevels { input, output } => capture.levels = (input.clamp(0.0, 1.0), output.clamp(0.0, 1.0)),
                    AudioEvent::LiveTranscript { role, turn, text, is_final } => {
                        capture.transcript(role, turn, text, is_final);
                    }
                    AudioEvent::LiveEnd { error } => return finish(app, error),
                }
            }
            Task::none()
        }
        Msg::Reply { token, command, result } => reply(app, token, command, result),
        Msg::Lagged { token } => {
            if app.chat().audio.capture.as_ref().is_some_and(|c| c.token == token) {
                app.notify("omp audio updates fell behind");
                return stop(app);
            }
            Task::none()
        }
        Msg::Released { harness, error } => {
            app.chat_mut().audio.closing.retain(|closing| closing.key != harness);
            if let Some(error) = error { app.notify(error) }
            if !app.chat().audio.capture.as_ref().is_some_and(|capture| capture.key == harness) {
                return Task::none();
            }
            finish(app, None)
        }
    }
}

fn reply(app: &mut App, token: String, command: AudioCommand, result: Result<AudioResponse, Error>) -> Task<Message> {
    let Some(capture) = app.chat_mut().audio.capture.as_mut().filter(|c| c.token == token) else { return Task::none() };
    match result {
        Ok(AudioResponse::LiveStopped) => return finish(app, None),
        Ok(AudioResponse::LiveMuted { muted }) => capture.muted = muted,
        Ok(_) => {}
        Err(error) => match command {
            AudioCommand::StartLive => {
                if !capture.stopping {
                    if matches!(error.code, Errc::Protocol | Errc::Parse | Errc::Timeout) {
                        // The request may have succeeded before the response failed.
                        app.notify(error.msg);
                        return stop(app);
                    }
                    return finish(app, Some(error.msg));
                }
            }
            AudioCommand::StopLive => {
                // While the harness shuts down, its Closed event or release confirmation frees the microphone.
                capture.stopping = capture.closed;
                if !capture.closed { app.notify(error.msg) }
            }
            AudioCommand::MuteLive(_) => app.notify(error.msg),
        }
    }
    Task::none()
}

impl Capture {
    fn transcript(&mut self, role: LiveRole, turn: u64, text: String, is_final: bool) {
        if let Some(line) = self.turns.iter_mut().find(|line| (line.role, line.turn) == (role, turn)) {
            if !line.is_final { (line.text, line.is_final) = (text, is_final); }
        } else {
            self.turns.push(LiveTurn { turn, role, text, is_final });
            self.turns.sort_by_key(|line| (line.turn, line.role == LiveRole::Assistant));
            if self.turns.len() > 4 { self.turns.remove(0); }
        }
    }
}

pub(super) fn view<'a>(app: &'a App, key: Option<&SessionId>) -> Option<Element<'a, Message>> {
    if let Some(capture) = app.chat().audio.capture.as_ref() {
        if key == Some(&capture.id) {
            return Some(capture.view());
        }
        return (key == app.sessions().active.as_ref()).then(|| capture.away(app));
    }
    if app.chat().audio.pending.as_ref().is_some_and(|p| key == p.from.as_ref()) {
        return Some(label("Opening omp for live voice…", TextRole::Caption, Tone::Muted).into());
    }
    if key != app.sessions().active.as_ref() { return None }
    available(app, key).then(|| control("Live voice", Some(Msg::Start(key.cloned()))).into())
}

fn control<'a>(text: &'static str, msg: Option<Msg>) -> iced::widget::Button<'a, Message> {
    button(label(text, TextRole::Caption, Tone::Normal)).padding(style::button_padding(ButtonKind::Ghost, iced::widget::button::DEFAULT_PADDING)).style(style::button(ButtonKind::Ghost)).on_press_maybe(msg.map(own))
}

impl Capture {
    /// Shown in another session's composer while this capture still owns the microphone.
    fn away<'a>(&'a self, app: &'a App) -> Element<'a, Message> {
        let name = app.sessions().summary(self.id.as_str()).map_or_else(|| self.id.to_string(), |summary| summary.title.clone());
        let status = if self.stopping { "Ending live voice…" } else { "Live voice recording" };
        row![
            label(format!("{status} in {name}"), TextRole::Caption, Tone::Normal),
            control("End live voice", (!self.stopping).then(|| Msg::Stop(self.id.clone()))),
        ].spacing(sp(SpaceRole::S)).align_y(iced::Alignment::Center).into()
    }

    fn view(&self) -> Element<'_, Message> {
        let status = if self.stopping {
            "Ending live voice…"
        } else {
            match self.live {
                LivePhase::Connecting => "Connecting live voice…",
                LivePhase::Listening => "Live voice listening",
                LivePhase::Working => "Live voice working…",
                LivePhase::Speaking => "Live voice speaking",
                LivePhase::Muted => "Live voice muted",
                LivePhase::Error => "Live voice error",
            }
        };
        let mute = if self.muted { "Unmute" } else { "Mute" };
        let connected = !self.stopping && !matches!(self.live, LivePhase::Connecting | LivePhase::Error);
        let controls = row![
            label(status, TextRole::Caption, Tone::Normal),
            control("End live voice", (!self.stopping).then(|| Msg::Stop(self.id.clone()))),
            control(mute, connected.then(|| Msg::Mute(self.id.clone()))),
        ].spacing(sp(SpaceRole::S)).align_y(iced::Alignment::Center);
        let meter = |name, level| row![
            label(name, TextRole::Caption, Tone::Muted),
            progress_bar(0.0..=1.0, level).length(2.0 * sp(SpaceRole::Xl)).girth(sp(SpaceRole::Xs)).style(style::progress),
        ].spacing(sp(SpaceRole::Xs)).align_y(iced::Alignment::Center);
        let meters = row![meter("Mic", self.levels.0), meter("Speaker", self.levels.1)].spacing(sp(SpaceRole::S));
        let mut content = column![controls, meters].spacing(sp(SpaceRole::Xs));
        for line in &self.turns {
            let role = if line.role == LiveRole::User { "You" } else { "Assistant" };
            let text = omgui_util::text::clip(&line.text, 160);
            content = content.push(label(format!("{role} · {text}"), TextRole::Caption, Tone::Muted));
        }
        content.into()
    }
}
