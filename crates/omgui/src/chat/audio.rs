use std::sync::Arc;

use iced::futures::stream;
use iced::widget::{button, column, progress_bar, row};
use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::{
    AudioCapabilities, AudioCommand, AudioEvent, AudioResponse, DictationState, Feature,
    HarnessSession, LivePhase, LiveRole, SessionState,
};
use omgui_util::error::{Errc, Error};
use tokio::sync::broadcast::error::RecvError;

use super::{Key, composer};
use crate::app::{App, Message};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::label;
use crate::sessions::{self, Change};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Live, Dictation }

impl Mode {
    fn available(self, caps: AudioCapabilities) -> bool {
        match self { Self::Live => caps.live, Self::Dictation => caps.dictation }
    }

    fn stop(self) -> AudioCommand {
        match self { Self::Live => AudioCommand::StopLive, Self::Dictation => AudioCommand::StopDictation }
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    Start(Key, Mode),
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
    mode: Mode,
}

struct Capture {
    id: SessionId,
    token: String,
    harness: Arc<dyn HarnessSession>,
    mode: Mode,
    stopping: bool,
    terminal: Option<(String, Option<String>)>,
    _events: iced::task::Handle,
    live: LivePhase,
    muted: bool,
    levels: (f32, f32),
    turns: Vec<LiveTurn>,
    dictation: DictationState,
    preview: String,
}

struct LiveTurn {
    turn: u64,
    role: LiveRole,
    text: String,
    is_final: bool,
}

fn own(msg: Msg) -> Message { Message::Chat(super::Msg::Audio(msg)) }

fn capabilities(app: &App, key: Option<&SessionId>) -> AudioCapabilities {
    let harness = match key {
        Some(id) => {
            let Some(session) = app.sessions.get(id.as_str()).filter(|session| session.is_local()) else { return AudioCapabilities::default() };
            if let Some(harness) = &session.harness {
                return if harness.state() == SessionState::Closed { AudioCapabilities::default() } else { harness.audio_capabilities() };
            }
            session.harness_id()
        }
        None => app.harness.default.as_deref(),
    };
    harness.map_or_else(AudioCapabilities::default, |h| AudioCapabilities {
        live: app.services.harnesses.has(h, Feature::LiveVoice),
        dictation: app.services.harnesses.has(h, Feature::Dictation),
    })
}

pub(super) fn dictating(app: &App, key: Option<&SessionId>) -> bool {
    app.chat.audio.capture.as_ref().is_some_and(|c| c.mode == Mode::Dictation && Some(&c.id) == key)
        || app.chat.audio.pending.as_ref().is_some_and(|p| p.mode == Mode::Dictation && p.from.as_ref() == key)
}

fn can_start(app: &App) -> bool {
    app.chat.audio.capture.is_none() && app.chat.audio.pending.is_none() && app.sessions.starting.is_none()
}

fn start(app: &mut App, key: Key, mode: Mode) -> Task<Message> {
    if key != app.sessions.active || !can_start(app) || !mode.available(capabilities(app, key.as_ref())) {
        return Task::none();
    }
    let task = match &key {
        Some(id) if app.sessions.get(id.as_str()).is_some_and(|s| s.harness.is_some()) => return begin(app, id.clone(), mode),
        Some(id) => sessions::resume(app, id.clone(), None),
        None => sessions::start(app, None),
    };
    if let Some(id) = app.sessions.starting.clone() {
        app.chat.pending = key.is_none();
        app.chat.audio.pending = Some(Pending { from: key, id, mode });
    }
    task
}

fn begin(app: &mut App, id: SessionId, mode: Mode) -> Task<Message> {
    let Some(harness) = app.sessions.get(id.as_str()).filter(|s| s.is_local()).and_then(|s| s.harness.clone()) else { return Task::none() };
    if !mode.available(harness.audio_capabilities()) {
        app.notify(match mode { Mode::Live => "This omp version does not support live voice", Mode::Dictation => "This omp version does not support dictation" });
        return Task::none();
    }
    let Some(events) = harness.audio_events() else { return Task::none() };
    let token = sessions::new_session_id();
    let command = match mode {
        Mode::Live => AudioCommand::StartLive,
        Mode::Dictation => AudioCommand::StartDictation { capture_id: token.clone() },
    };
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
        id, token, harness, mode, stopping: false, terminal: None, _events: handle.abort_on_drop(),
        live: LivePhase::Connecting, muted: false, levels: (0.0, 0.0), turns: Vec::new(),
        dictation: DictationState::Starting, preview: String::new(),
    };
    match issue(&capture, command) {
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
    match issue(capture, capture.mode.stop()) {
        Ok(task) => task,
        Err(error) => finish(app, "", Some(error.msg)),
    }
}

fn finish(app: &mut App, text: &str, error: Option<String>) -> Task<Message> {
    if let Some(capture) = app.chat.audio.capture.take() {
        if capture.mode == Mode::Dictation {
            composer::append_dictation(app, &capture.id, text);
        }
    }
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
                return finish(app, "", None);
            }
        }
        Change::Loaded(_) => {}
        _ => return Task::none(),
    }
    if let Some(pending) = app.chat.audio.pending.take_if(|p| {
        app.sessions.is_active(p.id.as_str()) && app.sessions.get(p.id.as_str()).is_some_and(|s| s.harness.is_some())
    }) {
        return begin(app, pending.id, pending.mode);
    }
    Task::none()
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Start(key, mode) => start(app, key, mode),
        Msg::Stop(id) if app.chat.audio.capture.as_ref().is_some_and(|c| c.id == id) => stop(app),
        Msg::Stop(_) => Task::none(),
        Msg::Mute(id) => {
            let Some(capture) = app.chat.audio.capture.as_ref().filter(|c| c.id == id && c.mode == Mode::Live && !c.stopping) else { return Task::none() };
            match issue(capture, AudioCommand::MuteLive(!capture.muted)) {
                Ok(task) => task,
                Err(error) => { app.notify(error.msg); Task::none() }
            }
        }
        Msg::Event { token, event } => {
            if let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.token == token) {
                match event {
                    AudioEvent::Closed => {
                        let (text, error) = capture.terminal.take().unwrap_or_default();
                        let error = error.or_else(|| Some("omp closed the audio session".into()));
                        return finish(app, &text, error);
                    }
                    AudioEvent::LivePhase { phase } if capture.mode == Mode::Live => {
                        capture.live = phase;
                        if phase == LivePhase::Muted { capture.muted = true; }
                        if phase == LivePhase::Listening { capture.muted = false; }
                    }
                    AudioEvent::LiveLevels { input, output } if capture.mode == Mode::Live => capture.levels = (input.clamp(0.0, 1.0), output.clamp(0.0, 1.0)),
                    AudioEvent::LiveTranscript { role, turn, text, is_final } if capture.mode == Mode::Live => {
                        capture.transcript(role, turn, text, is_final);
                    }
                    AudioEvent::LiveEnd { error } if capture.mode == Mode::Live => return terminal(app, String::new(), error),
                    AudioEvent::DictationState { capture_id, state } if capture_id == token => capture.dictation = state,
                    AudioEvent::DictationTranscript { capture_id, text } if capture_id == token => capture.preview = text,
                    AudioEvent::DictationEnd { capture_id, text, error } if capture_id == token => return terminal(app, text, error),
                    _ => {}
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

fn terminal(app: &mut App, text: String, error: Option<String>) -> Task<Message> {
    if let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.stopping) {
        capture.terminal = Some((text, error));
        return Task::none();
    }
    finish(app, &text, error)
}

fn reply(app: &mut App, token: String, command: AudioCommand, result: Result<AudioResponse, Error>) -> Task<Message> {
    let Some(capture) = app.chat.audio.capture.as_mut().filter(|c| c.token == token) else { return Task::none() };
    if matches!(command, AudioCommand::StopLive | AudioCommand::StopDictation)
        && let Some((text, error)) = capture.terminal.take()
    {
        return finish(app, &text, error);
    }
    match result {
        Ok(AudioResponse::LiveStopped) => return finish(app, "", None),
        Ok(AudioResponse::DictationStopped { text }) => return finish(app, &text, None),
        Ok(AudioResponse::LiveMuted { muted }) => capture.muted = muted,
        Ok(_) => {}
        Err(error) => match command {
            AudioCommand::StartLive | AudioCommand::StartDictation { .. } => {
                if !capture.stopping {
                    if matches!(error.code, Errc::Protocol | Errc::Parse | Errc::Timeout) {
                        // The request may have succeeded before the response failed.
                        app.notify(error.msg);
                        return stop(app);
                    }
                    return finish(app, "", Some(error.msg));
                }
            }
            AudioCommand::StopLive | AudioCommand::StopDictation => {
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
        return Some(label("Opening omp for audio…", TextRole::Caption, Tone::Muted).into());
    }
    if key != app.sessions.active.as_ref() { return None }
    let caps = capabilities(app, key);
    let enabled = can_start(app);
    let mut controls = row![].spacing(sp(SpaceRole::Xs));
    if caps.dictation {
        controls = controls.push(control("Dictate", enabled.then(|| Msg::Start(key.cloned(), Mode::Dictation))));
    }
    if caps.live {
        controls = controls.push(control("Live voice", enabled.then(|| Msg::Start(key.cloned(), Mode::Live))));
    }
    (caps.dictation || caps.live).then(|| controls.into())
}

fn control<'a>(text: &'static str, msg: Option<Msg>) -> iced::widget::Button<'a, Message> {
    button(label(text, TextRole::Caption, Tone::Normal)).style(style::button(ButtonKind::Ghost)).on_press_maybe(msg.map(own))
}

impl Capture {
    fn view(&self) -> Element<'_, Message> {
        let status = match (self.stopping, self.mode) {
            (true, Mode::Live) => "Ending live voice…",
            (true, Mode::Dictation) => "Finishing dictation…",
            (false, Mode::Dictation) => match self.dictation {
                DictationState::Starting => "Starting dictation…",
                DictationState::Recording => "Dictating…",
                DictationState::Transcribing => "Transcribing…",
            },
            (false, Mode::Live) => match self.live {
                LivePhase::Connecting => "Connecting live voice…",
                LivePhase::Listening => "Live voice listening",
                LivePhase::Working => "Live voice working…",
                LivePhase::Speaking => "Live voice speaking",
                LivePhase::Muted => "Live voice muted",
                LivePhase::Error => "Live voice error",
            },
        };
        let stop = match self.mode { Mode::Live => "End live voice", Mode::Dictation => "Stop dictating" };
        let mut controls = row![label(status, TextRole::Caption, Tone::Normal), control(stop, (!self.stopping).then(|| Msg::Stop(self.id.clone())))].spacing(sp(SpaceRole::S)).align_y(iced::Alignment::Center);
        if self.mode == Mode::Live {
            let mute = if self.muted { "Unmute" } else { "Mute" };
            let connected = !self.stopping && !matches!(self.live, LivePhase::Connecting | LivePhase::Error);
            controls = controls.push(control(mute, connected.then(|| Msg::Mute(self.id.clone()))));
        }
        let mut content = column![controls].spacing(sp(SpaceRole::Xs));
        match self.mode {
            Mode::Live => {
                let meter = |name, level| row![
                    label(name, TextRole::Caption, Tone::Muted),
                    progress_bar(0.0..=1.0, level).length(2.0 * sp(SpaceRole::Xl)).girth(sp(SpaceRole::Xs)),
                ].spacing(sp(SpaceRole::Xs)).align_y(iced::Alignment::Center);
                content = content.push(row![meter("Mic", self.levels.0), meter("Speaker", self.levels.1)].spacing(sp(SpaceRole::S)));
                for line in &self.turns {
                    let role = if line.role == LiveRole::User { "You" } else { "Assistant" };
                    let text = omgui_util::text::clip(&line.text, 160);
                    content = content.push(label(format!("{role} · {text}"), TextRole::Caption, Tone::Muted));
                }
            }
            Mode::Dictation if !self.preview.is_empty() => {
                content = content.push(label(omgui_util::text::clip(&self.preview, 320), TextRole::Caption, Tone::Muted));
            }
            Mode::Dictation => {}
        }
        content.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;

    #[test]
    fn appends_dictation_only_once_to_its_original_draft() {
        let mut test = App::test("fake");
        let first = SessionId::from(test.session("First session"));
        let second = SessionId::from(test.session("Second session"));
        for (id, text) in [(&first, "First draft"), (&second, "Second draft")] {
            let task = composer::script_insert(&mut test.app, &Some(id.clone()), text);
            test.run(task);
        }

        let (_, handle) = Task::<Message>::none().abortable();
        let harness = test.app.sessions.get(first.as_str()).unwrap().harness.clone().unwrap();
        let token = "first-capture".to_owned();
        test.app.chat.audio.capture = Some(Capture {
            id: first.clone(), token: token.clone(), mode: Mode::Dictation, harness, stopping: true,
            terminal: None, _events: handle.abort_on_drop(),
            live: LivePhase::Connecting, muted: false, levels: (0.0, 0.0), turns: Vec::new(),
            dictation: DictationState::Transcribing, preview: String::new(),
        });
        let end = |id: &str, text: &str| Msg::Event {
            token: token.clone(),
            event: AudioEvent::DictationEnd { capture_id: id.into(), text: text.into(), error: None },
        };
        test.send(Message::Chat(super::super::Msg::Composer(Some(first.clone()), composer::Message::Submit)));
        assert_eq!(crate::chat::draft_text(&test.app, Some(&first)), "First draft");
        test.send(own(end("earlier-capture", "stale words")));
        assert!(test.app.chat.audio.capture.as_ref().unwrap().terminal.is_none());
        test.send(own(end(&token, "dictated words")));
        test.send(own(Msg::Reply {
            token: token.clone(), command: AudioCommand::StopDictation,
            result: Ok(AudioResponse::DictationStopped { text: "dictated words".into() }),
        }));
        test.send(own(end(&token, "dictated words")));
        assert_eq!(crate::chat::draft_text(&test.app, Some(&first)), "First draft dictated words");
        assert_eq!(crate::chat::draft_text(&test.app, Some(&second)), "Second draft");
        assert_eq!(test.app.sessions.active.as_ref(), Some(&second));
        assert!(test.app.chat.audio.capture.is_none());
    }
}
