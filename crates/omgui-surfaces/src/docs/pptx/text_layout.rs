//! Slide text: font lookup (system fonts by family with metric-compatible substitutes), paragraph
//! layout (bullets, indents, spacing, wrapping, alignment, anchoring, autofit, vertical text,
//! columns) and glyph drawing with tiny-skia.

use super::model::*;
use crate::docs::raster::Fonts;
use ab_glyph::{Font, FontArc, FontVec, GlyphId, OutlineCurve};
use resvg::usvg::fontdb;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, PathSegment, PixmapMut, Rect, Stroke, Transform};

/// A loaded font with its vertical metrics per em and an outline cache.
pub(crate) struct Face {
    font: FontArc,
    upem: f32,
    pub ascent: f32,
    /// Positive.
    pub descent: f32,
    pub gap: f32,
    outlines: Mutex<HashMap<GlyphId, Option<Arc<Path>>>>,
}

impl Face {
    fn new(font: FontArc) -> Arc<Self> {
        let upem = font.units_per_em().unwrap_or(1000.0).max(1.0);
        Arc::new(Self {
            ascent: font.ascent_unscaled() / upem,
            descent: -font.descent_unscaled() / upem,
            gap: font.line_gap_unscaled().max(0.0) / upem,
            upem,
            font,
            outlines: Mutex::default(),
        })
    }

    fn glyph(&self, c: char) -> GlyphId {
        self.font.glyph_id(c)
    }

    fn advance(&self, id: GlyphId) -> f32 {
        self.font.h_advance_unscaled(id) / self.upem
    }

    fn kern(&self, a: GlyphId, b: GlyphId) -> f32 {
        self.font.kern_unscaled(a, b) / self.upem
    }

    /// The glyph outline in em units, y down from the baseline.
    fn outline(&self, id: GlyphId) -> Option<Arc<Path>> {
        let mut cache = self.outlines.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .entry(id)
            .or_insert_with(|| {
                let outline = self.font.outline(id)?;
                let s = 1.0 / self.upem;
                let mut pb = PathBuilder::new();
                let mut last: Option<ab_glyph::Point> = None;
                let start = |pb: &mut PathBuilder, p: ab_glyph::Point, last: &mut Option<ab_glyph::Point>| {
                    if *last != Some(p) {
                        if last.is_some() {
                            pb.close();
                        }
                        pb.move_to(p.x * s, -p.y * s);
                    }
                };
                for curve in &outline.curves {
                    match *curve {
                        OutlineCurve::Line(a, b) => {
                            start(&mut pb, a, &mut last);
                            pb.line_to(b.x * s, -b.y * s);
                            last = Some(b);
                        }
                        OutlineCurve::Quad(a, c, b) => {
                            start(&mut pb, a, &mut last);
                            pb.quad_to(c.x * s, -c.y * s, b.x * s, -b.y * s);
                            last = Some(b);
                        }
                        OutlineCurve::Cubic(a, c1, c2, b) => {
                            start(&mut pb, a, &mut last);
                            pb.cubic_to(c1.x * s, -c1.y * s, c2.x * s, -c2.y * s, b.x * s, -b.y * s);
                            last = Some(b);
                        }
                    }
                }
                if last.is_some() {
                    pb.close();
                }
                pb.finish().map(Arc::new)
            })
            .clone()
    }
}

/// A face plus the synthetic styling it needs for the requested weight/slant, and the metrics it is
/// laid out with (a stand-in for a missing Office font takes over that font's width and line height).
#[derive(Clone)]
pub(crate) struct FontRef {
    pub face: Arc<Face>,
    pub fake_bold: bool,
    pub fake_italic: bool,
    /// Horizontal scale of the glyphs.
    pub stretch: f32,
    /// Per em; `descent` includes the line gap.
    pub ascent: f32,
    pub descent: f32,
}

impl FontRef {
    fn new(face: Arc<Face>, fake_bold: bool, fake_italic: bool) -> Self {
        let (ascent, descent) = (face.ascent, face.descent + face.gap);
        Self { face, fake_bold, fake_italic, stretch: 1.0, ascent, descent }
    }

    /// Advance of glyph `id`, per em.
    pub fn advance(&self, id: GlyphId) -> f32 {
        self.face.advance(id) * self.stretch
    }

    fn kern(&self, a: GlyphId, b: GlyphId) -> f32 {
        self.face.kern(a, b) * self.stretch
    }
}

/// Text whose advance sum (per em) characterises a font's width.
const WIDTH_SAMPLE: &str = "The quick brown fox jumps over the lazy dog 0123456789 Head Table with merged cells and style";

/// Metrics of Office fonts whose metric-compatible substitute may be missing: the sample's advance
/// sum per em (regular, bold), ascent and descent (+ gap) per em.
fn office_metrics(family: &str) -> Option<((f32, f32), f32, f32)> {
    Some(match family.to_ascii_lowercase().as_str() {
        "calibri" | "calibri light" => ((39.497, 40.266), 0.952, 0.269),
        "cambria" => ((39.304, 40.6), 0.9, 0.25),
        _ => return None,
    })
}

