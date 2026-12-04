use omgui_harness::kit::rpc::RpcError;
use omgui_harness::omp::OneShot;
use omgui_harness::omp::rpc::{CancellationResult, Command, RpcClient, SessionState, SpawnOptions};
use crate::gates::{Adapters, Ask, ConfigSchema, ContractFailure, ToolSchema, USED_TOOLS};
use omgui_util::error::{Context, Errc, Error, Result, fail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

const GOLDENS: &[(&str, &str)] = &[("basic", include_str!("golden/basic.jsonl")), ("branched", include_str!("golden/branched.jsonl"))];

const QUIET: [&str; 6] = ["--no-context-files", "--no-rules", "--no-skills", "--no-title", "--no-lsp", "--no-extensions"];

const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

pub fn adapters() -> Adapters {
    fn ask<T, F, G>(run: G) -> Ask<T>
    where G: Fn(PathBuf) -> F + Send + Sync + 'static, F: Future<Output = Result<T>> + Send + 'static {
        Arc::new(move |exe| Box::pin(run(exe)))
    }
    Adapters {
        tools: ask(tools),
        session_version: ask(session_version),
        config_keys: ask(config_keys),
        protocol_versions: ask(protocol_versions),
        contract: ask(contract),
        reviewer: Arc::new(|exe: &Path| {
            // Low thinking: `@smol` roles often run at max effort, which takes minutes per chunk of notes.
            let oneshot = OneShot::new(exe, std::env::temp_dir()).with_timeout(Duration::from_secs(180)).with_model("@smol").with_thinking("low");
            let summarize = oneshot.summarize();
            // omp expands `@path` mentions in the prompt, and 18.x aborts on `@local://…`, which omp's own release notes quote;
            // a zero-width space after each `@` keeps the notes literal, and comes out of the quoted entries again.
            Arc::new(move |instructions, notes: String| {
                let reply = summarize(instructions, notes.replace('@', "@\u{200B}"));
                Box::pin(async move { Ok(reply.await?.replace("@\u{200B}", "@")) })
            })
        }),
    }
}

struct Resumed {
    rpc: RpcClient,
    file: PathBuf,
    _dir: TempDir,
}

async fn spawn(executable: &Path, args: &[String], cwd: &Path) -> std::result::Result<RpcClient, RpcError> {
    let mut opts = SpawnOptions::new(executable);
    opts.args = args.iter().map(Into::into).collect();
    opts.cwd = Some(cwd.to_owned());
    opts.ready_timeout = PROBE_TIMEOUT;
    opts.negotiate = false;
    RpcClient::spawn(opts).await.map(|(rpc, _)| rpc)
}

async fn timed<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(PROBE_TIMEOUT, work).await.map_err(|_| Error::new(Errc::Timeout, format!("omp did not answer within {PROBE_TIMEOUT:?}")))?
}

async fn resume(executable: &Path, name: &str, jsonl: &str) -> Result<Resumed> {
    let dir = workdir()?;
    let sessions = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions).with_context(|| format!("creating {}", sessions.display()))?;
    let file = sessions.join(format!("{name}.jsonl"));
    std::fs::write(&file, with_cwd(jsonl, dir.path())?).with_context(|| format!("writing {}", file.display()))?;
    let mut args: Vec<String> = QUIET.map(String::from).into();
    args.extend(["--session-dir".into(), path_arg(&sessions)?, "--resume".into(), path_arg(&file)?]);
    let rpc = spawn(executable, &args, dir.path()).await?;
    Ok(Resumed { rpc, file, _dir: dir })
}

async fn fork(resumed: &Resumed) -> Result<Vec<Value>> {
    resumed.rpc.request::<CancellationResult>(Command::Fork { entry_id: None }).await.context("fork")?;
    let state = resumed.rpc.request::<SessionState>(Command::GetState).await.context("get_state")?;
    let file = state.session_file.ok_or_else(|| protocol("get_state after fork has no sessionFile"))?;
    if Path::new(&file) == resumed.file {
        return fail(Errc::Protocol, "fork did not switch to a new session file");
    }
    parse_lines(&std::fs::read_to_string(&file).with_context(|| format!("reading forked {file}"))?)
}

