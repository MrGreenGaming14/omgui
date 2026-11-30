//! Decision cards, the unattended policy and the decisions screen.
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

pub fn view_screen(_app: &App) -> Element<'_, Message> { Space::new().into() }

pub fn card<'a>(_app: &'a App, _session: &SessionId, _node: NodeId) -> Element<'a, Message> { iced::widget::text("Decision no longer available").into() }

/// Whether the active session has a focused decision card (Esc dismisses it first).
pub fn focused(_app: &App) -> bool { false }

pub fn dismiss(_app: &mut App) -> Task<Message> { Task::none() }

pub fn theme_changed(_app: &mut App) {}