/// `font` standing in for `family`: scaled to its width and given its line metrics.
fn emulate(mut font: FontRef, family: &str, bold: bool) -> FontRef {
    let Some(((regular, heavy), ascent, descent)) = office_metrics(family) else { return font };
    let target = if bold { heavy } else { regular };
    let own: f32 = WIDTH_SAMPLE.chars().map(|c| font.face.advance(font.face.glyph(c))).sum();
    if own > 0.0 {
        font.stretch = (target / own).clamp(0.7, 1.3);
    }
    (font.ascent, font.descent) = (ascent, descent);
    font
}

/// The system font database (also handed to usvg for SVG text).
static DB: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    db.set_sans_serif_family("Liberation Sans");
    db.set_serif_family("Liberation Serif");
    db.set_monospace_family("Liberation Mono");
    Arc::new(db)
});
static FACES_BY_ID: LazyLock<Mutex<HashMap<fontdb::ID, Option<Arc<Face>>>>> = LazyLock::new(Mutex::default);
/// (family, bold, italic) → resolved face.
type ResolvedFonts = HashMap<(String, bool, bool), Option<FontRef>>;
static RESOLVED: LazyLock<Mutex<ResolvedFonts>> = LazyLock::new(Mutex::default);
static FALLBACK: LazyLock<Mutex<HashMap<bool, Arc<Face>>>> = LazyLock::new(Mutex::default);

pub(crate) fn font_db() -> Arc<fontdb::Database> {
    DB.clone()
}

/// Metric-compatible substitutes for common Office fonts (what LibreOffice uses).
fn substitute(family: &str) -> Option<&'static str> {
    Some(match family.to_ascii_lowercase().as_str() {
        "calibri" | "calibri light" => "Carlito",
        "cambria" | "cambria math" => "Caladea",
        "arial" | "helvetica" | "arial unicode ms" => "Liberation Sans",
        "arial narrow" => "Liberation Sans Narrow",
        "times new roman" | "times" => "Liberation Serif",
        "courier new" | "courier" | "consolas" => "Liberation Mono",
        _ => return None,
    })
}

fn serif(family: &str) -> bool {
    let f = family.to_ascii_lowercase();
    ["times", "georgia", "serif", "cambria", "garamond", "book", "palatino", "baskerville"].iter().any(|s| f.contains(s))
        && !f.contains("sans")
}

fn lookup(family: &str, bold: bool, italic: bool) -> Option<FontRef> {
    let db = font_db();
    let generic = if serif(family) { "Liberation Serif" } else { "Liberation Sans" };
    let candidates = [Some(family), substitute(family), Some(generic), Some("DejaVu Sans")];
    for (rank, name) in candidates.into_iter().enumerate() {
        let Some(name) = name.filter(|n| !n.is_empty()) else { continue };
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(name)],
            weight: if bold { fontdb::Weight::BOLD } else { fontdb::Weight::NORMAL },
            stretch: fontdb::Stretch::Normal,
            style: if italic { fontdb::Style::Italic } else { fontdb::Style::Normal },
        };
        let Some(id) = db.query(&query) else { continue };
        let Some(info) = db.face(id) else { continue };
        let (weight, style) = (info.weight.0, info.style);
        let mut faces = FACES_BY_ID.lock().unwrap_or_else(|e| e.into_inner());
        let face = faces
            .entry(id)
            .or_insert_with(|| {
                db.with_face_data(id, |data, index| FontVec::try_from_vec_and_index(data.to_vec(), index).ok())
                    .flatten()
                    .map(|f| Face::new(FontArc::new(f)))
            })
            .clone();
        if let Some(face) = face {
            let font = FontRef::new(face, bold && weight < 600, italic && style == fontdb::Style::Normal);
            return Some(if rank >= 2 { emulate(font, family, bold) } else { font });
        }
    }
    None
}

/// The face for `family`; `None` when `fonts` has no fonts at all (`Fonts::none()`: glyph boxes).
pub(crate) fn resolve(fonts: &Fonts, family: &str, bold: bool, italic: bool) -> Option<FontRef> {
    let fallback = fonts.face(bold)?;
    let key = (family.to_owned(), bold, italic);
    let cached = RESOLVED.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
    let found = match cached {
        Some(found) => found,
        None => {
            let found = lookup(family, bold, italic);
            RESOLVED.lock().unwrap_or_else(|e| e.into_inner()).insert(key, found.clone());
            found
        }
    };
    found.or_else(|| {
        let mut faces = FALLBACK.lock().unwrap_or_else(|e| e.into_inner());
        let face = faces.entry(bold).or_insert_with(|| Face::new(fallback.clone())).clone();
        Some(emulate(FontRef::new(face, false, italic), family, bold))
    })
}

/// Advance of a glyph box when no fonts are loaded, per point of size.
const BOX_ADVANCE: f32 = 0.6;

#[derive(Clone)]
pub(crate) struct Glyph {
    pub id: GlyphId,
    /// Offset from the segment start.
    pub x: f32,
    pub advance: f32,
    pub ch: char,
}

/// A run of glyphs sharing one font and style on one line.
#[derive(Clone)]
pub(crate) struct Seg {
    pub font: Option<FontRef>,
    pub size: f32,
    pub x: f32,
    pub width: f32,
    pub glyphs: Vec<Glyph>,
    pub color: Color,
    /// 0 none, 1 single, 2 double.
    pub underline: u8,
    pub strike: u8,
    /// Superscript (+) / subscript (−) offset, points.
    pub rise: f32,
    pub highlight: Option<Color>,
    pub bullet: bool,
    /// Picture bullet (media key).
    pub image: Option<String>,
}

