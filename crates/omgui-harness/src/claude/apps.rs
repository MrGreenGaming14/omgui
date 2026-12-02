use crate::claude::driver::HOST_SERVER;
use crate::kit::rpc::Writer;
use crate::claude::driver::{ClaudeControl, PRIVATE_REQUEST};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use omgui_contracts::harness::McpApp;
use omgui_core::NodeId;
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Value, json};
use std::time::Duration;

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HTML: usize = 5 * 1024 * 1024;
const MAX_DATA: usize = 1024 * 1024;
const MCP_APP_MIME: &str = "text/html;profile=mcp-app";

#[derive(Clone, Copy, Default)]
pub(super) struct Capabilities {
    pub capture: bool,
    pub direct_call: bool,
}

impl Capabilities {
    pub fn add(&mut self, capabilities: &Value) {
        let has = |name| capabilities.as_array().is_some_and(|caps| caps.iter().any(|cap| cap == name));
        self.capture |= has("mcp_tool_ui_meta_v1") && has("mcp_read_resource_v1");
        self.direct_call |= has("mcp_call_result_not_for_model_v1");
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Candidate {
    pub result: NodeId,
    pub tool: String,
    pub input: Value,
    pub output: Value,
}

pub(super) fn strip_reference(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.remove("t3McpApp");
            for field in fields.values_mut() { strip_reference(field); }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_reference),
        _ => {}
    }
}

pub(super) fn tool_output(value: &Value) -> Value {
    let content = if value.is_object() { &value["content"] } else { value };
    let mut result = match content {
        Value::String(text) => json!({"content": [{"type": "text", "text": text}]}),
        Value::Array(_) => json!({"content": content}),
        _ => json!({"content": []}),
    };
    for key in ["structuredContent", "isError", "_meta"] {
        if let Some(field) = value.get(key) { result[key] = field.clone(); }
    }
    strip_reference(&mut result);
    result
}

async fn request(writer: &Writer<ClaudeControl>, subtype: &str, request: Value, message: &str) -> Result<Value> {
    let id = Value::from(format!("{PRIVATE_REQUEST}app_{}", uuid::Uuid::new_v4()));
    writer.request_as(id, subtype, request).await.map_err(|err| Error::new(Error::from(err).code, message))
}

async fn servers(writer: &Writer<ClaudeControl>) -> Result<Vec<Value>> {
    let mut status = request(writer, "mcp_status", json!({"liveReply": true}), "Claude could not list the app's MCP tools").await?;
    if let Value::Array(servers) = status["mcpServers"].take() {
        Ok(servers)
    } else {
        fail(Errc::Protocol, "Claude returned invalid MCP server status")
    }
}

fn name_part(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect()
}

fn prefix(server: &str) -> String {
    let normalized = name_part(server);
    let normalized = if server.starts_with("claude.ai ") {
        normalized.split('_').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_")
    } else {
        normalized
    };
    format!("mcp__{normalized}__")
}

fn unambiguous(servers: &[Value], server: &str) -> bool {
    let target = prefix(server);
    servers.iter().filter_map(|row| row["name"].as_str()).filter(|name| *name != server).all(|name| {
        let other = prefix(name);
        !target.starts_with(&other) && !other.starts_with(&target)
    })
}

fn connected(servers: &[Value]) -> impl Iterator<Item = (&str, &[Value])> {
    servers.iter().filter(|row| row["status"] == "connected").filter_map(|row| {
        let server = row["name"].as_str()?;
        (server != HOST_SERVER).then_some((server, row["tools"].as_array()?.as_slice()))
    })
}

fn find_tool<'a>(servers: &'a [Value], full_name: &str) -> Option<(&'a str, &'a Value)> {
    let mut matches = connected(servers).flat_map(|(server, tools)| {
        let prefix = prefix(server);
        tools.iter().filter_map(move |tool| {
            (format!("{prefix}{}", name_part(tool["name"].as_str()?)) == full_name).then_some((server, tool))
        })
    });
    let (server, tool) = matches.next()?;
    (matches.next().is_none() && unambiguous(servers, server)).then_some((server, tool))
}

fn resource_uri(tool: &Value) -> Option<&str> {
    let meta = &tool["_meta"];
    let uri = meta["ui"]["resourceUri"].as_str().or_else(|| meta["ui/resourceUri"].as_str())?;
    (uri.starts_with("ui://") && uri.len() <= 4096).then_some(uri)
}

fn app_callable(tool: &Value) -> bool {
    match &tool["_meta"]["ui"]["visibility"] {
        Value::Null => true,
        Value::Array(scopes) => scopes.iter().any(|scope| scope == "app"),
        _ => false,
    }
}

