//! Shared theme resolution serialized as inert literals for the Electron renderer.
use std::collections::BTreeMap;

use iced::font::{Stretch, Style, Weight};
use omgui_settings::app::Appearance;
use omgui_util::error::Error;

use crate::tokens::flatten;
use crate::{AlphaRole, ColorRole, LayoutRole, LineRole, Paint, RadiusRole, SpaceRole, StyleKey, StyleSpec, StyleState, TextRole, TokenSet, Variant, font_name, hex_string, resolve_traced};

pub type Values = BTreeMap<String, String>;

pub struct WireTokens {
    pub values: Values,
    pub overrides: Values,
    pub sources: Values,
    /// Only populated fields in actual engine slots, for composing independent CSS states.
    pub recipe_slots: Values,
}

pub fn resolve(appearance: &Appearance, preferred: Variant) -> (TokenSet, WireTokens, Vec<Error>) {
    let mut declared = Values::new();
    let (set, errors) = resolve_traced(appearance, preferred, |set, theme, key| {
        let owner = theme.map_or("Profile override", |theme| theme.name.as_str());
        set.canonical_keys(key, |key| { declared.insert(key.to_owned(), owner.to_owned()); });
    });
    let builtin = format!("Built-in ({})", set.variant.as_str());
    let mut values = Values::new();
    let mut sources = Values::new();
    {
        let mut add = |key: String, value: String, source: Option<&str>| {
            sources.insert(key.clone(), source.or_else(|| declared.get(&key).map(String::as_str)).unwrap_or(&builtin).to_owned());
            values.insert(key, value);
        };
        for &role in ColorRole::ALL {
            let key = format!("color.{role}");
            let source = declared.get(&key).or_else(|| {
                let fallback = match role.fallback() {
                    Some(Paint::Role(other) | Paint::Alpha(other, _)) => Some(other),
                    _ => None,
                };
                let mut role = role.syntax_source().or(fallback)?;
                loop {
                    if let Some(source) = declared.get(&format!("color.{role}")) { break Some(source); }
                    match role.fallback() {
                        Some(Paint::Role(other)) => role = other,
                        _ => break None,
                    }
                }
            });
            add(key, hex_string(set.color(role)), source.map(String::as_str));
        }
        for &r in SpaceRole::ALL { add(format!("space.{r}"), set.space(r).to_string(), None); }
        for &r in RadiusRole::ALL { add(format!("radius.{r}"), set.radius(r).to_string(), None); }
        for &r in AlphaRole::ALL { add(format!("alpha.{r}"), set.alpha(r).to_string(), None); }
        for &r in LineRole::ALL { add(format!("line.{r}"), set.line(r).to_string(), None); }
        for &r in LayoutRole::ALL { add(format!("layout.{r}"), set.layout(r).to_string(), None); }
        for &r in TextRole::ALL { add(format!("text.{r}"), set.text(r).to_string(), None); }
        for (name, role) in TextRole::ALL.iter().map(|&r| (r.as_str(), r)).chain([("ui", TextRole::Body)]) {
            let f = set.font(role);
            let family = font_name(f).unwrap_or(if role == TextRole::Mono { "monospace" } else { "sans-serif" });
            let family_key = format!("font.{name}.family");
            add(format!("font.{name}"), family.to_owned(), declared.get(&family_key).map(String::as_str));
            add(family_key, family.to_owned(), None);
            add(format!("font.{name}.weight"), weight(f.weight).to_string(), None);
            add(format!("font.{name}.style"), style(f.style).to_owned(), None);
            add(format!("font.{name}.stretch"), stretch(f.stretch).to_owned(), None);
        }
        let mut add_value = |key: &str, value: String| add(key.to_owned(), value, None);
        for (key, value) in [
            ("line.height", set.line_height), ("scale.text", set.text_scale), ("scale.space", set.space_scale),
            ("window.opacity", set.window.opacity), ("icon.scale", set.icon.scale),
            ("motion.shimmer.band", set.motion.shimmer_band), ("motion.spinner.turns", set.motion.spinner_turns),
        ] { add_value(key, value.to_string()); }
        for (key, paint) in [("window.caption.bg", set.window.caption_bg), ("window.caption.fg", set.window.caption_fg), ("window.border", set.window.border)] {
            add_value(key, set.chrome(paint).map_or_else(|| "system".to_owned(), hex_string));
        }
        add_value("window.backdrop", set.window.backdrop.as_str().to_owned());
        add_value("window.plain", set.window.plain.to_string());
        add_value("window.glass", set.window.glass.to_string());
        add_value("icon.set", if set.icon.dir.is_some() { "custom" } else { "lucide" }.to_owned());
        if let Some(stroke) = set.icon.stroke { add_value("icon.stroke", stroke.to_string()); }
        add_value("motion.shimmer.cycle", set.motion.shimmer_cycle_ms.to_string());
        add_value("motion.frame", set.motion.frame_ms.to_string());
        if let Some(ground) = &set.ground {
            if let Some(path) = &ground.image && let Some(name) = path.file_name() {
                add_value("window.ground.image", format!("images/{}", name.to_string_lossy()));
            }
            add_value("window.ground.fit", ground.fit.as_str().to_owned());
            add_value("window.ground.align", ground.align.as_str().to_owned());
            add_value("window.ground.opacity", ground.opacity.to_string());
            add_value("window.ground.min_contrast", ground.min_contrast.to_string());
            add_value("window.ground.attach", ground.attach.as_str().to_owned());
            if let Some(tint) = ground.tint { add_value("window.ground.tint", hex_string(set.paint(tint))); }
            if let Some(gradient) = &ground.gradient {
                add_value("window.ground.gradient.angle", gradient.angle.to_string());
                if !gradient.stops.is_empty() {
                    let stops: Vec<_> = gradient.stops.iter().map(|&(paint, at)| (hex_string(set.paint(paint)), at)).collect();
                    add_value("window.ground.gradient.stops", serde_json::to_string(&stops).expect("validated stops"));
                }
            }
            if let Some(pattern) = &ground.pattern {
                add_value("window.ground.pattern.kind", pattern.kind.as_str().to_owned());
                add_value("window.ground.pattern.color", hex_string(set.paint(pattern.color)));
                add_value("window.ground.pattern.spacing", (pattern.spacing * set.space_scale).to_string());
                add_value("window.ground.pattern.size", pattern.size.to_string());
                add_value("window.ground.pattern.seed", pattern.seed.to_string());
            }
        }
    }
    let mut recipe_slots = Values::new();
    for (&key, slots) in &set.styles {
        for (&state, spec) in StyleState::ALL.iter().zip(slots.0) {
            if let Some(spec) = spec {
                fields(&set, spec, |field, value| { recipe_slots.insert(recipe_key(key, state, field), value); });
            }
        }
    }
    for &key in set.styles.keys() {
        for &state in StyleState::ALL {
            let spec = set.spec_of(key, state);
            let look = set.look(key, state);
            let mut add = |field, value| {
                let source = set.recipe_slots(key, state).find_map(|(slot, state)| {
                    let key = recipe_key(slot, state, field);
                    recipe_slots.contains_key(&key).then(|| declared.get(&key).map_or(builtin.as_str(), String::as_str))
                }).unwrap_or(&builtin);
                let key = recipe_key(key, state, field);
                sources.insert(key.clone(), source.to_owned());
                values.insert(key, value);
            };
            fields(&set, spec, |field, value| {
                add(field, if field == "bg" && look.bg.is_none() { "#00000000".to_owned() } else { value });
            });
            if spec.border.is_some() && spec.border_width.is_none() { add("border_width", look.border.width.to_string()); }
            if let Some(rail) = look.rail {
                if spec.rail_width.is_none() { add("rail.width", rail.width.to_string()); }
                if spec.rail_gap.is_none() { add("rail.gap", rail.gap.to_string()); }
            }
        }
    }
    let mut overrides = Vec::new();
    flatten("", &appearance.overrides, &mut overrides);
    let overrides = overrides.into_iter().map(|(key, value)| (key, value.as_str().map_or_else(|| value.to_string(), str::to_owned))).collect();
    (set, WireTokens { values, overrides, sources, recipe_slots }, errors)
}

