use std::{collections::BTreeMap, path::{Path, PathBuf}};

use iced::Task;
use omgui_bus::SessionId;
use omgui_jam::{graph::{ConfigInfo, Graph, LoadError, Loaded}, run::{Control, Run}};
use omgui_ui_core::app::{App, Message};

pub fn start_config(app: &mut App, root: &str, name: &str, args: BTreeMap<String, String>, replace: bool) -> Result<Task<Message>, String> {
    app.services.application.start_jam_config(root, name, args, replace).map(|()| Task::none())
}

pub fn start_source(app: &mut App, root: &str, source: &str, path: Option<&Path>, args: BTreeMap<String, String>, paused: bool, replace: bool) -> Result<Task<Message>, String> {
    app.services.application.start_jam_source(root, source, path, args, paused, replace).map(|()| Task::none())
}

pub fn apply_graph(app: &mut App, root: &str, run: Option<&str>, source: &str, paused: bool, reviewed: Option<&[String]>) -> Result<(String, Task<Message>), String> {
    app.services.application.apply_jam_graph(root, run, source, paused, reviewed).map(|id| (id, Task::none()))
}

pub fn user_control(app: &mut App, root: &str, run: &str, control: Control) -> Task<Message> {
    app.services.application.control_jam(root, run, control);
    Task::none()
}

pub fn validate_graph(app: &App, root: &str, run: &Run, source: &str) -> Vec<LoadError> { app.services.application.validate_jam_graph(root, run, source) }
pub fn configs(app: &App, root: &str) -> Result<Vec<ConfigInfo>, String> { app.services.application.jam_configs(root) }
pub fn list_for(app: &App, session: &str) -> Result<Vec<ConfigInfo>, String> { app.services.application.jam_configs_for(session) }
pub fn preview(app: &App, root: &str, name: &str) -> Result<(Loaded, PathBuf), String> { app.services.application.preview_jam_config(root, name) }
pub fn save_config(app: &App, root: &str, name: &str, graph: &Graph, global: bool) -> Result<(), String> { app.services.application.save_jam_config(root, name, graph, global) }
pub fn import_config(app: &App, root: &str, path: &Path) -> Result<String, String> { app.services.application.import_jam_config(root, path) }
pub fn configured_model_roles(app: &App, root: &str) -> Vec<String> { app.services.application.jam_model_roles(root) }

pub fn launch_settled(app: &mut App, id: &SessionId, started: bool) -> Task<Message> {
    app.services.application.release_jam_launch(id.as_str(), started);
    Task::none()
}

pub fn boot(app: &mut App) -> Task<Message> {
    app.services.application.start_orchestration();
    Task::none()
}
