use std::future::pending;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_contracts_harness::{AudioCommand, AudioEvent, AudioRequest, AudioResponse, Feature, HarnessSession, LivePhase, LiveRole, SessionConfig, SessionState};
use omgui_core::{ElementKind, attr};
use omgui_harness::registry::{HarnessEnv, find};
use omgui_util::{LockExt, error::Errc};
use serde::Serialize;
use tokio::sync::{broadcast, mpsc, watch};

use crate::runtime::{Lease, blocking};
use crate::{operation_error, validate_session_id};

// OMP owns the actual microphone and speakers. A single in-flight capture is
// admitted across the desktop runtime, including while a previous one stops.
static CAPTURE: Mutex<Option<Arc<Capture>>> = Mutex::new(None);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control { Running, Stop, Finished }

struct Capture {
    data_dir: PathBuf,
    session: String,
    token: String,
    control: watch::Sender<Control>,
    mute: mpsc::Sender<bool>,
    status: Mutex<VoiceStatus>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceStatus {
    phase: Phase,
    voice: Option<String>,
    muted: bool,
    mute_pending: bool,
    input: f32,
    output: f32,
    turns: Vec<Turn>,
    error: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase { #[default] Connecting, Listening, Working, Speaking, Muted, Error, Stopping, Ended }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Turn {
    role: Role,
    #[serde(serialize_with = "serialize_turn")]
    turn: u64,
    text: String,
    is_final: bool,
}

fn serialize_turn<S: serde::Serializer>(turn: &u64, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_str(turn)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Role { User, Assistant }

impl VoiceStatus {
    fn update(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::LivePhase { phase } => {
                self.phase = match phase {
                    LivePhase::Connecting => Phase::Connecting,
                    LivePhase::Listening => Phase::Listening,
                    LivePhase::Working => Phase::Working,
                    LivePhase::Speaking => Phase::Speaking,
                    LivePhase::Muted => Phase::Muted,
                    LivePhase::Error => Phase::Error,
                };
                match phase {
                    LivePhase::Listening => self.muted = false,
                    LivePhase::Muted => self.muted = true,
                    _ => {}
                }
            }
            AudioEvent::LiveLevels { input, output } => {
                self.input = input.clamp(0.0, 1.0);
                self.output = output.clamp(0.0, 1.0);
            }
            AudioEvent::LiveTranscript { role, turn, mut text, is_final } => {
                let role = match role { LiveRole::User => Role::User, LiveRole::Assistant => Role::Assistant };
                text.truncate(text.floor_char_boundary(8_192));
                match self.turns.binary_search_by_key(&(turn, role), |line| (line.turn, line.role)) {
                    Ok(index) if !self.turns[index].is_final => {
                        (self.turns[index].text, self.turns[index].is_final) = (text, is_final);
                    }
                    Err(index) => {
                        const MAX_TURNS: usize = 4;
                        if self.turns.len() < MAX_TURNS {
                            self.turns.insert(index, Turn { role, turn, text, is_final });
                        } else if index > 0 {
                            self.turns.remove(0);
                            self.turns.insert(index - 1, Turn { role, turn, text, is_final });
                        }
                    }
                    _ => {}
                }
            }
            AudioEvent::LiveEnd { .. } | AudioEvent::Closed => {}
        }
    }

    fn end(&mut self, error: Option<String>) {
        // Never preserve audio transcripts or levels past the live interaction.
        *self = Self { phase: Phase::Ended, error, ..Self::default() };
    }
}

fn available(app: Option<&Application>, id: &str) -> Result<bool> {
    let Some(app) = app else { return Ok(false) };
    if let Some(binding) = app.binding(id) {
        return Ok(binding.supports_live_voice());
    }
    let dom = match app.snapshot(id) {
        Ok(dom) => dom,
        Err(error) if error.code == Errc::NotFound => return Ok(false),
        Err(error) => return Err(operation_error("Inspect the local session", error)),
    };
    let Some(harness) = dom.root().filter(|root| root.kind == ElementKind::Session)
        .and_then(|root| root.str_attr(attr::HARNESS)) else { return Ok(false) };
    let adapter = app.adapter(harness).or_else(|| {
        // History can be inspected without a loaded application; constructing
        // registry metadata must not launch a CLI to populate a passive control.
        find(harness).map(|registration| (registration.build)(&HarnessEnv::default(), None))
    });
    Ok(adapter.is_some_and(|adapter| adapter.capabilities().has(Feature::LiveVoice)))
}

fn validate_token(token: &str) -> Result<()> {
    if token.len() == 32 && token.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid live voice token"))
    }
}

fn capture_for(data_dir: &Path, session: &str, token: &str) -> Option<Arc<Capture>> {
    CAPTURE.locked().as_ref().filter(|capture| capture.data_dir == data_dir && capture.session == session && capture.token == token).cloned()
}

#[napi]
pub(crate) async fn voice_available(data_dir: String, session: String) -> Result<bool> {
    validate_session_id(&session)?;
    Lease::acquire(data_dir).await?.history(move |app| available(app, &session)).await
}

#[napi]
pub(crate) async fn voice_start(data_dir: String, session: String, token: String) -> Result<()> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    let (control, stop) = watch::channel(Control::Running);
    let (mute, mutes) = mpsc::channel(1);
    let capture = Arc::new(Capture {
        data_dir: lease.data_dir().to_owned(), session, token, control, mute, status: Mutex::default(),
    });
    {
        let mut current = CAPTURE.locked();
        if current.as_ref().is_some_and(|c| *c.control.borrow() != Control::Finished) {
            return Err(Error::from_reason("The microphone is in use by another session"));
        }
        *current = Some(capture.clone());
    }
    tokio::spawn(async move {
        let error = run(&capture, lease, stop, mutes).await;
        let mut status = capture.status.locked();
        status.end(error);
        capture.control.send_replace(Control::Finished);
    });
    Ok(())
}

