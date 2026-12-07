use crate::kit::theme::{AlphaRole, ColorRole as C, Look, RadiusRole, SpaceRole as Sp, StyleSpec, StyleState, TextRole as T, StyleKey, TokenSet, builtin_tokens, for_theme, tokens};
use iced::{Background, Border, Color, Padding, Theme, border};
use iced::widget::{self as w, checkbox, overlay::menu, pick_list, scrollable, svg, text_editor, text_input};
use iced::widget::markdown as md;

pub fn markdown(t: &TokenSet) -> md::Settings {
    let style = md::Style {
        font: t.font(T::Body),
        inline_code_highlight: md::Highlight { background: Background::Color(t.color(C::Raised)), border: border::rounded(t.radius(RadiusRole::Pill)) },
        inline_code_padding: Padding::ZERO.left(t.space(Sp::Xs) / 2.0).right(t.space(Sp::Xs) / 2.0),
        inline_code_color: t.color(C::Text),
        inline_code_font: t.font(T::Mono),
        code_block_font: t.font(T::Mono),
        link_color: t.color(C::Info),
    };
    let mut settings = md::Settings::with_text_size(t.text(T::Body), style);
    settings.code_size = t.text(T::Mono).into();
    settings.spacing = t.space(Sp::M).into();
    settings
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Accent,
    Secondary,
    Ghost,
    Row { selected: bool },
    Activity { selected: bool },
    Tab { active: bool },
    Flat,
    Danger,
}

impl ButtonKind {
    pub fn key(self) -> StyleKey {
        let part = match self {
            Self::Primary => "primary",
            Self::Accent => "accent",
            Self::Secondary => "secondary",
            Self::Ghost => "ghost",
            Self::Row { .. } => "row",
            Self::Activity { .. } => "activity",
            Self::Tab { .. } => "tab",
            Self::Flat => "flat",
            Self::Danger => "danger",
        };
        StyleKey { component: "button", part }
    }
}

omgui_util::str_enum! {
    pub Surface {
        Ground => "ground", Side => "side", Card => "card", Attention => "attention", Raised => "raised", Popup => "popup",
        Activity => "activity",
        Tooltip => "tooltip", Well => "well", ErrorBox => "error", Badge => "badge", Scrim => "scrim", Composer => "composer", Warning => "warning",
    }
}

omgui_util::str_enum! {
    pub Tone { Normal => "normal", Muted => "muted", Faint => "faint", Ok => "ok", Warn => "warn", Danger => "danger", Accent => "accent", OnAccent => "on.accent" }
}

impl Tone {
    pub fn role(self) -> C {
        match self {
            Self::Normal => C::Text,
            Self::Muted => C::Text2,
            Self::Faint => C::Text3,
            Self::Ok => C::Ok,
            Self::Warn => C::Warn,
            Self::Danger => C::Danger,
            Self::Accent => C::Accent,
            Self::OnAccent => C::OnAccent,
        }
    }

    pub fn color(self, theme: &Theme) -> Color { for_theme(theme).color(self.role()) }
}

pub fn button(k: ButtonKind) -> impl Fn(&Theme, w::button::Status) -> w::button::Style {
    move |theme, status| button_for(&for_theme(theme), k, status)
}

pub(crate) fn button_for(t: &TokenSet, k: ButtonKind, status: w::button::Status) -> w::button::Style {
    let state = match (k, status) {
        (_, w::button::Status::Disabled) => StyleState::Disabled,
        (_, w::button::Status::Pressed) => StyleState::Pressed,
        (ButtonKind::Row { selected: true } | ButtonKind::Activity { selected: true } | ButtonKind::Tab { active: true }, _) => StyleState::Selected,
        (_, w::button::Status::Hovered) => StyleState::Hover,
        (_, w::button::Status::Active) => StyleState::Base,
    };
    let look = t.look(k.key(), state);
    let text_color = look.fg.unwrap_or(t.color(C::Text));
    w::button::Style { background: look.bg.map(Background::Color), text_color, border: look.border, shadow: look.shadow, ..w::button::Style::default() }
}

