use omgui_contracts_harness::SessionState;
use omgui_core_api::NodeId;
use std::time::Duration;
use tokio::time::Instant;

const STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
const RETRY_LIMIT: Duration = Duration::from_secs(2 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Stalled,
    RetryExpired,
}

impl Failure {
    pub fn notice(self) -> &'static str {
        match self {
            Self::Stalled => "Claude sent no foreground progress for 5 minutes",
            Self::RetryExpired => "Claude API retry time budget exhausted",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Deadline {
    pub turn: NodeId,
    pub at: Instant,
    pub failure: Failure,
}

#[derive(Default)]
pub(super) struct Activity {
    turn: Option<NodeId>,
    stall: Option<Instant>,
    retry: Option<(NodeId, Instant)>,
}

impl Activity {
    pub fn observe(&mut self, turn: Option<NodeId>, retry: Option<NodeId>, state: SessionState, paused: bool, progress: bool) -> Option<Deadline> {
        let Some(turn) = turn.filter(|_| state == SessionState::Running && !paused) else {
            *self = Self::default();
            return None;
        };
        if self.turn != Some(turn) {
            *self = Self { turn: Some(turn), ..Self::default() };
        }
        let now = Instant::now();
        if progress || self.stall.is_none() {
            self.stall = Some(now + STALL_LIMIT);
        }
        self.retry = retry.map(|id| self.retry.filter(|(old, _)| *old == id).unwrap_or((id, now + RETRY_LIMIT)));
        let stall = self.stall.expect("a running turn has a watchdog deadline");
        let (at, failure) = match self.retry {
            Some((_, retry)) if retry <= stall => (retry, Failure::RetryExpired),
            _ => (stall, Failure::Stalled),
        };
        Some(Deadline { turn, at, failure })
    }
}
