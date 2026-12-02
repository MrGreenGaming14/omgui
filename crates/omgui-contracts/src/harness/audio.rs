use futures::future::BoxFuture;
use omgui_util::error::Result;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioCapabilities {
    pub live: bool,
    pub dictation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    StartLive,
    StopLive,
    MuteLive(bool),
    StartDictation { capture_id: String },
    StopDictation,
}

pub type AudioRequest = BoxFuture<'static, Result<AudioResponse>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioResponse {
    LiveStarted { voice: String },
    LiveMuted { muted: bool },
    LiveStopped,
    DictationStarted,
    DictationStopped { text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePhase { Connecting, Listening, Working, Speaking, Muted, Error }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveRole { User, Assistant }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationState { Starting, Recording, Transcribing }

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
    DictationState { capture_id: String, state: DictationState },
    DictationTranscript { capture_id: String, text: String },
    DictationEnd { capture_id: String, text: String, error: Option<String> },
    #[serde(skip)]
    Closed,
}
