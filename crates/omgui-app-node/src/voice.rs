use std::collections::BTreeSet;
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

// One capture across the desktop, including while a previous one stops.
// Either OMP owns the devices, or it signals a single desktop WebRTC peer.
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
    #[serde(skip_serializing_if = "Option::is_none")]
    sdp_answer: Option<String>,
    muted: bool,
    mute_pending: bool,
    input: f32,
    output: f32,
    started: bool,
    turns: Vec<Turn>,
    error: Option<String>,
    #[serde(skip)]
    finalized: BTreeSet<(u64, Role)>,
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
            AudioEvent::LiveTranscript { role, turn, text, is_final } => self.transcript(role, turn, text, is_final),
            AudioEvent::LiveEnd { .. } | AudioEvent::Closed => {}
        }
    }

    fn transcript(&mut self, role: LiveRole, turn: u64, mut text: String, is_final: bool) {
        let role = match role { LiveRole::User => Role::User, LiveRole::Assistant => Role::Assistant };
        self.started = true;
        if self.finalized.contains(&(turn, role)) { return }
        text.truncate(text.floor_char_boundary(8_192));
        if is_final { self.finalized.insert((turn, role)); }
        match self.turns.binary_search_by_key(&(turn, role), |line| (line.turn, line.role)) {
            Ok(index) => (self.turns[index].text, self.turns[index].is_final) = (text, is_final),
            Err(index) => self.turns.insert(index, Turn { role, turn, text, is_final }),
        }
    }

    fn reset(&mut self, phase: Phase, error: Option<String>) {
        let mut turns = std::mem::take(&mut self.turns);
        let finalized = if phase == Phase::Ended {
            turns.retain(|turn| turn.is_final);
            Default::default()
        } else {
            std::mem::take(&mut self.finalized)
        };
        *self = Self { phase, started: self.started, turns, error, finalized, ..Self::default() };
    }

    fn drain(&mut self) -> Result<String> {
        let json = serde_json::to_string(&*self).map_err(|error| operation_error("Serialize live voice status", error))?;
        self.turns.clear();
        self.sdp_answer = None;
        Ok(json)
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
pub(crate) async fn voice_start(data_dir: String, session: String, token: String, sdp_offer: Option<String>) -> Result<()> {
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
        let start = sdp_offer.map_or(AudioCommand::StartLive, |sdp_offer| AudioCommand::ConnectLive { sdp_offer });
        let error = run(&capture, lease, stop, mutes, start).await;
        let mut status = capture.status.locked();
        status.reset(Phase::Ended, error);
        capture.control.send_replace(Control::Finished);
    });
    Ok(())
}

