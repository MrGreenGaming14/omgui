use super::{AlphaRole, ColorRole, LayoutRole, LineRole, RadiusRole, SpaceRole, StyleState, TextRole, Variant};
use omgui_util::error::{Errc, Error};
use iced::font::{Family, Stretch, Style as FontStyle, Weight};
use iced::theme::Palette;
use iced::{Border, Color, Font, Padding, Shadow, Theme, Vector};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    Role(ColorRole),
    Alpha(ColorRole, AlphaRole),
    Scaled(ColorRole, f32),
    Literal(Color),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StyleKey {
    pub component: &'static str,
    pub part: &'static str,
}

/// One state of a style recipe; every field is optional and falls back to the base state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleSpec {
    pub bg: Option<Paint>,
    pub fg: Option<Paint>,
    pub border: Option<Paint>,
    pub border_width: Option<f32>,
    pub radius: Option<RadiusRole>,
    pub shadow: Option<Paint>,
    pub shadow_x: Option<f32>,
    pub shadow_y: Option<f32>,
    pub shadow_blur: Option<f32>,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
}

impl StyleSpec {
    /// `self` laid field by field over `base`.
    fn over(self, base: Self) -> Self {
        Self {
            bg: self.bg.or(base.bg),
            fg: self.fg.or(base.fg),
            border: self.border.or(base.border),
            border_width: self.border_width.or(base.border_width),
            radius: self.radius.or(base.radius),
            shadow: self.shadow.or(base.shadow),
            shadow_x: self.shadow_x.or(base.shadow_x),
            shadow_y: self.shadow_y.or(base.shadow_y),
            shadow_blur: self.shadow_blur.or(base.shadow_blur),
            padding_x: self.padding_x.or(base.padding_x),
            padding_y: self.padding_y.or(base.padding_y),
        }
    }

