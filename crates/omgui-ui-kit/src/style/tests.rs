use super::*;
use crate::theme::{TokenValue, Variant, set_active};

#[test]
fn dragging_one_scrollbar_does_not_restyle_the_other_axis() {
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    t.apply("style.scrollbar.scroller.base.bg", TokenValue::Ref("text.3".into())).unwrap();
    t.apply("style.scrollbar.rail.base.bg", TokenValue::Ref("ground".into())).unwrap();
    t.apply("style.scrollbar.rail.pressed.bg", TokenValue::Ref("accent".into())).unwrap();
    t.apply("style.scrollbar.scroller.pressed.bg", TokenValue::Ref("danger".into())).unwrap();
    let style = scrollbar_for(&t, scrollable::Status::Dragged {
        is_vertical_scrollbar_dragged: true,
        is_horizontal_scrollbar_dragged: false,
        is_vertical_scrollbar_disabled: false,
        is_horizontal_scrollbar_disabled: false,
    });
    assert_eq!(style.vertical_rail.scroller.background, t.color(C::Danger).into());
    assert_eq!(style.horizontal_rail.scroller.background, t.color(C::Text3).into());
    assert_eq!(style.vertical_rail.background, Some(t.color(C::Accent).into()));
    assert_eq!(style.horizontal_rail.background, Some(t.color(C::Ground).into()));
}

#[test]
fn composer_keeps_bare_defaults_but_inherits_field_overrides() {
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    let composer = |t: &TokenSet| editor_from(t, EDITOR_BARE, StyleState::Focused.into());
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

#[test]
fn hovered_focused_input_keeps_the_focus_ring_and_hover_fill() {
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    t.apply("style.input.field.hover.bg", TokenValue::Ref("hover".into())).unwrap();
    let theme = t.theme();
    let (hover, idle, focus) = (t.color(C::Hover), t.color(C::Ground), t.color(C::Focus));
    set_active(t);
    let hovered = input(&theme, text_input::Status::Focused { is_hovered: true });
    assert_eq!(hovered.background, hover.into());
    assert_eq!(hovered.border.color, focus);
    let from_keyboard = input(&theme, text_input::Status::Focused { is_hovered: false });
    assert_eq!(from_keyboard.background, idle.into());
    assert_eq!(from_keyboard.border.color, focus);
}

#[test]
fn selected_button_uses_selected_padding() {
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    t.apply("style.button.row.base.padding_x", TokenValue::Number(5.0)).unwrap();
    t.apply("style.button.row.selected.padding_x", TokenValue::Number(15.0)).unwrap();
    set_active(t);
    assert_eq!(button_padding(ButtonKind::Row { selected: true }, Padding::ZERO).left, 15.0);
    assert_eq!(button_padding(ButtonKind::Row { selected: false }, Padding::ZERO).left, 5.0);
}