impl Seg {
    pub fn text(&self) -> String {
        self.glyphs.iter().map(|g| g.ch).collect()
    }
}

pub(crate) struct Line {
    pub para: usize,
    pub x: f32,
    pub top: f32,
    pub height: f32,
    pub baseline: f32,
    pub width: f32,
    pub segs: Vec<Seg>,
}

pub(crate) struct TextLayout {
    pub lines: Vec<Line>,
    /// Height of the laid-out text (layout space, insets excluded).
    pub height: f32,
    /// Layout space → the shape's local box.
    pub to_local: Transform,
}

/// One glyph during line breaking.
#[derive(Clone)]
struct Pg {
    run: usize,
    font: Option<FontRef>,
    id: GlyphId,
    /// Drawn size: the run's size, reduced for small capitals and superscript/subscript.
    size: f32,
    advance: f32,
    ch: char,
    space: bool,
    tab: bool,
}

/// Superscript/subscript glyphs are drawn at this fraction of the run size (LibreOffice's
/// escapement height); the rise stays relative to the full size.
const ESCAPEMENT_SCALE: f32 = 0.58;
/// Small capitals: originally lowercase letters drawn as capitals at this fraction of the size.
const SMALL_CAPS_SCALE: f32 = 0.8;

struct Style<'a> {
    props: &'a RunProps,
    size: f32,
    font: Option<FontRef>,
}

fn metrics(font: &Option<FontRef>, size: f32) -> (f32, f32) {
    match font {
        Some(f) => (f.ascent * size, f.descent * size),
        None => (0.8 * size, 0.2 * size),
    }
}

/// Characters of symbol fonts PowerPoint uses for bullets, mapped to Unicode.
fn symbol_char(font: Option<&str>, c: char) -> char {
    let Some(font) = font.map(str::to_ascii_lowercase) else { return c };
    if font.starts_with("wingdings") {
        match c {
            '§' => '▪',
            'Ø' => '➢',
            'ü' => '✓',
            'q' => '❑',
            'v' => '❖',
            'n' => '■',
            'l' => '●',
            'o' => '□',
            'Ü' => '➤',
            'à' => '➔',
            'è' => '➔',
            _ => '•',
        }
    } else if font == "symbol" {
        match c {
            '·' => '•',
            _ => c,
        }
    } else {
        c
    }
}

const TAB: f32 = 72.0;

