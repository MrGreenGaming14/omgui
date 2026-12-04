//! Theme parts (`a:theme`), colour maps and DrawingML colour resolution to concrete RGBA.

use super::model::Color;
use super::xml::Node;
use std::collections::HashMap;

const SCHEME_NAMES: [&str; 12] =
    ["dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
/// Office 2013–2022 theme, used when a deck has no theme part.
const OFFICE_COLORS: [u32; 12] =
    [0x000000, 0xFFFFFF, 0x44546A, 0xE7E6E6, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5, 0x70AD47, 0x0563C1, 0x954F72];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theme {
    pub colors: HashMap<String, [u8; 3]>,
    /// Major (headings) and minor (body) latin typefaces.
    pub major: String,
    pub minor: String,
    /// `fmtScheme` lists, indexed by style matrix references (1-based).
    pub fills: Vec<Node>,
    pub lines: Vec<Node>,
    pub effects: Vec<Node>,
    pub bg_fills: Vec<Node>,
}

impl Default for Theme {
    fn default() -> Self {
        let colors = SCHEME_NAMES.iter().zip(OFFICE_COLORS).map(|(n, c)| ((*n).to_owned(), rgb_of(c))).collect();
        Self {
            colors,
            major: "Calibri Light".into(),
            minor: "Calibri".into(),
            fills: Vec::new(),
            lines: Vec::new(),
            effects: Vec::new(),
            bg_fills: Vec::new(),
        }
    }
}

fn rgb_of(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

fn hex(v: &str) -> Option<[u8; 3]> {
    let v = u32::from_str_radix(v.trim(), 16).ok().filter(|_| v.trim().len() == 6)?;
    Some(rgb_of(v))
}

impl Theme {
    pub fn parse(root: &Node) -> Self {
        let mut theme = Self::default();
        let Some(elements) = root.child("themeElements") else { return theme };
        if let Some(scheme) = elements.child("clrScheme") {
            for entry in &scheme.children {
                let rgb = entry.children.iter().find_map(|c| match c.name.as_str() {
                    "srgbClr" => hex(c.attr("val")?),
                    "sysClr" => c.attr("lastClr").and_then(hex).or_else(|| system_color(c.attr("val")?)),
                    _ => None,
                });
                if let Some(rgb) = rgb {
                    theme.colors.insert(entry.name.clone(), rgb);
                }
            }
        }
        if let Some(fonts) = elements.child("fontScheme") {
            let latin = |name| fonts.path(&[name, "latin"]).and_then(|l| l.attr("typeface")).filter(|t| !t.is_empty());
            if let Some(major) = latin("majorFont") {
                theme.major = major.to_owned();
            }
            if let Some(minor) = latin("minorFont") {
                theme.minor = minor.to_owned();
            }
        }
        if let Some(fmt) = elements.child("fmtScheme") {
            let list = |name| fmt.child(name).map(|l| l.children.clone()).unwrap_or_default();
            theme.fills = list("fillStyleLst");
            theme.lines = list("lnStyleLst");
            theme.effects = list("effectStyleLst");
            theme.bg_fills = list("bgFillStyleLst");
        }
        theme
    }

    /// Resolves a typeface reference: `+mj-lt`/`+mn-lt` (and the ea/cs variants) to the theme fonts.
    pub fn font(&self, typeface: &str) -> String {
        match typeface {
            t if t.starts_with("+mj") => self.major.clone(),
            t if t.starts_with("+mn") => self.minor.clone(),
            t => t.to_owned(),
        }
    }
}

fn system_color(name: &str) -> Option<[u8; 3]> {
    Some(match name {
        "windowText" | "btnText" | "captionText" | "menuText" | "infoText" => [0, 0, 0],
        "window" | "btnHighlight" | "menu" | "highlightText" => [255, 255, 255],
        "btnFace" | "menuBar" | "3dLight" => [240, 240, 240],
        "highlight" | "hotLight" => [0, 120, 215],
        "grayText" | "btnShadow" => [109, 109, 109],
        "infoBk" => [255, 255, 225],
        _ => return None,
    })
}

/// `p:clrMap` / `p:clrMapOvr`: maps `bg1`, `tx1`, `bg2`, `tx2`, accents and links to theme slots.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ClrMap(pub HashMap<String, String>);

impl Default for ClrMap {
    fn default() -> Self {
        let pairs = [("bg1", "lt1"), ("tx1", "dk1"), ("bg2", "lt2"), ("tx2", "dk2")];
        Self(pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect())
    }
}

impl ClrMap {
    pub fn parse(node: &Node) -> Self {
        let mut map = Self::default();
        for (k, v) in &node.attrs {
            if !k.contains(':') {
                map.0.insert(k.clone(), v.clone());
            }
        }
        map
    }

    /// `p:clrMapOvr`: `overrideClrMapping` replaces the map, `masterClrMapping` keeps it.
    pub fn overridden(&self, ovr: Option<&Node>) -> Self {
        match ovr.and_then(|o| o.child("overrideClrMapping")) {
            Some(map) => Self::parse(map),
            None => self.clone(),
        }
    }
}

/// Colour resolution context: theme, colour map and the `phClr` of the style reference being applied.
#[derive(Copy, Clone)]
pub(crate) struct Colors<'a> {
    pub theme: &'a Theme,
    pub map: &'a ClrMap,
    pub placeholder: Option<Color>,
}

impl<'a> Colors<'a> {
    pub fn with_placeholder(self, placeholder: Option<Color>) -> Self {
        Self { placeholder, ..self }
    }

    /// A scheme slot (`tx1`, `accent3`, `dk2`, …) through the colour map.
    pub fn scheme(&self, name: &str) -> Color {
        let slot = self.map.0.get(name).map_or(name, String::as_str);
        let [r, g, b] = self.theme.colors.get(slot).copied().unwrap_or([0, 0, 0]);
        Color([r, g, b, 255])
    }

    /// The first colour element among `parent`'s children.
    pub fn color_in(&self, parent: &Node) -> Option<Color> {
        parent.children.iter().find_map(|c| self.color(c))
    }

    /// A colour element (`srgbClr`, `schemeClr`, `sysClr`, `prstClr`, `hslClr`, `scrgbClr`) with its transforms.
    pub fn color(&self, node: &Node) -> Option<Color> {
        let base = match node.name.as_str() {
            "srgbClr" => {
                let [r, g, b] = hex(node.attr("val")?)?;
                Color([r, g, b, 255])
            }
            "schemeClr" => match node.attr("val")? {
                "phClr" => self.placeholder.unwrap_or(Color([0, 0, 0, 255])),
                name => self.scheme(name),
            },
            "sysClr" => {
                let [r, g, b] = node.attr("lastClr").and_then(hex).or_else(|| system_color(node.attr("val")?))?;
                Color([r, g, b, 255])
            }
            "prstClr" => {
                let [r, g, b] = preset_color(node.attr("val")?)?;
                Color([r, g, b, 255])
            }
            "hslClr" => {
                let pct = |n| node.num(n).unwrap_or(0.0) / 100_000.0;
                let (r, g, b) = hsl_to_rgb(node.num("hue").unwrap_or(0.0) / 60_000.0, pct("sat"), pct("lum"));
                Color([to_byte(r), to_byte(g), to_byte(b), 255])
            }
            "scrgbClr" => {
                let pct = |n| linear_to_srgb(node.num(n).unwrap_or(0.0) / 100_000.0);
                Color([to_byte(pct("r")), to_byte(pct("g")), to_byte(pct("b")), 255])
            }
            _ => return None,
        };
        Some(transform(base, &node.children))
    }
}

fn to_byte(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d <= f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

/// `h` in degrees.
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
}

/// Applies DrawingML colour transforms in document order.
pub(crate) fn transform(base: Color, transforms: &[Node]) -> Color {
    let [r, g, b, a] = base.0.map(|v| f64::from(v) / 255.0);
    let (mut rgb, mut a) = ([r, g, b], a);
    for t in transforms {
        let v = t.num("val").unwrap_or(0.0) / 100_000.0;
        let hsl = |rgb: [f64; 3], f: &dyn Fn(f64, f64, f64) -> (f64, f64, f64)| {
            let (h, s, l) = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
            let (h, s, l) = f(h, s, l);
            let (r, g, b) = hsl_to_rgb(h, s, l);
            [r, g, b]
        };
        let degrees = t.num("val").unwrap_or(0.0) / 60_000.0;
        rgb = match t.name.as_str() {
            "lumMod" => hsl(rgb, &|h, s, l| (h, s, l * v)),
            "lumOff" => hsl(rgb, &|h, s, l| (h, s, l + v)),
            "lum" => hsl(rgb, &|h, s, _| (h, s, v)),
            "satMod" => hsl(rgb, &|h, s, l| (h, s * v, l)),
            "satOff" => hsl(rgb, &|h, s, l| (h, s + v, l)),
            "sat" => hsl(rgb, &|h, _, l| (h, v, l)),
            "hueMod" => hsl(rgb, &|h, s, l| (h * v, s, l)),
            "hueOff" => hsl(rgb, &|h, s, l| (h + degrees, s, l)),
            "hue" => hsl(rgb, &|_, s, l| (degrees, s, l)),
            "comp" => hsl(rgb, &|h, s, l| (h + 180.0, s, l)),
            "tint" => rgb.map(|c| linear_to_srgb(srgb_to_linear(c) * v + (1.0 - v))),
            "shade" => rgb.map(|c| linear_to_srgb(srgb_to_linear(c) * v)),
            "inv" => rgb.map(|c| 1.0 - c),
            "gray" => [0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]; 3],
            "red" => [v, rgb[1], rgb[2]],
            "green" => [rgb[0], v, rgb[2]],
            "blue" => [rgb[0], rgb[1], v],
            "redMod" => [rgb[0] * v, rgb[1], rgb[2]],
            "greenMod" => [rgb[0], rgb[1] * v, rgb[2]],
            "blueMod" => [rgb[0], rgb[1], rgb[2] * v],
            "redOff" => [rgb[0] + v, rgb[1], rgb[2]],
            "greenOff" => [rgb[0], rgb[1] + v, rgb[2]],
            "blueOff" => [rgb[0], rgb[1], rgb[2] + v],
            "alpha" => {
                a = v;
                rgb
            }
            "alphaMod" => {
                a *= v;
                rgb
            }
            "alphaOff" => {
                a += v;
                rgb
            }
            _ => rgb,
        }
        .map(|c| c.clamp(0.0, 1.0));
    }
    Color([to_byte(rgb[0]), to_byte(rgb[1]), to_byte(rgb[2]), to_byte(a)])
}

