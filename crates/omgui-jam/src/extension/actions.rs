use crate::{USER, run::Control};

use super::Runtime;
use serde::Deserialize;
use serde_json::{Value, json};
use super::{exec, incident_action, runner, snapshot::{review_token, session_board_root}};

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JamAction {
    Post { channel: String, title: String, body: String },
    Reply { post: String, body: String },
    Read { ids: Vec<String> },
    Channel { name: String, members: Vec<String> },
    Place { run: String, node: String, position: [f32; 2] },
    #[serde(rename = "resetLayout")]
    ResetLayout { run: String },
    Pause { run: String },
    Resume { run: String },
    Cancel { run: String },
    Rerun { run: String },
    Review { run: String, path: String, token: String, allow: bool },
    Resolve { run: String, incident: u32, action: String, outcome: Option<String> },
}

pub(super) fn handle(app: &mut Runtime, action: &str, mut payload: Value, gesture: bool) -> omgui_ext_api::RpcResult {
    let session = payload["session"].as_str().ok_or("missing session")?.to_owned();
    let known = payload["known"].as_str();
    match action {
        "snapshot" => Ok(json!(app.session_jam_snapshot_since(&session, known, payload["detail"].as_str())?)),
        "reviews" => Ok(json!(app.session_jam_reviews_since(&session, known)?)),
        "status" => Ok(super::exec::status(app, &session)),
        "jamLibrary" if gesture => {
            let request = payload["request"].take();
            let root = app.ancestors(&session)?.pop().ok_or("No session.")?;
            let required = |name: &str| request[name].as_str().ok_or_else(|| format!("Missing {name}"));
            match request["kind"].as_str() {
                Some("catalog") => runner::catalog(app, &root),
                Some("preview") => Ok(json!(runner::preview(app, &root, required("name")?)?)),
                Some("import") => Ok(json!(runner::import_config(app, &root, std::path::Path::new(required("zip")?))?)),
                Some("saveRun") => {
                    let run = app.services.run_store.load(&root, required("run")?).map_err(|e| e.to_string())?;
                    runner::save_config(app, &root, required("name")?, run.loaded.top(), request["global"] == true)?;
                    Ok(Value::Null)
                }
                Some("validate") => {
                    let run = app.services.run_store.load(&root, required("run")?).map_err(|e| e.to_string())?;
                    let errors = runner::validate_graph(app, &root, &run, required("source")?);
                    Ok(Value::Array(errors.into_iter().map(|e| json!({"file":e.file,"line":e.line,"message":e.message,"node":e.node,"edge":e.edge})).collect()))
                }
                Some("apply") => {
                    let (id, effects) = runner::apply_graph(app, &root, request["run"].as_str(), required("source")?, request["paused"] == true, Some(&[]))?;
                    app.launch(effects);
                    Ok(json!(id))
                }
                Some("permissions") => {
                    let mode = required("mode")?;
                    if !matches!(mode, "ask" | "tools" | "full") { return Err("invalid permissions".into()); }
                    let effects = super::set_permissions(app, &root, mode);
                    runner::policy(app, &root)?;
                    app.launch(effects);
                    Ok(Value::Null)
                }
                _ => super::library::handle(app, &session, request),
            }
        }
        "open" => Ok(json!(super::open(app, &session)?)),
        "jamReview" | "action" => {
            let action = serde_json::from_value(payload["action"].take()).map_err(|e| e.to_string())?;
            if matches!(action, JamAction::Review { .. }) && !gesture { return Err("gesture required".into()); }
            apply(app, &session, action)?;
            Ok(Value::Null)
        }
        _ => Err("unknown or ungated action".into()),
    }
}

fn apply(runtime: &mut Runtime, session: &str, action: JamAction) -> Result<(), String> {
    let root = session_board_root(runtime, session)?.ok_or("No local session with that ID.")?;
    let boards = &runtime.services.boards;
    let run_store = &runtime.services.run_store;
    let error = |error: omgui_util_api::error::Error| error.to_string();
    let effects = match action {
        JamAction::Post { channel, title, body } => {
            return boards.post(&root, USER, Some(&channel), &title, &body).map(drop).map_err(error);
        }
        JamAction::Reply { post, body } => {
            return boards.reply(&root, USER, &post, &body).map(drop).map_err(error);
        }
        JamAction::Read { ids } => {
            let board = boards.load(&root).map_err(error)?;
            for id in &ids {
                if !board.post(id).is_some_and(|post| board.can_see(USER, &post.channel)) {
                    return Err(format!("No visible jam post or reply with ID {id:?}."));
                }
            }
            return boards.mark_read(&root, USER, &ids).map_err(error);
        }
        JamAction::Channel { name, members } => {
            let board = boards.load(&root).map_err(error)?;
            if board.channels.iter().any(|channel| channel.name == name) {
                return Err(format!("Channel name {name:?} is already in use."));
            }
            return boards.channel(&root, USER, &name, &members).map(drop).map_err(error);
        }
        JamAction::Place { run, node, position } => {
            if node.is_empty() || node.len() > 16384 || !position.iter().all(|axis| axis.is_finite()) {
                return Err("Invalid Jam node position.".into());
            }
            if !boards.load(&root).map_err(error)?.runs.iter().any(|entry| entry.id == run) {
                return Err("Jam run not found.".into());
            }
            let layout = run_store.layout(&root, &run).map_err(error)?;
            let mut positions: std::collections::BTreeMap<String, [f32; 2]> =
                serde_json::from_str(layout.as_deref().unwrap_or("{}")).map_err(|e| format!("Read Jam layout: {e}"))?;
            positions.insert(node, position);
            let layout = serde_json::to_string(&positions).map_err(|e| e.to_string())?;
            return run_store.save_layout(&root, &run, &layout).map_err(error);
        }
        JamAction::ResetLayout { run } => {
            if !boards.load(&root).map_err(error)?.runs.iter().any(|entry| entry.id == run) {
                return Err("Jam run not found.".into());
            }
            return run_store.save_layout(&root, &run, "{}").map_err(error);
        }
        JamAction::Pause { run } => runner::user_control(runtime, &root, &run, Control::Pause)?,
        JamAction::Resume { run } => runner::user_control(runtime, &root, &run, Control::Resume)?,
        JamAction::Cancel { run } => runner::user_control(runtime, &root, &run, Control::Cancel)?,
        JamAction::Rerun { run } => runner::user_rerun(runtime, &root, &run)?,
        JamAction::Review { run, path, token, allow } => {
            let key = (root, run);
            let stale = "This program has changed or is no longer awaiting review.";
            let current = runner::run(runtime, &key).ok_or(stale)?;
            let node = current.nodes.iter().find(|node| node.path == path && node.state == crate::run::NodeState::Held)
                .ok_or(stale)?;
            if review_token(&key.0, current, node).as_deref() != Some(&token) { return Err(stale.into()); }
            let reviewed = node.pending.as_ref().and_then(|pending| pending.reviewed_key()).map(str::to_owned);
            let effects = exec::approve(runtime, &key.0, &key.1, &path, allow, reviewed.as_deref());
            runtime.launch(effects);
            if runner::run(runtime, &key).is_some_and(|run| run.held_exec(&path).is_some()) {
                return Err("Program is still held. Review the current command and working directory.".into());
            }
            return Ok(());
        }
        JamAction::Resolve { run, incident, action, outcome } => {
            runner::resolve_incident(runtime, &root, &run, incident, incident_action(&action, outcome)?, USER)?
        }
    };
    runtime.launch(effects);
    Ok(())
}
