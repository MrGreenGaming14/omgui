use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;

use futures::FutureExt;
use omgui_mcp::bridge::{OmpBridgeConfig, SERVER_NAME};
use omgui_tools_api::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use omgui_harness_omp::rpc::{Command, Event, Events, Incoming, PromptAck, RpcClient, SessionState, SpawnOptions};
use omgui_util_api::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;
use omgui_mcp::{CancellationToken, ToolServer};
use omgui_task::detached;
use omgui_mcp::bridge::provider::{ScriptedProvider, call_prompt};

const MUTATING_TOOLS: &[&str] = &["edit", "ast_edit", "debug", "write", "bash"];
const INSTRUCTIONS: &str = "omp's own tools. `edit` takes hashline patches: read a file with this \
server's `read` first and copy the `[path#TAG]` header it returns.";
const PROVIDER_ID: &str = "omgui-omp-bridge";
const MODEL_ID: &str = "scripted";
const TOKEN_ENV: &str = "OMGUI_OMP_BRIDGE_TOKEN";
const INHERITED_SESSION_ENV: &[&str] = &["PI_SESSION_FILE", "PI_SESSION_ID", "PI_TOOL_CALL_ID", "PI_TERMINAL_OWNER_PID"];
const HISTORY_BUDGET_BYTES: usize = 8 << 20;
const USAGE: &str = "usage: omgui-bridge omp-bridge --state-dir DIR [--cwd DIR] [--omp PATH] [--tools a,b,...] [--config FILE]...";

struct Dumped {
    name: String,
    description: String,
    schema: Value,
}

fn rpc_failed(e: impl std::fmt::Display) -> Error {
    omgui_util_api::error::err(Errc::Protocol, format!("omp: {e}"))
}

pub struct OmpExecutor {
    session: Arc<Mutex<Session>>,
    tools: Vec<Dumped>,
    _provider: ScriptedProvider,
}

struct Session {
    rpc: RpcClient,
    events: Events,
    calls: u64,
    history_bytes: usize,
}

impl OmpExecutor {
    pub async fn start(config: &OmpBridgeConfig) -> Result<Arc<Self>> {
        let (session, provider, dumped) = launch(config, Some(&config.tools)).await?;
        let tools = select_tools(dumped, &config.tools)?;
        Ok(Arc::new(Self { session: Arc::new(Mutex::new(session)), tools, _provider: provider }))
    }

    pub fn tools(self: &Arc<Self>) -> Vec<ToolSpec> {
        let spec = |tool: &Dumped| {
            let (executor, name) = (self.clone(), tool.name.clone());
            ToolSpec {
                name: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.schema.clone(),
                read_only: false,
                destructive: MUTATING_TOOLS.contains(&tool.name.as_str()),
                run: Arc::new(move |_: CallCtx, args: Value| {
                    let (executor, name) = (executor.clone(), name.clone());
                    async move {
                        let Value::Object(args) = args else { return fail(Errc::InvalidArgument, "arguments must be a JSON object") };
                        executor.call(&name, args).await
                    }
                    .boxed()
                }),
            }
        };
        self.tools.iter().map(spec).collect()
    }

    async fn call(&self, name: &str, arguments: Map<String, Value>) -> Result<ToolOutput> {
        let mut session = self.session.clone().lock_owned().await;
        let name = name.to_owned();
        detached(move |cancel| async move { session.run(&name, arguments, cancel).await }).await
    }
}

pub async fn list_omp_tools(config: &OmpBridgeConfig) -> Result<Vec<(String, String)>> {
    let (_, _, dumped) = launch(config, None).await?;
    let names: Vec<String> = dumped.iter().filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect();
    Ok(select_tools(dumped, &names)?.into_iter().map(|tool| (tool.name, tool.description)).collect())
}

pub async fn run_cli(args: impl Iterator<Item = String>) -> ExitCode {
    let config = match OmpBridgeConfig::parse(args) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let served = match OmpExecutor::start(&config).await {
        Ok(executor) => ToolServer::new(executor.tools(), SERVER_NAME).with_instructions(INSTRUCTIONS).serve_stdio().await,
        Err(error) => Err(error),
    };
    served.map_or_else(|error| { eprintln!("omgui-bridge omp-bridge: {error}"); ExitCode::FAILURE }, |()| ExitCode::SUCCESS)
}

