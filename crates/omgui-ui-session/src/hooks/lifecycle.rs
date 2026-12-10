//! The session behaviour the lifecycle leaf implements; each function has a same-path wrapper in this crate.

use omgui_app::remote::{RemoteBinding, RemoteSession};

use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, NoticeSender, Prompt, SessionConfig};
use omgui_core::{Dom, NodeId};
use omgui_settings::models::selector::Selector;

use omgui_ui_core::app::{App, Message};
use crate::sessions::{Change, Msg, Session, Spawn, Target};
use super::Chip;

type McpAuthView = for<'a, 'b, 'c> fn(&'b App, &'a Session, &'c SessionId) -> Option<Element<'a, Message>>;
type RemoteOpened = fn(&mut App, RemoteBinding, String) -> Task<Message>;
type OpenCopy = fn(&mut App, &str, Option<String>) -> Result<(SessionId, Task<Message>), String>;
type RoleCandidates = fn(&App, &str) -> Option<Result<Vec<Selector>, String>>;

pub struct Lifecycle {
    pub update: fn(&mut App, Msg) -> Task<Message>,
    pub react: fn(&mut App, &Change) -> Task<Message>,
    pub send: fn(&mut App, SessionId, Prompt) -> Task<Message>,
    pub rewind: fn(&mut App, &SessionId, NodeId) -> Task<Message>,
    pub config: fn(&App, &Target<'_>, Option<&Dom>) -> SessionConfig,
    pub start: fn(&mut App, Option<Prompt>) -> Task<Message>,
    pub start_from_center: fn(&mut App, Option<Prompt>) -> Task<Message>,
    pub spawn: fn(&mut App, Spawn) -> Task<Message>,
    pub open: fn(&mut App, SessionId) -> Task<Message>,
    pub open_in_tile: fn(&mut App, SessionId) -> Result<Task<Message>, String>,
    pub open_copy: OpenCopy,
    pub load_child: fn(&mut App, &SessionId, &SessionId, Dom) -> Task<Message>,
    pub activate: fn(&mut App, Option<SessionId>) -> Task<Message>,
    pub resume: fn(&mut App, SessionId, Option<Prompt>) -> Task<Message>,
    pub reserve_notice: fn(&mut App, &SessionId) -> Result<NoticeSender, Task<Message>>,
    pub send_notice: fn(&mut App, SessionId, Prompt, NoticeSender) -> Task<Message>,
    pub send_recovered: fn(&mut App, SessionId, Prompt) -> Task<Message>,
    pub interrupt: fn(&mut App, &SessionId) -> Task<Message>,
    pub interrupt_and_close: fn(&mut App, &str) -> Task<Message>,
    pub close: fn(&mut App, &str, bool) -> Task<Message>,
    pub replace: fn(&mut App, &str, Option<SessionId>, bool) -> Task<Message>,
    pub delete: fn(&mut App, &str) -> Task<Message>,
    pub release_worker: fn(&mut App, &str),
    pub read_turns: fn(&mut App, Vec<SessionId>) -> Task<Message>,
    pub restart_for_access: fn(&mut App, &str) -> (bool, Task<Message>),
    pub maybe_restart: fn(&mut App, &SessionId) -> Task<Message>,
    pub locate_roles: fn(&App) -> Task<Message>,
    pub roles_candidates: RoleCandidates,
    pub remember_draft: fn(&mut App, &SessionId),
    pub fork_at: fn(&mut App, &str, NodeId) -> Task<Message>,
    pub plan_chip: fn(&App, bool) -> Element<'_, Message>,
    pub goal_chip: Chip,
    pub answer_plan: fn(&mut App, SessionId, NodeId, Answer) -> Task<Message>,
    pub transfer_screen: fn(&App) -> Element<'_, Message>,
    pub mcp_auth_view: McpAuthView,
    pub remote_list: fn(&mut App, &[RemoteSession]),
    pub remote_show: fn(&mut App, &str) -> Option<Task<Message>>,
    pub remote_opened: RemoteOpened,
    pub remote_close: fn(&mut App) -> Task<Message>,
    pub remote_answer: fn(&mut App, &SessionId, NodeId, Answer) -> Task<Message>,
    pub remote_view: Chip,
    pub harness_boot: fn(&mut App) -> Task<Message>,
    pub probe_all: fn(&mut App) -> Task<Message>,
    pub set_access: fn(&mut App, String) -> Task<Message>,
    pub harness_update: fn(&mut App, crate::harness::Msg) -> Task<Message>,
    pub access_chip: Chip,
    pub harness_chip: fn(&App, bool) -> Option<Element<'_, Message>>,
    pub harness_tab: for<'a, 'b> fn(&'a App, &'b str) -> Option<Element<'a, Message>>,
}

/// The lifecycle table, for the same-path wrappers over the session behaviour.
pub(crate) fn lifecycle(app: &App) -> &'static Lifecycle { super::capability(app) }