    fn is_empty(&self) -> bool { *self == Self::default() }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleStates(pub [Option<StyleSpec>; StyleState::COUNT]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub bg: Option<Color>,
    pub fg: Option<Color>,
    pub border: Border,
    pub shadow: Shadow,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
}

impl Look {
    /// `default` with the recipe's horizontal padding on left/right and vertical padding on top/bottom.
    pub fn padding(&self, default: Padding) -> Padding {
        let mut p = default;
        if let Some(x) = self.padding_x {
            p.left = x;
            p.right = x;
        }
        if let Some(y) = self.padding_y {
            p.top = y;
            p.bottom = y;
        }
        p
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TokenValue {
    Color(Color),
    Number(f32),
    Ref(String),
    Alpha { base: String, alpha: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TokenSet {
    pub name: String,
    pub variant: Variant,
    pub colors: [Color; ColorRole::COUNT],
    pub text: [(f32, Font); TextRole::COUNT],
    pub space: [f32; SpaceRole::COUNT],
    pub radii: [f32; RadiusRole::COUNT],
    pub alphas: [f32; AlphaRole::COUNT],
    pub layout: [f32; LayoutRole::COUNT],
    pub styles: HashMap<StyleKey, StyleStates>,
    pub line_height: f32,
    pub lines: [f32; LineRole::COUNT],
    pub text_scale: f32,
    pub space_scale: f32,
    /// Bit `r as usize` is set once a theme or override sets `color.<r>`; unset roles with a fallback follow it.
    pub explicit_colors: u64,
    /// Font files shipped by the source theme folder (`fonts/`), absolute; empty for built-in and flat themes.
    pub fonts: Vec<PathBuf>,
}

const LINE_RANGE: std::ops::RangeInclusive<f32> = 0.8..=3.0;

impl TokenSet {
    pub fn color(&self, r: ColorRole) -> Color {
        match r.fallback() {
            Some(f) if !self.is_explicit(r) => self.color(f),
            _ => self.colors[r as usize],
        }
    }
    pub fn is_explicit(&self, r: ColorRole) -> bool { self.explicit_colors & (1 << r as usize) != 0 }
    pub fn text(&self, r: TextRole) -> f32 { self.text[r as usize].0 * self.text_scale }
    pub fn text_base(&self, r: TextRole) -> f32 { self.text[r as usize].0 }
    pub fn font(&self, r: TextRole) -> Font { self.text[r as usize].1 }
    pub fn space(&self, r: SpaceRole) -> f32 { self.space[r as usize] * self.space_scale }
    pub fn space_base(&self, r: SpaceRole) -> f32 { self.space[r as usize] }
    pub fn radius(&self, r: RadiusRole) -> f32 { self.radii[r as usize] }
    pub fn alpha(&self, r: AlphaRole) -> f32 { self.alphas[r as usize] }
    pub fn layout(&self, r: LayoutRole) -> f32 { self.layout[r as usize] }
    pub fn line(&self, r: LineRole) -> f32 { self.lines[r as usize] }
    pub fn is_dark(&self) -> bool { self.variant == Variant::Dark }

    pub fn paint(&self, p: Paint) -> Color {
        match p {
            Paint::Role(r) => self.color(r),
            Paint::Alpha(r, a) => self.color(r).scale_alpha(self.alpha(a)),
            Paint::Scaled(r, a) => self.color(r).scale_alpha(a),
            Paint::Literal(c) => c,
        }
    }

    pub fn palette(&self) -> Palette {
        let c = |r| self.color(r);
        Palette {
            background: c(ColorRole::Ground),
            text: c(ColorRole::Text),
            primary: c(ColorRole::Accent),
            success: c(ColorRole::Ok),
            warning: c(ColorRole::Warn),
            danger: c(ColorRole::Danger),
        }
    }

    pub fn theme(&self) -> Theme { Theme::custom(self.name.clone(), self.palette()) }

    /// The recipe for `key` in `state`, merged field by field over its base state.
    /// Pressed falls back to the hover recipe when it has none of its own.
    fn spec(&self, key: StyleKey, state: StyleState) -> StyleSpec {
        let states = self.styles.get(&key).copied().unwrap_or_default().0;
        let base = states[0].unwrap_or_default();
        let over = states[state as usize].or(if state == StyleState::Pressed { states[StyleState::Hover as usize] } else { None });
        over.map_or(base, |o| o.over(base))
    }

    /// The recipe a key falls back to for the fields it doesn't set.
    fn fallback(key: StyleKey) -> Option<StyleKey> {
        match (key.component, key.part) {
            ("editor", "field") => Some(StyleKey { component: "input", part: "field" }),
            ("editor", "bare") => Some(StyleKey { component: "editor", part: "field" }),
            ("input", "bare") => Some(StyleKey { component: "input", part: "field" }),
            _ => None,
        }
    }

    /// Whether `key`'s recipe sets `state` itself (pressed counts as set when it falls back to hover).
    fn has_state_entry(&self, key: StyleKey, state: StyleState) -> bool {
        self.styles.get(&key).is_some_and(|s| s.0[state as usize].is_some())
    }

    /// The effective recipe for `key` in `state`: the key's own base/state merge, layered over the
    /// effective recipe of the key it falls back to, so unset fields inherit it. An editor hover
    /// without its own hover entry falls back to the editor base and inherits the input recipe's base
    /// (not its hover highlight), so the default hover stays unchanged.
    pub fn spec_of(&self, key: StyleKey, state: StyleState) -> StyleSpec {
        let own = self.spec(key, state);
        match Self::fallback(key) {
            Some(parent) => {
                let parent_state = if key.component == "editor" && key.part == "field" && state == StyleState::Hover && !self.has_state_entry(key, StyleState::Hover) {
                    StyleState::Base
                } else { state };
                own.over(self.spec_of(parent, parent_state))
            }
            None => own,
        }
    }

    fn look_from(&self, s: StyleSpec) -> Look {
        let radius = s.radius.map_or(0.0, |r| self.radius(r));
        let (color, width) = s.border.map_or((Color::TRANSPARENT, 0.0), |p| (self.paint(p), s.border_width.unwrap_or(1.0)));
        let shadow = Shadow {
            color: s.shadow.map_or(Color::TRANSPARENT, |p| self.paint(p)),
            offset: Vector::new(s.shadow_x.unwrap_or(0.0), s.shadow_y.unwrap_or(0.0)),
            blur_radius: s.shadow_blur.unwrap_or(0.0),
        };
        Look {
            bg: s.bg.map(|p| self.paint(p)),
            fg: s.fg.map(|p| self.paint(p)),
            border: Border { color, width, radius: radius.into() },
            shadow,
            padding_x: s.padding_x.map(|x| x * self.space_scale),
            padding_y: s.padding_y.map(|y| y * self.space_scale),
        }
    }

    /// The effective look for `key` in `state`: unset fields are inherited from the fallback
    /// recipe (`editor.field` from `input.field`; `editor.bare`/`input.bare` from `editor.field`/`input.field`).
    pub fn look(&self, key: StyleKey, state: StyleState) -> Look {
        self.look_from(self.spec_of(key, state))
    }

    pub fn apply(&mut self, key: &str, v: TokenValue) -> Result<(), Error> {
        let bad = |why: &str| Error::new(Errc::InvalidArgument, format!("bad value for `{key}`: {why}"));
        let unknown = || Error::new(Errc::NotFound, format!("unknown theme key `{key}`"));
        let (kind, name) = key.split_once('.').ok_or_else(unknown)?;
        let num = |v: &TokenValue| match v { TokenValue::Number(n) => Ok(*n), _ => Err(bad("expected a number")) };
        let target = match kind {
            "color" => {
                let r = ColorRole::parse(name).ok_or_else(unknown)?;
                self.colors[r as usize] = self.paint(self.to_paint(&v).ok_or_else(|| bad("expected a colour"))?);
                self.explicit_colors |= 1 << r as usize;
                return Ok(());
            }
            "line" => {
                let role = match name {
                    "height" => None,
                    _ => Some(LineRole::parse(name.strip_prefix("height.").unwrap_or(name)).ok_or_else(unknown)?),
                };
                let n = num(&v)?;
                if !LINE_RANGE.contains(&n) {
                    return Err(Error::new(Errc::InvalidArgument, format!("`{key}` must be within [0.8, 3.0]")));
                }
                match role {
                    Some(r) => self.lines[r as usize] = n,
                    None => self.line_height = n,
                }
                return Ok(());
            }
            "text" => TextRole::parse(name).map(|r| &mut self.text[r as usize].0),
            "space" => SpaceRole::parse(name).map(|r| &mut self.space[r as usize]),
            "radius" => RadiusRole::parse(name).map(|r| &mut self.radii[r as usize]),
            "alpha" => AlphaRole::parse(name).map(|r| &mut self.alphas[r as usize]),
            "layout" => LayoutRole::parse(name).map(|r| &mut self.layout[r as usize]),
            "style" => return self.apply_style(name, &v).ok_or_else(|| bad("unknown recipe or value")),
            _ => None,
        };
        *target.ok_or_else(unknown)? = num(&v)?;
        Ok(())
    }

    /// Applies `<component>.<part>.<state>.<field>`, or `<component>.<state>.<field>` when the
    /// component has a `field` part (or only one part); nothing changes when the path or value is bad.
    fn apply_style(&mut self, path: &str, v: &TokenValue) -> Option<()> {
        let mut parts: Vec<&str> = path.split('.').collect();
        // The field may itself be dotted (`border.width`); it always ends the path.
        let field = if parts.len() >= 2 && parts[parts.len() - 2] == "border" && parts[parts.len() - 1] == "width" {
            parts.truncate(parts.len() - 2);
            "border.width"
        } else {
            parts.pop()?
        };
        let state = StyleState::parse(parts.pop()?)?;
        let component = *parts.first()?;
        let part = parts.get(1).copied().unwrap_or("");
        let key = {
            let mut candidates = self.styles.keys().filter(|k| k.component == component);
            match part {
                "" => {
                    if let Some(k) = candidates.clone().find(|k| k.part == "field") {
                        *k
                    } else {
                        let first = candidates.next()?;
                        if candidates.next().is_some() { return None }
                        *first
                    }
                }
                p => *candidates.find(|k| k.part == p)?,
            }
        };
        let number = match v { TokenValue::Number(n) if n.is_finite() => Some(*n), _ => None };
        let size = number.filter(|n| *n >= 0.0);
        let mut spec = self.styles.get(&key)?.0[state as usize].unwrap_or_default();
        match field {
            "bg" => spec.bg = Some(self.to_paint(v)?),
            "fg" => spec.fg = Some(self.to_paint(v)?),
            "border" => spec.border = Some(self.to_paint(v)?),
            "shadow" => spec.shadow = Some(self.to_paint(v)?),
            "radius" => spec.radius = Some(match v { TokenValue::Ref(r) => RadiusRole::parse(r)?, _ => return None }),
            "border_width" | "border.width" => spec.border_width = Some(size?),
            "shadow_x" => spec.shadow_x = Some(number?),
            "shadow_y" => spec.shadow_y = Some(number?),
            "shadow_blur" => spec.shadow_blur = Some(size?),
            "padding" => {
                spec.padding_x = Some(size?);
                spec.padding_y = Some(size?);
            }
            "padding_x" => spec.padding_x = Some(size?),
            "padding_y" => spec.padding_y = Some(size?),
            _ => return None,
        }
        self.styles.get_mut(&key)?.0[state as usize] = Some(spec);
        Some(())
    }

    pub(crate) fn to_paint(&self, v: &TokenValue) -> Option<Paint> {
        Some(match v {
            TokenValue::Color(c) => Paint::Literal(*c),
            TokenValue::Ref(r) => Paint::Role(ColorRole::parse(r)?),
            TokenValue::Alpha { base, alpha } => match (ColorRole::parse(base)?, alpha.parse::<f32>()) {
                (r, Ok(a)) => Paint::Scaled(r, a),
                (r, Err(_)) => Paint::Alpha(r, AlphaRole::parse(alpha)?),
            },
            TokenValue::Number(_) => return None,
        })
    }

    pub fn apply_table(&mut self, t: &toml::Table) -> Vec<Error> {
        let mut flat = Vec::new();
        flatten("", t, &mut flat);
        let mut errors = Vec::new();
        let mut fonts: Vec<(&str, FontPatch)> = Vec::new();
        let mut scales = Vec::new();
        let mut rest = Vec::new();
        for (k, v) in &flat {
            if let Some(path) = k.strip_prefix("font.") {
                if let Err(e) = font_entry(&mut fonts, k, path, v) {
                    errors.push(e);
                }
            } else if k.starts_with("scale.") {
                match v {
                    toml::Value::Integer(i) => scales.push((k, *i as f32)),
                    toml::Value::Float(f) => scales.push((k, *f as f32)),
                    other => errors.push(Error::new(Errc::InvalidArgument, format!("bad value for `{k}`: {other}"))),
                }
            } else {
                rest.push((k, *v));
            }
        }
        for (_, patch) in fonts.iter().filter(|(r, _)| *r == "ui") {
            for i in 0..TextRole::COUNT {
                if TextRole::ALL[i] != TextRole::Mono {
                    self.text[i].1 = patch.apply(self.text[i].1, false);
                }
            }
        }
        for (role, patch) in fonts.iter().filter(|(r, _)| *r != "ui") {
            if let Some(r) = TextRole::parse(role) {
                self.text[r as usize].1 = patch.apply(self.text[r as usize].1, r == TextRole::Mono);
            }
        }
        for (k, value) in scales {
            if !(0.5..=3.0).contains(&value) {
                errors.push(Error::new(Errc::InvalidArgument, format!("`{k}` must be within [0.5, 3.0]")));
                continue;
            }
            match k.as_str() {
                "scale.text" => self.text_scale = value,
                "scale.space" => self.space_scale = value,
                _ => errors.push(Error::new(Errc::NotFound, format!("unknown theme key `{k}`"))),
            }
        }
        let mut values: Vec<_> = rest
            .into_iter()
            .filter_map(|(k, v)| match v {
                toml::Value::String(s) => Some((k, TokenValue::parse(s))),
                toml::Value::Integer(i) => Some((k, TokenValue::Number(*i as f32))),
                toml::Value::Float(f) => Some((k, TokenValue::Number(*f as f32))),
                toml::Value::Array(channels) if let Some(color) = color_array(channels) => Some((k, TokenValue::Color(color))),
                other => {
                    errors.push(Error::new(Errc::InvalidArgument, format!("bad value for `{k}`: {other}")));
                    None
                }
            })
            .collect();
        values.sort_by_key(|(_, v)| matches!(v, TokenValue::Ref(_) | TokenValue::Alpha { .. }));
        errors.extend(values.into_iter().filter_map(|(k, v)| self.apply(k, v).err()));
        errors
    }

    /// Every token with its resolved value, as a theme table (`[color]`, `[text]`, …, `[style.<component>.<part>.<state>]`).
    pub fn export_table(&self) -> toml::Table {
        fn section<R: Copy>(all: &[R], name: impl Fn(R) -> &'static str, value: impl Fn(R) -> toml::Value) -> toml::Value {
            toml::Value::Table(all.iter().map(|r| (name(*r).to_owned(), value(*r))).collect())
        }
        let mut out = toml::Table::new();
        out.insert("color".into(), section(ColorRole::ALL, ColorRole::as_str, |r| color_value(self.color(r))));
        out.insert("text".into(), section(TextRole::ALL, TextRole::as_str, |r| number(self.text_base(r))));
        out.insert("space".into(), section(SpaceRole::ALL, SpaceRole::as_str, |r| number(self.space_base(r))));
        out.insert("radius".into(), section(RadiusRole::ALL, RadiusRole::as_str, |r| number(self.radius(r))));
        out.insert("alpha".into(), section(AlphaRole::ALL, AlphaRole::as_str, |r| number(self.alpha(r))));
        out.insert("layout".into(), section(LayoutRole::ALL, LayoutRole::as_str, |r| number(self.layout(r))));
        let toml::Value::Table(mut line) = section(LineRole::ALL, LineRole::as_str, |r| number(self.line(r))) else { unreachable!() };
        line.insert("height".into(), number(self.line_height));
        out.insert("line".into(), toml::Value::Table(line));
        out.insert("scale".into(), toml::Value::Table([("text".to_owned(), number(self.text_scale)), ("space".to_owned(), number(self.space_scale))].into_iter().collect()));
        out.insert("font".into(), section(TextRole::ALL, TextRole::as_str, |r| export_font(self.font(r))));
        out.insert("style".into(), toml::Value::Table(self.export_styles(None)));
        out
    }

    pub(super) fn export_styles(&self, baseline: Option<&Self>) -> toml::Table {
        let mut style = toml::Table::new();
        for (key, states) in &self.styles {
            for (i, spec) in states.0.iter().enumerate() {
                let Some(spec) = spec.filter(|s| !s.is_empty()) else { continue };
                if baseline.and_then(|t| t.styles.get(key)).and_then(|s| s.0[i]) == Some(spec) { continue }
                let path = [key.component, key.part, StyleState::ALL[i].as_str()];
                let mut table = &mut style;
                for segment in path {
                    let entry = table.entry(segment.to_owned()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
                    let toml::Value::Table(inner) = entry else { unreachable!() };
                    table = inner;
                }
                export_spec(&spec, table);
            }
        }
        style
    }
}

fn number(v: f32) -> toml::Value {
    // Go through the shortest decimal form so 0.55f32 is written as 0.55, not 0.550000011920929.
    toml::Value::Float(v.to_string().parse::<f64>().unwrap_or(f64::from(v)))
}

fn paint_value(p: Paint) -> toml::Value {
    toml::Value::String(match p {
        Paint::Role(r) => r.as_str().to_owned(),
        Paint::Alpha(r, a) => format!("{r}@{a}"),
        Paint::Scaled(r, f) => format!("{r}@{f}"),
        Paint::Literal(c) => return color_value(c),
    })
}

pub(super) fn color_value(c: Color) -> toml::Value {
    let rounded = hex_string(c);
    if hex(&rounded[1..]) == Some(c) { return toml::Value::String(rounded) }
    toml::Value::Array([c.r, c.g, c.b, c.a].into_iter().map(number).collect())
}

fn color_array(values: &[toml::Value]) -> Option<Color> {
    let [r, g, b, a] = values else { return None };
    let component = |v: &toml::Value| {
        let n = v.as_float().or_else(|| v.as_integer().map(|n| n as f64))?;
        (0.0..=1.0).contains(&n).then_some(n as f32)
    };
    Some(Color::from_rgba(component(r)?, component(g)?, component(b)?, component(a)?))
}

fn export_spec(s: &StyleSpec, out: &mut toml::Table) {
    let paints = [("bg", s.bg), ("fg", s.fg), ("border", s.border), ("shadow", s.shadow)];
    for (field, p) in paints {
        if let Some(p) = p { out.insert(field.into(), paint_value(p)); }
    }
    if let Some(r) = s.radius { out.insert("radius".into(), toml::Value::String(r.as_str().to_owned())); }
    let numbers = [("border_width", s.border_width), ("shadow_x", s.shadow_x), ("shadow_y", s.shadow_y), ("shadow_blur", s.shadow_blur), ("padding_x", s.padding_x), ("padding_y", s.padding_y)];
    for (field, n) in numbers {
        if let Some(n) = n { out.insert(field.into(), number(n)); }
    }
}

pub(crate) fn export_font(f: Font) -> toml::Value {
    let family = toml::Value::String(font_name(f).unwrap_or("default").to_owned());
    if (f.weight, f.style, f.stretch) == (Weight::Normal, FontStyle::Normal, Stretch::Normal) { return family }
    let mut t = toml::Table::new();
    t.insert("family".into(), family);
    if f.weight != Weight::Normal { t.insert("weight".into(), toml::Value::String(weight_name(f.weight).into())); }
    if f.style != FontStyle::Normal { t.insert("style".into(), toml::Value::String(style_name(f.style).into())); }
    if f.stretch != Stretch::Normal { t.insert("stretch".into(), toml::Value::String(stretch_name(f.stretch).into())); }
    toml::Value::Table(t)
}

/// What one `font.<role>` entry (string or table) changes.
#[derive(Default)]
struct FontPatch {
    family: Option<String>,
    weight: Option<Weight>,
    style: Option<FontStyle>,
    stretch: Option<Stretch>,
}

impl FontPatch {
    fn apply(&self, mut font: Font, mono: bool) -> Font {
        if let Some(fam) = &self.family {
            font.family = match fam.as_str() {
                "default" if mono => Family::Monospace,
                "default" => Family::SansSerif,
                name => family(name).family,
            };
        }
        if let Some(w) = self.weight { font.weight = w; }
        if let Some(s) = self.style { font.style = s; }
        if let Some(s) = self.stretch { font.stretch = s; }
        font
    }
}

/// Records one flattened `font.<role>[.<field>]` entry into `fonts`.
fn font_entry<'a>(fonts: &mut Vec<(&'a str, FontPatch)>, key: &str, path: &'a str, v: &toml::Value) -> Result<(), Error> {
    let bad = |why: &str| Error::new(Errc::InvalidArgument, format!("bad value for `{key}`: {why}"));
    let unknown = || Error::new(Errc::NotFound, format!("unknown theme key `{key}`"));
    let (role, field) = path.split_once('.').map_or((path, None), |(r, f)| (r, Some(f)));
    if role != "ui" && TextRole::parse(role).is_none() { return Err(unknown()) }
    let text = || v.as_str().ok_or_else(|| bad("expected a string"));
    let i = match fonts.iter().position(|(r, _)| *r == role) {
        Some(i) => i,
        None => {
            fonts.push((role, FontPatch::default()));
            fonts.len() - 1
        }
    };
    let patch = &mut fonts[i].1;
    match field {
        None | Some("family") => patch.family = Some(text()?.to_owned()),
        Some("weight") => {
            patch.weight = Some(match v {
                toml::Value::Integer(n) => weight_number(*n),
                toml::Value::Float(n) if n.fract() == 0.0 => weight_number(*n as i64),
                toml::Value::String(s) => parse_weight(s),
                _ => None,
            }
            .ok_or_else(|| bad("expected thin, extralight, light, normal, medium, semibold, bold, extrabold, black or 100-900"))?)
        }
        Some("style") => patch.style = Some(parse_style(text()?).ok_or_else(|| bad("expected normal, italic or oblique"))?),
        Some("stretch") => patch.stretch = Some(parse_stretch(text()?).ok_or_else(|| bad("expected a stretch such as condensed, normal or expanded"))?),
        Some(_) => return Err(unknown()),
    }
    Ok(())
}

const WEIGHTS: [(Weight, &str); 9] = [
    (Weight::Thin, "thin"), (Weight::ExtraLight, "extralight"), (Weight::Light, "light"), (Weight::Normal, "normal"), (Weight::Medium, "medium"),
    (Weight::Semibold, "semibold"), (Weight::Bold, "bold"), (Weight::ExtraBold, "extrabold"), (Weight::Black, "black"),
];

const STRETCHES: [(Stretch, &str); 9] = [
    (Stretch::UltraCondensed, "ultracondensed"), (Stretch::ExtraCondensed, "extracondensed"), (Stretch::Condensed, "condensed"),
    (Stretch::SemiCondensed, "semicondensed"), (Stretch::Normal, "normal"), (Stretch::SemiExpanded, "semiexpanded"),
    (Stretch::Expanded, "expanded"), (Stretch::ExtraExpanded, "extraexpanded"), (Stretch::UltraExpanded, "ultraexpanded"),
];

fn weight_number(n: i64) -> Option<Weight> {
    if !(100..=900).contains(&n) { return None }
    Some(WEIGHTS[((n + 50) / 100 - 1).clamp(0, 8) as usize].0)
}

fn parse_weight(s: &str) -> Option<Weight> {
    let s = s.trim().to_ascii_lowercase();
    if s == "regular" { return Some(Weight::Normal) }
    if let Ok(n) = s.parse::<i64>() { return weight_number(n) }
    WEIGHTS.iter().find(|(_, name)| *name == s).map(|(w, _)| *w)
}

fn weight_name(w: Weight) -> &'static str { WEIGHTS.iter().find(|(v, _)| *v == w).map_or("normal", |(_, n)| n) }

fn parse_style(s: &str) -> Option<FontStyle> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(FontStyle::Normal),
        "italic" => Some(FontStyle::Italic),
        "oblique" => Some(FontStyle::Oblique),
        _ => None,
    }
}

fn style_name(s: FontStyle) -> &'static str {
    match s {
        FontStyle::Normal => "normal",
        FontStyle::Italic => "italic",
        FontStyle::Oblique => "oblique",
    }
}

fn parse_stretch(s: &str) -> Option<Stretch> {
    let s = s.trim().to_ascii_lowercase();
    STRETCHES.iter().find(|(_, name)| *name == s).map(|(v, _)| *v)
}

fn stretch_name(s: Stretch) -> &'static str { STRETCHES.iter().find(|(v, _)| *v == s).map_or("normal", |(_, n)| n) }

pub(super) fn flatten<'a>(prefix: &str, t: &'a toml::Table, out: &mut Vec<(String, &'a toml::Value)>) {
    for (k, v) in t {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            toml::Value::Table(inner) => flatten(&key, inner, out),
            v => out.push((key, v)),
        }
    }
}