/// Lays out `body` inside `rect` (left, top, right, bottom in the local box; insets are applied here).
pub(crate) fn layout(body: &TextBody, rect: (f32, f32, f32, f32), fonts: &Fonts) -> TextLayout {
    let bp = &body.body;
    let (il, it, ir, ib) = bp.insets;
    let (x0, y0) = (rect.0 + il, rect.1 + it);
    let (bw, bh) = ((rect.2 - ir - x0).max(0.0), (rect.3 - ib - y0).max(0.0));
    let vertical = matches!(bp.vertical.as_str(), "vert" | "vert270" | "eaVert" | "mongolianVert");
    let stacked = bp.vertical.starts_with("wordArtVert");
    let (lw, lh) = if vertical { (bh, bw) } else { (bw, bh) };
    let (font_scale, reduction) = match bp.autofit {
        Autofit::Normal { font_scale, line_reduction } => (font_scale.clamp(0.01, 1.0), line_reduction.clamp(0.0, 0.9)),
        _ => (1.0, 0.0),
    };
    let columns = if bp.wrap { bp.columns.max(1) } else { 1 };
    let col_w = lw / columns as f32;
    let wrap_w = if bp.wrap && !stacked { col_w } else { f32::INFINITY };
    let mut lines: Vec<Line> = Vec::new();
    let mut y = 0.0f32;
    for (pi, para) in body.paragraphs.iter().enumerate() {
        let pp = &para.props;
        let styles: Vec<Style> = para
            .runs
            .iter()
            .map(|r| {
                let size = r.props.size * font_scale;
                Style { props: &r.props, size, font: resolve(fonts, &r.props.font, r.props.bold, r.props.italic) }
            })
            .collect();
        let end_style = Style {
            props: &para.end,
            size: para.end.size * font_scale,
            font: resolve(fonts, &para.end.font, para.end.bold, para.end.italic),
        };
        let fallback = |bold: bool, italic: bool| resolve(fonts, "", bold, italic);
        // Glyphs of the paragraph.
        let mut glyphs: Vec<Pg> = Vec::new();
        for (ri, run) in para.runs.iter().enumerate() {
            let st = &styles[ri];
            if matches!(run.kind, RunKind::Break) {
                glyphs.push(Pg { run: ri, font: st.font.clone(), id: GlyphId(0), size: st.size, advance: 0.0, ch: '\n', space: true, tab: false });
                continue;
            }
            let base = if st.props.baseline != 0.0 { st.size * ESCAPEMENT_SCALE } else { st.size };
            let chars: Vec<(char, f32)> = match st.props.caps.as_deref() {
                Some("all") => run.text.to_uppercase().chars().map(|c| (c, base)).collect(),
                Some("small") => run
                    .text
                    .chars()
                    .flat_map(|c| {
                        let size = if c.is_lowercase() { base * SMALL_CAPS_SCALE } else { base };
                        c.to_uppercase().map(move |u| (u, size))
                    })
                    .collect(),
                _ => run.text.chars().map(|c| (c, base)).collect(),
            };
            let mut prev: Option<(GlyphId, *const Face)> = None;
            for (ch, size) in chars {
                let ch = if ch == '\u{b}' || ch == '\r' { '\n' } else { ch };
                let space = ch.is_whitespace();
                let mut font = st.font.clone();
                let mut id = font.as_ref().map_or(GlyphId(0), |f| f.face.glyph(ch));
                if id.0 == 0
                    && !space
                    && let Some(fb) = fallback(st.props.bold, st.props.italic)
                {
                    let fid = fb.face.glyph(ch);
                    if fid.0 != 0 {
                        (font, id) = (Some(fb), fid);
                    }
                }
                let mut advance = match &font {
                    Some(f) => f.advance(id) * size,
                    None => BOX_ADVANCE * size,
                };
                if let (Some(f), Some((p, face))) = (&font, prev)
                    && std::ptr::eq(face, Arc::as_ptr(&f.face))
                    && let Some(last) = glyphs.last_mut()
                {
                    last.advance += f.kern(p, id) * size.min(last.size);
                }
                if ch == '\n' {
                    advance = 0.0;
                }
                advance += st.props.spacing;
                prev = font.as_ref().map(|f| (id, Arc::as_ptr(&f.face)));
                glyphs.push(Pg { run: ri, font, id, size, advance, ch, space, tab: ch == '\t' });
                if stacked && !space {
                    glyphs.push(Pg { run: ri, font: None, id: GlyphId(0), size, advance: 0.0, ch: '\n', space: true, tab: false });
                }
            }
        }
        let has_text = glyphs.iter().any(|g| !g.space);
        // Bullet.
        let bullet_seg = para.bullet.as_ref().filter(|_| has_text).map(|b| {
            let size = b.size * font_scale;
            let first = styles.first().map_or(&end_style, |s| s);
            let family = b.font.clone().unwrap_or_else(|| first.props.font.clone());
            let symbol = b.font.as_deref().is_some_and(|f| f.to_ascii_lowercase().starts_with("wingdings") || f.eq_ignore_ascii_case("symbol"));
            let font = if symbol { resolve(fonts, "DejaVu Sans", false, false) } else { resolve(fonts, &family, false, false) };
            let mut x = 0.0;
            let mut gl = Vec::new();
            if b.image.is_none() {
                for c in b.text.chars() {
                    let ch = if symbol { symbol_char(b.font.as_deref(), c) } else { c };
                    let mut f = font.clone();
                    let mut id = f.as_ref().map_or(GlyphId(0), |f| f.face.glyph(ch));
                    if id.0 == 0
                        && let Some(fb) = fallback(false, false)
                        && fb.face.glyph(ch).0 != 0
                    {
                        id = fb.face.glyph(ch);
                        f = Some(fb);
                    }
                    let advance = f.as_ref().map_or(BOX_ADVANCE * size, |f| f.advance(id) * size);
                    gl.push((f, Glyph { id, x, advance, ch }));
                    x += advance;
                }
            }
            let width = if b.image.is_some() { size } else { x };
            let font = gl.first().and_then(|(f, _)| f.clone()).or(font);
            Seg {
                font,
                size,
                x: 0.0,
                width,
                glyphs: gl.into_iter().map(|(_, g)| g).collect(),
                color: b.color,
                underline: 0,
                strike: 0,
                rise: 0.0,
                highlight: None,
                bullet: true,
                image: b.image.clone(),
            }
        });
        let first_size = styles.iter().map(|s| s.size).fold(0.0f32, f32::max).max(if styles.is_empty() { end_style.size } else { 0.0 });
        let spacing = |s: Spacing| match s {
            Spacing::Percent(p) => p * first_size * 1.2 * (1.0 - reduction),
            Spacing::Points(v) => v,
        };
        if pi > 0 {
            y += spacing(pp.space_before);
        }
        // Break into lines: (glyph range, start x, forced break at end).
        let bullet_x = pp.margin_left + pp.indent;
        let first_start = match &bullet_seg {
            Some(b) if pp.indent < 0.0 => pp.margin_left.max(bullet_x + b.width),
            Some(b) => bullet_x + b.width,
            None => bullet_x,
        };
        let mut drafts: Vec<(usize, usize, f32)> = Vec::new();
        let mut start = 0;
        let mut x = 0.0f32;
        let mut line_start_x = first_start;
        let mut i = 0;
        while i < glyphs.len() {
            if glyphs[i].ch == '\n' {
                drafts.push((start, i + 1, line_start_x));
                start = i + 1;
                x = 0.0;
                line_start_x = pp.margin_left;
                i += 1;
                continue;
            }
            if glyphs[i].tab {
                let abs = line_start_x + x;
                glyphs[i].advance = ((abs / TAB).floor() + 1.0) * TAB - abs;
            }
            // The word starting at `i`: non-space glyphs, then its trailing spaces.
            let mut end = i;
            let mut word_w = 0.0;
            while end < glyphs.len() && !glyphs[end].space {
                word_w += glyphs[end].advance;
                end += 1;
            }
            if end == i {
                // Whitespace never forces a break.
                x += glyphs[i].advance;
                i += 1;
                continue;
            }
            let avail = wrap_w - line_start_x;
            if x + word_w > avail + 0.01 && start < i {
                drafts.push((start, i, line_start_x));
                start = i;
                x = 0.0;
                line_start_x = pp.margin_left;
                continue;
            }
            let avail = wrap_w - line_start_x;
            if word_w > avail + 0.01 {
                // A word wider than the line: break between characters.
                let mut k = i;
                while k < end {
                    if x + glyphs[k].advance > avail + 0.01 && k > start {
                        drafts.push((start, k, line_start_x));
                        start = k;
                        x = 0.0;
                        line_start_x = pp.margin_left;
                    }
                    x += glyphs[k].advance;
                    k += 1;
                }
            } else {
                x += word_w;
            }
            i = end;
        }
        if start < glyphs.len() || drafts.is_empty() || glyphs.last().is_some_and(|g| g.ch == '\n') {
            drafts.push((start, glyphs.len(), line_start_x));
        }
        // Place lines.
        let draft_count = drafts.len();
        for (li, (a, b, start_x)) in drafts.into_iter().enumerate() {
            let slice = &glyphs[a..b];
            let content_end = slice.iter().rposition(|g| !g.space).map_or(0, |p| p + 1);
            let forced = slice.last().is_some_and(|g| g.ch == '\n');
            let last = li + 1 == draft_count;
            // Metrics.
            let (mut asc, mut desc) = (0.0f32, 0.0f32);
            for g in slice {
                let st = &styles[g.run];
                let (a, d) = metrics(&st.font, st.size);
                (asc, desc) = (asc.max(a), desc.max(d));
            }
            if slice.is_empty() || content_end == 0 {
                let (a, d) = metrics(&end_style.font, end_style.size);
                if slice.is_empty() {
                    (asc, desc) = (a, d);
                } else {
                    (asc, desc) = (asc.max(a), desc.max(d));
                }
            }
            if li == 0
                && let Some(b) = &bullet_seg
            {
                let (a, d) = metrics(&b.font, b.size);
                (asc, desc) = (asc.max(a), desc.max(d));
            }
            let natural = (asc + desc).max(0.01);
            let height = match pp.line_spacing {
                Spacing::Percent(p) => natural * p * (1.0 - reduction),
                Spacing::Points(v) => v,
            };
            let baseline = y + asc * height / natural;
            // Horizontal placement.
            let content_w: f32 = slice[..content_end].iter().map(|g| g.advance).sum();
            let region = if wrap_w.is_finite() { col_w } else { lw };
            let free = region - start_x - content_w;
            let align = match (pp.align, pp.rtl) {
                (Align::Left, true) => Align::Right,
                (a, _) => a,
            };
            let spaces = slice[..content_end].iter().filter(|g| g.ch == ' ').count();
            let distribute = match align {
                Align::Justify => !last && !forced && free > 0.0,
                Align::Distributed => free > 0.0,
                _ => false,
            };
            let (offset, per_space, per_char) = match align {
                _ if distribute && spaces > 0 => (0.0, free / spaces as f32, 0.0),
                _ if distribute && content_end > 1 => (0.0, 0.0, free / (content_end - 1) as f32),
                Align::Center => (free / 2.0, 0.0, 0.0),
                Align::Right => (free, 0.0, 0.0),
                _ => (0.0, 0.0, 0.0),
            };
            let mut segs: Vec<Seg> = Vec::new();
            let line_x = start_x + offset;
            if li == 0
                && let Some(b) = &bullet_seg
            {
                let mut b = b.clone();
                b.x = bullet_x + if matches!(align, Align::Center | Align::Right) && pp.indent >= 0.0 { offset } else { 0.0 };
                segs.push(b);
            }
            let mut cx = line_x;
            for (gi, g) in slice[..content_end].iter().enumerate() {
                let st = &styles[g.run];
                let same = segs.last().is_some_and(|s: &Seg| {
                    !s.bullet
                        && s.size == g.size
                        && s.color == st.props.color
                        && match (&s.font, &g.font) {
                            (Some(a), Some(b)) => {
                                Arc::ptr_eq(&a.face, &b.face) && a.fake_bold == b.fake_bold && a.fake_italic == b.fake_italic && a.stretch == b.stretch
                            }
                            (None, None) => true,
                            _ => false,
                        }
                        && s.underline == underline(st.props)
                        && s.strike == strike(st.props)
                        && s.rise == st.props.baseline * st.size
                        && s.highlight == st.props.highlight
                });
                if !same {
                    segs.push(Seg {
                        font: g.font.clone(),
                        size: g.size,
                        x: cx,
                        width: 0.0,
                        glyphs: Vec::new(),
                        color: st.props.color,
                        underline: underline(st.props),
                        strike: strike(st.props),
                        rise: st.props.baseline * st.size,
                        highlight: st.props.highlight,
                        bullet: false,
                        image: None,
                    });
                }
                let seg = segs.last_mut().expect("pushed above");
                seg.glyphs.push(Glyph { id: g.id, x: cx - seg.x, advance: g.advance, ch: g.ch });
                cx += g.advance;
                if g.ch == ' ' {
                    cx += per_space;
                }
                if gi + 1 < content_end {
                    cx += per_char;
                }
                seg.width = cx - seg.x;
            }
            let width = (cx - line_x).max(0.0);
            lines.push(Line { para: pi, x: line_x, top: y, height, baseline, width, segs });
            y += height;
        }
        y += spacing(pp.space_after);
    }
    let height = y;
    // Columns, else vertical anchoring.
    if columns > 1 {
        let mut col = 0;
        let mut col_top = 0.0;
        let mut in_col = 0;
        for line in &mut lines {
            if in_col > 0 && line.top + line.height - col_top > lh && col + 1 < columns {
                col += 1;
                col_top = line.top;
                in_col = 0;
            }
            in_col += 1;
            let (dx, dy) = (col as f32 * col_w, -col_top);
            shift(line, dx, dy);
        }
    } else {
        let dy = match bp.anchor {
            Anchor::Top => 0.0,
            Anchor::Middle => (lh - height) / 2.0,
            Anchor::Bottom => lh - height,
        };
        let dx = if bp.anchor_center && !lines.is_empty() {
            let left = lines.iter().map(|l| l.segs.first().map_or(l.x, |s| s.x.min(l.x))).fold(f32::MAX, f32::min);
            let right = lines.iter().map(|l| l.x + l.width).fold(f32::MIN, f32::max);
            (lw - (right - left)) / 2.0 - left
        } else {
            0.0
        };
        for line in &mut lines {
            shift(line, dx, dy);
        }
    }
    let base = match bp.vertical.as_str() {
        "vert" | "eaVert" | "mongolianVert" => Transform::from_translate(x0 + bw, y0).pre_rotate(90.0),
        "vert270" => Transform::from_translate(x0, y0 + bh).pre_rotate(-90.0),
        _ => Transform::from_translate(x0, y0),
    };
    let to_local = if bp.rotation != 0.0 {
        Transform::from_rotate_at(bp.rotation, (rect.0 + rect.2) / 2.0, (rect.1 + rect.3) / 2.0).pre_concat(base)
    } else {
        base
    };
    TextLayout { lines, height, to_local }
}