/// `default` with the `button.<kind>` recipe's `padding_x` / `padding_y` applied.
pub fn button_padding(k: ButtonKind, default: impl Into<Padding>) -> Padding { tokens().look(k.key(), StyleState::Base).padding(default.into()) }

pub fn container(s: Surface) -> impl Fn(&Theme) -> w::container::Style { move |theme| surface(&for_theme(theme), s) }

/// A split pane's surface must not cast a shadow into the shared gutter.
pub(crate) fn tile_surface(s: Surface, split: bool) -> impl Fn(&Theme) -> w::container::Style {
    let style = container(s);
    move |theme| {
        let mut look = style(theme);
        if split { look.shadow = iced::Shadow::default(); }
        look
    }
}

fn surface_key(s: Surface) -> StyleKey { StyleKey { component: "container", part: s.as_str() } }

pub(crate) fn surface(t: &TokenSet, s: Surface) -> w::container::Style { boxed(t.look(surface_key(s), StyleState::Base)) }

/// `default` with the `container.<surface>` recipe's `padding_x` / `padding_y` applied.
pub fn surface_padding(s: Surface, default: impl Into<Padding>) -> Padding { tokens().look(surface_key(s), StyleState::Base).padding(default.into()) }

fn boxed(look: Look) -> w::container::Style {
    w::container::Style { background: look.bg.map(Background::Color), text_color: look.fg, border: look.border, shadow: look.shadow, ..w::container::Style::default() }
}

pub fn fill(role: C, radius: f32) -> impl Fn(&Theme) -> w::container::Style {
    move |theme| w::container::Style { background: Some(for_theme(theme).color(role).into()), border: border::rounded(radius), ..w::container::Style::default() }
}

pub fn text(t: Tone) -> impl Fn(&Theme) -> w::text::Style { move |theme| w::text::Style { color: Some(t.color(theme)) } }

pub fn tint(t: Tone) -> impl Fn(&Theme, svg::Status) -> svg::Style { move |theme, _| svg::Style { color: Some(t.color(theme)) } }

const INPUT: StyleKey = StyleKey { component: "input", part: "field" };
const INPUT_BARE: StyleKey = StyleKey { component: "input", part: "bare" };
const EDITOR: StyleKey = StyleKey { component: "editor", part: "field" };
const EDITOR_BARE: StyleKey = StyleKey { component: "editor", part: "bare" };
const PICK: StyleKey = StyleKey { component: "pick", part: "field" };
const CHECK: StyleKey = StyleKey { component: "check", part: "box" };
const SCROLLER: StyleKey = StyleKey { component: "scrollbar", part: "scroller" };
const RAIL: StyleKey = StyleKey { component: "slider", part: "rail" };
const HANDLE: StyleKey = StyleKey { component: "slider", part: "handle" };

fn bare_look(t: &TokenSet, key: StyleKey, state: StyleState) -> Look {
    let mut look = t.look(key, state);
    let spec = t.spec_of(key, state);
    let base = builtin_tokens(t.variant).spec_of(key, state);
    if spec.bg == base.bg { look.bg = None; }
    if (spec.border, spec.border_width) == (base.border, base.border_width) {
        look.border.width = 0.0;
        look.border.color = Color::TRANSPARENT;
    }
    if look.bg.is_none() && look.border.width == 0.0 { look.border = Border::default(); }
    look
}

/// `default` with the `input.field` recipe's `padding_x` / `padding_y` applied.
pub fn input_padding(default: impl Into<Padding>) -> Padding { tokens().look(INPUT, StyleState::Base).padding(default.into()) }

/// `default` with the `editor.field` recipe's `padding_x` / `padding_y` applied (inherits `input.field`).
pub fn editor_padding(default: impl Into<Padding>) -> Padding { tokens().look(EDITOR, StyleState::Base).padding(default.into()) }

/// `default` with the `pick.field` recipe's `padding_x` / `padding_y` applied.
pub fn pick_padding(default: impl Into<Padding>) -> Padding { tokens().look(PICK, StyleState::Base).padding(default.into()) }