async fn round_trip(executable: &Path, name: &str, jsonl: &str) -> Result<Vec<ContractFailure>> {
    let expected = entries(jsonl)?;
    let resumed = resume(executable, name, jsonl).await?;
    let data = resumed.rpc.request::<Value>(Command::GetEntries).await.context("get_entries");
    let forked = fork(&resumed).await;
    resumed.rpc.kill();
    let data = data?;
    let all = data.get("entries").and_then(Value::as_array).ok_or_else(|| protocol("get_entries has no entries"))?;
    let leaf = content_leaf(all, data.get("leafId").and_then(Value::as_str));
    let read: Vec<Value> = all.iter().filter(|e| !is_bookkeeping(e)).cloned().collect();
    let forked: Vec<Value> = forked?.into_iter().filter(|e| is_entry(e) && !is_bookkeeping(e)).collect();

    let mut failures = Vec::new();
    let mut fail = |test: &str, diff: Vec<String>| {
        if !diff.is_empty() {
            failures.push(ContractFailure { test: format!("{name}: {test}"), diff: diff.join("\n") });
        }
    };
    fail("read back", diff_entries(&expected, &read));
    let expected_leaf = expected.last().and_then(entry_id);
    if leaf != expected_leaf {
        fail("leaf", vec![format!("- leaf {}", expected_leaf.unwrap_or("none")), format!("+ leaf {}", leaf.unwrap_or("none"))]);
    }
    let required: BTreeSet<&str> = branch(&expected, expected_leaf).into_iter().filter_map(entry_id).collect();
    let carried: BTreeSet<&str> = forked.iter().filter_map(entry_id).collect();
    let expected_fork: Vec<Value> =
        expected.iter().filter(|e| entry_id(e).is_some_and(|id| required.contains(id) || carried.contains(id))).cloned().collect();
    fail("fork round trip", diff_entries(&expected_fork, &forked));
    Ok(failures)
}