impl TokenValue {
    pub fn parse(s: &str) -> Self {
        let s = s.trim();
        if let Some(c) = s.strip_prefix('#').and_then(hex) { return Self::Color(c) }
        if let Ok(n) = s.parse() { return Self::Number(n) }
        match s.split_once('@') {
            Some((base, alpha)) => Self::Alpha { base: base.trim().to_owned(), alpha: alpha.trim().to_owned() },
            None => Self::Ref(s.to_owned()),
        }
    }
}

fn hex(s: &str) -> Option<Color> {
    let v = u32::from_str_radix(s, 16).ok()?;
    let b = |shift: u32| ((v >> shift) & 0xff) as u8;
    match s.len() {
        6 => Some(Color::from_rgb8(b(16), b(8), b(0))),
        8 => Some(Color::from_rgba8(b(24), b(16), b(8), f32::from(b(0)) / 255.0)),
        _ => None,
    }
}
static FAMILIES: LazyLock<Mutex<HashMap<String, &'static str>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Interns `name` into a leaked `'static str` so fonts can borrow it forever.
pub fn family(name: &str) -> Font {
    let mut map = FAMILIES.lock().unwrap_or_else(|e| e.into_inner());
    let leaked = map.entry(name.to_owned()).or_insert_with(|| Box::leak(Box::from(name)));
    Font::with_name(leaked)
}

/// The family name of a named font; `None` for the generic default / monospace families.
pub fn font_name(f: Font) -> Option<&'static str> {
    match f.family {
        Family::Name(name) => Some(name),
        _ => None,
    }
}

pub fn override_value<'a>(t: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    if let Some(v) = t.get(key) { return Some(v) }
    key.rmatch_indices('.').find_map(|(i, _)| {
        let inner = t.get(&key[..i])?.as_table()?;
        override_value(inner, &key[i + 1..])
    })
}

pub fn set_override(t: &mut toml::Table, key: &str, value: Option<toml::Value>) {
    t.remove(key);
    if let Some((head, tail)) = key.split_once('.') {
        if let Some(toml::Value::Table(inner)) = t.get_mut(head) {
            set_override(inner, tail, None);
            if inner.is_empty() { t.remove(head); }
        }
    }
    if let Some(v) = value { t.insert(key.to_owned(), v); }
}

pub fn hex_string(c: Color) -> String {
    let [r, g, b, a] = c.into_rgba8();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}
