//! omp2: omp's Rust rewrite (`omp` of the `omp2` branch) in RPC mode, one child per session, as an engine
//! [`Dialect`]. After `set_dom_subscription` its stdout carries the session DOM as `patch@1` records, which
//! [`Omp2Mapper`] maps onto the app DOM; prompts, approvals and selects use the RPC v1 commands.

pub mod mapper;
pub mod wire;

pub use mapper::Omp2Mapper;

use crate::kit::rpc::id_key;
use crate::kit::{Cmd, Dialect, Engine, Frame, Framing, Fut, Incoming, Probe, RpcError, Start, Wire};
use base64::Engine as _;
use loa_contracts::harness::{Capabilities, Feature, HarnessModel, ModelSwitch, Prompt, SessionConfig, unsupported};
use loa_core::{DecisionKind, SCHEMA_VERSION, SessionMode, TurnStatus};
use loa_util::error::{Errc, Error, Result, fail};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::process::Command;
use wire::{Input, ModelEntry, Reply};

pub const HARNESS: &str = "omp2";
/// The omp2 binary's name.
pub const EXECUTABLE: &str = "omp";
/// `set_thinking_level` levels, lowest first.
const THINKING_LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

/// RPC v1: commands are `{id, type, ...params}`, replies `{type: "response", id, success, data?, error?, code?}`;
/// every other line (frames and DOM records) is a notification.
struct Frames;

impl Framing for Frames {
    fn request(&self, id: &Json, method: &str, params: Json) -> Json {
        let mut frame = self.notification(method, params);
        frame["id"] = id.clone();
        frame
    }

    fn notification(&self, method: &str, params: Json) -> Json {
        let mut frame = if let Json::Object(map) = params { map } else { serde_json::Map::new() };
        frame.entry("type").or_insert_with(|| method.into());
        Json::Object(frame)
    }

    fn response(&self, _: Json, _: &str, result: Result<Json, RpcError>) -> Json {
        result.unwrap_or_default()
    }

    fn classify(&self, msg: Json) -> Option<Incoming> {
        if msg["type"] != "response" {
            return Some(Incoming::Notification { method: String::new(), params: msg });
        }
        let text = |key: &str| msg[key].as_str().unwrap_or_default().to_owned();
        let result = match msg["success"].as_bool() {
            Some(true) => Ok(msg.get("data").cloned().unwrap_or_default()),
            _ => Err(RpcError::Command { command: text("command"), message: text("error"), code: msg["code"].as_str().map(str::to_owned) }),
        };
        Some(Incoming::Response { id: id_key(&msg["id"]), result })
    }
}

/// omp2 on the engine.
pub static DIALECT: Dialect<Omp2Mapper> = Dialect {
    harness: HARNESS,
    wire: Wire::Stdio(&Frames),
    caps,
    launch,
    setup,
    decode: |m, w, frame| match frame {
        Frame::Note(_, frame) => m.input(w, Input::deserialize(frame)?).map(|()| Vec::new()),
        Frame::Request(..) | Frame::Response(..) | Frame::Closed(_) => Ok(Vec::new()),
    },
    command,
    models,
    ledger: |m| &mut m.ledger,
    // `quit` lets omp2 flush its journal; closing stdin ends it either way.
    quit: Some(|| json!({ "type": "quit", "id": "loa-quit" })),
    new_mapper: |root, _| Ok(Omp2Mapper::new(root)),
    resume_mapper: |dom, _| Ok(Omp2Mapper::from_dom(dom)),
    import: None,
    export: None,
    // Ready only when the executable accepts the DOM subscription; an `omp` that isn't omp2 is incompatible.
    probe: Probe::Session,
};

fn caps(_: Option<&Omp2Mapper>) -> Capabilities {
    let features = [Feature::Compaction, Feature::Subagents, Feature::OmpTools, Feature::AdvisorRules];
    let builder = Capabilities::builder().schema(SCHEMA_VERSION).features(&features).model_switch(ModelSwitch::PerTurn);
    builder.decisions(&[DecisionKind::Approval, DecisionKind::Question]).effort().build()
}