#[napi]
pub(crate) async fn voice_status(data_dir: String, session: String, token: String) -> Result<Option<String>> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    capture_for(lease.data_dir(), &session, &token).map(|capture| {
        serde_json::to_string(&*capture.status.locked()).map_err(|error| operation_error("Serialize live voice status", error))
    }).transpose()
}

#[napi]
pub(crate) async fn voice_mute(data_dir: String, session: String, token: String, muted: bool) -> Result<()> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    let capture = capture_for(lease.data_dir(), &session, &token).ok_or_else(|| Error::from_reason("Live voice has ended"))?;
    let mut status = capture.status.locked();
    if status.voice.is_none() || *capture.control.borrow() != Control::Running {
        return Err(Error::from_reason("Live voice is not connected"));
    }
    if !status.mute_pending && status.muted != muted {
        capture.mute.try_send(muted).map_err(|_| Error::from_reason("Live voice has ended"))?;
        status.mute_pending = true;
    }
    Ok(())
}

#[napi]
pub(crate) async fn voice_stop(data_dir: String, session: String, token: String) -> Result<()> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    let Some(capture) = capture_for(lease.data_dir(), &session, &token) else { return Ok(()) };
    drop(lease); // Workspace shutdown may need to reap the harness while we wait.
    let mut control = capture.control.subscribe();
    capture.control.send_if_modified(|state| {
        if *state != Control::Running { return false }
        *state = Control::Stop;
        true
    });
    let _ = control.wait_for(|state| *state == Control::Finished).await;
    let error = capture.status.locked().error.clone();
    error.map_or(Ok(()), |error| Err(Error::from_reason(error)))
}

async fn bind(lease: &Lease, capture: &Capture) -> Result<Option<(Application, Arc<dyn HarnessSession>)>> {
    let id = &capture.session;
    let app = lease.load().await?;
    let binding = match app.binding(id) {
        Some(binding) => binding,
        None => {
            let (history, session) = (app.clone(), id.clone());
            if !blocking(move || available(Some(&history), &session)).await? {
                return Err(Error::from_reason("Live voice is unavailable for this local session"));
            }
            if *capture.control.borrow() != Control::Running { return Ok(None) }
            crate::updates::resume(lease, id, SessionConfig::default()).await?;
            app.binding(id).ok_or_else(|| Error::from_reason("The session has closed"))?
        }
    };
    Ok(Some((app.clone(), binding)))
}