fn underline(p: &RunProps) -> u8 {
    match p.underline.as_deref() {
        None | Some("none") => 0,
        Some(u) if u.starts_with("dbl") => 2,
        Some(_) => 1,
    }
}

fn strike(p: &RunProps) -> u8 {
    match p.strike.as_deref() {
        Some("sngStrike") => 1,
        Some("dblStrike") => 2,
        _ => 0,
    }
}

fn shift(line: &mut Line, dx: f32, dy: f32) {
    line.x += dx;
    line.top += dy;
    line.baseline += dy;
    for s in &mut line.segs {
        s.x += dx;
    }
}

fn paint(color: Color, alpha: f32) -> Paint<'static> {
    let [r, g, b, a] = color.0;
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, (f32::from(a) * alpha.clamp(0.0, 1.0)).round() as u8);
    paint.anti_alias = true;
    paint
}

/// Fills the rectangle (x, y, w, h).
fn fill_rect(pixmap: &mut PixmapMut, (x, y, w, h): (f32, f32, f32, f32), color: Color, alpha: f32, ts: Transform) {
    if let Some(r) = Rect::from_xywh(x, y, w.max(0.01), h.max(0.01)) {
        pixmap.fill_path(&PathBuilder::from_rect(r), &paint(color, alpha), FillRule::Winding, ts, None);
    }
}

