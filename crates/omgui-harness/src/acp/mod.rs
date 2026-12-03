mod host;
mod mapper;

use crate::antigravity;
use crate::kit::{Cmd, Dialect, Engine, Frame, Fut, JsonRpc2, Out, Probe, RpcError, Start};
use host::Host;
use omgui_contracts::harness::{AccessLevel, Capabilities, ContextDelivery, Feature, HarnessModel, HarnessSession, McpTransport, ModelSwitch, Prompt, SessionConfig, unsupported};
use omgui_core::{DecisionKind, Dom, DomWriter, SCHEMA_VERSION, attr};
use omgui_util::error::{Errc, Error, Result, fail};
pub(crate) use mapper::AcpMapper;
use mapper::X_AGENT;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::Path;
use tokio::process::Command;

pub const HARNESS: &str = "acp";
const PROTOCOL_VERSION: u64 = 1;
/// The ACP mode that asks before acting; a delegated child runs in it so its permission requests reach the user.
const ASK_MODE: &str = "default";

pub static DIALECT: Dialect<AcpMapper> = Dialect {
    harness: HARNESS,
    framing: &JsonRpc2 { header: true },
    caps,
    launch,
    setup,
    decode,
    command,
    models: |offered| Ok(offered_models(&offered)),
    ledger: |m| &mut m.ledger,
    quit: None,
    new_mapper: |root, config| Ok(AcpMapper::new(root, config.model.clone(), Host::new(&config.cwd)?)),
    resume_mapper,
    import: None,
    export: None,
    probe: Probe::Handshake,
    delegation_access: &[],
};

fn caps(m: Option<&AcpMapper>) -> Capabilities {
    let builder = Capabilities::builder().schema(SCHEMA_VERSION).decisions(&[DecisionKind::Approval]);
    let mut caps = builder.context(&[ContextDelivery::McpResource]).mcp_servers().build();
    if m.is_some_and(|m| m.initial_mode.is_some() && m.modes.iter().any(|mode| mode == "plan")) {
        caps.features.push(Feature::PlanMode);
    }
    if m.is_some_and(|m| m.models.is_some()) {
        caps.model_switch = ModelSwitch::PerTurn;
    }
    caps
}

fn launch(_: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    match start {
        _ if !config.host_tools.is_empty() => Err(unsupported(HARNESS, "host tools")),
        _ if config.delegated_access.is_some_and(|access| access != AccessLevel::Ask) => fail(Errc::Unsupported, "target_access_unsupported"),
        Start::Fork(_) => Err(unsupported(HARNESS, "fork")),
        _ => Ok(()),
    }
}

fn resume_mapper(dom: &Dom, config: &SessionConfig) -> Result<AcpMapper> {
    let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM is empty"))?;
    let model = config.model.clone().or_else(|| root.str_attr(attr::MODEL).map(str::to_owned));
    let mut mapper = AcpMapper::new(root.id, model, Host::new(&config.cwd)?);
    mapper.adopt(dom);
    Ok(mapper)
}

pub(crate) fn initialize_params(capabilities: Json) -> Json {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": capabilities,
        "clientInfo": { "name": "omgui", "version": env!("CARGO_PKG_VERSION") },
    })
}

fn setup<'a>(e: Engine<AcpMapper>, config: &'a SessionConfig, start: &'a Start<'a>) -> Fut<'a, Option<String>> {
    Box::pin(async move {
        let params = initialize_params(json!({ "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": true }));
        let mut init = e.request("initialize", params).await?;
        let version = &init["protocolVersion"];
        if version.as_u64() != Some(PROTOCOL_VERSION) {
            return fail(Errc::Unsupported, format!("the agent speaks ACP version {version}, this client speaks {PROTOCOL_VERSION}"));
        }
        let info = &init["agentInfo"];
        let agy = e.harness() == antigravity::HARNESS;
        if agy {
            antigravity::check_version(info["version"].as_str())?;
        }
        let name = info["name"].as_str().map(|name| info["version"].as_str().map_or_else(|| name.to_owned(), |version| format!("{name} {version}")));
        if let Start::Probe = start {
            return Ok(Some(name.unwrap_or_else(|| "ACP agent".to_owned())));
        }
        let agent = init["agentCapabilities"].take();
        let cwd = e.with(|m, w| {
            if let Some(name) = name {
                w.set(m.root(), X_AGENT, name)?;
            }
            Ok(m.host.root().to_string_lossy().into_owned())
        })?;
        let mut params = json!({ "cwd": cwd, "mcpServers": mcp_servers(config, &agent)? });
        let session_error: fn(RpcError) -> Error = if agy { antigravity::session_error } else { Error::from };
        let (offered, native) = match start.native() {
            Some(_) if agent["loadSession"] != true => return Err(unsupported(HARNESS, "resume")),
            Some(native) => {
                params["sessionId"] = native.into();
                e.with(|m, _| Ok(m.load(native)))?;
                (e.request_raw("session/load", params).await.map_err(session_error)?, None)
            }
            None => {
                let created = e.request_raw("session/new", params).await.map_err(session_error)?;
                let id = created["sessionId"].as_str().ok_or_else(|| Error::new(Errc::Protocol, "session/new returned no sessionId"))?.to_owned();
                e.with(|m, _| Ok(m.native = Some(id.clone())))?;
                (created, Some(id))
            }
        };
        adopt(&e, config, &offered).await?;
        Ok(native)
    })
}