fn recipe_key(key: StyleKey, state: StyleState, field: &str) -> String {
    format!("style.{}.{}.{}.{field}", key.component, key.part, state.as_str())
}

fn fields(set: &TokenSet, spec: StyleSpec, mut add: impl FnMut(&'static str, String)) {
    for (key, paint) in [("bg", spec.bg), ("fg", spec.fg), ("border", spec.border), ("shadow", spec.shadow), ("rail.color", spec.rail_color)] {
        if let Some(paint) = paint { add(key, hex_string(set.paint(paint))); }
    }
    if let Some(r) = spec.radius { add("radius", set.radius(r).to_string()); }
    for (key, n) in numbers(spec) {
        if let Some(n) = n { add(key, (if key.starts_with("padding_") { n * set.space_scale } else { n }).to_string()); }
    }
}

fn numbers(spec: StyleSpec) -> [(&'static str, Option<f32>); 12] {
    [
        ("border_width", spec.border_width), ("shadow_x", spec.shadow_x), ("shadow_y", spec.shadow_y),
        ("shadow_blur", spec.shadow_blur), ("padding_x", spec.padding_x), ("padding_y", spec.padding_y),
        ("cut.top_left", spec.cut.top_left), ("cut.top_right", spec.cut.top_right),
        ("cut.bottom_left", spec.cut.bottom_left), ("cut.bottom_right", spec.cut.bottom_right),
        ("rail.width", spec.rail_width), ("rail.gap", spec.rail_gap),
    ]
}

fn weight(w: Weight) -> u16 {
    match w {
        Weight::Thin => 100, Weight::ExtraLight => 200, Weight::Light => 300, Weight::Normal => 400,
        Weight::Medium => 500, Weight::Semibold => 600, Weight::Bold => 700, Weight::ExtraBold => 800, Weight::Black => 900,
    }
}

fn style(s: Style) -> &'static str {
    match s { Style::Normal => "normal", Style::Italic => "italic", Style::Oblique => "oblique" }
}

fn stretch(s: Stretch) -> &'static str {
    match s {
        Stretch::UltraCondensed => "ultra-condensed", Stretch::ExtraCondensed => "extra-condensed",
        Stretch::Condensed => "condensed", Stretch::SemiCondensed => "semi-condensed", Stretch::Normal => "normal",
        Stretch::SemiExpanded => "semi-expanded", Stretch::Expanded => "expanded", Stretch::ExtraExpanded => "extra-expanded",
        Stretch::UltraExpanded => "ultra-expanded",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_round_trips_as_a_boolean_with_literal_wire_values() {
        let mut appearance = Appearance::default();
        let (_, wire, _) = resolve(&appearance, Variant::Dark);
        assert_eq!(wire.values["window.glass"], "false");

        appearance.overrides = toml::from_str("window.glass = true\nwindow.plain = true").unwrap();
        let (set, wire, errors) = resolve(&appearance, Variant::Dark);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(wire.values["window.glass"], "true");
        assert_eq!(wire.values["window.plain"], "true");
        assert_eq!(wire.sources["window.glass"], "Profile override");

        let exported = set.export_table();
        assert_eq!(crate::override_value(&exported, "window.glass"), Some(&toml::Value::Boolean(true)));
        let mut reloaded = (*crate::builtin_tokens(Variant::Dark)).clone();
        let errors = reloaded.apply_table(&exported);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(reloaded.window.glass);
    }

    #[test]
    fn only_boolean_glass_overrides_replace_an_existing_layer() {
        let mut set = (*crate::builtin_tokens(Variant::Dark)).clone();
        let layer = |value| toml::from_str(&format!("window.glass = {value}")).unwrap();
        assert!(set.apply_table(&layer("true")).is_empty());

        for input in [r#""false""#, "0", "[false]", "{}"] {
            let errors = set.apply_table(&layer(input));
            assert!(matches!(errors.as_slice(), [error] if error.code == omgui_util::error::Errc::InvalidArgument
                && error.msg.contains("window.glass")), "{input}: {errors:?}");
            assert!(set.window.glass, "{input} replaced the theme's glass value");
        }

        assert!(set.apply_table(&layer("false")).is_empty());
        assert!(!set.window.glass);
    }
}