/// Draws one laid-out line (text segments; picture bullets are the caller's) with `ts` mapping layout
/// space to device pixels.
pub(crate) fn draw_line(pixmap: &mut PixmapMut, line: &Line, ts: Transform, alpha: f32) {
    for seg in &line.segs {
        if seg.image.is_some() {
            continue;
        }
        if let Some(h) = seg.highlight {
            fill_rect(pixmap, (seg.x, line.top, seg.width, line.height), h, alpha, ts);
        }
        let baseline = line.baseline - seg.rise;
        let size = seg.size;
        match &seg.font {
            Some(font) => {
                let skew = if font.fake_italic { 0.2 } else { 0.0 };
                let mut pb = PathBuilder::new();
                for g in &seg.glyphs {
                    if g.ch.is_whitespace() {
                        continue;
                    }
                    let Some(path) = font.face.outline(g.id) else { continue };
                    let (ox, oy) = (seg.x + g.x, baseline);
                    let sx = size * font.stretch;
                    let map = |p: tiny_skia::Point| (ox + (p.x - skew * p.y) * sx, oy + p.y * size);
                    for s in path.segments() {
                        match s {
                            PathSegment::MoveTo(p) => {
                                let (x, y) = map(p);
                                pb.move_to(x, y);
                            }
                            PathSegment::LineTo(p) => {
                                let (x, y) = map(p);
                                pb.line_to(x, y);
                            }
                            PathSegment::QuadTo(c, p) => {
                                let ((cx, cy), (x, y)) = (map(c), map(p));
                                pb.quad_to(cx, cy, x, y);
                            }
                            PathSegment::CubicTo(c1, c2, p) => {
                                let ((ax, ay), (bx, by), (x, y)) = (map(c1), map(c2), map(p));
                                pb.cubic_to(ax, ay, bx, by, x, y);
                            }
                            PathSegment::Close => pb.close(),
                        }
                    }
                }
                if let Some(path) = pb.finish() {
                    let p = paint(seg.color, alpha);
                    pixmap.fill_path(&path, &p, FillRule::Winding, ts, None);
                    if font.fake_bold {
                        let stroke = Stroke { width: size * 0.04, ..Stroke::default() };
                        pixmap.stroke_path(&path, &p, &stroke, ts, None);
                    }
                }
            }
            None => {
                let mut pb = PathBuilder::new();
                for g in seg.glyphs.iter().filter(|g| !g.ch.is_whitespace()) {
                    if let Some(r) = Rect::from_xywh(seg.x + g.x + size * 0.05, baseline - size * 0.7, (g.advance - size * 0.1).max(0.1), size * 0.7) {
                        pb.push_rect(r);
                    }
                }
                if let Some(path) = pb.finish() {
                    let stroke = Stroke { width: (size * 0.08).max(0.5), ..Stroke::default() };
                    pixmap.stroke_path(&path, &paint(seg.color, alpha), &stroke, ts, None);
                }
            }
        }
        let thick = (size * 0.06).max(0.5);
        for k in 0..seg.underline {
            fill_rect(pixmap, (seg.x, baseline + size * 0.1 + k as f32 * thick * 2.0, seg.width, thick), seg.color, alpha, ts);
        }
        for k in 0..seg.strike {
            let y = baseline - size * 0.3 + k as f32 * thick * 2.0 - if seg.strike == 2 { thick } else { 0.0 };
            fill_rect(pixmap, (seg.x, y, seg.width, thick), seg.color, alpha, ts);
        }
    }
}

