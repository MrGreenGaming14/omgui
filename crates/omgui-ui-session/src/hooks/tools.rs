//! The tools the app hosts and the remote service, owned by the tools, surfaces and sandbox features.

use std::sync::Arc;

use iced::Task;
use omgui_contracts_base::tools::ToolSpec;
use omgui_remote::RemoteService;

use omgui_ui_core::app::{App, Message};
use crate::tool_info::ToolInfo;

pub struct Tools {
    /// The remote hosts the tools feature knows.
    pub hosts: fn(&App) -> Vec<String>,
    /// The surface tools the app hosts, listed among the built-in tools.
    pub surface_specs: fn(&App) -> Vec<ToolSpec>,
    /// The sandbox's worker tool, listed among the built-in tools.
    pub sandbox: fn(&App) -> ToolInfo,
    /// The remote service remote shells connect through.
    pub remote_service: fn(&App) -> Arc<RemoteService>,
    pub omp_tool_names: fn(&App) -> Option<Result<Vec<String>, String>>,
    pub relist_omp_tools: fn(&mut App) -> Task<Message>,
}

pub fn tools(app: &App) -> &'static Tools { super::capability(app) }