fn launch(command: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    let refuse = |what| Err(unsupported(HARNESS, what));
    if matches!(start, Start::Fork(_)) {
        return refuse("fork");
    }
    if !config.mcp_servers.is_empty() || !config.host_tools.is_empty() || !config.disabled_tools.is_empty() {
        return refuse("configuring tools over omp2 RPC");
    }
    if config.context.is_some() {
        return refuse("injecting project context over omp2 RPC");
    }
    if config.instructions.is_some() {
        return refuse("system instructions over omp2 RPC");
    }
    if config.model_role.is_some() || config.mode.is_some_and(|mode| mode != SessionMode::Normal) {
        return refuse("model roles or mode over omp2 RPC");
    }
    command.args(["--mode", "rpc"]);
    for (flag, value) in [("--resume", start.native()), ("--model", config.model.as_deref()), ("--thinking", config.effort.as_deref())] {
        command.args(value.map(|value| [flag, value]).into_iter().flatten());
    }
    Ok(())
}

/// Subscribes to omp2's DOM (an `omp` without it refuses) and reads omp2's own session id.
fn setup<'a>(e: Engine<Omp2Mapper>, _: &'a SessionConfig, _: &'a Start<'a>) -> Fut<'a, Option<String>> {
    Box::pin(async move {
        e.request("set_dom_subscription", json!({ "enabled": true })).await.map_err(|error| match error.code {
            Errc::Rejected => Error::new(Errc::Unsupported, format!("doesn't stream omp2's DOM: {}", error.msg)),
            _ => error,
        })?;
        Ok(e.request("get_state", json!({})).await?["sessionId"].as_str().map(str::to_owned))
    })
}

fn command(e: Engine<Omp2Mapper>, cmd: Cmd) -> Fut<'static, Json> {
    Box::pin(async move {
        match cmd {
            Cmd::Prompt(prompt) => {
                let params = prompt_params(&prompt).await?;
                e.with(|m, w| m.begin(w, &prompt).map(drop))?;
                let sent = e.request("prompt", params).await;
                if sent.is_err() {
                    e.with(|m, w| m.finish(w, TurnStatus::Error))?;
                }
                sent
            }
            Cmd::Interrupt => e.request("abort", json!({})).await,
            Cmd::Answer(decision, answer) => {
                let reply = e.with(|m, w| m.answer(decision, &answer, w))?;
                let frame = serde_json::to_value(&reply)?;
                match reply {
                    Reply::Approve { .. } => e.request("approve", frame).await,
                    Reply::ExtensionUiResponse { .. } => e.send(&frame).map(|()| Json::Null),
                }
            }
            Cmd::SetModel(selection) => {
                if selection.role.is_some() {
                    return Err(unsupported(HARNESS, "setting a model role over RPC"));
                }
                let Some((provider, model)) = selection.model.split_once('/') else {
                    return fail(Errc::InvalidArgument, format!("omp2 models are `provider/model`, got `{}`", selection.model));
                };
                e.request("set_model", json!({ "provider": provider, "modelId": model })).await
            }
            Cmd::SetEffort(level) => e.request("set_thinking_level", json!({ "level": level })).await,
            Cmd::Compact(instructions) => e.request("compact", instructions.map_or_else(|| json!({}), |text| json!({ "customInstructions": text }))).await,
            Cmd::Models => e.request("get_available_models", json!({})).await,
            Cmd::SetMode(_) => Err(unsupported(HARNESS, "set_mode")),
        }
    })
}

/// The `prompt` parameters: the text plus image attachments, base64 encoded.
async fn prompt_params(prompt: &Prompt) -> Result<Json> {
    let (mut params, mut images) = (json!({ "message": prompt.text }), Vec::new());
    for attachment in &prompt.attachments {
        let mime = attachment.mime.as_deref().or_else(|| loa_util::text::mime_of(&attachment.path)).filter(|m| m.starts_with("image/"));
        let mime = mime.ok_or_else(|| unsupported(HARNESS, "attachments other than images"))?;
        let data = base64::engine::general_purpose::STANDARD.encode(tokio::fs::read(&attachment.path).await?);
        images.push(json!({ "data": data, "mimeType": mime }));
    }
    if !images.is_empty() {
        params["images"] = images.into();
    }
    Ok(params)
}

/// Reasoning models take every thinking level.
fn models(data: Json) -> Result<Vec<HarnessModel>> {
    let models = Vec::<ModelEntry>::deserialize(&data["models"]).map_err(|e| Error::new(Errc::Protocol, format!("get_available_models: {e}")))?;
    let efforts = |reasoning: bool| if reasoning { THINKING_LEVELS.map(str::to_owned).to_vec() } else { Vec::new() };
    Ok(models.into_iter().map(|m| HarnessModel { id: format!("{}/{}", m.provider, m.id), name: if m.name.is_empty() { m.id } else { m.name }, efforts: efforts(m.reasoning), provider: m.provider }).collect())
}
