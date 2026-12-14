mod host;
mod mapper;

use crate::antigravity;
use crate::antigravity::policy::Policy;
use crate::kit::jsonrpc::METHOD_NOT_FOUND;
use crate::kit::rpc::{STARTUP_TIMEOUT, startup_error};
use crate::kit::{Cmd, Dialect, Engine, Frame, Fut, JsonRpc2, Out, Probe, RpcError, Start};
use host::Host;
use omgui_contracts_account::McpTransport;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Capabilities, ContextDelivery, DeliveryError, Feature, HarnessModel, HarnessSession, ModelSwitch, Prompt, SessionConfig, unsupported};
use omgui_core::{DecisionKind, Dom, DomWriter, SCHEMA_VERSION, attr};
use omgui_util::error::{Errc, Error, Result, fail};
pub(crate) use mapper::AcpMapper;
pub use mapper::latest_commands;
use mapper::{X_AGENT, select_option, select_values};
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
    prompt,
    command,
    approval_mode: |_, _| None,
    models: |offered| Ok(offered_models(&offered)),
    ledger: |m| &mut m.ledger,
    quit: None,
    new_mapper: |root, config| {
        let mut mapper = AcpMapper::new(root, config.model.clone(), Host::new(&config.cwd)?);
        mapper.delegated = config.delegated_access.is_some();
        mapper.policy = Policy::before_setup(config);
        Ok(mapper)
    },
    resume_mapper,
    import: None,
    export: None,
    probe: Probe::Handshake,
    delegation_access: &[],
    launch_review: |_| Ok(Vec::new()),
};

fn caps(m: Option<&AcpMapper>) -> Capabilities {
    let builder = Capabilities::builder().schema(SCHEMA_VERSION).decisions(&[DecisionKind::Approval]);
    let mut caps = builder.context(&[ContextDelivery::McpResource]).mcp_servers().build();
    if m.is_some_and(|m| m.initial_mode.is_some() && m.modes.iter().any(|mode| mode == "plan")) {
        caps.features.push(Feature::PlanMode);
    }
    if m.is_some_and(|m| m.models.is_some() || select_option(&m.config_options, "model").is_some()) {
        caps.model_switch = ModelSwitch::PerTurn;
    }
    caps.effort = m.is_some_and(|m| select_option(&m.config_options, "thought_level").is_some());
    caps
}

fn launch(_: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    match start {
        _ if !config.host_tools.is_empty() => Err(unsupported(HARNESS, "host tools")),
        Start::Fork(_) => Err(unsupported(HARNESS, "fork")),
        _ => Ok(()),
    }
}