pub(crate) fn input_bare_padding(default: impl Into<Padding>) -> Padding { tokens().look(INPUT_BARE, StyleState::Base).padding(default.into()) }
pub(crate) fn editor_bare_padding(default: impl Into<Padding>) -> Padding { tokens().look(EDITOR_BARE, StyleState::Base).padding(default.into()) }

fn input_state(status: text_input::Status) -> StyleState {
    match status {
        text_input::Status::Focused { .. } => StyleState::Focused,
        text_input::Status::Hovered => StyleState::Hover,
        text_input::Status::Disabled => StyleState::Disabled,
        text_input::Status::Active => StyleState::Base,
    }
}

fn input_style(t: &TokenSet, look: Look, state: StyleState) -> text_input::Style {
    let placeholder = t.color(if state == StyleState::Disabled { C::DisabledText } else { C::Text3 });
    text_input::Style {
        background: look.bg.unwrap_or(Color::TRANSPARENT).into(),
        border: look.border,
        icon: placeholder,
        placeholder,
        value: look.fg.unwrap_or(t.color(C::Text)),
        selection: selection(t),
    }
}

pub(crate) fn selection(t: &TokenSet) -> Color { t.color(C::Focus).scale_alpha(t.alpha(AlphaRole::Tint)) }

pub fn input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let t = for_theme(theme);
    let state = input_state(status);
    input_style(&t, t.look(INPUT, state), state)
}

/// A `text_input` over a surface that keeps its own background (the command palette): transparent unless the
/// `input.field` recipe explicitly sets a background or border.
pub fn input_bare(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let t = for_theme(theme);
    let state = input_state(status);
    input_style(&t, bare_look(&t, INPUT_BARE, state), state)
}

/// Text editors from `editor.field`; unset fields inherit `input.field`.
pub fn editor(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    editor_from(&for_theme(theme), EDITOR, editor_state(status))
}

/// Like [`editor`], but for surfaces that keep their own background (the composer): transparent unless the
/// `editor.field` or `input.field` recipe explicitly sets a background or border.
pub fn editor_flat(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    editor_from(&for_theme(theme), EDITOR_BARE, editor_state(status))
}

fn editor_state(status: text_editor::Status) -> StyleState {
    match status {
        text_editor::Status::Focused { .. } => StyleState::Focused,
        text_editor::Status::Disabled => StyleState::Disabled,
        text_editor::Status::Hovered => StyleState::Hover,
        text_editor::Status::Active => StyleState::Base,
    }
}

fn editor_from(t: &TokenSet, key: StyleKey, state: StyleState) -> text_editor::Style {
    let look = if key == EDITOR_BARE { bare_look(t, key, state) } else { t.look(key, state) };
    text_editor::Style {
        background: look.bg.unwrap_or(Color::TRANSPARENT).into(),
        border: look.border,
        placeholder: t.color(if state == StyleState::Disabled { C::DisabledText } else { C::Text3 }),
        value: look.fg.unwrap_or(t.color(C::Text)),
        selection: selection(t),
    }
}

/// Checkboxes from the `check.box` recipe (checked = `selected`); disabled ones fade by `alpha.disabled`.
pub fn check(theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    check_for(&for_theme(theme), status)
}

pub(crate) fn check_for(t: &TokenSet, status: checkbox::Status) -> checkbox::Style {
    let (on, status, a) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, StyleState::Base, 1.0),
        checkbox::Status::Hovered { is_checked } => (is_checked, StyleState::Hover, 1.0),
        checkbox::Status::Disabled { is_checked } => (is_checked, StyleState::Disabled, t.alpha(AlphaRole::Disabled)),
    };
    let state = if on { StyleState::Selected } else { StyleState::Base };
    let mut look = t.look(CHECK, state);
    if let Some(spec) = t.styles.get(&CHECK).and_then(|states| states.0[status as usize]).filter(|_| status != StyleState::Base) {
        if let Some(bg) = spec.bg { look.bg = Some(t.paint(bg)); }
        if let Some(fg) = spec.fg { look.fg = Some(t.paint(fg)); }
        look.border = border_with(t, spec, look.border);
    }
    checkbox::Style {
        background: look.bg.unwrap_or(Color::TRANSPARENT).scale_alpha(a).into(),
        icon_color: look.fg.unwrap_or(t.color(C::OnAccent)).scale_alpha(a),
        border: Border { color: look.border.color.scale_alpha(a), ..look.border },
        text_color: Some(t.color(if status == StyleState::Disabled { C::DisabledText } else { C::Text })),
    }
}

