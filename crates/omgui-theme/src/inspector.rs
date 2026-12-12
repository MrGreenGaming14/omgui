//! Read-only inspection of one resolved style recipe. Layer replay is only used by the inspector.
use super::{AlphaRole, ColorRole, Interaction, Paint, RadiusRole, StyleKey, StyleSpec, StyleState, ThemeCatalog, TokenSet, UserTheme, Variant, builtin_tokens, hex_string};
use omgui_settings::app::Appearance;
use std::fmt;

pub struct Field {
    pub name: &'static str,
    pub value: String,
    pub source: String,
}

/// Inspect a recipe using the same catalog that resolved the appearance.
pub fn inspect(catalog: &ThemeCatalog, set: &TokenSet, appearance: &Appearance, key: StyleKey, state: Interaction) -> Vec<Field> {
    inspect_layers(set, &catalog.theme_chain(appearance.theme.as_str()), &appearance.overrides, key, state)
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

fn inspect_layers(set: &TokenSet, chain: &[&UserTheme], overrides: &toml::Table, key: StyleKey, state: Interaction) -> Vec<Field> {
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
mod tests;