fn resume_mapper(dom: &Dom, config: &SessionConfig) -> Result<AcpMapper> {
    let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM is empty"))?;
    let mut mapper = (DIALECT.new_mapper)(root.id, config)?;
    if mapper.model.is_none() {
        mapper.model = root.str_attr(attr::MODEL).map(str::to_owned);
    }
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
        let agy = e.harness() == antigravity::HARNESS;
        let read_only = config.delegated_access == Some(AccessLevel::ReadOnly);
        let label = if agy { "Antigravity" } else { "ACP" };
        let boot = async {
            if read_only {
                // Persist the ceiling before a native id can make the journal resumable.
                e.with(|m, w| w.set(m.root(), attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str()))?;
            }
            // A delegated child never gets to write through this client or run its terminals; agy writes nothing
            // through ACP itself, so this mostly denies a misbehaving or malicious agent.
            let capabilities = if config.delegated_access.is_some() {
                json!({ "fs": { "readTextFile": !read_only, "writeTextFile": false }, "terminal": false })
            } else {
                json!({ "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": true })
            };
            let params = initialize_params(capabilities);
            let failed = |stage: &str, error: RpcError| {
                if agy && error.code() == Some(antigravity::AUTH_REQUIRED) {
                    antigravity::sign_in_error()
                } else {
                    startup_error(label, stage, error)
                }
            };
            let mut init = e.request_raw("initialize", params).await.map_err(|error| failed("initialize", error))?;
            let version = init["protocolVersion"].as_u64();
            if version != Some(PROTOCOL_VERSION) {
                return fail(Errc::Unsupported, match version {
                    Some(version) => format!("the agent speaks ACP version {version}, this client speaks {PROTOCOL_VERSION}"),
                    None => format!("the agent didn't report a numeric ACP version; this client speaks {PROTOCOL_VERSION}"),
                });
            }
            let info = &init["agentInfo"];
            let verified_policy = agy && config.delegated_access.is_some() && info["version"].as_str().is_some_and(antigravity::policy_verified);
            // The app records the original grant. A child downgraded to Ask must
            // not receive a session bearer that can delegate the higher grant.
            let downgraded = agy && config.delegated_access.is_some_and(|access| access >= AccessLevel::Edits) && !verified_policy;
            if agy {
                antigravity::check_version(info["version"].as_str(), config.delegated_access.is_some())?;
                if read_only && !verified_policy {
                    return fail(Errc::Unsupported, format!("target_access_unsupported: read-only Antigravity needs a verified agy release ({})", antigravity::verified_range()));
                }
                e.with(|m, w| {
                    let version = info["version"].as_str();
                    if let Some(usage) = &mut m.usage {
                        usage.set_version(version);
                    }
                    if downgraded {
                        let version = version.unwrap_or_default();
                        let notice = format!("agy {version} isn't verified for automatic approvals. Edits and Full use Ask without app session tools; Read-only delegation is unavailable.");
                        w.ext(m.root(), HARNESS, "notice", &notice)?;
                    }
                    Ok(())
                })?;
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
            let servers = if read_only { Vec::new() } else { mcp_servers(config, &agent, !downgraded)? };
            if read_only { antigravity::check_read_only_startup(&config.cwd)?; }
            let mut params = json!({ "cwd": cwd, "mcpServers": servers });
            let (offered, native) = match start.native() {
                Some(_) if agent["loadSession"] != true => return Err(unsupported(HARNESS, "resume")),
                Some(native) => {
                    params["sessionId"] = native.into();
                    e.with(|m, _| Ok(m.load(native)))?;
                    (e.request_raw("session/load", params).await.map_err(|error| failed("session/load", error))?, None)
                }
                None => {
                    let created = e.request_raw("session/new", params).await.map_err(|error| failed("session/new", error))?;
                    let id = created["sessionId"].as_str().ok_or_else(|| Error::new(Errc::Protocol, "session/new returned no sessionId"))?.to_owned();
                    e.with(|m, _| Ok(m.native = Some(id.clone())))?;
                    (created, Some(id))
                }
            };
            adopt(&e, config, &offered).await.map_err(|error| Error::new(error.code, format!("Could not start {label} (config): {}", error.msg)))?;
            // Automatic approvals need a verified version, default mode and an established native session.
            if verified_policy {
                e.with(|m, _| {
                    if m.mode_id() == Some(ASK_MODE) && m.native.is_some() {
                        m.policy = Policy::for_config(config);
                    } else if read_only {
                        return fail(Errc::Unsupported, "target_access_unsupported: could not establish default mode for a read-only Antigravity session");
                    }
                    Ok(())
                })?;
            }
            Ok(native)
        };
        match tokio::time::timeout(STARTUP_TIMEOUT, boot).await {
            Ok(result) => result,
            Err(_) => Err(startup_error(label, "startup", RpcError::StartTimeout(STARTUP_TIMEOUT))),
        }
    })
}