pub(crate) fn pick_field(t: &TokenSet, status: pick_list::Status) -> pick_list::Style {
    let state = match status {
        pick_list::Status::Opened { .. } => StyleState::Focused,
        pick_list::Status::Hovered => StyleState::Hover,
        pick_list::Status::Active => StyleState::Base,
    };
    let look = t.look(PICK, state);
    pick_list::Style {
        text_color: look.fg.unwrap_or(t.color(C::Text)),
        placeholder_color: t.color(C::Text3),
        handle_color: t.color(C::Text2),
        background: look.bg.unwrap_or(Color::TRANSPARENT).into(),
        border: look.border,
    }
}

pub(crate) fn pick_menu(t: &TokenSet) -> menu::Style {
    let popup = t.look(surface_key(Surface::Popup), StyleState::Base);
    // iced calls the option under the pointer “selected” in its menu catalog.
    let hover = t.look(ButtonKind::Row { selected: false }.key(), StyleState::Hover);
    menu::Style {
        background: popup.bg.unwrap_or(Color::TRANSPARENT).into(),
        border: popup.border,
        text_color: popup.fg.unwrap_or(t.color(C::Text)),
        selected_text_color: hover.fg.or(popup.fg).unwrap_or(t.color(C::Text)),
        selected_background: hover.bg.unwrap_or(t.color(C::Hover)).into(),
        shadow: popup.shadow,
    }
}

pub(crate) fn radio(theme: &Theme, status: w::radio::Status) -> w::radio::Style {
    use w::radio::{Status, Style};
    let t = for_theme(theme);
    let (selected, hover) = match status {
        Status::Active { is_selected } => (is_selected, false),
        Status::Hovered { is_selected } => (is_selected, true),
    };
    Style {
        background: (if hover { t.color(C::Hover) } else { Color::TRANSPARENT }).into(),
        dot_color: t.color(C::Accent),
        border_width: 1.0,
        border_color: t.color(if selected { C::Accent } else if hover { C::Text2 } else { C::ControlBorder }),
        text_color: Some(t.color(C::Text)),
    }
}

pub(crate) fn toggler(theme: &Theme, status: w::toggler::Status) -> w::toggler::Style {
    use w::toggler::{Status, Style};
    let t = for_theme(theme);
    let (on, hovered, disabled) = match status {
        Status::Active { is_toggled } => (is_toggled, false, false),
        Status::Hovered { is_toggled } => (is_toggled, true, false),
        Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let opacity = if disabled { t.alpha(AlphaRole::Disabled) } else { 1.0 };
    let paint = |role| t.color(role).scale_alpha(opacity);
    let background = if on {
        let accent = paint(C::Accent);
        if hovered { accent.scale_alpha(t.alpha(AlphaRole::Hover)) } else { accent }
    } else { paint(if hovered { C::Hover } else { C::Raised }) };
    Style {
        background: background.into(),
        foreground: paint(if on { C::OnAccent } else { C::Text2 }).into(),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        background_border_width: if on { 0.0 } else { 1.0 },
        background_border_color: paint(C::ControlBorder),
        text_color: Some(t.color(if disabled { C::DisabledText } else { C::Text })),
        border_radius: None,
        padding_ratio: 0.1,
    }
}

pub fn scrollbar(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    scrollbar_for(&for_theme(theme), status)
}

pub(crate) fn scrollbar_for(t: &TokenSet, status: scrollable::Status) -> scrollable::Style {
    let states = match status {
        scrollable::Status::Active { .. } => [StyleState::Base; 2],
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered, is_horizontal_scrollbar_hovered, .. } => {
            [is_vertical_scrollbar_hovered, is_horizontal_scrollbar_hovered].map(|hover| if hover { StyleState::Hover } else { StyleState::Base })
        }
        scrollable::Status::Dragged { is_vertical_scrollbar_dragged, is_horizontal_scrollbar_dragged, .. } => {
            [is_vertical_scrollbar_dragged, is_horizontal_scrollbar_dragged].map(|drag| if drag { StyleState::Pressed } else { StyleState::Base })
        }
    };
    let rail = |state| {
        let look = t.look(SCROLLER, state);
        let scroller = scrollable::Scroller { background: look.bg.unwrap_or(Color::TRANSPARENT).into(), border: look.border };
        scrollable::Rail { background: None, border: Border::default(), scroller }
    };
    let popup = t.look(surface_key(Surface::Popup), StyleState::Base);
    scrollable::Style {
        container: w::container::Style::default(),
        vertical_rail: rail(states[0]),
        horizontal_rail: rail(states[1]),
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: popup.bg.unwrap_or(Color::TRANSPARENT).into(),
            border: popup.border,
            shadow: popup.shadow,
            icon: popup.fg.unwrap_or(t.color(C::Text)),
        },
    }
}