fn html(contents: &Value, uri: &str) -> Option<String> {
    let mut matches = contents.as_array()?.iter().filter(|entry| {
        entry["uri"] == uri && entry["mimeType"] == MCP_APP_MIME
    });
    let entry = matches.next()?;
    if matches.next().is_some() { return None }
    let text = match (entry["text"].as_str(), entry["blob"].as_str()) {
        (Some(text), None) if text.len() <= MAX_HTML => text.to_owned(),
        (None, Some(blob)) if blob.len() <= MAX_HTML.div_ceil(3) * 4 => String::from_utf8(STANDARD.decode(blob).ok()?).ok()?,
        _ => return None,
    };
    (!text.is_empty() && text.len() <= MAX_HTML).then_some(text)
}

pub(super) async fn capture(writer: &Writer<ClaudeControl>, candidate: Candidate) -> Option<McpApp> {
    tokio::time::timeout(CAPTURE_TIMEOUT, async {
        let servers = servers(writer).await.ok()?;
        let (server, tool) = find_tool(&servers, &candidate.tool)?;
        let uri = resource_uri(tool)?;
        let resource = request(writer, "mcp_read_resource", json!({"serverName": server, "uri": uri}), "Claude could not read the MCP app").await.ok()?;
        let html = html(&resource["contents"], uri)?;
        let within_limit = |v: Value| if serde_json::to_vec(&v).is_ok_and(|bytes| bytes.len() <= MAX_DATA) { v } else { Value::Null };
        Some(McpApp { result: candidate.result, server: server.to_owned(), tool: tool["name"].as_str()?.to_owned(), uri: uri.to_owned(), html,
            input: within_limit(candidate.input), output: within_limit(candidate.output) })
    }).await.ok().flatten()
}

fn mcp_rule(rule: &str) -> bool {
    // Claude also checks aliases that the live status API does not report.
    let name = rule.trim_start().split(['(', ',', ' ']).next().unwrap_or_default();
    name.starts_with("mcp__") || name.contains('*') || name.starts_with("MCP")
}

fn no_deny_rule(state: &Value) -> bool {
    if !state["errors"].is_null() && !state["errors"].as_array().is_some_and(Vec::is_empty) {
        return false;
    }
    state["rules"].as_array().is_some_and(|rules| rules.iter().all(|rule| {
        match (rule["behavior"].as_str(), rule["rule"].as_str(), &rule["notInEffect"]) {
            (Some("allow" | "ask"), Some(_), Value::Null | Value::Bool(_)) => true,
            (Some("deny"), Some(name), Value::Null | Value::Bool(_)) => rule["notInEffect"] == true || !mcp_rule(name),
            _ => false,
        }
    }))
}

pub(super) async fn call(writer: &Writer<ClaudeControl>, app: &McpApp, tool: &str, arguments: Value, disabled: &[String]) -> Result<Value> {
    if !arguments.is_object() || serde_json::to_vec(&arguments).is_ok_and(|bytes| bytes.len() > MAX_DATA) {
        return fail(Errc::InvalidArgument, "MCP app tool arguments must be a JSON object of at most 1 MiB");
    }
    if disabled.iter().any(|rule| mcp_rule(rule.trim_start())) {
        return fail(Errc::Rejected, "A disabled tool rule may cover this MCP tool");
    }
    let work = async {
        let servers = servers(writer).await?;
        let full_name = format!("{}{}", prefix(&app.server), name_part(tool));
        if !find_tool(&servers, &full_name).is_some_and(|(server, row)| server == app.server && row["name"] == tool && app_callable(row)) {
            return fail(Errc::Rejected, "The tool is unavailable to this MCP app");
        }
        let rules = request(writer, "list_permission_rules", json!({}), "Claude could not read its permission rules").await?;
        if !no_deny_rule(&rules["state"]) {
            return fail(Errc::Rejected, "A Claude deny rule may cover this MCP tool or the rules could not be read");
        }
        let result = request(writer, "mcp_call", json!({"tool": full_name, "arguments": arguments, "result_not_for_model": true}), "Claude could not run the MCP app tool").await?;
        if !result["content"].is_array() {
            return fail(Errc::Protocol, "Claude returned an invalid MCP app tool result");
        }
        let result = tool_output(&result);
        if serde_json::to_vec(&result).is_ok_and(|bytes| bytes.len() > MAX_DATA) {
            return fail(Errc::Protocol, "The MCP app tool result exceeds 1 MiB");
        }
        Ok(result)
    };
    tokio::time::timeout(CALL_TIMEOUT, work).await.map_err(|_| Error::new(Errc::Timeout, "The MCP app tool did not reply in time"))?
}