/// `prstClr` names are CSS colour names with `dk`/`lt`/`med` abbreviations.
fn preset_color(name: &str) -> Option<[u8; 3]> {
    let lower = name.to_ascii_lowercase();
    let full = if let Some(rest) = lower.strip_prefix("dk") {
        format!("dark{rest}")
    } else if let Some(rest) = lower.strip_prefix("lt") {
        format!("light{rest}")
    } else if let Some(rest) = lower.strip_prefix("med") {
        if rest.starts_with("ium") { lower.clone() } else { format!("medium{rest}") }
    } else {
        lower
    };
    let full = full.replace("grey", "gray");
    CSS_COLORS.iter().find(|(n, _)| *n == full).map(|(_, c)| rgb_of(*c))
}

const CSS_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xF0F8FF), ("antiquewhite", 0xFAEBD7), ("aqua", 0x00FFFF), ("aquamarine", 0x7FFFD4),
    ("azure", 0xF0FFFF), ("beige", 0xF5F5DC), ("bisque", 0xFFE4C4), ("black", 0x000000),
    ("blanchedalmond", 0xFFEBCD), ("blue", 0x0000FF), ("blueviolet", 0x8A2BE2), ("brown", 0xA52A2A),
    ("burlywood", 0xDEB887), ("cadetblue", 0x5F9EA0), ("chartreuse", 0x7FFF00), ("chocolate", 0xD2691E),
    ("coral", 0xFF7F50), ("cornflowerblue", 0x6495ED), ("cornsilk", 0xFFF8DC), ("crimson", 0xDC143C),
    ("cyan", 0x00FFFF), ("darkblue", 0x00008B), ("darkcyan", 0x008B8B), ("darkgoldenrod", 0xB8860B),
    ("darkgray", 0xA9A9A9), ("darkgreen", 0x006400), ("darkkhaki", 0xBDB76B), ("darkmagenta", 0x8B008B),
    ("darkolivegreen", 0x556B2F), ("darkorange", 0xFF8C00), ("darkorchid", 0x9932CC), ("darkred", 0x8B0000),
    ("darksalmon", 0xE9967A), ("darkseagreen", 0x8FBC8F), ("darkslateblue", 0x483D8B), ("darkslategray", 0x2F4F4F),
    ("darkturquoise", 0x00CED1), ("darkviolet", 0x9400D3), ("deeppink", 0xFF1493), ("deepskyblue", 0x00BFFF),
    ("dimgray", 0x696969), ("dodgerblue", 0x1E90FF), ("firebrick", 0xB22222), ("floralwhite", 0xFFFAF0),
    ("forestgreen", 0x228B22), ("fuchsia", 0xFF00FF), ("gainsboro", 0xDCDCDC), ("ghostwhite", 0xF8F8FF),
    ("gold", 0xFFD700), ("goldenrod", 0xDAA520), ("gray", 0x808080), ("green", 0x008000),
    ("greenyellow", 0xADFF2F), ("honeydew", 0xF0FFF0), ("hotpink", 0xFF69B4), ("indianred", 0xCD5C5C),
    ("indigo", 0x4B0082), ("ivory", 0xFFFFF0), ("khaki", 0xF0E68C), ("lavender", 0xE6E6FA),
    ("lavenderblush", 0xFFF0F5), ("lawngreen", 0x7CFC00), ("lemonchiffon", 0xFFFACD), ("lightblue", 0xADD8E6),
    ("lightcoral", 0xF08080), ("lightcyan", 0xE0FFFF), ("lightgoldenrodyellow", 0xFAFAD2), ("lightgray", 0xD3D3D3),
    ("lightgreen", 0x90EE90), ("lightpink", 0xFFB6C1), ("lightsalmon", 0xFFA07A), ("lightseagreen", 0x20B2AA),
    ("lightskyblue", 0x87CEFA), ("lightslategray", 0x778899), ("lightsteelblue", 0xB0C4DE), ("lightyellow", 0xFFFFE0),
    ("lime", 0x00FF00), ("limegreen", 0x32CD32), ("linen", 0xFAF0E6), ("magenta", 0xFF00FF),
    ("maroon", 0x800000), ("mediumaquamarine", 0x66CDAA), ("mediumblue", 0x0000CD), ("mediumorchid", 0xBA55D3),
    ("mediumpurple", 0x9370DB), ("mediumseagreen", 0x3CB371), ("mediumslateblue", 0x7B68EE),
    ("mediumspringgreen", 0x00FA9A), ("mediumturquoise", 0x48D1CC), ("mediumvioletred", 0xC71585),
    ("midnightblue", 0x191970), ("mintcream", 0xF5FFFA), ("mistyrose", 0xFFE4E1), ("moccasin", 0xFFE4B5),
    ("navajowhite", 0xFFDEAD), ("navy", 0x000080), ("oldlace", 0xFDF5E6), ("olive", 0x808000),
    ("olivedrab", 0x6B8E23), ("orange", 0xFFA500), ("orangered", 0xFF4500), ("orchid", 0xDA70D6),
    ("palegoldenrod", 0xEEE8AA), ("palegreen", 0x98FB98), ("paleturquoise", 0xAFEEEE), ("palevioletred", 0xDB7093),
    ("papayawhip", 0xFFEFD5), ("peachpuff", 0xFFDAB9), ("peru", 0xCD853F), ("pink", 0xFFC0CB),
    ("plum", 0xDDA0DD), ("powderblue", 0xB0E0E6), ("purple", 0x800080), ("red", 0xFF0000),
    ("rosybrown", 0xBC8F8F), ("royalblue", 0x4169E1), ("saddlebrown", 0x8B4513), ("salmon", 0xFA8072),
    ("sandybrown", 0xF4A460), ("seagreen", 0x2E8B57), ("seashell", 0xFFF5EE), ("sienna", 0xA0522D),
    ("silver", 0xC0C0C0), ("skyblue", 0x87CEEB), ("slateblue", 0x6A5ACD), ("slategray", 0x708090),
    ("snow", 0xFFFAFA), ("springgreen", 0x00FF7F), ("steelblue", 0x4682B4), ("tan", 0xD2B48C),
    ("teal", 0x008080), ("thistle", 0xD8BFD8), ("tomato", 0xFF6347), ("turquoise", 0x40E0D0),
    ("violet", 0xEE82EE), ("wheat", 0xF5DEB3), ("white", 0xFFFFFF), ("whitesmoke", 0xF5F5F5),
    ("yellow", 0xFFFF00), ("yellowgreen", 0x9ACD32),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::pptx::xml::parse;

    #[test]
    fn colours_resolve_through_the_map_and_transforms() {
        let theme = Theme::parse(&parse(concat!(
            r#"<a:theme xmlns:a="a"><a:themeElements><a:clrScheme name="x"><a:dk1><a:sysClr val="windowText" lastClr="111111"/></a:dk1>"#,
            r#"<a:lt1><a:srgbClr val="FEFEFE"/></a:lt1><a:accent1><a:srgbClr val="4472C4"/></a:accent1></a:clrScheme>"#,
            r#"<a:fontScheme name="f"><a:majorFont><a:latin typeface="Aptos Display"/></a:majorFont><a:minorFont><a:latin typeface="Aptos"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#
        )).unwrap());
        assert_eq!((theme.font("+mj-lt"), theme.font("+mn-lt"), theme.font("Arial")), ("Aptos Display".into(), "Aptos".into(), "Arial".into()));
        let swapped = ClrMap::parse(&parse(r#"<p:clrMap bg1="dk1" tx1="lt1" bg2="lt2" tx2="dk2"/>"#).unwrap());
        let (map, ph) = (ClrMap::default(), Some(Color([10, 20, 30, 255])));
        let colors = Colors { theme: &theme, map: &map, placeholder: None };
        let color = |xml: &str| colors.color(&parse(xml).unwrap()).unwrap().0;
        assert_eq!(color(r#"<a:schemeClr val="tx1"/>"#), [0x11, 0x11, 0x11, 255]);
        assert_eq!(Colors { map: &swapped, ..colors }.color(&parse(r#"<a:schemeClr val="tx1"/>"#).unwrap()).unwrap().0, [0xFE, 0xFE, 0xFE, 255]);
        // Office's "Accent 1, lighter 40%" (8FAADC) and "darker 50%" (1F3864, Office rounds the red down).
        assert_eq!(color(r#"<a:schemeClr val="accent1"><a:lumMod val="60000"/><a:lumOff val="40000"/></a:schemeClr>"#), [0x8F, 0xAA, 0xDC, 255]);
        assert_eq!(color(r#"<a:schemeClr val="accent1"><a:lumMod val="50000"/></a:schemeClr>"#), [0x20, 0x38, 0x64, 255]);
        assert_eq!(color(r#"<a:srgbClr val="FF0000"><a:alpha val="50000"/></a:srgbClr>"#), [255, 0, 0, 128]);
        assert_eq!(color(r#"<a:srgbClr val="808080"><a:shade val="0"/></a:srgbClr>"#), [0, 0, 0, 255]);
        assert_eq!(color(r#"<a:srgbClr val="000000"><a:tint val="0"/></a:srgbClr>"#), [255, 255, 255, 255]);
        assert_eq!(color(r#"<a:srgbClr val="FF0000"><a:hueOff val="7200000"/></a:srgbClr>"#), [0, 255, 0, 255]);
        assert_eq!(color(r#"<a:srgbClr val="FF8080"><a:satMod val="0"/></a:srgbClr>"#), [192, 192, 192, 255]);
        assert_eq!(color(r#"<a:prstClr val="dkSlateGray"/>"#), [0x2F, 0x4F, 0x4F, 255]);
        assert_eq!(color(r#"<a:hslClr hue="14400000" sat="100000" lum="50000"/>"#), [0, 0, 255, 255]);
        assert_eq!(color(r#"<a:sysClr val="window"/>"#), [255, 255, 255, 255]);
        let placeholder = colors.with_placeholder(ph);
        assert_eq!(placeholder.color(&parse(r#"<a:schemeClr val="phClr"><a:alpha val="0"/></a:schemeClr>"#).unwrap()).unwrap().0, [10, 20, 30, 0]);
    }
}
