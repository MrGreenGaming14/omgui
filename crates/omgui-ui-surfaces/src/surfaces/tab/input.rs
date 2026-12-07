use super::{Message, hover};
use futures::{SinkExt, Stream, future::{BoxFuture, MaybeDone, maybe_done}};
use omgui_contracts_base::surface::{Input, InputEvent, Surface};
use omgui_util::error::Result;
use std::{collections::VecDeque, future::{Future, poll_fn}, pin::Pin, sync::Arc, task::Poll};

pub(super) fn deliver(surface: Arc<dyn Surface>, inputs: hover::Receiver) -> impl Stream<Item = Message> {
    let depth = surface.wheel_pipeline_depth();
    pump(surface, inputs, depth, |surface, event| surface.input(event))
}

fn pump<T: Send + Sync + 'static>(
    target: T, mut inputs: hover::Receiver, depth: usize,
    send: for<'a> fn(&'a T, InputEvent) -> BoxFuture<'a, Result<()>>,
) -> impl Stream<Item = Message> + Send + 'static {
    iced::stream::channel(1, async move |mut errors| {
        let mut wheels = VecDeque::new();
        let mut draining = false;
        loop {
            let event = if wheels.is_empty() {
                draining = false;
                let Some(event) = inputs.recv().await else { break };
                event
            } else {
                let may_accept = !draining && wheels.len() < depth;
                tokio::select! {
                    biased;
                    result = wheel_ack(&mut wheels) => {
                        if let Err(e) = result && errors.send(Message::Failed(e.msg)).await.is_err() { break }
                        continue;
                    }
                    event = inputs.recv_wheel(), if may_accept => {
                        let Some(event) = event else {
                            draining = true;
                            continue;
                        };
                        event
                    }
                }
            };
            if depth > 1 && matches!(event.input, Input::Scroll { .. }) {
                wheels.push_back(maybe_done(send(&target, event)));
            } else if let Err(e) = send(&target, event).await && errors.send(Message::Failed(e.msg)).await.is_err() {
                break;
            }
        }
    })
}

