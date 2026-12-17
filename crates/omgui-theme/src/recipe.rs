use super::StyleState;
use crate::model::Color;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    pub selected: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

impl From<StyleState> for Interaction {
    fn from(state: StyleState) -> Self {
        Self {
            selected: matches!(state, StyleState::Selected | StyleState::SelectedHover),
            hovered: matches!(state, StyleState::Hover | StyleState::SelectedHover),
            pressed: state == StyleState::Pressed,
            focused: state == StyleState::Focused,
            disabled: state == StyleState::Disabled,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_left: T,
    pub bottom_right: T,
}

impl<T> Corners<T> {
    pub(super) fn map<U>(self, f: impl Fn(T) -> U) -> Corners<U> {
        Corners {
            top_left: f(self.top_left),
            top_right: f(self.top_right),
            bottom_left: f(self.bottom_left),
            bottom_right: f(self.bottom_right),
        }
    }
}

impl<T> Corners<Option<T>> {
    pub(super) fn over(self, base: Self) -> Self {
        Self {
            top_left: self.top_left.or(base.top_left),
            top_right: self.top_right.or(base.top_right),
            bottom_left: self.bottom_left.or(base.bottom_left),
            bottom_right: self.bottom_right.or(base.bottom_right),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rail {
    pub color: Color,
    pub width: f32,
    pub gap: f32,
}