/// Width of `text` set in `family` at `size` points.
pub(crate) fn measure(fonts: &Fonts, family: &str, bold: bool, size: f32, text: &str) -> f32 {
    let font = resolve(fonts, family, bold, false);
    text.chars()
        .map(|c| font.as_ref().map_or(BOX_ADVANCE * size, |f| f.advance(f.face.glyph(c)) * size))
        .sum()
}

/// A single unwrapped line of `text` for labels (charts, error pages): returns the laid-out line
/// with its top-left at `(x, y)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn label(fonts: &Fonts, family: &str, bold: bool, size: f32, color: Color, text: &str, x: f32, y: f32) -> Line {
    let font = resolve(fonts, family, bold, false);
    let fallback = resolve(fonts, "", bold, false);
    let mut segs: Vec<Seg> = Vec::new();
    let mut cx = x;
    for ch in text.chars() {
        let mut f = font.clone();
        let mut id = f.as_ref().map_or(GlyphId(0), |f| f.face.glyph(ch));
        if id.0 == 0
            && !ch.is_whitespace()
            && let Some(fb) = &fallback
            && fb.face.glyph(ch).0 != 0
        {
            id = fb.face.glyph(ch);
            f = Some(fb.clone());
        }
        let advance = f.as_ref().map_or(BOX_ADVANCE * size, |f| f.advance(id) * size);
        let same = segs.last().is_some_and(|s| match (&s.font, &f) {
            (Some(a), Some(b)) => Arc::ptr_eq(&a.face, &b.face),
            (None, None) => true,
            _ => false,
        });
        if !same {
            segs.push(Seg {
                font: f.clone(),
                size,
                x: cx,
                width: 0.0,
                glyphs: Vec::new(),
                color,
                underline: 0,
                strike: 0,
                rise: 0.0,
                highlight: None,
                bullet: false,
                image: None,
            });
        }
        let seg = segs.last_mut().expect("pushed above");
        seg.glyphs.push(Glyph { id, x: cx - seg.x, advance, ch });
        cx += advance;
        seg.width = cx - seg.x;
    }
    let (asc, desc) = metrics(&font, size);
    Line { para: 0, x, top: y, height: asc + desc, baseline: y + asc, width: cx - x, segs }
}