fn slider_state(status: w::slider::Status) -> StyleState {
    match status {
        w::slider::Status::Active => StyleState::Base,
        w::slider::Status::Hovered => StyleState::Hover,
        w::slider::Status::Dragged => StyleState::Pressed,
    }
}

pub fn appearance_slider(theme: &Theme, status: w::slider::Status) -> w::slider::Style {
    slider(&for_theme(theme), slider_state(status), 4.0, 7.0)
}

pub fn effort_slider(track: f32, knob: f32) -> impl Fn(&Theme, w::slider::Status) -> w::slider::Style {
    move |theme, status| slider(&for_theme(theme), slider_state(status), track, knob)
}

pub fn effort_handle(t: &TokenSet) -> Color { t.look(HANDLE, StyleState::Base).bg.unwrap_or_else(|| t.color(C::EffortHandle)) }

fn slider(t: &TokenSet, state: StyleState, track: f32, knob: f32) -> w::slider::Style {
    let rail = t.spec_of(RAIL, state);
    let filled = rail.fg.map_or_else(|| t.color(C::Accent), |p| t.paint(p));
    let empty = rail.bg.map_or_else(|| t.color(C::Raised), |p| t.paint(p));
    let handle = t.spec_of(HANDLE, state);
    let handle_border = border_with(t, handle, Border::default());
    w::slider::Style {
        rail: w::slider::Rail {
            backgrounds: (filled.into(), empty.into()),
            width: track,
            border: border_with(t, rail, border::rounded(track / 2.0)),
        },
        handle: w::slider::Handle {
            shape: w::slider::HandleShape::Circle { radius: handle.radius.map_or(knob, |r| t.radius(r)) },
            background: handle.bg.map_or_else(|| t.color(C::EffortHandle), |p| t.paint(p)).into(),
            border_width: handle_border.width,
            border_color: handle_border.color,
        },
    }
}

fn border_with(t: &TokenSet, spec: StyleSpec, mut border: Border) -> Border {
    if let Some(paint) = spec.border {
        border.color = t.paint(paint);
        if border.width == 0.0 { border.width = 1.0; }
    }
    if let Some(width) = spec.border_width { border.width = width; }
    if let Some(radius) = spec.radius { border.radius = t.radius(radius).into(); }
    border
}

omgui_util::str_enum! {
    /// Parts of the `meter` recipe: the track, and the fill at normal, warning and danger levels.
    pub MeterPart { Track => "track", Fill => "fill", Warn => "warn", Danger => "danger" }
}

fn meter_look(t: &TokenSet, part: MeterPart) -> Look { t.look(StyleKey { component: "meter", part: part.as_str() }, StyleState::Base) }

/// A container style from a `meter.<part>` recipe.
pub fn meter(part: MeterPart) -> impl Fn(&Theme) -> w::container::Style { move |theme| boxed(meter_look(&for_theme(theme), part)) }

pub(crate) fn meter_padding(part: MeterPart) -> Padding { meter_look(&tokens(), part).padding(Padding::ZERO) }

