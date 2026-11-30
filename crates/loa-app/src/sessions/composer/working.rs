//! The working indicator above the editor while the shown session runs a turn, after omp's status line, and the shimmer clock it shares with the editor's magic keywords.

use std::ops::Range;
use std::time::Duration;

use iced::Alignment::Center;
use iced::widget::text::{Span, Wrapping};
use iced::widget::{container, rich_text, row, span, text};
use iced::{Element, Font, Length, Padding, Radians, Subscription, font};
use loa_core::{CallStatus, Dom, ElementKind, MessageKind, MessageStatus, Node, TurnStatus, attr};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, Tone};
use crate::kit::theme::{AlphaRole, ColorRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use unicode_segmentation::UnicodeSegmentation;

use super::Message;

/// The label while the turn runs with no call or thinking in progress.
pub(super) const WORKING: &str = "Working…";
const THINKING: &str = "Thinking…";
/// The label while a send starts the session, before its turn runs.
pub(super) const STARTING: &str = "Starting session…";
const INTERRUPT_HINT: &str = "esc to interrupt";
/// Most characters of a call title the label shows.
const MAX_TITLE: usize = 60;
/// Graphemes from the middle of the shimmer band to its ends; its middle third is brightest.
const BAND: f32 = 3.0;
/// Spinner turns per shimmer cycle, whole so the angle never jumps when the cycle wraps.
const SPINS: f32 = 2.0;
/// Indicator ticks with focus: enough for the spinner, cheap for a whole turn.
pub(super) const FRAME: Duration = Duration::from_millis(90);
/// Ticks without focus: the elapsed time keeps counting, the animation rests.
pub(super) const UNFOCUSED: Duration = Duration::from_secs(1);
/// Shimmer steps per cycle, read from wall-clock time so everything that shimmers moves in step.
pub(super) const PHASES: u8 = 56;
/// One shimmer cycle, as in omp.
const CYCLE_MS: u64 = 1800;
/// Ticks that reach every step, for the keyword gradient.
pub(super) const EVERY_STEP: Duration = Duration::from_millis(CYCLE_MS / PHASES as u64);

/// The shimmer step at `now_ms`, Unix milliseconds.
pub(super) fn phase_at(now_ms: i64) -> u8 {
    let ms = u64::try_from(now_ms).unwrap_or_default() % CYCLE_MS;
    u8::try_from(ms * u64::from(PHASES) / CYCLE_MS).unwrap_or_default()
}

/// How far `phase` is through its cycle, `0.0..1.0`.
pub(super) fn progress(phase: u8) -> f32 { f32::from(phase) / f32::from(PHASES) }

/// The wall-clock time, Unix milliseconds, `every` so often.
pub(super) fn ticks(every: Duration) -> Subscription<i64> { iced::time::every(every).map(|_| loa_util::time::now_ms()) }

/// What the shown session's agent is doing, read from its latest turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    /// No turn runs, or the session has none yet.
    #[default]
    Idle,
    /// The turn waits on a decision, whose card already asks the user.
    Waiting,
    /// The turn runs: what it does now, and when it started (Unix milliseconds).
    Working { label: String, started: Option<i64> },
}

