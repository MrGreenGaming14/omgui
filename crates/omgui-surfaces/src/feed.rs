use omgui_contracts_base::surface::Frame;
use omgui_util::LockExt;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

const INPUT_HISTORY: usize = 256;

pub struct FrameFeed {
    tx: broadcast::Sender<Arc<Frame>>,
    seq: AtomicU64,
    last_key: Mutex<Option<Arc<Frame>>>,
}

impl FrameFeed {
    pub fn new(backlog: usize) -> Self {
        Self { tx: broadcast::channel(backlog).0, seq: AtomicU64::new(0), last_key: Mutex::new(None) }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Frame>> {
        self.tx.subscribe()
    }

    pub fn viewers(&self) -> usize {
        self.tx.receiver_count()
    }

    #[cfg(feature = "remote-video")]
    pub(crate) async fn no_viewers(&self) {
        self.tx.closed().await;
    }

    pub fn publish(&self, frame: Frame) {
        let frame = Arc::new(Frame { seq: self.seq.fetch_add(1, Ordering::Relaxed) + 1, ..frame });
        if frame.keyframe {
            *self.last_key.locked() = Some(frame.clone());
        }
        let _ = self.tx.send(frame);
    }

    pub fn republish_keyframe(&self) {
        let last = self.last_key.locked().clone();
        if let Some(last) = last {
            self.publish(Frame::clone(&last));
        }
    }
}

#[derive(Default)]
pub struct InputLog {
    entries: VecDeque<(u64, u64)>,
    highest: u64,
}

impl InputLog {
    pub fn record(&mut self, seq: u64, sent_us: u64) {
        self.highest = self.highest.max(seq);
        if self.entries.len() == INPUT_HISTORY {
            self.entries.pop_front();
        }
        let sent_us = self.entries.back().map_or(sent_us, |&(last, _)| sent_us.max(last));
        self.entries.push_back((sent_us, self.highest));
    }

    pub fn seq_before(&self, captured_us: u64) -> u64 {
        match self.entries.partition_point(|&(sent, _)| sent <= captured_us) {
            0 => 0,
            n => self.entries[n - 1].1,
        }
    }
}

#[cfg(test)]
mod tests;
