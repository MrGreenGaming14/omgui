use std::{collections::BTreeMap, path::{Path, PathBuf}};

use omgui_bus::SessionId;
use omgui_jam::{graph::{ConfigInfo, Graph, LoadError, Loaded}, run::{Control, Run, Status}};

use crate::Application;
use super::{DoneArgs, Op, exec, runner};

impl Application {
    pub fn jam_root(&self, session: &str) -> Option<String> {
        self.try_orchestration(|runtime| super::root_of(runtime, session)).ok().flatten()
    }

    pub fn open_jam(&self, session: &str) -> Result<String, String> {
        self.start_orchestration();
        self.try_orchestration(|runtime| super::open(runtime, session))?
    }

    pub fn jam_operation(&self, caller: &str, operation: Op) -> Result<String, String> {
        self.try_orchestration(|runtime| {
            let config = self.config().load().ok();
            crate::delegation::caller_access(runtime, caller, config.as_ref()).map_err(str::to_owned)?;
            let (result, effects) = super::handle(runtime, caller, operation);
            runtime.launch(effects);
            result
        })?
    }

    pub fn report_jam_outcome(&self, caller: &str, args: DoneArgs) -> Result<String, String> {
        self.jam_operation(caller, Op::Done(args))
    }

    /// Applies a user-reviewed graph and returns its durable run ID.
    pub fn apply_jam_graph(&self, root: &str, run: Option<&str>, source: &str, paused: bool, reviewed: Option<&[String]>) -> Result<String, String> {
        self.start_orchestration();
        self.try_orchestration(|runtime| {
            let (id, effects) = runner::apply_graph(runtime, root, run, source, paused, reviewed)?;
            runtime.launch(effects);
            Ok(id)
        })?
    }

    pub fn start_jam_config(&self, root: &str, graph: &str, args: BTreeMap<String, String>, replace: bool) -> Result<(), String> {
        self.start_orchestration();
        self.try_orchestration(|runtime| {
            let effects = runner::start_config(runtime, root, graph, args, replace)?;
            runtime.launch(effects);
            Ok(())
        })?
    }

    pub fn start_jam_source(&self, root: &str, source: &str, path: Option<&Path>, args: BTreeMap<String, String>, paused: bool, replace: bool) -> Result<(), String> {
        self.start_orchestration();
        self.try_orchestration(|runtime| {
            let effects = runner::start_source(runtime, root, source, path, args, paused, replace)?;
            runtime.launch(effects);
            Ok(())
        })?
    }

    pub fn control_jam(&self, root: &str, run: &str, control: Control) {
        self.start_orchestration();
        self.with_orchestration(|runtime| {
            let result = runner::user_control(runtime, root, run, control);
            if let Some(effects) = runtime.report("Can't control jam run", result) {
                runtime.launch(effects);
            }
        });
    }

    pub fn approve_jam_program(&self, root: &str, run: &str, path: &str, allow: bool, reviewed: Option<&str>) {
        self.with_orchestration(|runtime| {
            let effects = exec::approve(runtime, root, run, path, allow, reviewed);
            runtime.launch(effects);
        });
    }

    pub fn jam_program_status(&self, root: &str, run: &str, path: &str) -> Option<Status> {
        self.try_orchestration(|runtime| exec::status(runtime, root, run, path).cloned()).ok().flatten()
    }

    pub fn set_jam_permissions(&self, root: &str, mode: &str) {
        self.with_orchestration(|runtime| {
            let effects = super::set_permissions(runtime, root, mode);
            runtime.launch(effects);
        });
    }

    pub fn jam_run(&self, root: &str, run: &str) -> Result<Run, String> {
        let services = self.orchestration_services()?;
        let board = services.boards.load(root).map_err(|error| error.to_string())?;
        let entry = board.runs.iter().find(|entry| entry.id == run).ok_or_else(|| format!("No jam run with ID {run:?}."))?;
        services.run_store.load(root, &entry.id).map_err(|error| error.to_string())
    }

    pub fn validate_jam_graph(&self, root: &str, run: &Run, source: &str) -> Vec<LoadError> {
        self.try_orchestration(|runtime| runner::validate_graph(runtime, root, run, source)).unwrap_or_else(|message| {
            vec![LoadError { file: PathBuf::from("session graph"), line: 0, message, node: None, edge: None }]
        })
    }

    pub fn jam_configs(&self, root: &str) -> Result<Vec<ConfigInfo>, String> {
        self.try_orchestration(|runtime| runner::configs(runtime, root))?
    }

    pub fn jam_configs_for(&self, session: &str) -> Result<Vec<ConfigInfo>, String> {
        self.try_orchestration(|runtime| runner::list_for(runtime, session))?
    }

    pub fn preview_jam_config(&self, root: &str, name: &str) -> Result<(Loaded, PathBuf), String> {
        self.try_orchestration(|runtime| runner::preview(runtime, root, name))?
    }

    pub fn save_jam_config(&self, root: &str, name: &str, graph: &Graph, global: bool) -> Result<(), String> {
        self.try_orchestration(|runtime| runner::save_config(runtime, root, name, graph, global))?
    }

    pub fn import_jam_config(&self, root: &str, zip: &Path) -> Result<String, String> {
        self.try_orchestration(|runtime| runner::import_config(runtime, root, zip))?
    }

    pub fn jam_model_roles(&self, root: &str) -> Vec<String> {
        self.try_orchestration(|runtime| runner::configured_model_roles(runtime, root)).unwrap_or_default()
    }

    pub fn release_jam_launch(&self, id: &str, started: bool) {
        self.with_orchestration(|runtime| {
            let effects = runner::launch_settled(runtime, &SessionId::from(id), started);
            runtime.launch(effects);
        });
    }
}
