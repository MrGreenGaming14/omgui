use std::time::Duration;

use omgui_contracts::harness::{AudioCapabilities, AudioCommand, AudioRequest, AudioResponse, unsupported};
use omgui_util::error::{Errc, Error, Result, fail};
use serde::Deserialize;
use serde_json::Value;

use super::rpc::{Command, RpcClient};
use super::HARNESS;

const CAPABILITY_TIMEOUT: Duration = Duration::from_secs(2);
const LIVE_TIMEOUT: Duration = Duration::from_secs(60);
const DICTATION_TIMEOUT: Duration = Duration::from_secs(600);

pub async fn probe(client: &RpcClient) -> AudioCapabilities {
    async fn supported(client: &RpcClient, command: Command) -> bool {
        matches!(tokio::time::timeout(CAPABILITY_TIMEOUT, client.request::<Value>(command)).await, Ok(Ok(_)))
    }

    // The ready handshake has no audio flags. Both stops are idempotent on a
    // fresh process and the probe can never start a capture.
    let (live, dictation) = tokio::join!(supported(client, Command::LiveStop), supported(client, Command::DictationStop));
    AudioCapabilities { live, dictation }
}

pub fn request(client: &RpcClient, capabilities: AudioCapabilities, command: AudioCommand) -> Result<AudioRequest> {
    let (wire, timeout) = match &command {
        AudioCommand::StartLive | AudioCommand::StopLive | AudioCommand::MuteLive(_) if !capabilities.live => {
            return Err(unsupported(HARNESS, "live voice"));
        }
        AudioCommand::StartDictation { .. } | AudioCommand::StopDictation if !capabilities.dictation => {
            return Err(unsupported(HARNESS, "dictation"));
        }
        AudioCommand::StartDictation { capture_id } => {
            if capture_id.trim().is_empty() || capture_id.encode_utf16().count() > 128 {
                return fail(Errc::InvalidArgument, "omp needs a non-blank dictation ID of at most 128 UTF-16 code units");
            }
            (Command::DictationStart { capture_id: capture_id.clone() }, DICTATION_TIMEOUT)
        }
        AudioCommand::StopDictation => (Command::DictationStop, DICTATION_TIMEOUT),
        AudioCommand::StartLive => (Command::LiveStart { voice: None, instructions: None }, LIVE_TIMEOUT),
        AudioCommand::StopLive => (Command::LiveStop, LIVE_TIMEOUT),
        AudioCommand::MuteLive(muted) => (Command::LiveMute { muted: Some(*muted) }, LIVE_TIMEOUT),
    };
    let pending = client.begin_request_as(client.reserve_id(), wire)?;
    Ok(Box::pin(async move {
        let value = tokio::time::timeout(timeout, pending).await.map_err(|_| Error::new(Errc::Timeout, "omp timed out responding to the audio command"))??;
        Ok(match command {
            AudioCommand::StartLive => {
                #[derive(Deserialize)]
                struct Started { voice: String }
                AudioResponse::LiveStarted { voice: decode::<Started>(value)?.voice }
            }
            AudioCommand::StopLive => AudioResponse::LiveStopped,
            AudioCommand::MuteLive(_) => {
                #[derive(Deserialize)]
                struct Muted { muted: bool }
                AudioResponse::LiveMuted { muted: decode::<Muted>(value)?.muted }
            }
            AudioCommand::StartDictation { .. } => AudioResponse::DictationStarted,
            AudioCommand::StopDictation => {
                #[derive(Deserialize)]
                struct Stopped { text: String }
                AudioResponse::DictationStopped { text: decode::<Stopped>(value)?.text }
            }
        })
    }))
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|error| Error::new(Errc::Protocol, error.to_string()))
}