async fn adopt(e: &Engine<AcpMapper>, config: &SessionConfig, offered: &Json) -> Result<()> {
    let (models, modes) = (&offered["models"], &offered["modes"]);
    if let Some(current) = models["currentModelId"].as_str() {
        let wanted = config.model.as_deref().filter(|wanted| *wanted != current);
        e.with(|m, w| {
            m.models = Some(models.clone());
            if wanted.is_none() { m.model_changed(w, current) } else { Ok(()) }
        })?;
        match wanted {
            Some(model) if offered_models(models).iter().any(|m| m.id == model) => {
                switch(e, "model", model).await?;
                e.with(|m, w| m.model_changed(w, model))?;
            }
            Some(model) => return fail(Errc::Protocol, format!("the agent doesn't offer model {model}")),
            None => {}
        }
    }
    let delegated = config.delegated_access.is_some();
    let Some(current) = modes["currentModeId"].as_str() else { return if delegated { ask_unsupported(&[]) } else { Ok(()) } };
    let available = modes["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_owned));
    let target = e.with(|m, w| {
        m.modes = available.collect();
        m.initial_mode = Some(current.to_owned());
        m.mode_changed(w, current)?;
        if delegated {
            return Ok(Some(m.modes.iter().any(|mode| mode == ASK_MODE).then(|| ASK_MODE.to_owned())));
        }
        Ok(config.mode.map(|mode| m.native_mode(mode)))
    })?;
    match target {
        Some(None) if delegated => e.with(|m, _| ask_unsupported(&m.modes)),
        Some(None) => Err(unsupported(HARNESS, "the configured mode")),
        Some(Some(target)) if target != current => {
            switch(e, "mode", &target).await?;
            e.with(|m, w| m.mode_changed(w, &target))
        }
        _ => Ok(()),
    }
}

fn ask_unsupported(modes: &[String]) -> Result<()> {
    let offered = if modes.is_empty() { "none".to_owned() } else { modes.join(", ") };
    fail(Errc::Unsupported, format!("target_access_unsupported: the agent offers no ask-first `{ASK_MODE}` mode (it offers {offered})"))
}

async fn switch(e: &Engine<AcpMapper>, what: &str, id: &str) -> Result<Json> {
    let native = e.with(|m, _| Ok(m.native().to_owned()))?;
    let key = if what == "model" { "modelId" } else { "modeId" };
    e.request(&format!("session/set_{what}"), json!({ "sessionId": native, key: id })).await
}

fn offered_models(models: &Json) -> Vec<HarnessModel> {
    let model = |m: &Json| {
        let id = m["modelId"].as_str()?;
        let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
        Some(HarnessModel { name: name.to_owned(), id: id.to_owned(), provider: HARNESS.to_owned(), efforts: Vec::new() })
    };
    models["availableModels"].as_array().into_iter().flatten().filter_map(model).collect()
}

fn decode(m: &mut AcpMapper, w: &DomWriter, frame: Frame<'_>) -> Result<Vec<Out>> {
    let frames = match frame {
        Frame::Note("session/update", params) => m.session_update(w, params).map(|()| Vec::new())?,
        Frame::Note(..) => Vec::new(),
        Frame::Request(id, "session/request_permission", params) => m.permission(w, id.clone(), params)?,
        Frame::Request(_, method, params) => {
            let (host, method, params) = (m.host.clone(), method.to_owned(), params.clone());
            return Ok(vec![Out::Answer(Box::pin(async move { host.serve(&method, params).await }))]);
        }
        Frame::Response(id, result) => m.response(w, id, result.as_ref().map_err(ToString::to_string))?,
        Frame::Closed(shutdown) => {
            m.host.release_all();
            m.closed(w, shutdown)?
        }
    };
    Ok(frames.into_iter().map(Out::Frame).collect())
}

fn command(e: Engine<AcpMapper>, cmd: Cmd) -> Fut<'static, Json> {
    Box::pin(async move {
        match cmd {
            Cmd::Prompt(prompt) => {
                let id = e.next_id();
                let sent = e.with(|m, w| {
                    m.prompt(w, id.to_string(), &prompt)?;
                    let params = json!({ "sessionId": m.native(), "prompt": prompt_blocks(&prompt) });
                    Ok(e.send(&json!({ "jsonrpc": "2.0", "id": id, "method": "session/prompt", "params": params })))
                })?;
                if let Err(error) = sent {
                    e.feed(|m, w| m.response(w, &id.to_string(), Err(error.msg.clone())))?;
                    return Err(error);
                }
            }
            Cmd::Interrupt => e.feed(|m, w| m.interrupt(w))?,
            Cmd::Answer(decision, answer) => e.feed(|m, w| Ok(vec![m.answer(decision, &answer, w)?]))?,
            Cmd::SetModel(selection) => {
                let offered = e.with(|m, _| Ok(m.models.as_ref().map(|models| offered_models(models).iter().any(|m| m.id == selection.model))))?;
                match (offered, &selection.role) {
                    (None, _) => return Err(unsupported(HARNESS, "set_model")),
                    (_, Some(_)) => return Err(unsupported(HARNESS, "model roles")),
                    (Some(false), None) => return fail(Errc::Protocol, format!("the agent doesn't offer model {}", selection.model)),
                    (Some(true), None) => {
                        switch(&e, "model", &selection.model).await?;
                        e.with(|m, _| Ok(m.model = Some(selection.model)))?;
                    }
                }
            }
            Cmd::SetMode(mode) => {
                let (target, current) = e.with(|m, _| Ok((m.native_mode(mode), m.mode_id().map(str::to_owned))))?;
                let target = target.ok_or_else(|| unsupported(HARNESS, "set_mode"))?;
                if current.as_deref() != Some(target.as_str()) {
                    switch(&e, "mode", &target).await?;
                    e.with(|m, w| m.mode_changed(w, &target))?;
                }
            }
            Cmd::Models => return e.with(|m, _| m.models.clone().ok_or_else(|| unsupported(HARNESS, "listing models"))),
            Cmd::SetEffort(_) => return Err(unsupported(HARNESS, "set_effort")),
            Cmd::Compact(_) => return Err(unsupported(HARNESS, "compact")),
        }
        Ok(Json::Null)
    })
}

