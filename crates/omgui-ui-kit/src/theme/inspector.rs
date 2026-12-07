//! Read-only inspection of one resolved style recipe. Layer replay is only used by the inspector.
use super::{AlphaRole, ColorRole, Interaction, Paint, RadiusRole, StyleKey, StyleSpec, StyleState, TokenSet, UserTheme, Variant, builtin_tokens, hex_string, theme_chain};
use omgui_settings::app::Appearance;
use std::fmt;

pub struct Field {
    pub name: &'static str,
    pub value: String,
    pub source: String,
}

/// Inspect an active recipe without installing tokens or affecting normal theme resolution.
pub fn inspect(set: &TokenSet, appearance: &Appearance, key: StyleKey, state: Interaction) -> Vec<Field> {
    inspect_layers(set, &theme_chain(appearance.theme.as_str()), &appearance.overrides, key, state)
}

#[derive(Clone, Copy)]
enum Layer<'a> {
    Builtin(Variant),
    Parent(&'a UserTheme),
    Active(&'a UserTheme),
    Profile,
}

impl fmt::Display for Layer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Builtin(Variant::Light) => f.write_str("Built-in (light)"),
            Self::Builtin(Variant::Dark) => f.write_str("Built-in (dark)"),
            Self::Parent(theme) | Self::Active(theme) => {
                let kind = if matches!(self, Self::Parent(_)) { "Parent" } else { "Active" };
                write!(f, "{kind} theme: {}", theme.name)?;
                if theme.name != theme.id { write!(f, " ({})", theme.id)?; }
                Ok(())
            }
            Self::Profile => f.write_str("Profile override"),
        }
    }
}

#[derive(Clone, Copy)]
enum Value {
    Paint(Paint),
    Radius(RadiusRole),
    Pixels(f32),
    Padding(f32),
}

use Value::{Padding, Pixels};
type RecipeField = (&'static str, fn(&StyleSpec) -> Option<Value>);
const FIELDS: [RecipeField; 18] = [
    ("bg", |s| s.bg.map(Value::Paint)),
    ("fg", |s| s.fg.map(Value::Paint)),
    ("border", |s| s.border.map(Value::Paint)),
    ("border_width", |s| s.border_width.map(Pixels)),
    ("radius", |s| s.radius.map(Value::Radius)),
    ("shadow", |s| s.shadow.map(Value::Paint)),
    ("shadow_x", |s| s.shadow_x.map(Pixels)),
    ("shadow_y", |s| s.shadow_y.map(Pixels)),
    ("shadow_blur", |s| s.shadow_blur.map(Pixels)),
    ("padding_x", |s| s.padding_x.map(Padding)),
    ("padding_y", |s| s.padding_y.map(Padding)),
    ("cut.top_left", |s| s.cut.top_left.map(Pixels)),
    ("cut.top_right", |s| s.cut.top_right.map(Pixels)),
    ("cut.bottom_left", |s| s.cut.bottom_left.map(Pixels)),
    ("cut.bottom_right", |s| s.cut.bottom_right.map(Pixels)),
    ("rail.color", |s| s.rail_color.map(Value::Paint)),
    ("rail.width", |s| s.rail_width.map(Pixels)),
    ("rail.gap", |s| s.rail_gap.map(Pixels)),
];

struct Slot<'a> {
    key: StyleKey,
    state: StyleState,
    sources: [Option<Layer<'a>>; FIELDS.len()],
}

impl Slot<'_> {
    fn raw(&self, set: &TokenSet) -> Option<StyleSpec> {
        set.styles.get(&self.key)?.0[self.state as usize]
    }
}

