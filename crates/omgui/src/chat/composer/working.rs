use std::ops::Range;
use std::time::Duration;

use iced::Alignment::Center;
use iced::widget::text::{Span, Wrapping};
use iced::widget::{container, rich_text, row, span};
use iced::{Element, Font, Length, Padding, Radians, Subscription, font};
use omgui_core::{CallStatus, Dom, ElementKind, MessageStatus, Node, TurnStatus, attr};
use crate::kit::icons::{Icon, icon};
use crate::kit::style::{self as kit, Tone};
use crate::kit::theme::{AlphaRole, ColorRole, SpaceRole as Sp, TextRole as T, sp, text_size as ts, tokens};
use crate::kit::widgets::label;
use unicode_segmentation::UnicodeSegmentation;

use super::Message;

pub(super) const WORKING: &str = "Working…";
const THINKING: &str = "Thinking…";
pub(super) const STARTING: &str = "Starting session…";
const INTERRUPT_HINT: &str = "esc to interrupt";
const MAX_TITLE: usize = 60;
const BAND: f32 = 3.0;
const SPINS: f32 = 2.0;
pub(super) const FRAME: Duration = Duration::from_millis(90);
pub(super) const UNFOCUSED: Duration = Duration::from_secs(1);
pub(super) const PHASES: u8 = 56;
const CYCLE_MS: u64 = 1800;
pub(super) const EVERY_STEP: Duration = Duration::from_millis(CYCLE_MS / PHASES as u64);

pub(super) fn phase_at(now_ms: i64) -> u8 {
    let ms = u64::try_from(now_ms).unwrap_or_default() % CYCLE_MS;
    u8::try_from(ms * u64::from(PHASES) / CYCLE_MS).unwrap_or_default()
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

pub(super) fn view<'a>(title: String, trailer: Option<String>, phase: u8) -> Element<'a, Message> {
    let progress = progress(phase);
    let spinner = icon(Icon::LoaderCircle, ts(T::Label)).style(kit::tint(Tone::Accent)).rotation(Radians(std::f32::consts::TAU * (progress * SPINS).fract()));
    let t = tokens();
    let accent = t.color(ColorRole::Accent);
    let colors = [t.color(ColorRole::Text2), accent.scale_alpha(t.alpha(AlphaRole::Muted)), accent];
    let center = progress * (title.graphemes(true).count() as f32 + 2.0 * BAND) - BAND;
    let spans: Vec<Span<'a, (), Font>> = runs(&title, center).into_iter().map(|(range, level)| span(title[range].to_owned()).color(colors[level])).collect();
    let bold = Font { weight: font::Weight::Semibold, ..t.font(T::Label) };
    let heading = rich_text(spans).size(ts(T::Label)).font(bold).wrapping(Wrapping::None);
    let trailer = trailer.map(|trailer| label(trailer, T::Caption, Tone::Muted).wrapping(Wrapping::None));
    let line = row![spinner, heading].push(trailer).spacing(sp(Sp::S)).align_y(Center);
    container(line).width(Length::Fill).clip(true).padding(Padding { bottom: 0.0, ..Padding::new(sp(Sp::M)) }).into()
}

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
