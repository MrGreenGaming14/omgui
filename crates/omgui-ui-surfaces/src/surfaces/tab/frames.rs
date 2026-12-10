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
mod tests;