/// Audio level bars use the `progress.track` and `progress.fill` recipes.
pub fn progress(theme: &Theme) -> w::progress_bar::Style {
    let t = for_theme(theme);
    let track = t.look(StyleKey { component: "progress", part: "track" }, StyleState::Base);
    let fill = t.look(StyleKey { component: "progress", part: "fill" }, StyleState::Base);
    w::progress_bar::Style {
        background: track.bg.unwrap_or_else(|| t.color(C::Raised)).into(),
        bar: fill.bg.unwrap_or_else(|| t.color(C::Accent)).into(),
        border: track.border,
    }
}

pub fn rule(theme: &Theme) -> w::rule::Style {
    rule_for(&for_theme(theme))
}

pub(crate) fn rule_for(t: &TokenSet) -> w::rule::Style {
    rule_color(t.color(C::Line))
}

fn rule_color(color: Color) -> w::rule::Style {
    w::rule::Style { color, radius: 0.0.into(), fill_mode: w::rule::FillMode::Full, snap: true }
}

pub(crate) const TILE_DIVIDER_WIDTH: f32 = 2.0;

pub(crate) fn tile_divider_rule(theme: &Theme) -> w::rule::Style {
    rule_color(for_theme(theme).color(C::LineStrong))
}

pub(crate) fn pane_grid(theme: &Theme) -> w::pane_grid::Style {
    let t = for_theme(theme);
    let focus = t.color(C::Focus);
    w::pane_grid::Style {
        hovered_region: w::pane_grid::Highlight {
            background: focus.scale_alpha(t.alpha(AlphaRole::Tint)).into(),
            border: border::rounded(t.radius(RadiusRole::Row)).width(2).color(focus),
        },
        picked_split: w::pane_grid::Line { color: focus, width: TILE_DIVIDER_WIDTH },
        hovered_split: w::pane_grid::Line { color: t.color(C::ControlBorder), width: TILE_DIVIDER_WIDTH },
    }
}

pub fn composer_fade(theme: &Theme) -> w::container::Style {
    let g = for_theme(theme).color(C::Ground);
    let fade = iced::gradient::Linear::new(iced::Degrees(180.0)).add_stop(0.0, g.scale_alpha(0.0)).add_stop(0.14, g.scale_alpha(0.97)).add_stop(1.0, g);
    w::container::Style { background: Some(Background::Gradient(fade.into())), ..w::container::Style::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::theme::{TokenValue, Variant};

    #[test]
    fn dragging_one_scrollbar_does_not_restyle_the_other_axis() {
        let mut t = (*builtin_tokens(Variant::Dark)).clone();
        t.apply("style.scrollbar.scroller.base.bg", TokenValue::Ref("text.3".into())).unwrap();
        t.apply("style.scrollbar.scroller.pressed.bg", TokenValue::Ref("danger".into())).unwrap();
        let style = scrollbar_for(&t, scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            is_horizontal_scrollbar_dragged: false,
            is_vertical_scrollbar_disabled: false,
            is_horizontal_scrollbar_disabled: false,
        });
        assert_eq!(style.vertical_rail.scroller.background, t.color(C::Danger).into());
        assert_eq!(style.horizontal_rail.scroller.background, t.color(C::Text3).into());
    }

    #[test]
    fn composer_keeps_bare_defaults_but_inherits_field_overrides() {
        let mut t = (*builtin_tokens(Variant::Dark)).clone();
        let composer = |t: &TokenSet| editor_from(t, EDITOR_BARE, StyleState::Focused);
        let plain = composer(&t);
        assert_eq!(plain.background, Color::TRANSPARENT.into());
        assert_eq!(plain.border, Border::default());
        t.apply("style.input.field.base.bg", TokenValue::Ref("danger".into())).unwrap();
        t.apply("style.input.field.base.padding_x", TokenValue::Number(17.0)).unwrap();
        assert_eq!(composer(&t).background, t.color(C::Danger).into());
        assert_eq!(t.look(EDITOR_BARE, StyleState::Base).padding(Padding::ZERO).left, 17.0);
        t.apply("style.editor.field.base.bg", TokenValue::Ref("ok".into())).unwrap();
        assert_eq!(composer(&t).background, t.color(C::Ok).into());
        assert_eq!(t.look(INPUT, StyleState::Base).bg, Some(t.color(C::Danger)));
    }
}