async fn tools(executable: PathBuf) -> Result<Vec<ToolSchema>> {
    let dir = workdir()?;
    let mut wanted: Vec<_> = USED_TOOLS.iter().map(|(name, _)| *name).collect();
    while !wanted.is_empty() {
        let args = ["--no-session".to_owned(), "--tools".to_owned(), wanted.join(",")];
        match spawn(&executable, &args, dir.path()).await {
            Ok(rpc) => {
                let state = timed(async { rpc.request::<Value>(Command::GetState).await.map_err(Error::from) }).await;
                rpc.kill();
                return parse_dump_tools(&state?);
            }
            Err(RpcError::Exited { stderr, .. }) => match refused_tool(&stderr) {
                Some(tool) if wanted.iter().any(|&name| name == tool) => wanted.retain(|t| *t != tool),
                _ => return fail(Errc::Rejected, format!("omp refused to start: {stderr}")),
            },
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Vec::new())
}

async fn session_version(executable: PathBuf) -> Result<u32> {
    let (name, jsonl) = GOLDENS[0];
    let forked = timed(async {
        let resumed = resume(&executable, name, jsonl).await?;
        let forked = fork(&resumed).await;
        resumed.rpc.kill();
        forked
    })
    .await?;
    let header = forked.iter().find(|l| l["type"] == "session").ok_or_else(|| protocol("forked session file has no session header"))?;
    let version = header["version"].as_u64().ok_or_else(|| protocol("session header has no version"))?;
    u32::try_from(version).map_err(|_| protocol(format!("session version {version} out of range")))
}

async fn config_keys(executable: PathBuf) -> Result<ConfigSchema> {
    let dir = workdir()?;
    let mut cmd = tokio::process::Command::new(omgui_util::exec::resolve(&executable));
    cmd.args(["config", "list", "--json"]).current_dir(dir.path());
    let stdout = timed(omgui_util::exec::run_checked(cmd)).await.context("config list")?;
    parse_config_list(stdout.as_bytes())
}

async fn protocol_versions(executable: PathBuf) -> Result<Vec<u32>> {
    let dir = workdir()?;
    match spawn(&executable, &["--no-session".to_owned()], dir.path()).await {
        Ok(rpc) => {
            rpc.kill();
            Ok(rpc.ready().offered_versions())
        }
        Err(RpcError::Version { offered, .. }) => Ok(offered),
        Err(e) => Err(e.into()),
    }
}

async fn contract(executable: PathBuf) -> Result<Vec<ContractFailure>> {
    let runs = GOLDENS.iter().map(|(name, jsonl)| timed(round_trip(&executable, name, jsonl)));
    let mut failures = Vec::new();
    for ((name, _), result) in GOLDENS.iter().zip(futures::future::join_all(runs).await) {
        failures.extend(result.context(name)?);
    }
    Ok(failures)
}

fn protocol(msg: impl Into<String>) -> Error { Error::new(Errc::Protocol, msg) }

fn parse_dump_tools(state: &Value) -> Result<Vec<ToolSchema>> {
    let tools = state.get("dumpTools").and_then(Value::as_array).ok_or_else(|| protocol("get_state has no dumpTools"))?;
    let schema = |tool: &Value| {
        let name = tool.get("name").and_then(Value::as_str).ok_or_else(|| protocol("dumpTools entry without a name"))?;
        let input_schema = tool.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object"}));
        Ok(ToolSchema { name: name.to_owned(), input_schema })
    };
    tools.iter().map(schema).collect()
}

fn refused_tool(stderr: &str) -> Option<&str> {
    const MARKERS: [&str; 2] = ["Unknown tool in --tools:", "Built-in tool unavailable in this session:"];
    stderr.lines().find_map(|line| {
        let rest = MARKERS.iter().find_map(|m| line.split_once(m).map(|(_, rest)| rest))?;
        let name = rest.trim().trim_end_matches('.').trim();
        (!name.is_empty() && !name.contains(char::is_whitespace)).then_some(name)
    })
}

fn parse_config_list(stdout: &[u8]) -> Result<ConfigSchema> {
    let map: Map<String, Value> = serde_json::from_slice(stdout).context("config list is not a JSON object")?;
    let open = map.iter().filter(|(_, info)| info["type"] == "record").map(|(key, _)| key.clone()).collect();
    Ok(ConfigSchema { keys: map.into_iter().map(|(key, _)| key).collect(), open, renamed: BTreeMap::new() })
}

fn parse_lines(text: &str) -> Result<Vec<Value>> {
    text.lines().filter(|l| !l.trim().is_empty()).map(|line| serde_json::from_str(line).context("invalid session line")).collect()
}

fn entry_id(entry: &Value) -> Option<&str> {
    entry.get("id")?.as_str()
}

fn is_entry(line: &Value) -> bool {
    line.get("id").is_some() && !matches!(line["type"].as_str(), Some("session" | "title"))
}

/// omp appends `session_activation` (19.x) and `session_exit` (18.22+) custom entries to a session
/// whenever a process opens or closes it (packages/coding-agent/src/session/exit-diagnostics.ts).
/// They carry no conversation content, so contract diffs skip them.
fn is_bookkeeping(entry: &Value) -> bool {
    entry["type"] == "custom" && matches!(entry["customType"].as_str(), Some("session_activation" | "session_exit"))
}

/// The reported leaf, moved back past any bookkeeping entries omp parented onto it.
fn content_leaf<'v>(entries: &'v [Value], leaf: Option<&'v str>) -> Option<&'v str> {
    let path = branch(entries, leaf);
    path.iter().rev().find(|e| !is_bookkeeping(e)).and_then(|e| entry_id(e)).or(if path.is_empty() { leaf } else { None })
}

fn entries(jsonl: &str) -> Result<Vec<Value>> {
    Ok(parse_lines(jsonl)?.into_iter().filter(is_entry).collect())
}

fn with_cwd(jsonl: &str, dir: &Path) -> Result<String> {
    let mut out = String::with_capacity(jsonl.len());
    for mut line in parse_lines(jsonl)? {
        if line["type"] == "session"
            && let Some(header) = line.as_object_mut()
        {
            header.insert("cwd".to_owned(), Value::String(path_arg(dir)?));
        }
        out.push_str(&line.to_string());
        out.push('\n');
    }
    Ok(out)
}

fn branch<'v>(entries: &'v [Value], leaf: Option<&str>) -> Vec<&'v Value> {
    let by_id: BTreeMap<&str, &Value> = entries.iter().filter_map(|e| Some((entry_id(e)?, e))).collect();
    let (mut path, mut seen, mut at) = (Vec::new(), BTreeSet::new(), leaf);
    while let Some(entry) = at.and_then(|id| by_id.get(id)).filter(|_| seen.insert(at)) {
        path.push(*entry);
        at = entry["parentId"].as_str();
    }
    path.reverse();
    path
}