struct Dependencies<'a> {
    builtin: Layer<'a>,
    colors: [Option<Layer<'a>>; ColorRole::COUNT],
    radii: [Option<Layer<'a>>; RadiusRole::COUNT],
    alphas: [Option<Layer<'a>>; AlphaRole::COUNT],
    spacing: Option<Layer<'a>>,
}

impl<'a> Dependencies<'a> {
    fn color(&self, color: ColorRole, out: &mut String) {
        if let Some(layer) = self.colors[color as usize] {
            self.note(out, "color", color.as_str(), Some(layer));
        } else if let Some(source) = color.syntax_source() && let Some(layer) = self.colors[source as usize] {
            self.note(out, "color", source.as_str(), Some(layer));
        } else if let Some(fallback) = color.fallback() {
            self.paint(fallback, out);
        } else {
            self.note(out, "color", color.as_str(), None);
        }
    }

    fn paint(&self, paint: Paint, out: &mut String) {
        match paint {
            Paint::Role(c) | Paint::Scaled(c, _) => self.color(c, out),
            Paint::Alpha(c, a) => {
                self.color(c, out);
                self.note(out, "alpha", a.as_str(), self.alphas[a as usize]);
            }
            Paint::Literal(_) => {}
        }
    }

    fn note(&self, out: &mut String, kind: &str, name: &str, layer: Option<Layer<'a>>) {
        use fmt::Write;
        let _ = write!(out, "\n{kind}.{name}: {}", layer.unwrap_or(self.builtin));
    }
}

fn inspect_layers(set: &TokenSet, chain: &[UserTheme], overrides: &toml::Table, key: StyleKey, state: Interaction) -> Vec<Field> {
    let mut slots: Vec<_> = set.interaction_slots(key, state).map(|(key, state)| Slot { key, state, sources: [None; FIELDS.len()] }).collect();
    let builtin = Layer::Builtin(set.variant);
    let mut deps = Dependencies {
        builtin,
        colors: [None; ColorRole::COUNT],
        radii: [None; RadiusRole::COUNT],
        alphas: [None; AlphaRole::COUNT],
        spacing: None,
    };
    let mut scratch = None;
    // These fields accept numbers rather than using Options. Pick a marker different from the
    // final value: the last successful declaration is detectable even if it repeats a prior one.
    let marker = |n: f32| if n == 0.0 { 1.0 } else { 0.0 };
    let radii = set.radii.map(marker);
    let alphas = set.alphas.map(marker);
    let spacing = marker(set.space_scale);
    let layers = chain.iter().enumerate().map(|(i, theme)| {
        let source = if i + 1 == chain.len() { Layer::Active(theme) } else { Layer::Parent(theme) };
        (&theme.table, source)
    }).chain(std::iter::once((overrides, Layer::Profile)));
    for (table, layer) in layers {
        let relevant: toml::Table = table.iter().filter(|(key, _)| {
            let (kind, _) = key.split_once('.').unwrap_or((key, ""));
            matches!(kind, "style" | "color" | "radius" | "alpha" | "scale")
        }).map(|(key, value)| (key.clone(), value.clone())).collect();
        if relevant.is_empty() { continue; }
        let scratch = scratch.get_or_insert_with(|| (*builtin_tokens(set.variant)).clone());
        scratch.styles.values_mut().for_each(|states| *states = Default::default());
        scratch.explicit_colors = 0;
        scratch.radii = radii;
        scratch.alphas = alphas;
        scratch.space_scale = spacing;
        // The real parser decides validity and ordering (aliases, shorthands, duplicate writes).
        // Empty slots mark only successful declarations in this layer, including equal values.
        let _ = scratch.apply_table(&relevant);
        for slot in &mut slots {
            if let Some(raw) = slot.raw(scratch) {
                for ((_, get), source) in FIELDS.iter().zip(&mut slot.sources) {
                    if get(&raw).is_some() { *source = Some(layer); }
                }
            }
        }
        for &role in ColorRole::ALL {
            if scratch.is_explicit(role) { deps.colors[role as usize] = Some(layer); }
        }
        for (i, source) in deps.radii.iter_mut().enumerate() {
            if scratch.radii[i] != radii[i] { *source = Some(layer); }
        }
        for (i, source) in deps.alphas.iter_mut().enumerate() {
            if scratch.alphas[i] != alphas[i] { *source = Some(layer); }
        }
        if scratch.space_scale != spacing { deps.spacing = Some(layer); }
    }

    let spec = set.spec_with(key, state);
    let look = set.look_with(key, state);
    FIELDS.iter().enumerate().filter_map(|(i, &(name, get))| {
        let mut source = slots.iter().find(|slot| slot.raw(set).is_some_and(|raw| get(&raw).is_some())).map_or_else(String::new, |slot| {
            format!("{} · {}.{}.{}", slot.sources[i].unwrap_or(builtin), slot.key.component, slot.key.part, slot.state.as_str())
        });
        let value = match get(&spec) {
            Some(Value::Paint(_)) if name == "bg" && look.bg.is_none() => {
                "Transparent (window ground)".into()
            }
            Some(Value::Paint(paint)) => {
                deps.paint(paint, &mut source);
                hex_string(set.paint(paint))
            }
            Some(Value::Radius(role)) => {
                deps.note(&mut source, "radius", role.as_str(), deps.radii[role as usize]);
                px(set.radius(role))
            }
            Some(Padding(n)) => {
                deps.note(&mut source, "scale", "space", deps.spacing);
                px(n * set.space_scale)
            }
            Some(Pixels(n)) => px(n),
            None => {
                let default = match name {
                    "border_width" if spec.border.is_some() => Some(look.border.width),
                    "rail.width" => look.rail.map(|rail| rail.width),
                    "rail.gap" => look.rail.map(|rail| rail.gap),
                    _ => None,
                };
                match default {
                    Some(n) => {
                        source = "Built-in recipe default".into();
                        px(n)
                    }
                    None if name.starts_with("cut.") || name.starts_with("rail.") => return None,
                    None => "Not set".into(),
                }
            }
        };
        Some(Field { name, value, source })
    }).collect()
}

fn px(value: f32) -> String { format!("{value} px") }

#[cfg(test)]
mod tests {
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

    fn resolved(chain: &[UserTheme], overrides: &toml::Table) -> TokenSet {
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
            theme("root", r#"
                [style.button.secondary.hover]
                bg = "accent@hover"
                "border.width" = 2
                [style.button.secondary.base]
                padding = 8
            "#, None),
            theme("middle", r#"
                [alpha]
                hover = 0.4
            "#, Some("root")),
            theme("active", r##"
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
        let chain = [theme("paper", r##"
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
        let chain = [theme("blue", r##"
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
        let chain = [theme("blue", r##"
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
        let chain = [theme("blue", r##"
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
}
