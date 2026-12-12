use super::*;

fn theme(id: &str, table: &str, extends: Option<&str>) -> UserTheme {
    UserTheme {
        id: id.into(),
        name: id.into(),
        base: Variant::Dark,
        table: toml::from_str(table).unwrap(),
        fonts: Vec::new(),
        folder: None,
        extends: extends.map(str::to_owned),
    }
}

fn resolved(chain: &[&UserTheme], overrides: &toml::Table) -> TokenSet {
    let mut set = (*builtin_tokens(Variant::Dark)).clone();
    for theme in chain {
        let _ = set.apply_table(&theme.table);
    }
    let _ = set.apply_table(overrides);
    set
}

fn expect(fields: &[Field], name: &str, value: &str, source: &str) {
    let field = fields.iter().find(|f| f.name == name).unwrap();
    assert_eq!(field.value, value, "{name}");
    assert_eq!(field.source, source, "{name}");
}

#[test]
fn precedence_is_per_field_and_uses_the_state_slot_before_the_layer() {
    let chain = [
        &theme("root", r#"
                [style.button.secondary.hover]
                bg = "accent@hover"
                "border.width" = 2
                [style.button.secondary.base]
                padding = 8
            "#, None),
        &theme("middle", r#"
                [alpha]
                hover = 0.4
            "#, Some("root")),
        &theme("active", r##"
                [color]
                accent = "#112233"
                [style.button.secondary.hover]
                fg = "#aabbcc"
                [style.button.secondary.base]
                padding_x = 8
            "##, Some("middle")),
    ];
    let overrides = toml::from_str(r##"
            [scale]
            space = 1.5
            [style.button.secondary.base]
            bg = "#000000"
            [style.button.secondary.hover]
            "border.width" = -1
            padding_y = 4
        "##).unwrap();
    let key = StyleKey { component: "button", part: "secondary" };
    let set = resolved(&chain, &overrides);
    let fields = inspect_layers(&set, &chain, &overrides, key, StyleState::Hover.into());
    expect(&fields, "bg", "#11223366", "Parent theme: root · button.secondary.hover\ncolor.accent: Active theme: active\nalpha.hover: Parent theme: middle");
    expect(&fields, "fg", "#aabbcc", "Active theme: active · button.secondary.hover");
    expect(&fields, "border_width", "2 px", "Parent theme: root · button.secondary.hover");
    expect(&fields, "padding_x", "12 px", "Active theme: active · button.secondary.base\nscale.space: Profile override");
    expect(&fields, "padding_y", "6 px", "Profile override · button.secondary.hover\nscale.space: Profile override");
    expect(&fields, "border", &hex_string(set.color(ColorRole::ControlBorder)),
        "Built-in (dark) · button.secondary.base\ncolor.line.control: Built-in (dark)");
}

#[test]
fn syntax_color_reports_the_terminal_override_only_when_it_supplies_the_color() {
    let chain = [&theme("paper", r##"
            [style.button.secondary.base]
            fg = "syntax.keyword"
        "##, None)];
    let key = StyleKey { component: "button", part: "secondary" };
    let overrides = toml::from_str(r##"color."term.5" = "#5f4a90""##).unwrap();
    let with_override = inspect_layers(&resolved(&chain, &overrides), &chain, &overrides, key, StyleState::Base.into());
    expect(&with_override, "fg", "#5f4a90", "Active theme: paper · button.secondary.base\ncolor.term.5: Profile override");

    let overrides = toml::Table::new();
    let set = resolved(&chain, &overrides);
    let from_builtin = inspect_layers(&set, &chain, &overrides, key, StyleState::Base.into());
    expect(&from_builtin, "fg", &hex_string(set.color(ColorRole::SyntaxKeyword)),
        "Active theme: paper · button.secondary.base\ncolor.syntax.keyword: Built-in (dark)");
}

#[test]
fn editor_hover_uses_the_input_base_until_an_editor_hover_entry_exists() {
    let chain = [&theme("blue", r##"
            [style.input.base]
            border = "#123456"
            [style.input.hover]
            border = "#abcdef"
        "##, None)];
    let key = StyleKey { component: "editor", part: "field" };
    let mut overrides = toml::Table::new();
    let inspect_hover = |overrides: &toml::Table| {
        inspect_layers(&resolved(&chain, overrides), &chain, overrides, key, StyleState::Hover.into())
    };
    expect(&inspect_hover(&overrides), "border", "#123456", "Active theme: blue · input.field.base");
    overrides.insert("style.editor.field.hover.fg".into(), toml::Value::String("text".into()));
    expect(&inspect_hover(&overrides), "border", "#abcdef", "Active theme: blue · input.field.hover");
}

#[test]
fn selected_hover_combines_selected_fields_with_hover_feedback() {
    let chain = [&theme("blue", r##"
            [style.button.tab.selected]
            border = "#003399"
            bg = "#112233"
            [style.button.tab.hover]
            bg = "#333333"
            shadow_x = 2
            [style.tile.tab.selected_hover.cut]
            top_left = 6
        "##, None)];
    let overrides = toml::from_str(r##"
            [style.tile.tab.selected_hover]
            fg = "#aaddff"
        "##).unwrap();
    let key = StyleKey { component: "tile", part: "tab" };
    let fields = inspect_layers(&resolved(&chain, &overrides), &chain, &overrides, key, StyleState::SelectedHover.into());
    expect(&fields, "border", "#003399", "Active theme: blue · button.tab.selected");
    expect(&fields, "bg", "#112233", "Active theme: blue · button.tab.selected");
    expect(&fields, "shadow_x", "2 px", "Active theme: blue · button.tab.hover");
    expect(&fields, "fg", "#aaddff", "Profile override · tile.tab.selected_hover");
    expect(&fields, "cut.top_left", "6 px", "Active theme: blue · tile.tab.selected_hover");
}

#[test]
fn disabled_fields_win_over_pointer_and_focus_feedback_but_keep_selection() {
    let chain = [&theme("blue", r##"
            [style.button.tab.selected]
            bg = "#112233"
            [style.button.tab.selected_hover]
            bg = "#445566"
            [style.button.tab.focused]
            fg = "#778899"
        "##, None)];
    let overrides = toml::from_str(r##"
            [style.button.tab.disabled]
            fg = "#aabbcc"
        "##).unwrap();
    let key = StyleKey { component: "button", part: "tab" };
    let state = Interaction { selected: true, hovered: true, focused: true, disabled: true, ..Default::default() };
    let fields = inspect_layers(&resolved(&chain, &overrides), &chain, &overrides, key, state);
    expect(&fields, "bg", "#112233", "Active theme: blue · button.tab.selected");
    expect(&fields, "fg", "#aabbcc", "Profile override · button.tab.disabled");
}