#[napi]
pub(crate) async fn voice_status(data_dir: String, session: String, token: String) -> Result<Option<String>> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    capture_for(lease.data_dir(), &session, &token).map(|capture| capture.status.locked().drain()).transpose()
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
pub(crate) async fn voice_stop(data_dir: String, session: String, token: String) -> Result<Option<String>> {
    validate_session_id(&session)?;
    validate_token(&token)?;
    let lease = Lease::acquire(data_dir).await?;
    let Some(capture) = capture_for(lease.data_dir(), &session, &token) else { return Ok(None) };
    drop(lease); // Workspace shutdown may need to reap the harness while we wait.
    let mut control = capture.control.subscribe();
    capture.control.send_if_modified(|state| {
        if *state != Control::Running { return false }
        *state = Control::Stop;
        true
    });
    let _ = control.wait_for(|state| *state == Control::Finished).await;
    capture.status.locked().drain().map(Some)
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

async fn run(capture: &Capture, lease: Lease, mut control: watch::Receiver<Control>, mut mutes: mpsc::Receiver<bool>, start: AudioCommand) -> Option<String> {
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
    let mut reply = match running.audio_request(start) {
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
                        status.started = true;
                        status.voice = Some(voice);
                    }
                    Ok(AudioResponse::LiveConnected { voice, sdp_answer }) if starting => {
                        starting = false;
                        status.started = true;
                        status.voice = Some(voice);
                        status.sdp_answer = Some(sdp_answer);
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
    capture.status.locked().reset(Phase::Stopping, None);
    let stop_error = stop(&app, &capture.session, &running, &mut events, &capture.status).await;
    error.or(stop_error)
}

async fn audio_reply(request: &mut Option<AudioRequest>) -> omgui_util::error::Result<AudioResponse> {
    match request {
        Some(request) => request.await,
        None => pending().await,
    }
}

async fn stop(
    app: &Application, id: &str, running: &Arc<dyn HarnessSession>, events: &mut broadcast::Receiver<AudioEvent>, status: &Mutex<VoiceStatus>,
) -> Option<String> {
    let error = match running.audio_request(AudioCommand::StopLive) {
        Ok(request) => match tokio::time::timeout(STOP_TIMEOUT, async {
            tokio::select! {
                result = request => {
                    let trailing_error = collect(events, status);
                    match result {
                        Ok(AudioResponse::LiveStopped) => Ok(trailing_error),
                        Ok(_) => Err("Unexpected live voice stop response from the harness".to_owned()),
                        Err(error) => Err(operation_error("Stop live voice", error).reason),
                    }
                },
                error = live_ended(events, status) => Ok(error),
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

async fn live_ended(events: &mut broadcast::Receiver<AudioEvent>, status: &Mutex<VoiceStatus>) -> Option<String> {
    loop {
        match events.recv().await {
            Ok(AudioEvent::LiveEnd { error }) => return error,
            Ok(AudioEvent::Closed) | Err(broadcast::error::RecvError::Closed) => return None,
            Ok(AudioEvent::LiveTranscript { role, turn, text, is_final }) => status.locked().transcript(role, turn, text, is_final),
            _ => {}
        }
    }
}

fn collect(events: &mut broadcast::Receiver<AudioEvent>, status: &Mutex<VoiceStatus>) -> Option<String> {
    for _ in 0..events.len() {
        match events.try_recv() {
            Ok(AudioEvent::LiveEnd { error }) => return error,
            Ok(AudioEvent::LiveTranscript { role, turn, text, is_final }) => status.locked().transcript(role, turn, text, is_final),
            Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, with_workspace};
    use serde_json::{Value, json};

    #[tokio::test]
    async fn an_unavailable_session_ends_without_audio_and_only_its_token_can_read_the_failure() {
        with_workspace(async |dir| {
            install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let session = "missing";
            let token = "0123456789abcdef0123456789abcdef";
            assert!(!voice_available(dir.into(), session.into()).await.unwrap());
            let invalid = voice_start(dir.into(), session.into(), token[..31].into(), None).await.unwrap_err();
            assert_eq!(invalid.status, Status::InvalidArg);
            voice_start(dir.into(), session.into(), token.into(), None).await.unwrap();
            let capture = capture_for(Path::new(dir), session, token).unwrap();
            let mut control = capture.control.subscribe();
            let finished = control.wait_for(|state| *state == Control::Finished);
            drop(tokio::time::timeout(Duration::from_secs(3), finished).await.unwrap().unwrap());

            assert!(voice_status(dir.into(), session.into(), "0".repeat(32)).await.unwrap().is_none());
            assert!(voice_stop(dir.into(), "other".into(), token.into()).await.unwrap().is_none());
            let raw = voice_status(dir.into(), session.into(), token.into()).await.unwrap().unwrap();
            let status: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(status["phase"], "ended");
            assert_eq!(status["started"], false);
            assert!(status["error"].as_str().unwrap().contains("unavailable"));
            let error = voice_mute(dir.into(), session.into(), token.into(), true).await.unwrap_err();
            assert!(error.reason.contains("not connected"));
            let raw = voice_stop(dir.into(), session.into(), token.into()).await.unwrap().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&raw).unwrap()["error"], status["error"]);
            CAPTURE.locked().take();
        }).await;
    }

    fn feed(status: &mut VoiceStatus, frames: &[&str]) {
        for raw in frames {
            status.update(serde_json::from_str(raw).unwrap());
        }
    }

    fn drained(status: &mut VoiceStatus) -> Value {
        serde_json::from_str(&status.drain().unwrap()).unwrap()
    }

    #[test]
    fn live_updates_coalesce_per_turn_and_never_regress_a_final() {
        let mut status = VoiceStatus::default();
        feed(&mut status, &[
            r#"{"type":"live_phase","phase":"muted"}"#,
            r#"{"type":"live_levels","input":1.1,"output":0.25}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"partial","final":false}"#,
            r#"{"type":"live_transcript","role":"user","turn":10,"text":"question","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"spoken","final":false}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"spoken answer","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":18446744073709551615,"text":"late partial","final":false}"#,
            r#"{"type":"live_transcript","role":"user","turn":10,"text":"rewritten","final":true}"#,
        ]);
        let projection = drained(&mut status);
        assert_eq!(projection["muted"], true);
        assert_eq!(projection["input"], 1.0);
        assert_eq!(projection["output"], 0.25);
        assert_eq!(projection["started"], true);
        assert_eq!(projection["turns"], json!([
            {"role":"user", "turn":"10", "text":"question", "isFinal":true},
            {"role":"assistant", "turn":"18446744073709551615", "text":"spoken answer", "isFinal":true},
        ]));
    }

    #[test]
    fn drained_turns_are_not_resent_and_finals_stay_final_across_polls() {
        let mut status = VoiceStatus::default();
        let frame = |turn: u64, text: &str, is_final: bool| {
            format!(r#"{{"type":"live_transcript","role":"user","turn":{turn},"text":"{text}","final":{is_final}}}"#)
        };
        for turn in 1..=9 {
            feed(&mut status, &[&frame(turn, "line", turn % 2 == 0)]);
        }
        let first = drained(&mut status);
        assert_eq!(first["turns"].as_array().unwrap().len(), 9);
        assert_eq!(drained(&mut status)["turns"], json!([]));
        feed(&mut status, &[&frame(2, "late partial", false), &frame(2, "late final", true), &frame(1, "finished", true)]);
        assert_eq!(drained(&mut status)["turns"], json!([{"role":"user", "turn":"1", "text":"finished", "isFinal":true}]));
    }

    #[test]
    fn ending_keeps_started_error_and_undrained_finals_but_clears_live_state() {
        let mut status = VoiceStatus::default();
        status.voice = Some("sol".to_owned());
        feed(&mut status, &[
            r#"{"type":"live_phase","phase":"listening"}"#,
            r#"{"type":"live_levels","input":0.5,"output":0.25}"#,
            r#"{"type":"live_transcript","role":"user","turn":1,"text":"done","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":1,"text":"unfinished","final":false}"#,
        ]);
        status.reset(Phase::Stopping, None);
        let stopping = drained(&mut status);
        assert_eq!(stopping["phase"], "stopping");
        assert_eq!(stopping["voice"], Value::Null);
        assert_eq!(stopping["turns"].as_array().unwrap().len(), 2);
        feed(&mut status, &[r#"{"type":"live_transcript","role":"user","turn":2,"text":"on stop","final":true}"#,
            r#"{"type":"live_transcript","role":"assistant","turn":2,"text":"discarded","final":false}"#]);
        status.reset(Phase::Ended, Some("device disconnected".to_owned()));
        let ended = drained(&mut status);
        assert_eq!(ended["phase"], "ended");
        assert_eq!(ended["error"], "device disconnected");
        assert_eq!(ended["started"], true);
        assert_eq!([&ended["input"], &ended["output"]], [&json!(0.0), &json!(0.0)]);
        assert_eq!(ended["voice"], Value::Null);
        assert_eq!(ended["turns"], json!([{"role":"user", "turn":"2", "text":"on stop", "isFinal":true}]));
    }

    #[test]
    fn stop_acknowledgment_collects_speech_and_the_terminal_error_already_queued() {
        let (send, mut events) = broadcast::channel(8);
        for raw in [
            r#"{"type":"live_transcript","role":"user","turn":1,"text":"closing words","final":true}"#,
            r#"{"type":"live_end","error":"device disconnected"}"#,
        ] {
            send.send(serde_json::from_str(raw).unwrap()).unwrap();
        }
        let status = Mutex::new(VoiceStatus::default());
        assert_eq!(collect(&mut events, &status).as_deref(), Some("device disconnected"));
        assert_eq!(drained(&mut status.locked())["turns"], json!([{"role":"user", "turn":"1", "text":"closing words", "isFinal":true}]));
    }

    #[test]
    fn a_status_that_never_spoke_is_not_started() {
        let mut status = VoiceStatus::default();
        feed(&mut status, &[r#"{"type":"live_levels","input":0.5,"output":0.5}"#]);
        status.reset(Phase::Ended, Some("This harness version does not support live voice".to_owned()));
        let ended = drained(&mut status);
        assert_eq!(ended["started"], false);
        assert_eq!(ended["turns"], json!([]));
    }
}