async fn wheel_ack(wheels: &mut VecDeque<MaybeDone<BoxFuture<'_, Result<()>>>>) -> Result<()> {
    poll_fn(|cx| {
        // The first poll submits each command; submit in enqueue order even when
        // earlier commands are still waiting for an ACK. Retire in that order too.
        for wheel in &mut *wheels { let _ = Pin::new(wheel).poll(cx); }
        let Some(result) = wheels.front_mut().and_then(|wheel| Pin::new(wheel).take_output()) else { return Poll::Pending };
        wheels.pop_front();
        Poll::Ready(result)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{FutureExt, StreamExt, pin_mut};
    use omgui_util::error::{Errc, fail};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::task::{Context, Wake, Waker};
    use tokio::sync::{mpsc, oneshot};

    type Ack = oneshot::Sender<Result<()>>;
    type Calls = mpsc::UnboundedReceiver<(InputEvent, Ack)>;

    async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
        tokio::time::timeout(std::time::Duration::from_secs(1), stream.next()).await.expect("pump stalled")
    }

    fn fixture(depth: usize) -> (hover::Sender, Calls, impl Stream<Item = Message>) {
        let (tx, rx) = hover::channel();
        let (dispatch, calls) = mpsc::unbounded_channel();
        let stream = pump(dispatch, rx, depth, |dispatch, event| Box::pin(async move {
            let (ack, result) = oneshot::channel();
            dispatch.send((event, ack)).unwrap();
            result.await.unwrap()
        }));
        (tx, calls, stream)
    }

    fn event(seq: u64, input: Input) -> InputEvent { InputEvent { seq, sent_us: 100 * seq, input } }
    fn wheel(seq: u64) -> InputEvent {
        event(seq, Input::Scroll { x: 10.0, y: 5.0, dx: 0.0, dy: seq as f32, modifiers: Default::default() })
    }
    fn hover_at(seq: u64) -> InputEvent { event(seq, Input::MouseMove { x: seq as f32, y: 2.0 }) }
    fn resize(seq: u64) -> InputEvent { event(seq, Input::Resize { width: 600, height: 400 }) }

    fn started(calls: &mut Calls, expected: InputEvent) -> Ack {
        let (event, ack) = calls.try_recv().unwrap();
        assert_eq!(event, expected);
        ack
    }

    fn nothing_started(calls: &mut Calls) {
        assert!(matches!(calls.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn wheel_window_starts_immediately_refills_in_order_and_drains_at_eof() {
        #[derive(Default)]
        struct Signal(AtomicBool);
        impl Wake for Signal {
            fn wake(self: Arc<Self>) { self.0.store(true, Relaxed) }
        }
        let (tx, mut calls, stream) = fixture(4);
        pin_mut!(stream);
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        let mut cx = Context::from_waker(&waker);
        tx.send(wheel(1), false);
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        let one = started(&mut calls, wheel(1));

        signal.0.store(false, Relaxed);
        for seq in 2..=6 { tx.send(wheel(seq), false) }
        assert!(signal.0.load(Relaxed));
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        let two = started(&mut calls, wheel(2));
        let three = started(&mut calls, wheel(3));
        let four = started(&mut calls, wheel(4));
        nothing_started(&mut calls);
        two.send(Ok(())).unwrap();
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        nothing_started(&mut calls);

        one.send(Ok(())).unwrap();
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        let five = started(&mut calls, wheel(5));
        let six = started(&mut calls, wheel(6));
        drop(tx);
        for ack in [six, four, five] { ack.send(Ok(())).unwrap() }
        assert!(stream.as_mut().poll_next(&mut cx).is_pending());
        three.send(Ok(())).unwrap();
        assert!(next(&mut stream).await.is_none());
    }

    #[tokio::test]
    async fn wheel_barriers_drain_without_freezing_pending_hover() {
        let (tx, mut calls, stream) = fixture(4);
        pin_mut!(stream);
        tx.send(wheel(1), false);
        tx.send(wheel(2), false);
        tx.send(hover_at(3), true);
        assert!(stream.next().now_or_never().is_none());
        let one = started(&mut calls, wheel(1));
        let two = started(&mut calls, wheel(2));
        nothing_started(&mut calls);

        let key = event(5, Input::Key { key: "a".into(), code: "KeyA".into(), pressed: true, modifiers: Default::default() });
        tx.send(hover_at(4), true);
        for event in [key.clone(), wheel(6), resize(7), wheel(8)] { tx.send(event, false) }
        drop(tx);
        two.send(Ok(())).unwrap();
        assert!(stream.next().now_or_never().is_none());
        nothing_started(&mut calls);
        one.send(Ok(())).unwrap();
        for expected in [hover_at(4), key, wheel(6), resize(7), wheel(8)] {
            assert!(stream.next().now_or_never().is_none());
            let ack = started(&mut calls, expected);
            nothing_started(&mut calls);
            ack.send(Ok(())).unwrap();
        }
        assert!(next(&mut stream).await.is_none());
    }

    #[tokio::test]
    async fn depth_one_delivers_wheels_serially() {
        let (tx, mut calls, stream) = fixture(1);
        pin_mut!(stream);
        tx.send(wheel(1), false);
        tx.send(wheel(2), false);
        drop(tx);
        for seq in 1..=2 {
            assert!(stream.next().now_or_never().is_none());
            let ack = started(&mut calls, wheel(seq));
            nothing_started(&mut calls);
            ack.send(Ok(())).unwrap();
        }
        assert!(next(&mut stream).await.is_none());
    }

    #[tokio::test]
    async fn ordered_failures_preserve_in_flight_and_queued_input() {
        let (tx, mut calls, stream) = fixture(4);
        pin_mut!(stream);
        for event in [wheel(1), wheel(2), wheel(3), resize(4), wheel(5)] { tx.send(event, false) }
        drop(tx);
        assert!(stream.next().now_or_never().is_none());
        let one = started(&mut calls, wheel(1));
        let two = started(&mut calls, wheel(2));
        let three = started(&mut calls, wheel(3));
        two.send(fail(Errc::Rejected, "second")).unwrap();
        assert!(stream.next().now_or_never().is_none());
        one.send(fail(Errc::Rejected, "first")).unwrap();
        for expected in ["first", "second"] {
            assert!(matches!(next(&mut stream).await, Some(Message::Failed(error)) if error == expected));
        }
        assert!(stream.next().now_or_never().is_none());
        nothing_started(&mut calls);

        three.send(Ok(())).unwrap();
        assert!(stream.next().now_or_never().is_none());
        let four = started(&mut calls, resize(4));
        nothing_started(&mut calls);
        four.send(fail(Errc::Rejected, "resize")).unwrap();
        assert!(matches!(next(&mut stream).await, Some(Message::Failed(error)) if error == "resize"));
        assert!(stream.next().now_or_never().is_none());
        started(&mut calls, wheel(5)).send(Ok(())).unwrap();
        assert!(next(&mut stream).await.is_none());
    }
}
