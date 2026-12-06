use omgui_jam::{folder, graph::Graph};

use super::{App, effective_settings};

pub fn save_config(app: &App, root: &str, name: &str, graph: &Graph, global: bool) -> Result<(), String> {
    let dir = if global {
        app.services.dirs.jams.clone()
    } else {
        let board = app.services.boards.load(root).map_err(|e| e.to_string())?;
        effective_settings(app, root, &board)?.project_graph_dir().ok_or("The jam's root session has no working directory.")?
    };
    folder::save_as(graph, &dir, name)
}