fn mcp_servers(config: &SessionConfig, agent: &Json) -> Result<Vec<Json>> {
    let pairs = |map: &BTreeMap<String, String>| map.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
    let server = |server: &omgui_contracts::harness::McpServerSpec| match &server.transport {
        McpTransport::Stdio { command, args, env } => Ok(json!({ "name": server.name, "command": command, "args": args, "env": pairs(env) })),
        McpTransport::Http { url, headers } if agent["mcpCapabilities"]["http"] == true => {
            Ok(json!({ "type": "http", "name": server.name, "url": url, "headers": pairs(headers) }))
        }
        McpTransport::Http { url, headers } if server.name == "loa" => {
            let exe = std::env::current_exe()?;
            let authorization = headers.get("Authorization").ok_or_else(|| Error::new(Errc::InvalidArgument, "loa needs a session token"))?;
            Ok(json!({
                "name": server.name, "command": exe, "args": ["mcp-bridge"],
                "env": [{"name":"OMGUI_LOA_URL","value":url},{"name":"OMGUI_LOA_AUTH","value":authorization}]
            }))
        }
        McpTransport::Http { .. } => Err(unsupported(HARNESS, "HTTP MCP servers")),
    };
    config.mcp_servers.iter().map(server).collect()
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(char::from(byte)),
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

fn prompt_blocks(prompt: &Prompt) -> Vec<Json> {
    let mut blocks = vec![json!({ "type": "text", "text": prompt.text })];
    for attachment in &prompt.attachments {
        let name = attachment.path.file_name().unwrap_or(attachment.path.as_os_str()).to_string_lossy();
        let mut block = json!({ "type": "resource_link", "name": name, "uri": file_uri(&attachment.path) });
        if let Some(mime) = &attachment.mime {
            block["mimeType"] = json!(mime);
        }
        blocks.push(block);
    }
    blocks
}


#[cfg(test)]
mod mcp_tests {
    use super::*;
    use omgui_contracts::harness::McpServerSpec;

    #[test]
    fn loa_transport_negotiates_http_or_stdio() {
        let config = SessionConfig {
            mcp_servers: vec![McpServerSpec {
                name: "loa".into(),
                transport: McpTransport::Http {
                    url: "http://127.0.0.1:32123/loa".into(),
                    headers: BTreeMap::from([("Authorization".into(), "Bearer fixture".into())]),
                },
            }],
            ..Default::default()
        };
        let http = mcp_servers(&config, &json!({"mcpCapabilities":{"http":true}})).unwrap();
        assert_eq!(http[0]["type"], "http");
        assert_eq!(http[0]["headers"][0]["value"], "Bearer fixture");
        let stdio = mcp_servers(&config, &json!({})).unwrap();
        assert_eq!(stdio[0]["args"], json!(["mcp-bridge"]));
        assert_eq!(stdio[0]["env"][1], json!({"name":"OMGUI_LOA_AUTH","value":"Bearer fixture"}));
    }
}
