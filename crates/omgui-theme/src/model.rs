//! Renderer-independent values used by theme tokens and resolved recipes.

/// Straight-alpha sRGB. Channels stay in 0..=1, without quantizing intermediate paints.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self::from_rgba(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::from_rgb(0.0, 0.0, 0.0);
    pub const WHITE: Self = Self::from_rgb(1.0, 1.0, 1.0);

    pub const fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Self { Self { r, g, b, a } }
    pub const fn from_rgb(r: f32, g: f32, b: f32) -> Self { Self::from_rgba(r, g, b, 1.0) }

    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self::from_rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a)
    }

    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Self { Self::from_rgba8(r, g, b, 1.0) }

    pub fn scale_alpha(self, factor: f32) -> Self { Self { a: self.a * factor, ..self } }

    pub fn into_rgba8(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a].map(|channel| (channel * 255.0).round() as u8)
    }
}

pub mod font {
    use std::borrow::Cow;

    /// Built-in names are static; names loaded from theme files belong to the token set.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Family {
        Name(Cow<'static, str>),
        Monospace,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Weight { Thin, ExtraLight, Light, Normal, Medium, Semibold, Bold, ExtraBold, Black }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Style { Normal, Italic, Oblique }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Stretch {
        UltraCondensed, ExtraCondensed, Condensed, SemiCondensed, Normal,
        SemiExpanded, Expanded, ExtraExpanded, UltraExpanded,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Font {
    pub family: font::Family,
    pub weight: font::Weight,
    pub style: font::Style,
    pub stretch: font::Stretch,
}

impl Font {
    pub const MONOSPACE: Self = Self::new(font::Family::Monospace);

    const fn new(family: font::Family) -> Self {
        Self {
            family,
            weight: font::Weight::Normal,
            style: font::Style::Normal,
            stretch: font::Stretch::Normal,
        }
    }

    pub const fn with_name(name: &'static str) -> Self {
        Self::new(font::Family::Name(std::borrow::Cow::Borrowed(name)))
    }
}

/// A face's uniform outline and corner radius, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Border {
    pub color: Color,
    pub width: f32,
    pub radius: f32,
}

/// Offset from the face and blur radius, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub x: f32,
    pub y: f32,
    pub blur_radius: f32,
}
