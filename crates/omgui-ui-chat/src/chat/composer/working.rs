use std::ops::Range;
use std::time::Duration;

use iced::Alignment::Center;
use iced::widget::text::{Span, Wrapping};
use iced::widget::{container, rich_text, row, span};
use iced::{Color, Element, Font, Length, Padding, Subscription, font};
use omgui_core::{CallStatus, Dom, ElementKind, MessageStatus, Node, TurnStatus, attr};
use omgui_ui_kit::style::Tone;
use omgui_ui_kit::theme::{ColorRole, SpaceRole as Sp, TextRole as T, contrast, sp, tokens};
use omgui_ui_kit::widgets::{label, spinner};
use unicode_segmentation::UnicodeSegmentation;

use super::Message;

pub(super) const WORKING: &str = "Working…";
const THINKING: &str = "Thinking…";
pub(super) const STARTING: &str = "Starting session…";
const INTERRUPT_HINT: &str = "esc to interrupt";
const MAX_TITLE: usize = 60;
pub(super) const UNFOCUSED: Duration = Duration::from_secs(1);
pub(super) const PHASES: u8 = 56;

/// The sweep length in ms, from `motion.shimmer.cycle`.
fn cycle_ms() -> u64 { u64::from(tokens().motion.shimmer_cycle_ms).max(1) }

/// How often the keyword shimmer advances one phase.
pub(super) fn every_step() -> Duration { Duration::from_millis((cycle_ms() / u64::from(PHASES)).max(1)) }

/// The focused frame interval, from `motion.frame`.
pub(super) fn frame() -> Duration { Duration::from_millis(u64::from(tokens().motion.frame_ms)) }

/// How often the app ticks, if at all: never under Reduce motion, slowly when unfocused.
pub(super) fn tick_every(focused: bool, keyword: bool, working: bool) -> Option<Duration> {
    if omgui_ui_kit::motion::reduced() { return None }
    match (focused, keyword) {
        (true, true) => Some(every_step()),
        (true, false) => working.then(frame),
        (false, _) => working.then_some(UNFOCUSED),
    }
}

pub(super) fn phase_at(now_ms: i64) -> u8 {
    let cycle = cycle_ms();
    let ms = u64::try_from(now_ms).unwrap_or_default() % cycle;
    u8::try_from(ms * u64::from(PHASES) / cycle).unwrap_or_default()
}

pub(super) fn progress(phase: u8) -> f32 { f32::from(phase) / f32::from(PHASES) }

pub(super) fn ticks(every: Duration) -> Subscription<i64> { iced::time::every(every).map(|_| omgui_util::time::now_ms()) }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    Waiting,
    Working { label: String, started: Option<i64> },
}

impl Activity {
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
                let cut = omgui_util::text::ellipsize(title.or(node.str_attr(attr::TOOL)).unwrap_or_default(), MAX_TITLE - 1);
                Some(format!("{}…", cut.trim_end_matches(['…', '.', ' '])))
            }
            ElementKind::Message if node.str_attr(attr::STATUS).and_then(MessageStatus::parse) == Some(MessageStatus::Streaming) => {
                let thinking = node.is_thinking();
                Some(if thinking { THINKING } else { WORKING }.to_owned())
            }
            _ => None,
        });
        Self::Working { label: label.unwrap_or_else(|| WORKING.to_owned()), started: turn.int_attr(attr::STARTED) }
    }
}

fn newest_first<'a>(dom: &'a Dom, node: &'a Node) -> impl Iterator<Item = &'a Node> { node.children.iter().rev().filter_map(|id| dom.get(*id)) }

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

/// The label as coloured runs, `[base, mid, peak]` swept across it; a single `peak` run under Reduce motion.
fn sweep(title: &str, progress: f32, band: f32, palette: [Color; 3], reduced: bool) -> Vec<(Range<usize>, Color)> {
    let [base, mid, peak] = palette;
    if reduced { return if title.is_empty() { Vec::new() } else { vec![(0..title.len(), peak)] } }
    let palette = [base, mid_over_base(mid, base), peak];
    let center = progress * (title.graphemes(true).count() as f32 + 2.0 * band) - band;
    runs(title, center, band).into_iter().map(|(range, level)| (range, palette[level])).collect()
}

/// Tint the base glyph ink rather than fading the mid-band into the composer panel.
fn mid_over_base(mid: Color, base: Color) -> Color {
    if mid.a == 0.0 { return base; }
    let a = mid.a + base.a * (1.0 - mid.a);
    // Normalize the RGB weights by the resulting alpha for translucent base overrides.
    let [r, g, b] = contrast::over([mid.r, mid.g, mid.b, mid.a / a], [base.r, base.g, base.b]);
    Color { r, g, b, a } // lint:allow — computed from theme colors
}

pub(super) fn view<'a>(title: String, trailer: Option<String>, phase: u8) -> Element<'a, Message> {
    let reduced = omgui_ui_kit::motion::reduced();
    let t = tokens();
    let progress = progress(phase);
    let spinner = spinner(T::Label);
    let palette = [t.color(ColorRole::ShimmerBase), t.color(ColorRole::ShimmerMid), t.color(ColorRole::ShimmerPeak)];
    let spans: Vec<Span<'a, (), Font>> = sweep(&title, progress, t.motion.shimmer_band, palette, reduced).into_iter().map(|(range, color)| span(title[range].to_owned()).color(color)).collect();
    let bold = Font { weight: font::Weight::Semibold, ..t.font(T::Label) };
    let heading = rich_text(spans).size(t.text(T::Label)).font(bold).line_height(t.line_height).wrapping(Wrapping::None);
    let trailer = trailer.map(|trailer| label(trailer, T::Caption, Tone::Muted).wrapping(Wrapping::None));
    let line = row![spinner, heading].push(trailer).spacing(sp(Sp::S)).align_y(Center);
    container(line).width(Length::Fill).clip(true).padding(Padding { bottom: 0.0, ..Padding::new(sp(Sp::M)) }).into()
}

fn runs(label: &str, center: f32, band: f32) -> Vec<(Range<usize>, usize)> {
    let mut runs: Vec<(Range<usize>, usize)> = Vec::new();
    for (index, (at, grapheme)) in label.grapheme_indices(true).enumerate() {
        let distance = (index as f32 - center).abs();
        let level = usize::from(distance < band) + usize::from(distance < band / 3.0);
        match runs.last_mut() {
            Some((range, last)) if *last == level => range.end = at + grapheme.len(),
            _ => runs.push((at..at + grapheme.len(), level)),
        }
    }
    runs
}

#[cfg(test)]
mod tests;
