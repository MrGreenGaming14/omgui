//! Unattended runs: a decision nobody answers within its kind's timeout gets the kind's default answer; and the settings section that sets them.

use super::card::{Decision, kind_for};
use iced::alignment::Vertical;
use iced::widget::{column, pick_list, row, space, text, text_input, toggler};
use iced::{Element, Fill, Length};
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind, answer};
use loa_settings::app::{DecisionDefault, UnattendedSettings};
use crate::kit::style::{self as kit, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp, text_size as ts};
use std::fmt;

/// Timeouts the settings offer, in seconds.
const TIMEOUTS: [u64; 6] = [30, 60, 120, 300, 900, 1800];
/// Timeout of a kind turned on while no other kind has one.
const DEFAULT_TIMEOUT: u64 = 300;
const KINDS: [DecisionKind; 4] = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
const CONTROL_WIDTH: f32 = 240.0;
const TIMEOUT_WIDTH: f32 = 96.0;

/// The unattended policy: the central config's `unattended` table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unattended(pub UnattendedSettings);

/// Settings edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// On: approvals are denied and plans rejected after five minutes (kinds already set keep their answers).
    Enabled(bool),
    /// The default answer of a kind; `None` waits for someone.
    Answer(DecisionKind, Option<String>),
    Timeout(DecisionKind, Duration),
}

/// A timeout shown as "30 s", "2 min".
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Duration(pub u64);

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { if self.0 >= 60 && self.0.is_multiple_of(60) { write!(f, "{} min", self.0 / 60) } else { write!(f, "{} s", self.0) } }
}

/// A default answer in the settings' pick list, with its label; `None` waits.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Preset {
    answer: Option<String>,
    label: &'static str,
}

impl fmt::Display for Preset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.label) }
}

impl Unattended {
    fn for_kind_mut(&mut self, kind: DecisionKind) -> &mut Option<DecisionDefault> {
        let s = &mut self.0;
        match kind {
            DecisionKind::Approval => &mut s.approval,
            DecisionKind::Question => &mut s.question,
            DecisionKind::Plan => &mut s.plan,
            DecisionKind::Form => &mut s.form,
        }
    }

    /// Whether any kind is answered after a timeout.
    pub fn enabled(&self) -> bool { KINDS.into_iter().any(|kind| self.0.for_kind(kind).is_some()) }
    /// Timeout in ms of decisions of `kind`, when the policy answers them.
    pub fn timeout_ms(&self, kind: DecisionKind) -> Option<i64> { self.0.for_kind(kind).map(|d| i64::try_from(d.timeout_secs.saturating_mul(1000)).unwrap_or(i64::MAX)) }

    /// The default answer this policy gives `decision`, recorded with `by`; `None` when its kind waits or the configured answer doesn't fit.
    pub(super) fn answer(&self, decision: &Decision, by: &str) -> Option<Answer> {
        let default = self.0.for_kind(decision.kind)?;
        let (value, refuses) = kind_for(decision.kind).policy(decision, &default.answer)?;
        let waited = refuses.then(|| format!("Nobody answered within {}", Duration(default.timeout_secs)));
        Some(Answer { values: vec![value], reason: default.reason.clone().or(waited), by: by.to_owned() })
    }

    pub fn update(&mut self, message: Message) {
        let timeout = KINDS.into_iter().find_map(|kind| self.0.for_kind(kind).map(|d| d.timeout_secs)).unwrap_or(DEFAULT_TIMEOUT);
        let fresh = |answer: &str| DecisionDefault { timeout_secs: timeout, answer: answer.to_owned(), reason: None };
        match message {
            Message::Enabled(true) => {
                for (kind, answer) in [(DecisionKind::Approval, answer::DENY), (DecisionKind::Plan, answer::REJECT)] {
                    self.for_kind_mut(kind).get_or_insert_with(|| fresh(answer));
                }
            }
            Message::Enabled(false) => self.0 = UnattendedSettings::default(),
            Message::Answer(kind, None) => *self.for_kind_mut(kind) = None,
            Message::Answer(kind, Some(answer)) => match self.for_kind_mut(kind) {
                Some(default) if default.answer == answer => {}
                Some(default) => (default.answer, default.reason) = (answer, None),
                empty => *empty = Some(fresh(&answer)),
            },
            Message::Timeout(kind, Duration(secs)) => {
                if let Some(default) = self.for_kind_mut(kind) {
                    default.timeout_secs = secs.max(1);
                }
            }
        }
    }

    /// The settings section: on/off, then per kind the default answer and its timeout.
    pub fn view(&self) -> Element<'_, Message> {
        let toggle = row![text("Answer waiting prompts after a timeout").size(ts(T::Label)).width(Fill), toggler(self.enabled()).on_toggle(Message::Enabled).size(ts(T::Heading))];
        let note = "For unattended runs: a prompt nobody answers in time gets the default set for its kind, recorded as answered by timeout. A kind set to wait is never answered for you.";
        let head = column![toggle.spacing(sp(Sp::M)).align_y(Vertical::Center), text(note).size(ts(T::Caption)).style(kit::text(Tone::Muted))];
        head.extend(KINDS.map(|kind| self.kind_row(kind))).spacing(sp(Sp::M)).into()
    }

    fn kind_row(&self, kind: DecisionKind) -> Element<'_, Message> {
        let default = self.0.for_kind(kind);
        let presets = kind_for(kind).presets();
        let control: Element<'_, Message> = if presets.is_empty() {
            let input = text_input("Option or typed answer; empty waits", default.map_or("", |d| d.answer.as_str()));
            let input = input.on_input(move |typed| Message::Answer(kind, (!typed.trim().is_empty()).then_some(typed)));
            input.size(ts(T::Label)).padding([sp(Sp::Xs), sp(Sp::S)]).style(kit::input).width(Length::Fixed(CONTROL_WIDTH)).into()
        } else {
            let wait = Preset { answer: None, label: "Wait for someone" };
            let choices: Vec<Preset> = std::iter::once(wait).chain(presets.into_iter().map(|(answer, label)| Preset { answer: Some(answer.to_owned()), label })).collect();
            let selected = default.map(|d| d.answer.as_str());
            let current = choices.iter().find(|c| c.answer.as_deref() == selected).cloned().unwrap_or(Preset { answer: selected.map(str::to_owned), label: "Value from the config file" });
            let pick = pick_list(choices, Some(current), move |choice: Preset| Message::Answer(kind, choice.answer));
            pick.text_size(ts(T::Label)).style(kit::pick).width(Length::Fixed(CONTROL_WIDTH)).into()
        };
        let timeout: Element<'_, Message> = match default {
            Some(d) => {
                let mut timeouts: Vec<Duration> = TIMEOUTS.map(Duration).to_vec();
                if !TIMEOUTS.contains(&d.timeout_secs) {
                    timeouts.push(Duration(d.timeout_secs));
                }
                pick_list(timeouts, Some(Duration(d.timeout_secs)), move |t| Message::Timeout(kind, t)).text_size(ts(T::Label)).style(kit::pick).width(Length::Fixed(TIMEOUT_WIDTH)).into()
            }
            None => space().width(Length::Fixed(TIMEOUT_WIDTH)).into(),
        };
        row![text(kind_for(kind).settings_label()).size(ts(T::Label)).width(Fill), control, timeout].spacing(sp(Sp::M)).align_y(Vertical::Center).into()
    }
}
