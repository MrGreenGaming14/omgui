//! Tools, MCP servers, remote hosts and the app tools.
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

pub fn view_tab<'a>(_app: &'a App, _id: &str) -> Option<Element<'a, Message>> { None }

/// The sidebar's Tools button.
pub fn open(_app: &mut App) -> Task<Message> { Task::none() }
