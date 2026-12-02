use super::{AlphaRole, ColorRole, LayoutRole, RadiusRole, SpaceRole, StyleState, TextRole, Variant};
use omgui_util::error::{Errc, Error};
use iced::theme::Palette;
use iced::{Border, Color, Font, Theme};
use std::collections::HashMap;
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleSpec {
    pub bg: Option<Paint>,
    pub fg: Option<Paint>,
    pub border: Option<(Paint, f32)>,
    pub radius: Option<RadiusRole>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleStates(pub [Option<StyleSpec>; StyleState::COUNT]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub bg: Option<Color>,
    pub fg: Option<Color>,
    pub border: Border,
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
    pub text_scale: f32,
    pub space_scale: f32,
}

impl TokenSet {
    pub fn color(&self, r: ColorRole) -> Color { self.colors[r as usize] }
    pub fn text(&self, r: TextRole) -> f32 { self.text[r as usize].0 * self.text_scale }
    pub fn text_base(&self, r: TextRole) -> f32 { self.text[r as usize].0 }
    pub fn font(&self, r: TextRole) -> Font { self.text[r as usize].1 }
    pub fn space(&self, r: SpaceRole) -> f32 { self.space[r as usize] * self.space_scale }
    pub fn space_base(&self, r: SpaceRole) -> f32 { self.space[r as usize] }
    pub fn radius(&self, r: RadiusRole) -> f32 { self.radii[r as usize] }
    pub fn alpha(&self, r: AlphaRole) -> f32 { self.alphas[r as usize] }
    pub fn layout(&self, r: LayoutRole) -> f32 { self.layout[r as usize] }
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

    pub fn look(&self, key: StyleKey, state: StyleState) -> Look {
        let states = self.styles.get(&key).copied().unwrap_or_default().0;
        let base = states[0].unwrap_or_default();
        let over = states[state as usize].or(if state == StyleState::Pressed { states[StyleState::Hover as usize] } else { None });
        let s = over.map_or(base, |o| StyleSpec {
            bg: o.bg.or(base.bg),
            fg: o.fg.or(base.fg),
            border: o.border.or(base.border),
            radius: o.radius.or(base.radius),
        });
        let (bc, bw) = s.border.map_or((Color::TRANSPARENT, 0.0), |(p, w)| (self.paint(p), w));
        let radius = s.radius.map_or(0.0, |r| self.radius(r));
        Look { bg: s.bg.map(|p| self.paint(p)), fg: s.fg.map(|p| self.paint(p)), border: Border { color: bc, width: bw, radius: radius.into() } }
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

    fn apply_style(&mut self, path: &str, v: &TokenValue) -> Option<()> {
        let (rest, field) = path.rsplit_once('.')?;
        let (key, state) = rest.rsplit_once('.')?;
        let state = StyleState::parse(state)?;
        let key = *self.styles.keys().find(|k| format!("{}.{}", k.component, k.part) == key)?;
        let paint = self.to_paint(v);
        let radius = match v { TokenValue::Ref(r) => RadiusRole::parse(r), _ => None };
        let spec = self.styles.get_mut(&key)?.0[state as usize].get_or_insert_default();
        match field {
            "bg" => spec.bg = Some(paint?),
            "fg" => spec.fg = Some(paint?),
            "border" => spec.border = Some((paint?, spec.border.map_or(1.0, |b| b.1))),
            "radius" => spec.radius = Some(radius?),
            _ => return None,
        }
        Some(())
    }

    fn to_paint(&self, v: &TokenValue) -> Option<Paint> {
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
        let mut fonts = Vec::new();
        let mut scales = Vec::new();
        let mut rest = Vec::new();
        for (k, v) in flat {
            if let Some(role) = k.strip_prefix("font.") {
                match v {
                    toml::Value::String(s) => fonts.push((role.to_owned(), s.clone())),
                    other => errors.push(Error::new(Errc::InvalidArgument, format!("bad value for `{k}`: {other}"))),
                }
            } else if k.starts_with("scale.") {
                match v {
                    toml::Value::Integer(i) => scales.push((k, *i as f32)),
                    toml::Value::Float(f) => scales.push((k, *f as f32)),
                    other => errors.push(Error::new(Errc::InvalidArgument, format!("bad value for `{k}`: {other}"))),
                }
            } else {
                rest.push((k, v));
            }
        }
        for (_, fam) in fonts.iter().filter(|(r, _)| r.as_str() == "ui") {
            for i in 0..TextRole::COUNT {
                if TextRole::ALL[i] != TextRole::Mono {
                    self.text[i].1 = if fam.as_str() == "default" { Font::DEFAULT } else { family(fam) };
                }
            }
        }
        for (role, fam) in fonts.iter().filter(|(r, _)| r.as_str() != "ui") {
            if let Some(r) = TextRole::parse(role) {
                self.text[r as usize].1 = if fam.as_str() == "default" {
                    if r == TextRole::Mono { Font::MONOSPACE } else { Font::DEFAULT }
                } else {
                    family(fam)
                };
            } else {
                errors.push(Error::new(Errc::NotFound, format!("unknown theme key `font.{role}`")));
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
                other => {
                    errors.push(Error::new(Errc::InvalidArgument, format!("bad value for `{k}`: {other}")));
                    None
                }
            })
            .collect();
        values.sort_by_key(|(_, v)| matches!(v, TokenValue::Ref(_) | TokenValue::Alpha { .. }));
        errors.extend(values.into_iter().filter_map(|(k, v)| {
            if k == "line.height" {
                return match v {
                    TokenValue::Number(n) if (0.8..=3.0).contains(&n) => { self.line_height = n; None }
                    TokenValue::Number(_) => Some(Error::new(Errc::InvalidArgument, "`line.height` must be within [0.8, 3.0]")),
                    _ => Some(Error::new(Errc::InvalidArgument, "bad value for `line.height`: expected a number")),
                };
            }
            self.apply(&k, v).err()
        }));
        errors
    }
}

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

pub fn override_value<'a>(t: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    if let Some(v) = t.get(key) { return Some(v) }
    let (head, tail) = key.split_once('.')?;
    match t.get(head) {
        Some(toml::Value::Table(inner)) => override_value(inner, tail),
        _ => None,
    }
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