async fn run(capture: &Capture, lease: Lease, mut control: watch::Receiver<Control>, mut mutes: mpsc::Receiver<bool>) -> Option<String> {
    if *control.borrow() != Control::Running { return None }
    // Do not cancel a domain launch mid-resume. Check cancellation again before
    // giving the process microphone access.
    let binding = bind(&lease, capture).await;
    drop(lease);
    if *control.borrow() != Control::Running { return None }
    let (app, running) = match binding {
        Ok(Some(binding)) => binding,
        Ok(None) => return None,
        Err(error) => return Some(error.reason),
    };
    if !running.supports_live_voice() {
        return Some("This harness version does not support live voice".to_owned());
    }
    let Some(mut events) = running.audio_events() else { return Some("The harness does not provide live audio updates".to_owned()) };
    if !app.binding(&capture.session).is_some_and(|current| Arc::ptr_eq(&current, &running)) {
        return Some("The session has closed".to_owned());
    }
    let mut reply = match running.audio_request(AudioCommand::StartLive) {
        Ok(request) => Some(request),
        Err(error) => return Some(operation_error("Start live voice", error).reason),
    };
    let mut starting = true;
    let error = loop {
        tokio::select! {
            biased;
            _ = control.wait_for(|state| *state == Control::Stop) => break None,
            response = audio_reply(&mut reply) => {
                reply = None;
                let mut status = capture.status.locked();
                match response {
                    Ok(AudioResponse::LiveStarted { voice }) if starting => {
                        starting = false;
                        status.voice = Some(voice);
                    }
                    Ok(AudioResponse::LiveMuted { muted }) if !starting => {
                        status.muted = muted;
                        status.mute_pending = false;
                    }
                    Err(error) if starting => break Some(operation_error("Start live voice", error).reason),
                    Err(error) => {
                        status.error = Some(operation_error("Mute live voice", error).reason);
                        status.mute_pending = false;
                    }
                    Ok(_) => break Some("Unexpected live voice response from the harness".to_owned()),
                }
            }
            event = events.recv() => match event {
                Ok(AudioEvent::LiveEnd { error }) => return error,
                Ok(AudioEvent::Closed) | Err(broadcast::error::RecvError::Closed) => {
                    return Some("The harness closed the audio session".to_owned());
                }
                Err(broadcast::error::RecvError::Lagged(_)) => break Some("Live voice updates fell behind".to_owned()),
                Ok(event) => capture.status.locked().update(event),
            },
            Some(muted) = mutes.recv(), if reply.is_none() => {
                let mut status = capture.status.locked();
                status.error = None;
                match running.audio_request(AudioCommand::MuteLive(muted)) {
                    Ok(request) => reply = Some(request),
                    Err(error) => {
                        status.error = Some(operation_error("Mute live voice", error).reason);
                        status.mute_pending = false;
                    }
                }
            }
        }
    };
    // The start request may have reached OMP even if its response failed. Do
    // not admit another microphone owner until stop or process shutdown.
    drop(reply);
    *capture.status.locked() = VoiceStatus { phase: Phase::Stopping, ..VoiceStatus::default() };
    let stop_error = stop(&app, &capture.session, &running, &mut events).await;
    error.or(stop_error)
}

async fn audio_reply(request: &mut Option<AudioRequest>) -> omgui_util::error::Result<AudioResponse> {
    match request {
        Some(request) => request.await,
        None => pending().await,
    }
}

async fn stop(app: &Application, id: &str, running: &Arc<dyn HarnessSession>, events: &mut broadcast::Receiver<AudioEvent>) -> Option<String> {
    let error = match running.audio_request(AudioCommand::StopLive) {
        Ok(request) => match tokio::time::timeout(STOP_TIMEOUT, async {
            tokio::select! {
                result = request => match result {
                    Ok(AudioResponse::LiveStopped) => Ok(None),
                    Ok(_) => Err("Unexpected live voice stop response from the harness".to_owned()),
                    Err(error) => Err(operation_error("Stop live voice", error).reason),
                },
                error = live_ended(events) => Ok(error),
            }
        }).await {
            Ok(Ok(error)) => return error,
            Ok(Err(error)) => error,
            Err(_) => "The harness did not confirm stopping live voice".to_owned(),
        },
        Err(error) => operation_error("Stop live voice", error).reason,
    };
    if running.state() == SessionState::Closed { return None }
    if let Some(retirement) = app.retire(id, running) {
        let _ = retirement.await;
    } else {
        let _ = running.shutdown().await;
    }
    Some(error)
}

async fn live_ended(events: &mut broadcast::Receiver<AudioEvent>) -> Option<String> {
    loop {
        match events.recv().await {
            Ok(AudioEvent::LiveEnd { error }) => return error,
            Ok(AudioEvent::Closed) | Err(broadcast::error::RecvError::Closed) => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn live_updates_preserve_final_lines_and_discard_ephemeral_text_on_end() {
        let mut status = VoiceStatus::default();
        for raw in [
            r#"{"type":"live_phase","phase":"muted"}"#,
            r#"{"type":"live_levels","input":1.1,"output":0.25}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"partial","final":false}"#,
            r#"{"type":"live_transcript","role":"user","turn":10,"text":"question","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"spoken answer","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"late partial","final":false}"#,
        ] {
            status.update(serde_json::from_str(raw).unwrap());
        }
        let projection = serde_json::to_value(&status).unwrap();
        assert_eq!(projection["muted"], true);
        assert_eq!(projection["input"], 1.0);
        assert_eq!(projection["output"], 0.25);
        assert_eq!(projection["turns"], json!([
            {"role":"user", "turn":"10", "text":"question", "isFinal":true},
            {"role":"assistant", "turn":"18446744073709551615", "text":"spoken answer", "isFinal":true},
        ]));
        let event: AudioEvent = serde_json::from_str(r#"{"type":"live_end","error":"device disconnected"}"#).unwrap();
        let AudioEvent::LiveEnd { error } = event else { unreachable!() };
        status.end(error);
        let ended = serde_json::to_value(&status).unwrap();
        assert_eq!(ended["error"], "device disconnected");
        assert_eq!(ended["turns"], json!([]));
        assert_eq!(ended["voice"], Value::Null);
    }
}
