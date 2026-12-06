use super::Message;
use futures::Stream;
use omgui_contracts_base::surface::{Encoding, Frame, Rect};
use omgui_util::LockExt;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast::{Receiver, error::{RecvError, TryRecvError}};

/// A queued UI wake for the newest available frame in a run of full JPEGs.
#[derive(Clone, Debug)]
pub struct LatestJpeg(Arc<Mutex<Option<Arc<Frame>>>>);

impl LatestJpeg {
    pub fn take(&self) -> Option<Arc<Frame>> { self.0.locked().take() }
}

fn full_jpeg(frame: &Frame) -> bool {
    frame.encoding == Encoding::Jpeg && frame.keyframe
        && frame.region == (Rect { x: 0, y: 0, width: frame.width, height: frame.height })
}

pub(super) fn stream(frames: Receiver<Arc<Frame>>) -> impl Stream<Item = Message> {
    futures::stream::unfold(Some((frames, None::<LatestJpeg>, None)), |state| async move {
        let (mut frames, pending, mut barrier) = state?;
        loop {
            let received = match barrier.take() {
                Some(result) => result,
                None => frames.recv().await,
            };
            let mut frame = match received {
                Ok(frame) if full_jpeg(&frame) => frame,
                Ok(frame) => return Some((Message::Frame(frame), Some((frames, None, None)))),
                Err(RecvError::Lagged(_)) => return Some((Message::Lagged, Some((frames, None, None)))),
                Err(RecvError::Closed) => return Some((Message::StreamEnded, None)),
            };

            // Drain only the backlog already queued; a producer must not be able to defer the wake.
            for _ in 0..frames.len() {
                barrier = Some(match frames.try_recv() {
                    Ok(next) if full_jpeg(&next) => {
                        if next.seq > frame.seq { frame = next }
                        continue;
                    }
                    Ok(next) => Ok(next),
                    Err(TryRecvError::Lagged(skipped)) => Err(RecvError::Lagged(skipped)),
                    Err(TryRecvError::Closed) => Err(RecvError::Closed),
                    Err(TryRecvError::Empty) => break,
                });
                break;
            }

            if let Some(wake) = &pending {
                let mut slot = wake.0.locked();
                if let Some(last) = slot.as_mut() {
                    if frame.seq > last.seq { *last = frame }
                    continue;
                }
            }
            // Never refill an emptied slot: an older clone could otherwise take the new frame.
            let wake = LatestJpeg(Arc::new(Mutex::new(Some(frame))));
            return Some((Message::LatestJpeg(wake.clone()), Some((frames, Some(wake), barrier))));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{FutureExt, StreamExt, pin_mut};
    use tokio::sync::broadcast;

    const FULL: Rect = Rect { x: 0, y: 0, width: 2, height: 2 };
    const PART: Rect = Rect { x: 1, y: 0, width: 1, height: 2 };

    fn frame(seq: u64, encoding: Encoding, keyframe: bool, region: Rect) -> Arc<Frame> {
        Arc::new(Frame { seq, captured_us: 0, input_seq: 0, width: 2, height: 2, region, encoding, keyframe, data: bytes::Bytes::new() })
    }

    fn jpeg(seq: u64) -> Arc<Frame> { frame(seq, Encoding::Jpeg, true, FULL) }

    fn wake(message: Message) -> LatestJpeg {
        let Message::LatestJpeg(wake) = message else { panic!("expected JPEG wake, got {message:?}") };
        wake
    }

    #[test]
    fn ready_and_later_jpegs_share_one_wake_until_taken() {
        let (tx, rx) = broadcast::channel(8);
        let stream = stream(rx);
        pin_mut!(stream);
        tx.send(jpeg(1)).unwrap();
        tx.send(jpeg(2)).unwrap();
        let first = wake(stream.next().now_or_never().flatten().unwrap());
        assert_eq!(first.take().unwrap().seq, 2);

        tx.send(jpeg(3)).unwrap();
        let next = wake(stream.next().now_or_never().flatten().unwrap());
        tx.send(jpeg(4)).unwrap();
        tx.send(jpeg(5)).unwrap();
        tx.send(jpeg(2)).unwrap(); // A concurrent publisher can send an older sequence late.
        assert!(stream.next().now_or_never().is_none());
        tx.send(jpeg(1)).unwrap();
        assert!(stream.next().now_or_never().is_none());
        assert_eq!(next.take().unwrap().seq, 5);
    }

    #[test]
    fn stale_clone_cannot_consume_a_new_wake() {
        let (tx, rx) = broadcast::channel(8);
        let stream = stream(rx);
        pin_mut!(stream);
        tx.send(jpeg(1)).unwrap();
        let first = wake(stream.next().now_or_never().flatten().unwrap());
        let stale = first.clone();
        assert_eq!(first.take().unwrap().seq, 1);
        tx.send(jpeg(2)).unwrap();
        let second = wake(stream.next().now_or_never().flatten().unwrap());
        assert!(stale.take().is_none());
        assert_eq!(second.take().unwrap().seq, 2);
    }

    #[test]
    fn frame_and_end_barriers_preserve_order_with_wakes_still_pending() {
        let (tx, rx) = broadcast::channel(16);
        let stream = stream(rx);
        pin_mut!(stream);
        for frame in [
            jpeg(1), jpeg(2), frame(3, Encoding::Jpeg, true, PART), jpeg(4),
            frame(5, Encoding::Jpeg, false, FULL), jpeg(6), frame(7, Encoding::H264, true, FULL),
            frame(8, Encoding::H264, false, FULL), frame(9, Encoding::Png, true, FULL), jpeg(10), jpeg(11),
        ] {
            tx.send(frame).unwrap();
        }
        drop(tx);

        let mut messages = Vec::new();
        while let Some(message) = stream.next().now_or_never().expect("closed stream must not wait") {
            messages.push(message);
        }
        let order: Vec<_> = messages.into_iter().map(|message| match message {
            Message::LatestJpeg(wake) => ("wake", wake.take().unwrap().seq),
            Message::Frame(frame) => ("frame", frame.seq),
            Message::StreamEnded => ("end", 0),
            other => panic!("unexpected {other:?}"),
        }).collect();
        assert_eq!(order, [("wake", 2), ("frame", 3), ("wake", 4), ("frame", 5), ("wake", 6),
            ("frame", 7), ("frame", 8), ("frame", 9), ("wake", 11), ("end", 0)]);
    }

    #[test]
    fn lag_does_not_let_retained_jpegs_replace_an_earlier_wake() {
        let (tx, rx) = broadcast::channel(2);
        let stream = stream(rx);
        pin_mut!(stream);
        tx.send(jpeg(1)).unwrap();
        let before_lag = wake(stream.next().now_or_never().flatten().unwrap());
        for seq in 2..=4 { tx.send(jpeg(seq)).unwrap(); }
        assert!(matches!(stream.next().now_or_never(), Some(Some(Message::Lagged))));
        let after_lag = wake(stream.next().now_or_never().flatten().unwrap());
        assert_eq!(before_lag.take().unwrap().seq, 1);
        assert_eq!(after_lag.take().unwrap().seq, 4);
    }
}
