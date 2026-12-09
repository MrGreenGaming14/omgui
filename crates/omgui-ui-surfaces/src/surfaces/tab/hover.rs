//! Coalesce only consecutive pending button-up moves. The wheel pump leaves the
//! first non-wheel event in this queue until it can be delivered.

use omgui_contracts_base::surface::{Input, InputEvent};
use omgui_util::LockExt;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(super) struct Sender(Arc<Shared>);
pub(super) struct Receiver(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    ready: Notify,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
    sender_closed: bool,
    receiver_closed: bool,
}

struct Pending {
    event: InputEvent,
    hover: bool,
}

pub(super) fn channel() -> (Sender, Receiver) {
    let shared = Arc::new(Shared { state: Mutex::default(), ready: Notify::new() });
    (Sender(shared.clone()), Receiver(shared))
}

impl Sender {
    pub(super) fn send(&self, event: InputEvent, hover: bool) {
        let mut state = self.0.state.locked();
        if state.receiver_closed { return }
        if hover && let Some(last) = state.pending.back_mut() && last.hover {
            last.event = event;
            return;
        }
        let wake = state.pending.is_empty();
        state.pending.push_back(Pending { event, hover });
        drop(state);
        if wake { self.0.ready.notify_one() }
    }

    pub(super) fn is_closed(&self) -> bool { self.0.state.locked().receiver_closed }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.0.state.locked().sender_closed = true;
        self.0.ready.notify_one();
    }
}

impl Receiver {
    pub(super) async fn recv(&mut self) -> Option<InputEvent> {
        self.recv_if(|_| true).await
    }

    /// Returns `None` at a non-wheel barrier or EOF, without dequeuing the barrier.
    pub(super) async fn recv_wheel(&mut self) -> Option<InputEvent> {
        self.recv_if(|event| matches!(event.input, Input::Scroll { .. })).await
    }

    async fn recv_if(&mut self, take: impl Fn(&InputEvent) -> bool) -> Option<InputEvent> {
        loop {
            {
                let mut state = self.0.state.locked();
                if let Some(first) = state.pending.front() {
                    if !take(&first.event) { return None }
                    return state.pending.pop_front().map(|pending| pending.event);
                }
                if state.sender_closed { return None }
            }
            // With one receiver, notify_one retains a permit even if send happens
            // between unlocking the queue and waiting here.
            self.0.ready.notified().await;
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let mut state = self.0.state.locked();
        state.receiver_closed = true;
        let pending = std::mem::take(&mut state.pending);
        drop(state);
        drop(pending);
    }
}

#[cfg(test)]
mod tests;
