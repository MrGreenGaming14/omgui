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
mod tests {
    use super::*;
    use futures::FutureExt;
    use omgui_contracts_base::surface::MouseButton;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::task::{Context, Poll, Wake, Waker};

    fn event(seq: u64, input: Input) -> InputEvent { InputEvent { seq, sent_us: seq * 100, input } }
    fn point(seq: u64) -> InputEvent { event(seq, Input::MouseMove { x: seq as f32, y: 5.0 }) }
    fn button(seq: u64, pressed: bool) -> InputEvent {
        event(seq, Input::MouseButton { x: 5.0, y: 5.0, button: MouseButton::Left, pressed, modifiers: Default::default() })
    }

    #[derive(Default)]
    struct Signal(AtomicBool);
    impl Wake for Signal {
        fn wake(self: Arc<Self>) { self.0.store(true, Relaxed) }
    }

    #[test]
    fn isolated_hover_wakes_the_receiver_immediately() {
        let (tx, mut rx) = channel();
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        let mut cx = Context::from_waker(&waker);
        let mut waiting = std::pin::pin!(rx.recv());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        tx.send(point(1), true);
        assert!(signal.0.load(Relaxed));
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(Some(point(1))));
    }

    #[test]
    fn keeps_latest_pending_hover_without_crossing_barriers_or_losing_drag_points() {
        let (tx, mut rx) = channel();
        tx.send(point(1), true);
        let in_flight = rx.recv().now_or_never();
        let wheel = event(11, Input::Scroll { x: 10.0, y: 5.0, dx: 0.0, dy: 3.0, modifiers: Default::default() });
        let resize = event(14, Input::Resize { width: 600, height: 400 });
        let key = event(17, Input::Key { key: "a".into(), code: "KeyA".into(), pressed: true, modifiers: Default::default() });
        for (event, hover) in [
            (point(2), true), (point(3), true), (button(4, true), false),
            (point(5), false), (point(6), false), (point(7), false), (button(8, false), false),
            (point(9), true), (point(10), true), (wheel.clone(), false),
            (point(12), true), (point(13), true), (resize.clone(), false),
            (point(15), true), (point(16), true), (key.clone(), false),
            (point(18), true), (point(19), true),
        ] { tx.send(event, hover) }
        assert_eq!(in_flight, Some(Some(point(1))));
        for expected in [
            point(3), button(4, true), point(5), point(6), point(7), button(8, false),
            point(10), wheel, point(13), resize, point(16), key, point(19),
        ] {
            assert_eq!(rx.recv().now_or_never(), Some(Some(expected)));
        }
        assert_eq!(rx.recv().now_or_never(), None);
    }

    #[test]
    fn sender_drop_drains_pending_input_before_eof() {
        let (tx, mut rx) = channel();
        tx.send(point(1), true);
        tx.send(point(2), true);
        tx.send(button(3, true), false);
        drop(tx);
        assert_eq!(rx.recv().now_or_never(), Some(Some(point(2))));
        assert_eq!(rx.recv().now_or_never(), Some(Some(button(3, true))));
        assert_eq!(rx.recv().now_or_never(), Some(None));
    }

    #[test]
    fn sender_drop_wakes_an_idle_receiver() {
        let (tx, mut rx) = channel();
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        let mut cx = Context::from_waker(&waker);
        let mut waiting = std::pin::pin!(rx.recv());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        drop(tx);
        assert!(signal.0.load(Relaxed));
        assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn receiver_drop_closes_the_sender_even_with_pending_input() {
        let (tx, rx) = channel();
        tx.send(point(1), true);
        assert!(!tx.is_closed());
        drop(rx);
        assert!(tx.is_closed());
        tx.send(button(2, true), false);
    }
}
