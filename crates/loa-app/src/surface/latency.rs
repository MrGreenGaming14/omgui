//! Input to pixels latency on the viewer's clock: each input's send time is paired with the
//! first shown frame whose `input_seq` covers it, over a rolling window of samples.

use std::collections::VecDeque;

const BUDGET_US: u64 = 50_000;
const WINDOW: usize = 100;
const MAX_PENDING: usize = 4096;

/// What the tab shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub median_us: u64,
    pub p95_us: u64,
    pub warning: bool,
}

/// The measurement core. Time comes in as arguments, so it is pure.
#[derive(Debug)]
pub struct LatencyMeter {
    /// `(seq, sent_us)` in send order.
    pending: VecDeque<(u64, u64)>,
    samples: VecDeque<u64>,
    /// Scratch buffer for the percentiles, reused across frames.
    sorted: Vec<u64>,
    reading: Option<Reading>,
}

impl Default for LatencyMeter {
    fn default() -> Self {
        Self { pending: VecDeque::new(), samples: VecDeque::with_capacity(WINDOW), sorted: Vec::with_capacity(WINDOW), reading: None }
    }
}

impl LatencyMeter {
    /// Records input `seq` sent at `sent_us`. Sequence numbers go up.
    pub fn input_sent(&mut self, seq: u64, sent_us: u64) {
        if self.pending.len() == MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back((seq, sent_us));
    }

    /// Records a frame shown at `now_us` that includes every input up to `input_seq`. Each
    /// covered input yields one sample.
    pub fn frame_shown(&mut self, input_seq: u64, now_us: u64) {
        let before = self.pending.len();
        while let Some(&(_, sent_us)) = self.pending.front().filter(|(seq, _)| *seq <= input_seq) {
            self.pending.pop_front();
            if self.samples.len() == WINDOW {
                self.samples.pop_front();
            }
            self.samples.push_back(now_us.saturating_sub(sent_us));
        }
        if self.pending.len() != before {
            self.sorted.clear();
            self.sorted.extend(&self.samples);
            self.sorted.sort_unstable();
            let (median_us, p95_us) = (percentile(&self.sorted, 50), percentile(&self.sorted, 95));
            self.reading = Some(Reading { median_us, p95_us, warning: p95_us > BUDGET_US });
        }
    }

    /// The current median and p95, `None` before the first sample.
    pub fn reading(&self) -> Option<Reading> {
        self.reading
    }
}

/// Nearest rank percentile of a non-empty ascending slice.
fn percentile(sorted: &[u64], percent: usize) -> u64 {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

#[cfg(test)]
#[test]
fn samples_pair_inputs_with_covering_frames() {
    let mut meter = LatencyMeter::default();
    for (seq, sent, covers, arrives, expected) in [
        (1, 1_000, 0, 5_000, None),
        (2, 3_000, 2, 11_000, Some((8_000, 10_000, false))),
        (3, 4_000, 2, 90_000, Some((8_000, 10_000, false))),
        (4, 80_000, 4, 90_000, Some((10_000, 86_000, true))),
    ] {
        meter.input_sent(seq, sent);
        meter.frame_shown(covers, arrives);
        assert_eq!(meter.reading().map(|r| (r.median_us, r.p95_us, r.warning)), expected);
    }
}
