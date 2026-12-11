use omgui_jam::{USER, run::Control};
use serde::Deserialize;

use crate::Application;
use super::{incident_action, runner, snapshot::session_board_root};

/// Desktop actions use the human board principal, never an agent tool caller.
#[derive(Debug, Deserialize)]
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
    Resolve { run: String, incident: u32, action: String, outcome: Option<String> },
}

impl Application {
    /// Apply an action to the Jam containing this live or archived session.
    /// Neither the board root nor a graph definition can be supplied in the action.
    pub fn session_jam_action(&self, session: &str, action: JamAction) -> Result<(), String> {
        // Moving a card is a presentation edit, not a request to restore or launch work.
        if !matches!(action, JamAction::Place { .. } | JamAction::ResetLayout { .. }) {
            self.start_orchestration();
        }
        self.try_orchestration(|runtime| {
            let root = session_board_root(runtime, session)?.ok_or("No local session with that ID.")?;
            let boards = &runtime.services.boards;
            let run_store = &runtime.services.run_store;
            let error = |error: omgui_util::error::Error| error.to_string();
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
                JamAction::Resolve { run, incident, action, outcome } => {
                    runner::resolve_incident(runtime, &root, &run, incident, incident_action(&action, outcome)?, USER)?
                }
            };
            runtime.launch(effects);
            Ok(())
        })?
    }
}
