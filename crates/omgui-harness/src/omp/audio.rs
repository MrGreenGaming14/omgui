use std::time::Duration;

use omgui_contracts_harness::{AudioCommand, AudioRequest, AudioResponse, unsupported};
use omgui_util::error::{Errc, Error, Result};
use serde::Deserialize;
use serde_json::Value;

use super::rpc::{Command, RpcClient};
use super::HARNESS;

const CAPABILITY_TIMEOUT: Duration = Duration::from_secs(2);
const LIVE_TIMEOUT: Duration = Duration::from_secs(60);
pub async fn probe(client: &RpcClient) -> bool {
    // The ready handshake has no audio flags. Stop is idempotent on a fresh process.
    matches!(tokio::time::timeout(CAPABILITY_TIMEOUT, client.request::<Value>(Command::LiveStop)).await, Ok(Ok(_)))
}

pub fn request(client: &RpcClient, supported: bool, command: AudioCommand) -> Result<AudioRequest> {
    if !supported {
        return Err(unsupported(HARNESS, "live voice"));
    }
    let wire = match &command {
        AudioCommand::StartLive => Command::LiveStart { voice: None, instructions: None },
        AudioCommand::ConnectLive { sdp_offer } => Command::LiveConnect { sdp_offer: sdp_offer.clone(), voice: None, instructions: None },
        AudioCommand::StopLive => Command::LiveStop,
        AudioCommand::MuteLive(muted) => Command::LiveMute { muted: Some(*muted) },
    };
    let pending = client.begin_request_as(client.reserve_id(), wire)?;
    Ok(Box::pin(async move {
        let value = tokio::time::timeout(LIVE_TIMEOUT, pending).await.map_err(|_| Error::new(Errc::Timeout, "omp timed out responding to the audio command"))??;
        Ok(match command {
            AudioCommand::StartLive => {
                #[derive(Deserialize)]
                struct Started { voice: String }
                AudioResponse::LiveStarted { voice: decode::<Started>(value)?.voice }
            }
            AudioCommand::ConnectLive { .. } => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Connected { voice: String, sdp_answer: String }
                let Connected { voice, sdp_answer } = decode(value)?;
                AudioResponse::LiveConnected { voice, sdp_answer }
            }
            AudioCommand::StopLive => AudioResponse::LiveStopped,
            AudioCommand::MuteLive(_) => {
                #[derive(Deserialize)]
                struct Muted { muted: bool }
                AudioResponse::LiveMuted { muted: decode::<Muted>(value)?.muted }
            }
        })
    }))
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|error| Error::new(Errc::Protocol, error.to_string()))
}