async fn launch(config: &OmpBridgeConfig, tools: Option<&[String]>) -> Result<(Session, ScriptedProvider, Vec<Value>)> {
    let token = omgui_id::random_hex(16);
    let provider = ScriptedProvider::start(&token).await?;
    let agent_dir = config.state_dir.join("agent");
    tokio::fs::create_dir_all(&agent_dir).await?;
    let model = json!({"id": MODEL_ID, "name": "omp tools bridge (no model)", "reasoning": false, "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "contextWindow": 1_000_000, "maxTokens": 4096});
    let models = json!({"providers": {PROVIDER_ID: {"baseUrl": provider.base_url(), "apiKey": TOKEN_ENV, "api": "openai-completions", "models": [model]}}});
    tokio::fs::write(agent_dir.join("models.yml"), models.to_string()).await?;
    let overlay = config.state_dir.join("bridge-config.yml");
    tokio::fs::write(&overlay, json!({"astGrep": {"enabled": true}, "tools": {"xdev": false}}).to_string()).await?;

    let mut options = SpawnOptions::new(&config.program);
    options.no_ui = true;
    let flags = ["--no-session", "--no-extensions", "--no-skills", "--no-rules", "--no-context-files", "--no-title", "--offline", "--auto-approve"];
    options.args = flags.iter().map(OsString::from).collect();
    options.args.extend(["--model".into(), format!("{PROVIDER_ID}/{MODEL_ID}").into(), "--config".into(), overlay.into()]);
    for extra in &config.config_overlays {
        options.args.extend(["--config".into(), extra.into()]);
    }
    if let Some(tools) = tools {
        options.args.extend(["--tools".into(), tools.join(",").into()]);
    }
    options.cwd = Some(config.cwd.clone());
    options.env = vec![("PI_CODING_AGENT_DIR".into(), agent_dir.into()), (TOKEN_ENV.into(), token.into())];
    options.env.extend(config.env.iter().cloned());
    options.env_remove = INHERITED_SESSION_ENV.iter().map(OsString::from).collect();
    let (rpc, events) = RpcClient::spawn(options).await.map_err(rpc_failed)?;
    let mut state: SessionState = rpc.request(Command::GetState).await.map_err(rpc_failed)?;
    let Some(Value::Array(dumped)) = state.extra.remove("dumpTools") else { return fail(Errc::Protocol, "omp: get_state has no dumpTools") };
    Ok((Session { rpc, events, calls: 0, history_bytes: 0 }, provider, dumped))
}

impl Session {
    async fn run(&mut self, name: &str, arguments: Map<String, Value>, cancel: CancellationToken) -> Result<ToolOutput> {
        if self.history_bytes > HISTORY_BUDGET_BYTES {
            self.rpc.request::<Value>(Command::NewSession).await.map_err(rpc_failed)?;
            self.history_bytes = 0;
        }
        self.calls += 1;
        let (call_id, id) = (format!("omgui-omp-bridge-call-{}", self.calls), self.rpc.reserve_id());
        let (rpc, message, prompt_id) = (self.rpc.clone(), call_prompt(&call_id, name, arguments), id.clone());
        let mut ack = tokio::spawn(async move { rpc.request_as::<PromptAck>(prompt_id, Command::Prompt { message, images: Vec::new(), streaming_behavior: None }).await });
        let (mut acked, mut aborted, mut output, mut rejection) = (false, false, None, None);
        let not_run = |reason: String| omgui_util_api::error::err(Errc::Rejected, format!("omp ended the turn without running `{name}`: {reason}"));
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled(), if !aborted => {
                    aborted = true;
                    self.rpc.request::<Value>(Command::Abort).await.map_err(rpc_failed)?;
                }
                joined = &mut ack, if !acked => {
                    acked = true;
                    match joined.map_err(omgui_task::join_error)? {
                        Err(e) => rejection = Some(rpc_failed(e)),
                        Ok(PromptAck { agent_invoked: Some(false) }) => {
                            return output.ok_or_else(|| not_run("omp handled the prompt without an agent turn".into()));
                        }
                        Ok(_) => {}
                    }
                }
                incoming = self.events.recv() => match incoming {
                    Some(Incoming::Event(Event::ToolExecutionEnd { tool_call_id, result, is_error, .. })) if tool_call_id == call_id => {
                        let out = tool_output(result.as_ref(), is_error);
                        self.history_bytes += out.blocks.iter().map(|b| match b { OutputBlock::Text(t) => t.len(), OutputBlock::Image { data, .. } => data.len() }).sum::<usize>();
                        output = Some(out);
                    }
                    Some(Incoming::Event(Event::PromptResult { id: Some(done), status, error, .. })) if done == id => {
                        if aborted {
                            return fail(Errc::Cancelled, "tool call cancelled");
                        }
                        let status = format!("turn {}", format!("{status:?}").to_lowercase());
                        let reason = error.map_or_else(|| status.clone(), |e| format!("{status}: {}", e.message));
                        return output.ok_or_else(|| rejection.unwrap_or_else(|| not_run(reason)));
                    }
                    Some(Incoming::Exited { stderr, .. }) => return fail(Errc::Closed, format!("omp exited: {stderr}")),
                    None => return fail(Errc::Closed, "omp exited"),
                    _ => {}
                },
            }
        }
    }
}

fn select_tools(dumped: Vec<Value>, wanted: &[String]) -> Result<Vec<Dumped>> {
    let failed = |message: String| omgui_util_api::error::err(Errc::NotFound, message);
    let pick = |name: &String| {
        let tool = dumped.iter().find(|tool| tool["name"] == name.as_str()).ok_or_else(|| failed(format!("omp has no tool `{name}`")))?;
        let schema = tool.get("parameters").filter(|p| p.is_object()).ok_or_else(|| failed(format!("omp reported no schema for `{name}`")))?;
        Ok(Dumped { name: name.clone(), description: tool["description"].as_str().unwrap_or_default().to_owned(), schema: schema.clone() })
    };
    wanted.iter().map(pick).collect()
}

fn tool_output(result: Option<&Value>, is_error: bool) -> ToolOutput {
    let blocks = result.and_then(|r| r["content"].as_array()).map(Vec::as_slice).unwrap_or_default();
    let blocks = blocks.iter().map(|block| {
        let image = (block["type"] == "image").then(|| omgui_mcp::image(block["data"].as_str()?, block["mimeType"].as_str()?)).flatten();
        image.unwrap_or_else(|| OutputBlock::Text(block["text"].as_str().map_or_else(|| block.to_string(), str::to_owned)))
    });
    ToolOutput { blocks: blocks.collect(), is_error }
}

#[cfg(test)]
mod tests;
