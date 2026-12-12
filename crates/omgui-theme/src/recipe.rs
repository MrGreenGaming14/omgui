use super::StyleState;
use crate::model::Color;

/// Independent parts of a control's current state. `focused` means the control
/// should render its focus indicator; a widget that doesn't expose focus leaves it unset.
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

/// The four corners of a recipe's face, in widget coordinates.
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

/// Decoration at the leading edge of the sidebar list viewport, not its contents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rail {
    pub color: Color,
    /// Stroke width in logical pixels.
    pub width: f32,
    /// Space between the stroke and the list, in logical pixels.
    pub gap: f32,
}