impl Activity {
    /// The activity of `dom`'s latest turn.
    pub fn of(dom: &Dom) -> Self {
        let Some(turn) = dom.root().and_then(|root| newest_first(dom, root).find(|node| node.kind == ElementKind::Turn)) else { return Self::Idle };
        match turn.str_attr(attr::STATUS).and_then(TurnStatus::parse) {
            Some(TurnStatus::Running) => {}
            Some(TurnStatus::Waiting) => return Self::Waiting,
            _ => return Self::Idle,
        }
        let label = newest_first(dom, turn).find_map(|node| match node.kind {
            ElementKind::Call if node.str_attr(attr::STATUS).and_then(CallStatus::parse) == Some(CallStatus::Running) => {
                let title = node.str_attr(attr::TITLE).and_then(|title| title.lines().next()).map(str::trim).filter(|title| !title.is_empty());
                let cut = crate::kit::text::truncate_trailing(title.or(node.str_attr(attr::TOOL)).unwrap_or_default(), MAX_TITLE);
                Some(format!("{}…", cut.trim_end_matches(['…', '.', ' '])))
            }
            ElementKind::Message if node.str_attr(attr::STATUS).and_then(MessageStatus::parse) == Some(MessageStatus::Streaming) => {
                let thinking = node.str_attr(attr::KIND).and_then(MessageKind::parse) == Some(MessageKind::Thinking);
                Some(if thinking { THINKING } else { WORKING }.to_owned())
            }
            _ => None,
        });
        Self::Working { label: label.unwrap_or_else(|| WORKING.to_owned()), started: turn.int_attr(attr::STARTED) }
    }
}

fn newest_first<'a>(dom: &'a Dom, node: &'a Node) -> impl Iterator<Item = &'a Node> { node.children.iter().rev().filter_map(|id| dom.get(*id)) }

/// The trailer of a running turn: the time since `started` at `now` (Unix ms), as `12s`, `1m 05s` or `1h 02m`, and the interrupt hint.
pub(super) fn trailer(started: Option<i64>, now: i64) -> String {
    let Some(started) = started else { return INTERRUPT_HINT.to_owned() };
    let s = (now - started).max(0) / 1000;
    let elapsed = match s {
        ..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    };
    format!("{elapsed} · {INTERRUPT_HINT}")
}

/// The indicator row: a spinning loader and `label` in a shimmer (an accent band sweeping over muted text) at `phase`, then the `trailer`, muted.
pub(super) fn view<'a>(label: String, trailer: Option<String>, phase: u8) -> Element<'a, Message> {
    let progress = progress(phase);
    let spinner = icon(Icon::LoaderCircle, ts(T::Label)).style(kit::tint(Tone::Accent)).rotation(Radians(std::f32::consts::TAU * (progress * SPINS).fract()));
    let t = tokens();
    let accent = t.color(ColorRole::Accent);
    let colors = [t.color(ColorRole::Text2), accent.scale_alpha(t.alpha(AlphaRole::Muted)), accent];
    let center = progress * (label.graphemes(true).count() as f32 + 2.0 * BAND) - BAND;
    let spans: Vec<Span<'a, (), Font>> = runs(&label, center).into_iter().map(|(range, level)| span(label[range].to_owned()).color(colors[level])).collect();
    let bold = Font { weight: font::Weight::Semibold, ..Font::DEFAULT };
    let label = rich_text(spans).size(ts(T::Label)).font(bold).wrapping(Wrapping::None);
    let trailer = trailer.map(|trailer| text(trailer).size(ts(T::Caption)).style(kit::text(Tone::Muted)).wrapping(Wrapping::None));
    let line = row![spinner, label].push(trailer).spacing(sp(Sp::S)).align_y(Center);
    container(line).width(Length::Fill).clip(true).padding(Padding { bottom: 0.0, ..Padding::new(sp(Sp::M)) }).into()
}

/// `label` in runs of one shimmer level for a band centered on grapheme `center`: 0 off the band, 1 on its edges, 2 in its middle.
fn runs(label: &str, center: f32) -> Vec<(Range<usize>, usize)> {
    let mut runs: Vec<(Range<usize>, usize)> = Vec::new();
    for (index, (at, grapheme)) in label.grapheme_indices(true).enumerate() {
        let distance = (index as f32 - center).abs();
        let level = usize::from(distance < BAND) + usize::from(distance < BAND / 3.0);
        match runs.last_mut() {
            Some((range, last)) if *last == level => range.end = at + grapheme.len(),
            _ => runs.push((at..at + grapheme.len(), level)),
        }
    }
    runs
}
