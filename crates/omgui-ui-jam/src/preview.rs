//! A saved jam config shown before it runs: arrange its nodes and describe them, then run it.

use std::path::PathBuf;

use omgui_jam::{graph, run::Run};
use omgui_ui_core::app::App;
use omgui_ui_session::hooks;

use super::{canvas::Positions, current_mut, runs::RunUi};

pub(crate) struct Preview {
    pub name: String,
    /// The config file; descriptions are written here, positions next to it.
    pub file: PathBuf,
    pub run: Run,
    pub ui: RunUi,
}

/// Show `name` in the jam's graph view without running it.
pub(crate) fn open(app: &mut App, root: &str, name: &str) -> Result<(), String> {
    let (loaded, file) = (hooks::jam(app).preview)(app, root, name)?;
    let run = Run::new("preview", loaded, 1);
    let positions = std::fs::read_to_string(graph::layout_path(&file)).ok()
        .and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
    let ui = RunUi::preview(&run, positions);
    let jam = current_mut(app).ok_or("No jam is open.")?;
    jam.history = None;
    jam.preview = Some(Preview { name: name.to_owned(), file, run, ui });
    Ok(())
}

impl Preview {
    /// Write a node's description to the config and show it.
    pub(crate) fn describe(&mut self, node: &str, text: &str) -> Result<(), String> {
        graph::set_description(&self.file, node, text)?;
        let root = self.run.loaded.root.clone();
        if let Some(node) = self.run.loaded.graphs.get_mut(&root).and_then(|graph| graph.nodes.iter_mut().find(|n| n.id == node)) {
            node.description = Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        }
        Ok(())
    }
}

pub(crate) fn save_positions(path: &std::path::Path, positions: &Positions) -> Result<(), String> {
    let json = serde_json::to_string_pretty(positions).map_err(|error| error.to_string())?;
    std::fs::write(path, json).map_err(|error| format!("{}: {error}", path.display()))
}