/// Plain text bodies for tests: one 20 pt run per paragraph, no insets, top anchored, wrapping.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    pub fn props(size: f32) -> RunProps {
        RunProps {
            size,
            bold: false,
            italic: false,
            underline: None,
            strike: None,
            baseline: 0.0,
            caps: None,
            font: "Liberation Sans".into(),
            color: Color([0, 0, 0, 255]),
            highlight: None,
            spacing: 0.0,
            link: None,
        }
    }

    pub fn body(paragraphs: &[&str]) -> TextBody {
        TextBody {
            body: BodyProps {
                insets: (0.0, 0.0, 0.0, 0.0),
                anchor: Anchor::Top,
                anchor_center: false,
                vertical: "horz".into(),
                wrap: true,
                autofit: Autofit::None,
                rotation: 0.0,
                columns: 1,
            },
            paragraphs: paragraphs
                .iter()
                .map(|text| Paragraph {
                    props: ParaProps {
                        level: 0,
                        align: Align::Left,
                        indent: 0.0,
                        margin_left: 0.0,
                        space_before: Spacing::Points(0.0),
                        space_after: Spacing::Points(0.0),
                        line_spacing: Spacing::Percent(1.0),
                        rtl: false,
                        bullet: Bullet { kind: BulletKind::None, font: None, color: None, size: 1.0, size_points: None },
                    },
                    runs: vec![Run { text: (*text).into(), kind: RunKind::Text, props: props(20.0) }],
                    end: props(20.0),
                    bullet: None,
                })
                .collect(),
            rect: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::body;
    use super::*;

    fn point(ts: &Transform, x: f32, y: f32) -> (f32, f32) {
        let mut p = [tiny_skia::Point::from_xy(x, y)];
        ts.map_points(&mut p);
        (p[0].x, p[0].y)
    }

    #[test]
    fn autofit_wrapping_alignment_anchoring_and_vertical_text_place_lines() {
        let fonts = Fonts::none();
        // Box glyphs advance 0.6 × size: "aaaa bbbb" at 20 pt = 108 pt; a 70 pt box wraps it.
        let plain = layout(&body(&["aaaa bbbb"]), (0.0, 0.0, 70.0, 200.0), &fonts);
        assert_eq!(plain.lines.len(), 2);
        assert!((plain.lines[0].width - 48.0).abs() < 0.01 && (plain.lines[1].top - 20.0).abs() < 0.01, "{}", plain.lines[1].top);
        // normAutofit: fontScale 50% fits it on one line, lnSpcReduction 20% shrinks the line.
        let mut fit = body(&["aaaa bbbb"]);
        fit.body.autofit = Autofit::Normal { font_scale: 0.5, line_reduction: 0.2 };
        let small = layout(&fit, (0.0, 0.0, 70.0, 200.0), &fonts);
        assert_eq!((small.lines.len(), small.lines[0].segs[0].size), (1, 10.0));
        assert!((small.lines[0].height - 10.0 * 0.8).abs() < 0.01);
        let mut anchored = body(&["x"]);
        anchored.body.anchor = Anchor::Bottom;
        assert!((layout(&anchored, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].top - 80.0).abs() < 0.01);
        anchored.body.anchor = Anchor::Middle;
        assert!((layout(&anchored, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].top - 40.0).abs() < 0.01);
        // Centre and justify: "aa b" (48 pt) centred in 70 pt starts at 11; the justified first line of
        // "aaa bb cccc" stretches its space to fill the box, the last line stays ragged.
        let mut centred = body(&["aa b"]);
        centred.paragraphs[0].props.align = Align::Center;
        assert!((layout(&centred, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].x - 11.0).abs() < 0.01);
        let mut justified = body(&["aaa bb cccc"]);
        justified.paragraphs[0].props.align = Align::Justify;
        let j = layout(&justified, (0.0, 0.0, 90.0, 100.0), &fonts);
        assert!((j.lines[0].width - 90.0).abs() < 0.01 && j.lines[1].width < 60.0, "{}", j.lines[0].width);
        // Vertical text runs down the box from its right edge; vert270 runs up from the bottom-left.
        let mut vert = body(&["x"]);
        vert.body.vertical = "vert".into();
        let p = point(&layout(&vert, (0.0, 0.0, 50.0, 100.0), &fonts).to_local, 10.0, 0.0);
        assert!((p.0 - 50.0).abs() < 0.01 && (p.1 - 10.0).abs() < 0.01, "{p:?}");
        vert.body.vertical = "vert270".into();
        let p = point(&layout(&vert, (0.0, 0.0, 50.0, 100.0), &fonts).to_local, 10.0, 0.0);
        assert!(p.0.abs() < 0.01 && (p.1 - 90.0).abs() < 0.01, "{p:?}");
    }

    #[test]
    fn superscript_and_small_caps_shrink_only_their_glyphs() {
        let fonts = Fonts::none();
        // "x" + superscript "2": the raised run is drawn at 58 %, rises from the full size and keeps
        // the line height of the full-size run.
        let mut sup = body(&["x"]);
        let mut raised = super::tests_support::props(20.0);
        raised.baseline = 0.3;
        sup.paragraphs[0].runs.push(Run { text: "2".into(), kind: RunKind::Text, props: raised });
        let l = layout(&sup, (0.0, 0.0, 200.0, 100.0), &fonts);
        let segs = &l.lines[0].segs;
        assert_eq!(segs.len(), 2);
        assert!((segs[1].size - 20.0 * ESCAPEMENT_SCALE).abs() < 1e-4 && (segs[1].rise - 6.0).abs() < 1e-4);
        assert!((segs[1].width - BOX_ADVANCE * 20.0 * ESCAPEMENT_SCALE).abs() < 1e-3);
        assert!((l.lines[0].height - 20.0).abs() < 0.01);
        // Small caps: "Ab" keeps the capital at full size and shrinks the lowercase letter; runs of
        // equal effective size share one segment.
        let mut caps = body(&["Abc"]);
        caps.paragraphs[0].runs[0].props.caps = Some("small".into());
        let l = layout(&caps, (0.0, 0.0, 200.0, 100.0), &fonts);
        let segs: Vec<(String, f32)> = l.lines[0].segs.iter().map(|s| (s.text(), s.size)).collect();
        assert_eq!(segs, [("A".to_owned(), 20.0), ("BC".to_owned(), 20.0 * SMALL_CAPS_SCALE)]);
    }
}
