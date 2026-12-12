use std::collections::BTreeMap;

use serde::Serialize;

use super::{Values, fields, numbers, recipe_key};
use crate::model::Color;
use crate::{Interaction, Paint, StyleKey, StyleSpec, StyleState, TokenSet, hex_string};

#[derive(Serialize)]
#[serde(transparent)]
pub struct Recipes(BTreeMap<String, Recipe>);

impl Recipes {
    /// Look up a semantic part (e.g. `button.primary`) without serializing a snapshot.
    pub fn style(&self, part: &str, state: Interaction) -> Option<&BTreeMap<&'static str, String>> {
        let recipe = self.0.get(part)?;
        let mask = state.selected as usize | if state.disabled {
            16
        } else {
            (state.hovered as usize) << 1 | (state.pressed as usize) << 2 | (state.focused as usize) << 3
        };
        Some(&recipe.faces[recipe.states[mask] as usize])
    }

    /// Use when a host cannot paint the theme's background decoration.
    pub fn solid_background(&self) -> Option<&str> {
        self.0.get("container.ground")?.solid_bg.as_deref()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Recipe {
    states: [u8; 18],
    faces: Vec<BTreeMap<&'static str, String>>,
    // The renderer may reject a ground asset. In that case keep the solid surface.
    #[serde(skip_serializing_if = "Option::is_none")]
    solid_bg: Option<String>,
}

// Wire v1: the four independent enabled flags, plus disabled with/without selection.
fn interaction(mask: usize) -> Interaction {
    Interaction {
        selected: mask & 1 != 0,
        hovered: mask & 2 != 0,
        pressed: mask & 4 != 0,
        focused: mask & 8 != 0,
        disabled: mask & 16 != 0,
    }
}

/// Stop at the winning field even if it was built in. A theme name is display
/// text, never a reliable way to decide whether the theme authored a field.
pub(super) fn origin<'a>(set: &TokenSet, declared: &'a Values, key: StyleKey, state: Interaction, field: &str) -> Option<&'a str> {
    if declared.is_empty() { return None; }
    let (slot, state) = set.interaction_slots(key, state).find(|&(slot, state)| {
        let Some(spec) = set.styles.get(&slot).and_then(|slots| slots.0[state as usize]) else { return false };
        match field {
            "bg" => spec.bg.is_some(),
            "fg" => spec.fg.is_some(),
            "border" => spec.border.is_some(),
            "shadow" => spec.shadow.is_some(),
            "rail.color" => spec.rail_color.is_some(),
            "radius" => spec.radius.is_some(),
            _ => numbers(spec).iter().any(|&(name, value)| name == field && value.is_some()),
        }
    })?;
    declared.get(&recipe_key(slot, state, field)).map(String::as_str)
}

pub(super) fn resolve(set: &TokenSet, declared: &Values) -> Recipes {
    Recipes(set.styles.keys().map(|&key| {
        let base = set.spec_of(key, StyleState::Base);
        let bare = matches!((key.component, key.part), ("editor" | "input", "bare"));
        let ground = (key.component, key.part) == ("container", "ground") && set.active_ground().is_some();
        let mut solid_bg = None;
        let mut specs: Vec<StyleSpec> = Vec::new();
        let states = std::array::from_fn(|mask| {
            let state = interaction(mask);
            let mut spec = if mask == 0 { base } else { set.spec_with(key, state) };
            // State changes must not reflow the control.
            spec.padding_x = base.padding_x;
            spec.padding_y = base.padding_y;
            if bare {
                let authored = |field| origin(set, declared, key, state, field).is_some();
                if !authored("bg") { spec.bg = Some(Paint::Literal(Color::TRANSPARENT)); }
                if !authored("border") && !authored("border_width") {
                    spec.border = Some(Paint::Literal(Color::TRANSPARENT));
                    spec.border_width = Some(0.0);
                }
            }
            if ground && let Some(bg) = spec.bg && set.look_with(key, state).bg.is_none() {
                if mask == 0 { solid_bg = Some(hex_string(set.paint(bg))); }
                spec.bg = Some(Paint::Literal(Color::TRANSPARENT));
            }
            specs.iter().position(|s| *s == spec).unwrap_or_else(|| {
                specs.push(spec);
                specs.len() - 1
            }) as u8
        });
        let faces = specs.into_iter().map(|spec| {
            let mut face = BTreeMap::new();
            fields(set, spec, |name, value| { face.insert(name, value); });
            face
        }).collect();
        (format!("{}.{}", key.component, key.part), Recipe { states, faces, solid_bg })
    }).collect())
}