async fn adopt(e: &Engine<AcpMapper>, config: &SessionConfig, offered: &Json) -> Result<()> {
    let (models, modes) = (&offered["models"], &offered["modes"]);
    if let Some(current) = models["currentModelId"].as_str() {
        let wanted = config.model.as_deref().filter(|wanted| *wanted != current);
        match wanted {
            Some(model) if legacy_model_values(models).any(|m| m["modelId"] == model) => {
                switch(e, "model", model).await?;
                e.with(|m, w| m.model_changed(w, model))?;
            }
            Some(model) => return fail(Errc::Protocol, format!("the agent doesn't offer model {model}")),
            None => e.with(|m, w| m.model_changed(w, current))?,
        }
    }
    let model = config.model.as_deref().filter(|_| models.is_null());
    for (category, value) in [("model", model), ("thought_level", config.effort.as_deref())] {
        let Some(value) = value else { continue };
        if e.with(|m, _| Ok(select_option(&m.config_options, category).is_some()))? {
            set_config_option(e, category, value).await?;
        } else if category == "model" {
            return fail(Errc::Unsupported, format!("the agent offers no way to select model {value}"));
        }
    }
    let delegated = config.delegated_access.is_some();
    let Some(current) = modes["currentModeId"].as_str() else { return if delegated { ask_unsupported(&[]) } else { Ok(()) } };
    let approval = config.approval_mode.as_deref().filter(|mode| {
        !delegated && e.harness() == antigravity::HARNESS && antigravity::APPROVAL_MODES.contains(mode)
    });
    let available = modes["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_owned));
    let (target, explicit) = e.with(|m, w| {
        m.modes = available.collect();
        m.initial_mode = Some(current.to_owned());
        m.mode_changed(w, current)?;
        if delegated {
            return Ok((Some(m.modes.iter().any(|mode| mode == ASK_MODE).then(|| ASK_MODE.to_owned())), m.policy.is_read_only()));
        }
        if config.mode != Some(omgui_core::SessionMode::Plan)
            && let Some(approval) = approval.filter(|mode| m.modes.iter().any(|offered| offered == mode))
        {
            // Only launch settings may raise the ceiling. Publish it only once setup succeeds.
            m.caller_mode = Some(approval.to_owned());
            return Ok((Some(Some(approval.to_owned())), true));
        }
        Ok((config.mode.map(|mode| m.native_mode(mode)), false))
    })?;
    match target {
        Some(None) if delegated => e.with(|m, _| ask_unsupported(&m.modes)),
        Some(None) => Err(unsupported(HARNESS, "the configured mode")),
        Some(Some(target)) if explicit || target != current => switch_mode(e, &target).await,
        _ => Ok(()),
    }
}

async fn switch_mode(e: &Engine<AcpMapper>, target: &str) -> Result<()> {
    let updates = e.with(|m, _| {
        if m.policy.is_read_only() && target != ASK_MODE {
            return fail(Errc::Unsupported, "read-only Antigravity cannot run outside default mode");
        }
        Ok(m.mode_updates)
    })?;
    switch(e, "mode", target).await?;
    e.with(|m, w| {
        if m.policy.is_read_only() && m.mode_updates != updates && m.mode_id() != Some(target) {
            return fail(Errc::Unsupported, "Antigravity did not stay in default mode for read-only delegation");
        }
        m.clamp_caller_mode(Some(target));
        m.mode_changed(w, target)
    })
}

/// Client-side actions a delegated child may never take, whatever it asks for.
fn client_action_refused(method: &str) -> bool {
    method == "fs/write_text_file" || method.starts_with("terminal/")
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

async fn set_config_option(e: &Engine<AcpMapper>, category: &str, wanted: &str) -> Result<Json> {
    let (command, label) = if category == "model" { ("set_model", "model") } else { ("set_effort", "effort") };
    let (value, params) = e.with(|m, _| {
        let option = select_option(&m.config_options, category).ok_or_else(|| unsupported(HARNESS, command))?;
        let value = resolve_choice(option, label, wanted)?;
        let params = (option["currentValue"] != value.as_str()).then(|| json!({ "sessionId": m.native(), "configId": option["id"], "value": value }));
        Ok((value, params))
    })?;
    if let Some(params) = params {
        // The engine hands the reply to the mapper (which stores its `configOptions`) before `request` returns.
        e.request("session/set_config_option", params).await?;
    }
    let current = e.with(|m, _| Ok(select_option(&m.config_options, category).and_then(|option| option["currentValue"].as_str().map(str::to_owned))))?;
    if current.as_deref() == Some(value.as_str()) {
        return Ok(Json::String(value));
    }
    let still = current.map_or_else(String::new, |current| format!(" (it is still {current})"));
    fail(Errc::Protocol, format!("the agent didn't apply {label} {wanted}{still}"))
}

/// Maps a requested value onto one of the option's choices: an exact `value`, else the unique choice whose
/// `value` or `name` matches once case and punctuation are normalized (`gemini-3.8-flash` finds `Gemini 3.8 Flash`).
fn resolve_choice(option: &Json, label: &str, wanted: &str) -> Result<String> {
    let choices: Vec<(&str, &str)> = select_values(option).filter_map(|choice| {
        let value = choice["value"].as_str()?;
        Some((value, choice["name"].as_str().filter(|name| !name.is_empty() && *name != value).unwrap_or("")))
    }).collect();
    let list = |choices: &mut dyn Iterator<Item = &(&str, &str)>| {
        choices.map(|&(value, name)| if name.is_empty() { value.to_owned() } else { format!("{value} ({name})") }).collect::<Vec<_>>().join(", ")
    };
    if let Some(&(value, _)) = choices.iter().find(|(value, _)| *value == wanted) {
        return Ok(value.to_owned());
    }
    let key = normalized(wanted);
    let mut matches = choices.iter().filter(|(value, name)| !key.is_empty() && (normalized(value) == key || normalized(name) == key));
    match (matches.next(), matches.next()) {
        (Some(&(value, _)), None) => Ok(value.to_owned()),
        (Some(first), Some(second)) => {
            let candidates = list(&mut [first, second].into_iter().chain(matches));
            fail(Errc::Protocol, format!("{label} {wanted} is ambiguous, the agent offers {candidates}"))
        }
        _ if choices.is_empty() => fail(Errc::Protocol, format!("the agent doesn't offer {label} {wanted}; it offers no choices")),
        _ => fail(Errc::Protocol, format!("the agent doesn't offer {label} {wanted}; available: {}", list(&mut choices.iter()))),
    }
}

fn normalized(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(out.trim_end_matches('-').len());
    out
}

fn legacy_model_values(models: &Json) -> impl Iterator<Item = &Json> {
    models["availableModels"].as_array().into_iter().flatten()
}

fn offered_models(offered: &Json) -> Vec<HarnessModel> {
    let (options, provider) = (&offered["configOptions"], offered["harness"].as_str().unwrap_or(HARNESS));
    let model = |m: &Json, key: &str| {
        let id = m[key].as_str()?;
        let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
        let efforts = select_option(options, "thought_level").filter(|_| offered["current"] == id).into_iter().flat_map(select_values).filter_map(|o| o["value"].as_str().map(str::to_owned)).collect();
        Some(HarnessModel { name: name.to_owned(), id: id.to_owned(), provider: provider.to_owned(), efforts })
    };
    if !offered["models"].is_null() {
        return legacy_model_values(&offered["models"]).filter_map(|m| model(m, "modelId")).collect();
    }
    select_option(options, "model").into_iter().flat_map(select_values).filter_map(|m| model(m, "value")).collect()
}

fn decode(m: &mut AcpMapper, w: &DomWriter, frame: Frame<'_>) -> Result<Vec<Out>> {
    let frames = match frame {
        Frame::Note("session/update", params) => {
            let was_default = m.mode_id() == Some(ASK_MODE);
            m.session_update(w, params)?;
            if m.policy.is_read_only() && was_default && m.mode_id() != Some(ASK_MODE) { m.interrupt(w)? } else { Vec::new() }
        }
        Frame::Note(..) => Vec::new(),
        Frame::Request(id, "session/request_permission", params) => m.permission(w, id.clone(), params)?,
        Frame::Request(id, method, params) => {
            if m.delegated && (client_action_refused(method) || (m.policy.is_read_only() && method == "fs/read_text_file")) {
                let refused = RpcError::Command { command: "request".into(), message: format!("`{method}` is not available to a delegated session"), code: Some(METHOD_NOT_FOUND.to_string()), data: None };
                return Ok(vec![Out::Frame(DIALECT.framing.response(id.clone(), method, Err(refused)))]);
            }
            let (host, method, params) = (m.host.clone(), method.to_owned(), params.clone());
            return Ok(vec![Out::Answer(Box::pin(async move { host.serve(&method, params).await }))]);
        }
        Frame::Response(id, result) => m.response(w, id, result.as_ref().map_err(ToString::to_string))?,
        Frame::Closed(shutdown) => m.closed(w, shutdown)?,
    };
    Ok(frames.into_iter().map(Out::Frame).collect())
}

fn prompt(e: Engine<AcpMapper>, prompt: Prompt) -> Fut<'static, (), DeliveryError> {
    Box::pin(async move {
        let id = e.next_id();
        let sent = e.with(|m, w| {
            if m.policy.is_read_only() && m.mode_id() != Some(ASK_MODE) {
                return fail(Errc::Unsupported, "read-only Antigravity cannot run outside default mode");
            }
            m.prompt(w, id.to_string(), &prompt)?;
            let params = json!({ "sessionId": m.native(), "prompt": prompt_blocks(&prompt) });
            Ok(e.send(&DIALECT.framing.request(&id.into(), "session/prompt", params)))
        }).map_err(DeliveryError::Rejected)?;
        if let Err(error) = sent {
            e.feed(|m, w| m.response(w, &id.to_string(), Err(error.msg.clone()))).map_err(DeliveryError::Uncertain)?;
            return Err(DeliveryError::Uncertain(error));
        }
        Ok(())
    })
}

fn command(e: Engine<AcpMapper>, cmd: Cmd) -> Fut<'static, Json> {
    Box::pin(async move {
        match cmd {
            Cmd::Interrupt => e.feed(|m, w| m.interrupt(w))?,
            Cmd::Answer(decision, answer) => {
                let frame = e.with(|m, w| m.answer(decision, &answer, w))?;
                e.send(&frame)?;
            }
            Cmd::SetModel(selection) => {
                let offered = e.with(|m, _| Ok(m.models.as_ref().map(|models| legacy_model_values(models).any(|m| m["modelId"] == selection.model))))?;
                match (offered, &selection.role) {
                    (_, Some(_)) => return Err(unsupported(HARNESS, "model roles")),
                    (None, None) => return set_config_option(&e, "model", &selection.model).await,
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
                    switch_mode(&e, &target).await?;
                }
            }
            Cmd::Models => return e.with(|m, _| {
                if m.models.is_none() && select_option(&m.config_options, "model").is_none() {
                    return Err(unsupported(HARNESS, "listing models"));
                }
                Ok(json!({ "harness": e.harness(), "current": m.model, "models": m.models, "configOptions": m.config_options }))
            }),
            Cmd::SetEffort(effort) => return set_config_option(&e, "thought_level", &effort).await,
            Cmd::Compact(_) => return Err(unsupported(HARNESS, "compact")),
        }
        Ok(Json::Null)
    })
}