fn diff_entries(expected: &[Value], actual: &[Value]) -> Vec<String> {
    let actual_by_id: BTreeMap<&str, &Value> = actual.iter().filter_map(|e| Some((entry_id(e)?, e))).collect();
    let kind = |e: &Value| e["type"].as_str().unwrap_or("?").to_owned();
    let mut lines = Vec::new();
    for entry in expected {
        let id = entry_id(entry).unwrap_or("?");
        match actual_by_id.get(id) {
            None => lines.push(format!("- entry {id} ({}) missing", kind(entry))),
            Some(found) => subset_diff(entry, found, id, &mut lines),
        }
    }
    let expected_ids: BTreeSet<&str> = expected.iter().filter_map(entry_id).collect();
    let extra = actual.iter().filter_map(|e| Some((entry_id(e)?, e))).filter(|(id, _)| !expected_ids.contains(id));
    lines.extend(extra.map(|(id, e)| format!("+ entry {id} ({}) unexpected", kind(e))));
    lines
}

fn subset_diff(expected: &Value, actual: &Value, path: &str, out: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(want), Value::Object(have)) => {
            for (key, value) in want {
                let at = format!("{path}.{key}");
                match have.get(key) {
                    Some(found) => subset_diff(value, found, &at, out),
                    None => out.push(format!("- {at}: missing (was {})", short(value))),
                }
            }
        }
        (Value::Array(want), Value::Array(have)) if want.len() == have.len() => {
            for (index, (w, h)) in want.iter().zip(have).enumerate() {
                subset_diff(w, h, &format!("{path}[{index}]"), out);
            }
        }
        _ if expected == actual => {}
        _ => out.push(format!("~ {path}: {} -> {}", short(expected), short(actual))),
    }
}

fn short(value: &Value) -> String { omgui_util::text::ellipsize(&value.to_string(), 80) }

fn workdir() -> Result<TempDir> {
    tempfile::Builder::new().prefix("omgui-updater-probe-").tempdir().context("creating a probe directory")
}

fn path_arg(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| Error::new(Errc::InvalidArgument, format!("{} is not UTF-8", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ready_probe_reads_offered_versions_in_and_out_of_range() {
        let dir = tempfile::tempdir().unwrap();
        for (i, versions) in ["[1,2]", "[3]"].into_iter().enumerate() {
            let (exe, seen) = (dir.path().join(format!("omp{i}")), dir.path().join(format!("args{i}")));
            let ready = format!(r#"{{"type":"ready","protocolVersion":1,"supportedProtocolVersions":{versions}}}"#);
            let body = format!("#!/bin/sh\necho \"$@\" > '{}'\necho '{ready}'\nread ignored\n", seen.display().to_string().replace('\\', "/"));
            omgui_util::exec::write_executable(&exe, body).unwrap();
            let offered = protocol_versions(exe).await.unwrap();
            assert_eq!(serde_json::to_string(&offered).unwrap(), versions);
            assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), "--mode rpc --no-session");
        }
    }

    #[test]
    fn diff_allows_added_fields_and_reports_changes() {
        let expected = vec![json!({"id": "a", "type": "message", "message": {"content": [{"text": "hi"}]}})];
        let added = vec![json!({"id": "a", "type": "message", "runtime": {}, "message": {"content": [{"text": "hi", "x": 1}]}})];
        assert!(diff_entries(&expected, &added).is_empty());
        let changed = vec![json!({"id": "a", "type": "message", "message": {"content": [{"text": "bye"}]}}), json!({"id": "b", "type": "custom"})];
        assert_eq!(diff_entries(&expected, &changed), ["~ a.message.content[0].text: \"hi\" -> \"bye\"", "+ entry b (custom) unexpected"]);
        assert_eq!(diff_entries(&expected, &[]), ["- entry a (message) missing"]);
    }

    #[test]
    fn bookkeeping_entries_do_not_move_the_content_leaf() {
        let entries = vec![
            json!({"id": "a", "type": "message", "parentId": null}),
            json!({"id": "b", "type": "custom", "customType": "session_activation", "parentId": "a"}),
            json!({"id": "c", "type": "custom", "customType": "session_exit", "parentId": "b"}),
            json!({"id": "d", "type": "custom", "customType": "other", "parentId": "a"}),
        ];
        assert_eq!(content_leaf(&entries, Some("c")), Some("a"));
        assert_eq!(content_leaf(&entries, Some("d")), Some("d"));
        assert_eq!(content_leaf(&entries, Some("zz")), Some("zz"));
        assert!(!is_bookkeeping(&entries[3]));
    }
}
