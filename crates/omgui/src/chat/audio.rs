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
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<Pending>,
    capture: Option<Capture>,
}

struct Pending {
    from: Key,
    id: SessionId,
}

struct Capture {
    id: SessionId,
    token: String,
    harness: Arc<dyn HarnessSession>,
    stopping: bool,
    terminal: Option<Option<String>>,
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

fn own(msg: Msg) -> Message { Message::Chat(super::Msg::Audio(msg)) }

fn available(app: &App, key: Option<&SessionId>) -> bool {
    let harness = match key {
        Some(id) => {
            let Some(session) = app.sessions.get(id.as_str()).filter(|session| session.is_local()) else { return false };
            if let Some(harness) = &session.harness {
                return harness.state() != SessionState::Closed && harness.supports_live_voice();
            }
            session.harness_id()
        }
        None => app.harness.default.as_deref(),
    };
    harness.is_some_and(|h| app.services.harnesses.has(h, Feature::LiveVoice))
}

pub(super) fn live_voice_engaged(app: &App) -> bool {
    app.chat.audio.capture.is_some() || app.chat.audio.pending.is_some()
}

fn can_start(app: &App) -> bool {
    !live_voice_engaged(app) && app.sessions.starting.is_none()
        && !app.sessions.open.values().any(|session| session.dictation.is_some())
}

fn start(app: &mut App, key: Key) -> Task<Message> {
    if key != app.sessions.active || !can_start(app) || !available(app, key.as_ref()) {
        return Task::none();
    }
    let task = match &key {
        Some(id) if app.sessions.get(id.as_str()).is_some_and(|s| s.harness.is_some()) => return begin(app, id.clone()),
        Some(id) => sessions::resume(app, id.clone(), None),
        None => sessions::start(app, None),
    };
    if let Some(id) = app.sessions.starting.clone() {
        app.chat.pending = key.is_none();
        app.chat.audio.pending = Some(Pending { from: key, id });
    }
    task
}

fn begin(app: &mut App, id: SessionId) -> Task<Message> {
    let Some(harness) = app.sessions.get(id.as_str()).filter(|s| s.is_local()).and_then(|s| s.harness.clone()) else { return Task::none() };
    if !harness.supports_live_voice() {
        app.notify("This omp version does not support live voice");
        return Task::none();
    }
    let Some(events) = harness.audio_events() else { return Task::none() };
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
        id, token, harness, stopping: false, terminal: None, _events: handle.abort_on_drop(),
        live: LivePhase::Connecting, muted: false, levels: (0.0, 0.0), turns: Vec::new(),
    };
    match issue(&capture, AudioCommand::StartLive) {
        Ok(task) => {
            app.chat.audio.capture = Some(capture);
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
    let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| !c.stopping) else { return Task::none() };
    capture.stopping = true;
    match issue(capture, AudioCommand::StopLive) {
        Ok(task) => task,
        Err(error) => finish(app, Some(error.msg)),
    }
}

fn finish(app: &mut App, error: Option<String>) -> Task<Message> {
    app.chat.audio.capture = None;
    if let Some(error) = error { app.notify(error); }
    Task::none()
}

pub(super) fn start_failed(app: &mut App, id: &SessionId) {
    app.chat.audio.pending.take_if(|pending| pending.id == *id);
}

pub(super) fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(key) => {
            if app.chat.audio.capture.as_ref().is_some_and(|c| key.as_ref() != Some(&c.id)) {
                return stop(app);
            }
            if app.chat.audio.pending.as_ref().is_some_and(|p| key != &p.from && key.as_ref() != Some(&p.id)) {
                app.chat.audio.pending = None;
            }
        }
        Change::Closed(id) => {
            start_failed(app, id);
            if app.chat.audio.capture.as_ref().is_some_and(|c| c.id == *id) {
                // Closing the session also closes the RPC process and its microphone.
                return finish(app, None);
            }
        }
        Change::Loaded(_) => {}
        _ => return Task::none(),
    }
    if let Some(pending) = app.chat.audio.pending.take_if(|p| {
        app.sessions.is_active(p.id.as_str()) && app.sessions.get(p.id.as_str()).is_some_and(|s| s.harness.is_some())
    }) {
        return begin(app, pending.id);
    }
    Task::none()
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Start(key) => start(app, key),
        Msg::Stop(id) if app.chat.audio.capture.as_ref().is_some_and(|c| c.id == id) => stop(app),
        Msg::Stop(_) => Task::none(),
        Msg::Mute(id) => {
            let Some(capture) = app.chat.audio.capture.as_ref().filter(|c| c.id == id && !c.stopping) else { return Task::none() };
            match issue(capture, AudioCommand::MuteLive(!capture.muted)) {
                Ok(task) => task,
                Err(error) => { app.notify(error.msg); Task::none() }
            }
        }
        Msg::Event { token, event } => {
            if let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.token == token) {
                match event {
                    AudioEvent::Closed => {
                        let error = capture.terminal.take().flatten();
                        let error = error.or_else(|| Some("omp closed the audio session".into()));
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
                    AudioEvent::LiveEnd { error } => return terminal(app, error),
                }
            }
            Task::none()
        }
        Msg::Reply { token, command, result } => reply(app, token, command, result),
        Msg::Lagged { token } => {
            if app.chat.audio.capture.as_ref().is_some_and(|c| c.token == token) {
                app.notify("omp audio updates fell behind");
                return stop(app);
            }
            Task::none()
        }
    }
}

fn terminal(app: &mut App, error: Option<String>) -> Task<Message> {
    if let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.stopping) {
        capture.terminal = Some(error);
        return Task::none();
    }
    finish(app, error)
}

fn reply(app: &mut App, token: String, command: AudioCommand, result: Result<AudioResponse, Error>) -> Task<Message> {
    let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.token == token) else { return Task::none() };
    if command == AudioCommand::StopLive
        && let Some(error) = capture.terminal.take()
    {
        return finish(app, error);
    }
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
                capture.stopping = false;
                app.notify(error.msg);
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
    if let Some(capture) = app.chat.audio.capture.as_ref().filter(|c| key == Some(&c.id)) {
        return Some(capture.view());
    }
    if app.chat.audio.pending.as_ref().is_some_and(|p| key == p.from.as_ref()) {
        return Some(label("Opening omp for live voice…", TextRole::Caption, Tone::Muted).into());
    }
    if key != app.sessions.active.as_ref() { return None }
    available(app, key).then(|| control("Live voice", can_start(app).then(|| Msg::Start(key.cloned()))).into())
}

fn control<'a>(text: &'static str, msg: Option<Msg>) -> iced::widget::Button<'a, Message> {
    button(label(text, TextRole::Caption, Tone::Normal)).style(style::button(ButtonKind::Ghost)).on_press_maybe(msg.map(own))
}

impl Capture {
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
            progress_bar(0.0..=1.0, level).length(2.0 * sp(SpaceRole::Xl)).girth(sp(SpaceRole::Xs)),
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
