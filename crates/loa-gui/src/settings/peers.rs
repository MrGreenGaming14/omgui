//! Peers, grants and remote sessions.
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

pub fn subscription(_app: &App) -> Subscription<Message> { Subscription::none() }

pub fn view_tab<'a>(_app: &'a App, _id: &str) -> Option<Element<'a, Message>> { None }

pub fn view_screen(_app: &App) -> Element<'_, Message> { Space::new().into() }

/// The machines the sidebar lists; call `shell::sidebar::reorder` when they change.
pub fn nodes(_app: &App) -> Vec<NodeStatus> { Vec::new() }

/// Whether a sidebar session id is a peer's.
pub fn is_remote(id: &str) -> bool { id.starts_with("peer:") }

pub fn open_recent(_app: &mut App, _id: String) -> Task<Message> { Task::none() }

pub fn open(_app: &mut App) -> Task<Message> { Task::none() }

/// Settings › Peers opened.
pub fn refresh(_app: &mut App) -> Task<Message> { Task::none() }
