use omgui_theme::{ColorRole as C, Corners, Interaction, Rail, StyleKey, StyleState, TokenSet, TokenValue, Variant, builtin_tokens};

const NEW_SESSION: StyleKey = StyleKey { component: "button", part: "new_session" };
const TAB: StyleKey = StyleKey { component: "tile", part: "tab" };

const LIST: StyleKey = StyleKey { component: "sidebar", part: "list" };

fn with_layers(layers: &[&str]) -> TokenSet {
    let mut t = (*builtin_tokens(Variant::Dark)).clone();
    for layer in layers {
        let errors = t.apply_table(&layer.parse().unwrap());
        assert!(errors.is_empty(), "{errors:?}");
    }
    t
}

#[test]
fn directory_new_session_inverts_the_sidebar_and_keeps_contrast_on_hover_and_press() {
    use omgui_theme::contrast::{luminance, over, ratio};
    use omgui_theme::model::Color;

    let rgba = |color: Color| [color.r, color.g, color.b, color.a];
    for (variant, fill) in [(Variant::Dark, Color::WHITE), (Variant::Light, Color::BLACK)] {
        let t = builtin_tokens(variant);
        assert_eq!(t.look(NEW_SESSION, StyleState::Base).bg, Some(fill));
        let Color { r, g, b, .. } = t.color(C::Side);
        for state in [StyleState::Base, StyleState::Hover, StyleState::Pressed, StyleState::Focused] {
            let look = t.look(NEW_SESSION, state);
            let bg = over(rgba(look.bg.unwrap()), [r, g, b]);
            let fg = over(rgba(look.fg.unwrap()), bg);
            assert!(ratio(luminance(fg), luminance(bg)) >= 4.5, "{variant:?} {state:?}");
        }
    }
}

#[test]
fn component_geometry_layers_and_round_trips_without_losing_zero_cuts() {
    let t = with_layers(&[
        r#"
            scale.space = 2
            style.button.row.base.fg = "ok"
            style.button.row.base.padding_x = 7
            style.button.tab.base.padding_y = 6
            style.button.new_session.base.bg = "accent"
            style.button.new_session.base.fg = "on.accent"
            style.button.new_session.base.cut = { top_left = 4, top_right = 5, bottom_left = 6, bottom_right = 12 }
            style.tile.tab.selected.cut.bottom_right = 9
            style.sidebar.list.base.rail = { color = "accent", width = 2, gap = 3 }
        "#,
        r#"
            style.button.new_session.hover.bg = "accent@hover"
            style.button.new_session.hover.cut.bottom_right = 0
            style.tile.tab.base.cut.top_right = 5
            style.sidebar.list.base.rail.width = 4
        "#,
    ]);
    let base = t.look(NEW_SESSION, StyleState::Base);
    assert_eq!(base.bg, Some(t.color(C::Accent)));
    assert_eq!(base.fg, Some(t.color(C::OnAccent)));
    assert_eq!(base.padding_x, Some(14.0));
    assert_eq!(base.cut, Corners { top_left: 4.0, top_right: 5.0, bottom_left: 6.0, bottom_right: 12.0 });
    let hover = t.look(NEW_SESSION, StyleState::Hover);
    assert_eq!(hover.fg, base.fg);
    assert_eq!(hover.cut, Corners { bottom_right: 0.0, ..base.cut });
    let selected = t.look(TAB, StyleState::Selected);
    assert_eq!(selected.cut, Corners { top_right: 5.0, bottom_right: 9.0, ..Corners::default() });
    assert_eq!(selected.padding_y, Some(12.0));
    let list = t.look(LIST, StyleState::Base);
    assert_eq!(list.rail, Some(Rail { color: t.color(C::Accent), width: 4.0, gap: 3.0 }));

    let exported = toml::to_string(&t.export_table()).unwrap();
    let reloaded = with_layers(&[&exported]);
    assert_eq!(reloaded.look(NEW_SESSION, StyleState::Hover), hover);
    assert_eq!(reloaded.look(TAB, StyleState::Selected), selected);
    assert_eq!(reloaded.look(LIST, StyleState::Base), list);
}

#[test]
fn invalid_or_unsupported_geometry_never_updates_the_recipe() {
    let mut t = with_layers(&[r#"
        style.tile.tab.base.cut.bottom_right = 8
        style.sidebar.list.base.rail = { color = "accent", width = 2 }
    "#]);
    for (path, value) in [
        ("style.tile.tab.base.cut.bottom_right", -1.0),
        ("style.tile.tab.base.cut.bottom_right", f32::INFINITY),
        ("style.tile.tab.base.not_cut.bottom_right", 4.0),
        ("style.tile.tab.extra.base.cut.bottom_right", 4.0),
        ("style.button.row.base.cut.bottom_right", 4.0),
        ("style.sidebar.list.hover.rail.width", 4.0),
        ("style.button.new_session.base.rail.width", 4.0),
        ("style.sidebar.list.base.padding_x", 4.0),
    ] {
        assert!(t.apply(path, TokenValue::Number(value)).is_err(), "accepted {path}: {value}");
    }
    assert_eq!(t.look(TAB, StyleState::Base).cut.bottom_right, 8.0);
    assert_eq!(t.look(LIST, StyleState::Base).rail.unwrap().width, 2.0);
    t.apply("style.sidebar.list.base.rail.width", TokenValue::Number(0.0)).unwrap();
    assert_eq!(t.look(LIST, StyleState::Base).rail, None);
}

#[test]
fn selected_hover_preserves_selection_but_press_focus_and_disabled_can_override() {
    let t = with_layers(&[r#"
        style.tile.tab.selected.bg = "selected"
        style.tile.tab.hover.bg = "hover"
        style.tile.tab.hover.border = "text"
        style.tile.tab.selected_hover.border_width = 2
        style.tile.tab.pressed.bg = "accent"
        style.tile.tab.focused.border = "accent"
        style.tile.tab.disabled.fg = "text.3"
    "#]);
    let hovered = Interaction { selected: true, hovered: true, ..Interaction::default() };
    let look = t.look_with(TAB, hovered);
    assert_eq!(look.bg, Some(t.color(C::Selected)));
    assert_eq!(look.border.color, t.color(C::Text));
    assert_eq!(look.border.width, 2.0);

    let focused_press = Interaction { pressed: true, focused: true, ..hovered };
    let look = t.look_with(TAB, focused_press);
    assert_eq!(look.bg, Some(t.color(C::Accent)));
    assert_eq!(look.border.color, t.color(C::Accent));
    assert_eq!(look.border.width, 2.0);

    let disabled = t.look_with(TAB, Interaction { disabled: true, ..focused_press });
    assert_eq!(disabled.bg, Some(t.color(C::Selected)));
    assert_eq!(disabled.fg, Some(t.color(C::Text3)));
    assert_eq!(disabled.border.width, 0.0);
}