fn mcp_servers(config: &SessionConfig, agent: &Json, allow_session_tools: bool) -> Result<Vec<Json>> {
    let pairs = |map: &BTreeMap<String, String>| map.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
    let http = agent["mcpCapabilities"]["http"] == true;
    let mut servers = Vec::new();
    for server in &config.mcp_servers {
        if !allow_session_tools && server.name == "loa" { continue; }
        let entry = match &server.transport {
            McpTransport::Stdio { command, args, env } => json!({ "name": server.name, "command": command, "args": args, "env": pairs(env) }),
            McpTransport::Http { url, headers } if http => json!({ "type": "http", "name": server.name, "url": url, "headers": pairs(headers) }),
            McpTransport::Http { url, headers } if server.name == "loa" => {
                let exe = std::env::current_exe()?;
                let bridge = exe.with_file_name(if cfg!(windows) { "omgui-bridge.exe" } else { "omgui-bridge" });
                let authorization = headers.get("Authorization").ok_or_else(|| Error::new(Errc::InvalidArgument, "loa needs a session token"))?;
                json!({
                    "name": server.name, "command": if bridge.is_file() { bridge } else { exe }, "args": ["mcp-bridge"],
                    "env": [{"name":"OMGUI_LOA_URL","value":url},{"name":"OMGUI_LOA_AUTH","value":authorization}]
                })
            }
            McpTransport::Http { .. } => {
                tracing::warn!(server = %server.name, "the agent doesn't support HTTP MCP servers; starting without it");
                continue;
            }
        };
        servers.push(entry);
    }
    Ok(servers)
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
    let mut blocks = vec![json!({ "type": "text", "text": prompt.model_text() })];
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
mod mcp_tests;

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn option_selection_reports_unknown_and_ambiguous_values() {
        let models = json!({"options":[
            {"value":"a","name":"Gemini Flash"}, {"value":"b","name":"gemini-flash"}, {"value":"c","name":"Gemini Pro"},
        ]});
        let efforts = json!({"options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]});
        for (option, label, wanted, diagnostic) in [
            (&models, "model", "gemini-9", "the agent doesn't offer model gemini-9; available: a (Gemini Flash), b (gemini-flash), c (Gemini Pro)"),
            (&models, "model", "GEMINI flash", "model GEMINI flash is ambiguous, the agent offers a (Gemini Flash), b (gemini-flash)"),
            (&efforts, "effort", "extreme", "the agent doesn't offer effort extreme; available: low (Low), high (High)"),
        ] {
            let error = resolve_choice(option, label, wanted).unwrap_err();
            assert_eq!(error.code, Errc::Protocol);
            assert_eq!(error.msg, diagnostic);
        }
    }
}
