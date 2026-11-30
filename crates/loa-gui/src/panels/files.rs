//! The Files tab.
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

pub fn view_tab<'a>(_app: &'a App, _id: &str) -> Option<Element<'a, Message>> { None }

pub fn refresh(_app: &mut App) -> Task<Message> { Task::none() }

pub fn set_root(_app: &mut App, _root: PathBuf) -> Task<Message> { Task::none() }

/// Project-relative paths for the composer's `@` popup.
pub fn paths(_app: &App) -> Vec<String> { Vec::new() }
