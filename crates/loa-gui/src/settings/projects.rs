//! Projects: pages, activation, digests and the project host tools.
#![allow(unused_imports)]

use std::path::PathBuf;

use iced::widget::Space;
use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Prompt, SessionConfig};
use loa_contracts::tools::ToolSpec;
use loa_core::{NodeId, SessionMode};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::live::{Change, Target};
use crate::shell::PanelTab;
use crate::shell::sidebar::{NodeStatus, UsageMeter};

#[derive(Default)]
pub struct State;

#[derive(Clone, Debug)]
pub enum Msg {}

pub const COMMANDS: &[Command] = &[];

pub fn boot(_app: &mut App) -> Task<Message> { Task::none() }

pub fn update(_app: &mut App, msg: Msg) -> Task<Message> { match msg {} }

pub fn changed(_app: &mut App, _change: &Change) -> Task<Message> { Task::none() }

pub fn contribute(_app: &App, _config: &mut SessionConfig, _target: &Target<'_>) {}

pub fn host_tools(_app: &App, _target: &Target<'_>) -> Vec<ToolSpec> { Vec::new() }

pub fn subscription(_app: &App) -> Subscription<Message> { Subscription::none() }

pub fn view_screen(_app: &App) -> Element<'_, Message> { Space::new().into() }

/// The composer's project chip.
pub fn chip(_app: &App) -> Option<Element<'_, Message>> { None }

/// Project names in sidebar order.
pub fn names(_app: &App) -> Vec<String> { Vec::new() }

/// The project whose page fills the center.
pub fn shown(_app: &App) -> Option<&str> { None }

pub fn open(_app: &mut App, _project: String) -> Task<Message> { Task::none() }

pub fn new(_app: &mut App) -> Task<Message> { Task::none() }

pub fn new_chat_in(_app: &mut App, _project: String) -> Task<Message> { Task::none() }

pub fn ask_delete(_app: &mut App, _project: String) -> Task<Message> { Task::none() }

/// Moves session `id` to `project` (`None`: no project).
pub fn move_session(_app: &mut App, _id: String, _project: Option<String>) -> Task<Message> { Task::none() }
