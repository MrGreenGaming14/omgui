//! The updater.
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

pub fn subscription(_app: &App) -> Subscription<Message> { Subscription::none() }

pub fn view_screen(_app: &App) -> Element<'_, Message> { Space::new().into() }

/// Updates waiting, for the sidebar footer.
pub fn count(_app: &App) -> usize { 0 }

pub fn open(_app: &mut App) -> Task<Message> { Task::none() }

pub fn before_send(_app: &mut App, _session: &SessionId, _prompt: &mut Prompt) {}
