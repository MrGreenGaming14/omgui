//! Models, effort, sign-in and model settings.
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

pub fn model_chip(_app: &App) -> Option<Element<'_, Message>> { None }

pub fn effort_chip(_app: &App) -> Option<Element<'_, Message>> { None }

/// Effort levels of the current model, for `composer.effort.<level>`.
pub fn efforts(_app: &App) -> Vec<String> { Vec::new() }

pub fn pick_effort(_app: &mut App, _effort: &str) -> Task<Message> { Task::none() }

/// Model labels in picker order, for `composer.model.<index>`.
pub fn models(_app: &App) -> Vec<String> { Vec::new() }

pub fn pick_model(_app: &mut App, _index: usize) -> Task<Message> { Task::none() }

/// `/model <provider/model>`.
pub fn set_model(_app: &mut App, _model: &str) -> Task<Message> { Task::none() }

/// Configs › Model roles opened.
pub fn open_configs(_app: &mut App) -> Task<Message> { Task::none() }

pub fn view_configs(_app: &App) -> Element<'_, Message> { Space::new().into() }

/// Settings › Harnesses opened.
pub fn open_signin(_app: &mut App) -> Task<Message> { Task::none() }

pub fn view_signin(_app: &App) -> Element<'_, Message> { Space::new().into() }
