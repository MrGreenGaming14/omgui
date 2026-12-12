use futures::future::BoxFuture;
use omgui_util::error::Result;
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    StartLive,
    ConnectLive { sdp_offer: String },
    StopLive,
    MuteLive(bool),
}

pub type AudioRequest = BoxFuture<'static, Result<AudioResponse>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioResponse {
    LiveStarted { voice: String },
    LiveConnected { voice: String, sdp_answer: String },
    LiveMuted { muted: bool },
    LiveStopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePhase { Connecting, Listening, Working, Speaking, Muted, Error }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveRole { User, Assistant }

/// Ephemeral audio updates. Transcript text is delivered outside the session journal.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AudioEvent {
    LivePhase { phase: LivePhase },
    LiveLevels { input: f32, output: f32 },
    LiveTranscript {
        role: LiveRole,
        turn: u64,
        text: String,
        #[serde(rename = "final")]
        is_final: bool,
    },
    LiveEnd { error: Option<String> },
    #[serde(skip)]
    Closed,
}
