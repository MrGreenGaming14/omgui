//! Slide rendering with tiny-skia: backgrounds, shapes (preset/custom geometry, fills, lines with
//! arrowheads, shadows), pictures (raster and SVG), tables, charts, groups and text, with the
//! animation engine's per-shape and per-paragraph states applied.

use super::draw_chart;
use super::geometry::{self, Outline};
use super::model::*;
use super::text_layout::{self, Line as TextLine, TextLayout};
use crate::docs::raster::Fonts;
use crate::docs::{RenderOpts, Result, Rgba, TextBox, request};
use resvg::usvg;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tiny_skia::{
    FillRule, FilterQuality, GradientStop, IntSize, LinearGradient, Mask, Paint, Path, PathBuilder, PathSegment, Pattern, Pixmap,
    PixmapMut, PixmapPaint, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

type StateFn<'a> = &'a dyn Fn(u32) -> ShapeState;
type ParaFn<'a> = &'a dyn Fn(u32, usize) -> Option<ShapeState>;

/// Largest picture dimension kept after decoding (bigger images are downscaled once).
const MAX_IMAGE: u32 = 2048;
const MAX_PIXELS: u64 = 64 << 20;

struct Ctx<'a> {
    pres: &'a Presentation,
    fonts: &'a Fonts,
    scale: f32,
    state: StateFn<'a>,
    para_state: ParaFn<'a>,
}

pub(crate) fn render_slide(
    pres: &Presentation,
    slide: &SlideModel,
    scale: f32,
    fonts: &Fonts,
    opts: &RenderOpts,
    state: &dyn Fn(u32) -> ShapeState,
    para_state: &dyn Fn(u32, usize) -> Option<ShapeState>,
) -> Result<Rgba> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(request(format!("render scale {scale} must be positive")));
    }
    let (width, height) = pres.size.pixels(scale);
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(request(format!("a {width}x{height} slide is too large to render; use a smaller scale")));
    }
    let mut pixmap = Pixmap::new(width, height).ok_or_else(|| request(format!("cannot render a {width}x{height} slide")))?;
    let [r, g, b, a] = opts.palette.page.0;
    pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
    let ctx = Ctx { pres, fonts, scale, state, para_state };
    let page = Transform::from_scale(scale, scale);
    if let Some(bg) = &slide.background {
        let full = PathBuilder::from_rect(Rect::from_xywh(0.0, 0.0, pres.size.width, pres.size.height).expect("positive page size"));
        fill_path(&ctx, &mut pixmap.as_mut(), &full, FillRule::Winding, bg, (pres.size.width, pres.size.height), page, 1.0);
    }
    if let Some(error) = &slide.error {
        draw_error(&ctx, &mut pixmap, opts, error);
    } else {
        draw_elements(&ctx, &mut pixmap.as_mut(), &slide.elements, page);
    }
    Ok(into_rgba(pixmap))
}

/// Laid-out text lines of the slide in slide points (the same layout drawing uses).
pub(crate) fn text_boxes(pres: &Presentation, slide: &SlideModel, fonts: &Fonts) -> Vec<TextBox> {
    let mut out = Vec::new();
    collect_boxes(pres, fonts, &slide.elements, Transform::identity(), &mut out);
    out
}

/// Notices for content drawn approximately: preset geometries this renderer does not know.
pub(crate) fn notices(slide: &SlideModel) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(elements: &[Element], out: &mut Vec<String>) {
        for e in elements {
            let geometry = match &e.kind {
                ElementKind::Shape(s) => Some(&s.geometry),
                ElementKind::Picture(p) => Some(&p.geometry),
                ElementKind::Group(children) => {
                    walk(children, out);
                    None
                }
                _ => None,
            };
            if let Some(Geometry::Preset { name, .. }) = geometry
                && !geometry::is_known(name)
            {
                let notice = format!("shape geometry \"{name}\" is drawn as a rectangle");
                if !out.contains(&notice) {
                    out.push(notice);
                }
            }
        }
    }
    walk(&slide.elements, &mut out);
    out
}

fn into_rgba(pixmap: Pixmap) -> Rgba {
    let (width, height) = (pixmap.width(), pixmap.height());
    let mut data = pixmap.take();
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8;
            }
        }
    }
    Rgba { width, height, data }
}

// ---------------------------------------------------------------------------------------------
// Transforms

/// The element's box in slide points; placeholders without a size get the usual title/body area.
fn element_box(e: &Element, page: crate::docs::PageSize) -> Xfrm {
    let x = e.xfrm;
    if x.width > 0.0 || x.height > 0.0 || e.placeholder.is_none() {
        return x;
    }
    let (w, h) = (page.width, page.height);
    let kind = e.placeholder.as_ref().map(|p| p.kind.as_str()).unwrap_or_default();
    let (bx, by, bw, bh) =
        if matches!(kind, "title" | "ctrTitle") { (w * 0.05, h * 0.04, w * 0.9, h * 0.16) } else { (w * 0.05, h * 0.24, w * 0.9, h * 0.7) };
    Xfrm { x: bx, y: by, width: bw, height: bh, ..x }
}

/// Local box (`0..w`, `0..h`) → slide space: position, rotation about the centre, flips.
fn own_transform(x: &Xfrm) -> Transform {
    let (cx, cy) = (x.width / 2.0, x.height / 2.0);
    Transform::from_translate(x.x + cx, x.y + cy)
        .pre_rotate(x.rotation)
        .pre_scale(if x.flip_h { -1.0 } else { 1.0 }, if x.flip_v { -1.0 } else { 1.0 })
        .pre_translate(-cx, -cy)
}

/// The space text is laid out in: the element's local box as drawn by `slide_ts`, with any
/// mirroring (own or enclosing-group flips, i.e. a negative determinant) undone by flipping the
/// box horizontally. Text is never mirrored; an odd vertical flip turns it upside down instead.
/// Returns the transform and whether the box was mirrored.
fn text_space(slide_ts: Transform, x: &Xfrm) -> (Transform, bool) {
    let ts = slide_ts.pre_concat(own_transform(x));
    if ts.sx * ts.sy - ts.kx * ts.ky < 0.0 { (ts.pre_concat(Transform::from_row(-1.0, 0.0, 0.0, 1.0, x.width, 0.0)), true) } else { (ts, false) }
}

/// A group's rotation/flip about its box centre, applied to children already in slide space.
fn group_transform(x: &Xfrm) -> Transform {
    let (cx, cy) = (x.x + x.width / 2.0, x.y + x.height / 2.0);
    Transform::from_translate(cx, cy)
        .pre_rotate(x.rotation)
        .pre_scale(if x.flip_h { -1.0 } else { 1.0 }, if x.flip_v { -1.0 } else { 1.0 })
        .pre_translate(-cx, -cy)
}

/// An animation state's movement in slide space: offset, then scale and extra rotation about the
/// element centre.
fn state_transform(s: &ShapeState, x: &Xfrm) -> Transform {
    let (cx, cy) = (x.x + x.width / 2.0, x.y + x.height / 2.0);
    Transform::from_translate(s.offset.0 + cx, s.offset.1 + cy).pre_rotate(s.rotation).pre_scale(s.scale.0, s.scale.1).pre_translate(-cx, -cy)
}

fn is_identity(s: &ShapeState) -> bool {
    s.offset == (0.0, 0.0) && s.scale == (1.0, 1.0) && s.rotation == 0.0
}

/// Area scale of a transform (device pixels per local unit).
fn device_scale(ts: &Transform) -> f32 {
    (ts.sx * ts.sy - ts.kx * ts.ky).abs().sqrt().max(1e-6)
}

fn map(ts: &Transform, x: f32, y: f32) -> (f32, f32) {
    let mut p = [Point::from_xy(x, y)];
    ts.map_points(&mut p);
    (p[0].x, p[0].y)
}

// ---------------------------------------------------------------------------------------------
// Masks (reveal wipes)

/// The part of `rect` (x, y, w, h) a wipe starting from side `from` has revealed at `progress`.
fn reveal_polygon(rect: (f32, f32, f32, f32), reveal: &Reveal) -> Vec<(f32, f32)> {
    let (x, y, w, h) = rect;
    let (fx, fy) = reveal.from;
    let len = (fx * fx + fy * fy).sqrt();
    let (fx, fy) = if len > 1e-6 { (fx / len, fy / len) } else { (-1.0, 0.0) };
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let extent = (fx.abs() * w + fy.abs() * h) / 2.0;
    let threshold = extent - reveal.progress.clamp(0.0, 1.0) * 2.0 * extent;
    let inside = |p: (f32, f32)| (p.0 - cx) * fx + (p.1 - cy) * fy >= threshold;
    let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    let mut out = Vec::new();
    for i in 0..4 {
        let (a, b) = (corners[i], corners[(i + 1) % 4]);
        let (da, db) = ((a.0 - cx) * fx + (a.1 - cy) * fy - threshold, (b.0 - cx) * fx + (b.1 - cy) * fy - threshold);
        if inside(a) {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            out.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    out
}

/// A mask (`width`×`height`) of the part of `rect` (drawn with `ts`) a reveal has uncovered.
fn reveal_mask(width: u32, height: u32, rect: (f32, f32, f32, f32), reveal: &Reveal, ts: Transform) -> Option<Mask> {
    let mut mask = Mask::new(width, height)?;
    let poly = reveal_polygon(rect, reveal);
    if poly.len() >= 3 {
        let mut pb = PathBuilder::new();
        pb.move_to(poly[0].0, poly[0].1);
        for p in &poly[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            mask.fill_path(&path, FillRule::Winding, true, ts);
        }
    }
    Some(mask)
}

/// A reveal wipe over `rect` (in the space of the transform) applied to a layer.
struct Clip<'r> {
    rect: (f32, f32, f32, f32),
    reveal: &'r Reveal,
    ts: Transform,
}

/// Draws through a transparent layer covering only `bounds` (device pixels) of `px`, then
/// composites it at `alpha`, clipped by `clip`. `draw` receives the layer and the device shift
/// to pre-concatenate to its transforms.
fn draw_layered(px: &mut PixmapMut, bounds: Option<Rect>, alpha: f32, clip: Option<Clip>, draw: impl FnOnce(&mut PixmapMut, Transform)) {
    let Some(b) = bounds else { return };
    let (x0, y0) = (b.left().floor().max(0.0), b.top().floor().max(0.0));
    let (x1, y1) = (b.right().ceil().min(px.width() as f32), b.bottom().ceil().min(px.height() as f32));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let Some(mut layer) = Pixmap::new(w, h) else { return };
    let shift = Transform::from_translate(-x0, -y0);
    draw(&mut layer.as_mut(), shift);
    if let Some(c) = clip {
        // The mask is layer-sized, so it clips the layer itself (a draw mask must match the target).
        let Some(mask) = reveal_mask(w, h, c.rect, c.reveal, shift.pre_concat(c.ts)) else { return };
        layer.apply_mask(&mask);
    }
    let paint = PixmapPaint { opacity: alpha, ..PixmapPaint::default() };
    px.draw_pixmap(x0 as i32, y0 as i32, layer.as_ref(), &paint, Transform::identity(), None);
}

/// Device-space bounds of `rect` (x, y, w, h) drawn with `ts`, grown by `pad` device pixels.
fn device_rect(ts: &Transform, rect: (f32, f32, f32, f32), pad: f32) -> Option<Rect> {
    let (x, y, w, h) = rect;
    let pts = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|(px, py)| map(ts, px, py));
    let (l, t) = pts.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
    let (r, b) = pts.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
    Rect::from_ltrb(l - pad, t - pad, r + pad, b + pad)
}

fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Rect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom())),
        (a, b) => a.or(b),
    }
}

/// Text lines' bounds in layout space, grown by half the largest glyph size for ink overhang.
fn text_ink(lines: &[&TextLine]) -> Option<(f32, f32, f32, f32)> {
    let (l, t, w, h) = lines_bounds(lines)?;
    let pad = lines.iter().flat_map(|l| &l.segs).map(|s| s.size).fold(0.0f32, f32::max) / 2.0;
    Some((l - pad, t - pad, w + 2.0 * pad, h + 2.0 * pad))
}

/// Device-space bounds of everything `e` draws with `slide_ts` (outline, line and arrowheads,
/// shadow, overflowing text, grown table rows; group children with their own states).
fn element_bounds(ctx: &Ctx, e: &Element, xf: &Xfrm, slide_ts: Transform) -> Option<Rect> {
    let (w, h) = (xf.width, xf.height);
    let ts = slide_ts.pre_concat(own_transform(xf));
    let dev = device_scale(&ts);
    let line_pad = |line: Option<&Line>| line.map_or(0.0, |l| 4.0 * l.width.max(1.0) * dev);
    let shadow_pad = |s: Option<&Shadow>| s.map_or(0.0, |s| s.blur * dev + s.distance * ctx.scale);
    let outline_bounds = |geometry: &Geometry, pad: f32| {
        outline(geometry, w, h).paths.iter().filter_map(|sp| sp.path.clone().transform(ts)).fold(None, |acc, p| {
            let b = p.bounds();
            union(acc, Rect::from_ltrb(b.left() - pad, b.top() - pad, b.right() + pad, b.bottom() + pad))
        })
    };
    let mut bounds = device_rect(&ts, (0.0, 0.0, w, h), 2.0);
    match &e.kind {
        ElementKind::Group(children) => {
            let group_ts = slide_ts.pre_concat(group_transform(xf));
            for c in children.iter().filter(|c| !c.hidden) {
                let st = (ctx.state)(c.id);
                if !st.visible || st.opacity <= 0.0 {
                    continue;
                }
                let cxf = element_box(c, ctx.pres.size);
                let cts = if is_identity(&st) { group_ts } else { group_ts.pre_concat(state_transform(&st, &cxf)) };
                bounds = union(bounds, element_bounds(ctx, c, &cxf, cts));
            }
        }
        ElementKind::Shape(shape) => {
            bounds = union(bounds, outline_bounds(&shape.geometry, line_pad(shape.line.as_ref()) + shadow_pad(shape.shadow.as_ref()) + 2.0));
            if let Some(text) = &shape.text {
                let (text_ts, mirrored) = text_space(slide_ts, xf);
                let layout = text_layout::layout(text, text_rect(shape, text, xf, mirrored), ctx.fonts);
                let lines: Vec<&TextLine> = layout.lines.iter().collect();
                if let Some(r) = text_ink(&lines) {
                    bounds = union(bounds, device_rect(&text_ts.pre_concat(layout.to_local), r, 2.0));
                }
            }
        }
        ElementKind::Picture(pic) => {
            bounds = union(bounds, outline_bounds(&pic.geometry, line_pad(pic.line.as_ref()) + shadow_pad(pic.shadow.as_ref()) + 2.0));
        }
        ElementKind::Table(table) => {
            let (text_ts, mirrored) = text_space(slide_ts, xf);
            for (ri, ci, (x, y, cw, ch)) in table_cells(table, ctx.fonts) {
                let pad = table.rows[ri].cells[ci].borders.iter().flatten().map(|l| line_pad(Some(l))).fold(0.0, f32::max) + 2.0;
                bounds = union(bounds, device_rect(&ts, (x, y, cw, ch), pad));
                let layout = text_layout::layout(&table.rows[ri].cells[ci].text, cell_text_rect((x, y, cw, ch), mirrored.then_some(w)), ctx.fonts);
                let lines: Vec<&TextLine> = layout.lines.iter().collect();
                if let Some(r) = text_ink(&lines) {
                    bounds = union(bounds, device_rect(&text_ts.pre_concat(layout.to_local), r, 2.0));
                }
            }
        }
        ElementKind::Chart(_) => {}
    }
    bounds
}

// ---------------------------------------------------------------------------------------------
// Elements

fn draw_elements(ctx: &Ctx, px: &mut PixmapMut, elements: &[Element], parent: Transform) {
    for e in elements {
        if e.hidden {
            continue;
        }
        let st = (ctx.state)(e.id);
        if !st.visible || st.opacity <= 0.0 {
            continue;
        }
        let xf = element_box(e, ctx.pres.size);
        let slide_ts = if is_identity(&st) { parent } else { parent.pre_concat(state_transform(&st, &xf)) };
        let alpha = st.opacity.clamp(0.0, 1.0);
        // Pictures fade through their paint; anything else made of overlapping parts (fill, line,
        // text, group children) fades as a whole through a layer, as does a reveal wipe.
        let translucent = alpha < 0.999 && !matches!(e.kind, ElementKind::Picture(_));
        if translucent || st.reveal.is_some() {
            let clip = st.reveal.as_ref().map(|reveal| Clip { rect: (xf.x, xf.y, xf.width, xf.height), reveal, ts: slide_ts });
            let inner = if translucent { 1.0 } else { alpha };
            let outer = if translucent { alpha } else { 1.0 };
            draw_layered(px, element_bounds(ctx, e, &xf, slide_ts), outer, clip, |layer, shift| {
                draw_element(ctx, layer, e, &xf, shift.pre_concat(slide_ts), inner);
            });
        } else {
            draw_element(ctx, px, e, &xf, slide_ts, alpha);
        }
        draw_animated_paragraphs(ctx, px, e, &xf, parent);
    }
}

/// Draws `e` (a group's children, or a leaf with its own paragraphs) with `slide_ts`.
fn draw_element(ctx: &Ctx, px: &mut PixmapMut, e: &Element, xf: &Xfrm, slide_ts: Transform, alpha: f32) {
    if let ElementKind::Group(children) = &e.kind {
        draw_elements(ctx, px, children, slide_ts.pre_concat(group_transform(xf)));
        return;
    }
    let own_text = |i: usize| (ctx.para_state)(e.id, i).is_none();
    draw_leaf(ctx, px, e, xf, slide_ts, alpha, &own_text);
}

/// Paragraphs whose animation state differs from the shape's (paragraph builds).
fn draw_animated_paragraphs(ctx: &Ctx, px: &mut PixmapMut, e: &Element, xf: &Xfrm, parent: Transform) {
    let ElementKind::Shape(shape) = &e.kind else { return };
    let Some(text) = &shape.text else { return };
    let states: Vec<(usize, ShapeState)> =
        (0..text.paragraphs.len()).filter_map(|i| (ctx.para_state)(e.id, i).map(|s| (i, s))).collect();
    if states.is_empty() {
        return;
    }
    let (_, mirrored) = text_space(parent, xf);
    let layout = text_layout::layout(text, text_rect(shape, text, xf, mirrored), ctx.fonts);
    for (para, st) in states {
        if !st.visible || st.opacity <= 0.0 {
            continue;
        }
        let slide_ts = if is_identity(&st) { parent } else { parent.pre_concat(state_transform(&st, xf)) };
        let layout_ts = text_space(slide_ts, xf).0.pre_concat(layout.to_local);
        let lines: Vec<&TextLine> = layout.lines.iter().filter(|l| l.para == para).collect();
        let alpha = st.opacity.clamp(0.0, 1.0);
        match &st.reveal {
            Some(reveal) => {
                let Some(rect) = lines_bounds(&lines) else { continue };
                let bounds = text_ink(&lines).and_then(|r| device_rect(&layout_ts, r, 2.0));
                draw_layered(px, bounds, alpha, Some(Clip { rect, reveal, ts: layout_ts }), |layer, shift| {
                    for line in &lines {
                        draw_text_line(ctx, layer, line, shift.pre_concat(layout_ts), 1.0);
                    }
                });
            }
            None => {
                for line in &lines {
                    draw_text_line(ctx, px, line, layout_ts, alpha);
                }
            }
        }
    }
}

fn lines_bounds(lines: &[&TextLine]) -> Option<(f32, f32, f32, f32)> {
    let first = lines.first()?;
    let (mut l, mut t, mut r, mut b) = (f32::MAX, first.top, f32::MIN, first.top);
    for line in lines {
        let left = line.segs.iter().map(|s| s.x).fold(line.x, f32::min);
        (l, r) = (l.min(left), r.max(line.x + line.width));
        (t, b) = (t.min(line.top), b.max(line.top + line.height));
    }
    Some((l, t, (r - l).max(0.0), b - t))
}

fn draw_leaf(ctx: &Ctx, px: &mut PixmapMut, e: &Element, xf: &Xfrm, slide_ts: Transform, alpha: f32, own_text: &dyn Fn(usize) -> bool) {
    let (w, h) = (xf.width, xf.height);
    let ts = slide_ts.pre_concat(own_transform(xf));
    match &e.kind {
        ElementKind::Shape(shape) => {
            let outline = outline(&shape.geometry, w, h);
            if let Some(shadow) = &shape.shadow {
                let fill = !matches!(shape.fill, Fill::None);
                draw_shadow(ctx, px, &outline, fill, shape.line.as_ref(), shadow, ts, xf.rotation, alpha);
            }
            draw_outline(ctx, px, &outline, &shape.fill, shape.line.as_ref(), (w, h), ts, alpha);
            if let Some(text) = &shape.text {
                let (text_ts, mirrored) = text_space(slide_ts, xf);
                let layout = text_layout::layout(text, text_rect(shape, text, xf, mirrored), ctx.fonts);
                let layout_ts = text_ts.pre_concat(layout.to_local);
                for line in layout.lines.iter().filter(|l| own_text(l.para)) {
                    draw_text_line(ctx, px, line, layout_ts, alpha);
                }
            }
        }
        ElementKind::Picture(pic) => {
            let outline = outline(&pic.geometry, w, h);
            if let Some(shadow) = &pic.shadow {
                draw_shadow(ctx, px, &outline, true, pic.line.as_ref(), shadow, ts, xf.rotation, alpha);
            }
            let fill = Fill::Image(pic.fill.clone());
            draw_outline(ctx, px, &outline, &fill, pic.line.as_ref(), (w, h), ts, alpha);
            if let Some(media) = &pic.media {
                draw_play_badge(px, media, w, h, ts, alpha);
            }
        }
        ElementKind::Table(table) => draw_table(ctx, px, table, xf, slide_ts, alpha),
        ElementKind::Chart(chart) => draw_chart::draw(px, chart, w, h, ctx.fonts, ts, alpha),
        ElementKind::Group(_) => {}
    }
}

fn outline(geometry: &Geometry, w: f32, h: f32) -> Outline {
    match geometry {
        Geometry::Preset { name, adjust } => geometry::preset(name, adjust, w, h),
        Geometry::Custom(paths) => geometry::custom(paths, w, h),
    }
}

/// The text rectangle in `text_space`, before insets (`mirrored`: the space flips the box).
fn text_rect(shape: &ShapeElement, text: &TextBody, xf: &Xfrm, mirrored: bool) -> (f32, f32, f32, f32) {
    if let Some(r) = &text.rect {
        let (l, t) = (r.x - xf.x, r.y - xf.y);
        return (l, t, l + r.width, t + r.height);
    }
    let (l, t, r, b) = outline(&shape.geometry, xf.width, xf.height).text;
    if mirrored { (xf.width - r, t, xf.width - l, b) } else { (l, t, r, b) }
}

/// A table cell's text rectangle (left, top, right, bottom) in `text_space`; `mirror` is the table
/// width when that space flips the table horizontally.
fn cell_text_rect((x, y, w, h): (f32, f32, f32, f32), mirror: Option<f32>) -> (f32, f32, f32, f32) {
    let x = mirror.map_or(x, |width| width - x - w);
    (x, y, x + w, y + h)
}

#[allow(clippy::too_many_arguments)]
fn draw_outline(ctx: &Ctx, px: &mut PixmapMut, outline: &Outline, fill: &Fill, line: Option<&Line>, size: (f32, f32), ts: Transform, alpha: f32) {
    if !matches!(fill, Fill::None) {
        for sp in outline.paths.iter().filter(|p| p.fill) {
            let rule = if sp.even_odd { FillRule::EvenOdd } else { FillRule::Winding };
            fill_path(ctx, px, &sp.path, rule, fill, size, ts, alpha);
            if sp.shade != 1.0 {
                let (tint, a) = if sp.shade < 1.0 { (Color([0, 0, 0, 255]), 1.0 - sp.shade) } else { (Color([255, 255, 255, 255]), (sp.shade - 1.0) * 1.5) };
                fill_path(ctx, px, &sp.path, rule, &Fill::Solid(tint), size, ts, alpha * a.min(1.0));
            }
        }
    }
    if let Some(line) = line {
        for sp in outline.paths.iter().filter(|p| p.stroke) {
            stroke_path(ctx, px, &sp.path, line, size, ts, alpha);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Paint

fn sk_color(c: Color, alpha: f32) -> tiny_skia::Color {
    let [r, g, b, a] = c.0;
    tiny_skia::Color::from_rgba8(r, g, b, (f32::from(a) * alpha.clamp(0.0, 1.0)).round() as u8)
}

#[allow(clippy::too_many_arguments)]
fn fill_path(ctx: &Ctx, px: &mut PixmapMut, path: &Path, rule: FillRule, fill: &Fill, size: (f32, f32), ts: Transform, alpha: f32) {
    with_paint(ctx, fill, size, ts, alpha, |paint| px.fill_path(path, paint, rule, ts, None));
}

/// Calls `f` with the paint for `fill` over a `size` box (local units) drawn with `ts`.
fn with_paint(ctx: &Ctx, fill: &Fill, size: (f32, f32), ts: Transform, alpha: f32, f: impl FnOnce(&Paint)) {
    let (w, h) = size;
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    match fill {
        Fill::None => {}
        Fill::Solid(c) => {
            paint.set_color(sk_color(*c, alpha));
            f(&paint);
        }
        Fill::Gradient(g) => {
            if let Some(shader) = gradient_shader(g, w, h, ts, alpha) {
                paint.shader = shader;
                f(&paint);
            }
        }
        Fill::Pattern { preset, foreground, background } => {
            let tile = pattern_tile(preset, *foreground, *background);
            // One pattern pixel is one 96-dpi pixel (0.75 pt).
            paint.shader = Pattern::new(tile.as_ref(), SpreadMode::Repeat, FilterQuality::Nearest, alpha, Transform::from_scale(0.75, 0.75));
            f(&paint);
        }
        Fill::Image(img) => {
            let dev = device_scale(&ts);
            let Some(pixmap) = image_pixmap(ctx.pres, img, (w * dev).ceil() as u32, (h * dev).ceil() as u32) else {
                // A missing or undecodable picture: a light placeholder so the frame stays visible.
                paint.set_color(sk_color(Color([217, 217, 217, 255]), alpha));
                f(&paint);
                return;
            };
            let (iw, ih) = (pixmap.width() as f32, pixmap.height() as f32);
            let (l, t, r, b) = img.crop;
            let shader_ts = if img.tile {
                Transform::from_scale(0.75, 0.75)
            } else {
                let (sw, sh) = (iw * (1.0 - l - r), ih * (1.0 - t - b));
                if sw <= 0.0 || sh <= 0.0 {
                    return;
                }
                Transform::from_scale(w / sw, h / sh).pre_translate(-l * iw, -t * ih)
            };
            let spread = if img.tile { SpreadMode::Repeat } else { SpreadMode::Pad };
            paint.shader = Pattern::new(pixmap.as_ref().as_ref(), spread, FilterQuality::Bilinear, alpha * img.alpha, shader_ts);
            f(&paint);
        }
    }
}

fn stops(g: &Gradient, alpha: f32) -> Vec<GradientStop> {
    g.stops.iter().map(|(pos, c)| GradientStop::new(pos.clamp(0.0, 1.0), sk_color(*c, alpha))).collect()
}

/// The local-space transform that keeps a `w`×`h` box's paint upright in device space when the box
/// is drawn with `ts`: rotation and mirroring from the shape, its animation state and enclosing
/// groups are undone about the box centre; per-axis scale is kept.
fn upright(ts: &Transform, w: f32, h: f32) -> Transform {
    if ts.kx == 0.0 && ts.ky == 0.0 && ts.sx > 0.0 && ts.sy > 0.0 {
        return Transform::identity();
    }
    let Some(inverse) = ts.invert() else { return Transform::identity() };
    let (cx, cy) = map(ts, w / 2.0, h / 2.0);
    let (ax, ay) = (ts.sx.hypot(ts.ky), ts.kx.hypot(ts.sy));
    inverse.pre_concat(Transform::from_translate(cx, cy).pre_scale(ax, ay).pre_translate(-w / 2.0, -h / 2.0))
}

/// The shader for a DrawingML gradient over a `w`×`h` box in local units drawn with `ts`.
fn gradient_shader(g: &Gradient, w: f32, h: f32, ts: Transform, alpha: f32) -> Option<Shader<'static>> {
    let stops = stops(g, alpha);
    if stops.is_empty() {
        return None;
    }
    // Without `rotWithShape` the gradient stays upright on the slide however the shape turns.
    let unrotate = if g.rotate_with_shape { Transform::identity() } else { upright(&ts, w, h) };
    match &g.kind {
        GradientKind::Linear { angle, scaled } => {
            let a = angle.to_radians();
            let (c, s) = (a.cos(), a.sin());
            let (start, end, shader_ts) = if *scaled {
                let half = (c.abs() + s.abs()) / 2.0;
                ((0.5 - c * half, 0.5 - s * half), (0.5 + c * half, 0.5 + s * half), Transform::from_scale(w.max(1e-3), h.max(1e-3)))
            } else {
                let half = (w * c.abs() + h * s.abs()) / 2.0;
                ((w / 2.0 - c * half, h / 2.0 - s * half), (w / 2.0 + c * half, h / 2.0 + s * half), Transform::identity())
            };
            if stops.len() == 1 {
                return Some(Shader::SolidColor(sk_color(g.stops[0].1, alpha)));
            }
            LinearGradient::new(Point::from_xy(start.0, start.1), Point::from_xy(end.0, end.1), stops, SpreadMode::Pad, unrotate.pre_concat(shader_ts))
        }
        GradientKind::Path { shape, focus } => {
            let (l, t, r, b) = *focus;
            let (fx, fy) = ((l + 1.0 - r) / 2.0, (t + 1.0 - b) / 2.0);
            let corners = [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
            if stops.len() == 1 {
                return Some(Shader::SolidColor(sk_color(g.stops[0].1, alpha)));
            }
            if shape == "circle" {
                let (cx, cy) = (fx * w, fy * h);
                let radius = corners.iter().map(|(x, y)| ((x * w - cx).powi(2) + (y * h - cy).powi(2)).sqrt()).fold(0.0, f32::max);
                RadialGradient::new(Point::from_xy(cx, cy), Point::from_xy(cx, cy), radius.max(1e-3), stops, SpreadMode::Pad, unrotate)
            } else {
                let radius = corners.iter().map(|(x, y)| ((x - fx).powi(2) + (y - fy).powi(2)).sqrt()).fold(0.0, f32::max);
                let shader_ts = Transform::from_scale(w.max(1e-3), h.max(1e-3));
                RadialGradient::new(Point::from_xy(fx, fy), Point::from_xy(fx, fy), radius.max(1e-3), stops, SpreadMode::Pad, unrotate.pre_concat(shader_ts))
            }
        }
    }
}

/// 8×8 tile of a `prstPattern`.
fn pattern_tile(preset: &str, fg: Color, bg: Color) -> Pixmap {
    const BAYER: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    let bit = |x: usize, y: usize| -> bool {
        let (d, s) = ((x + 8 - y) % 8, (x + y) % 8);
        if let Some(pct) = preset.strip_prefix("pct").and_then(|p| p.parse::<u32>().ok()) {
            return u32::from(BAYER[y][x]) < pct * 64 / 100;
        }
        match preset {
            "horz" => y == 0,
            "ltHorz" => y.is_multiple_of(4),
            "narHorz" => y.is_multiple_of(2),
            "dkHorz" => y % 4 < 2,
            "vert" => x == 0,
            "ltVert" => x.is_multiple_of(4),
            "narVert" => x.is_multiple_of(2),
            "dkVert" => x % 4 < 2,
            "dashHorz" => y == 0 && x < 4,
            "dashVert" => x == 0 && y < 4,
            "dnDiag" => d.is_multiple_of(4),
            "ltDnDiag" => d.is_multiple_of(4),
            "dkDnDiag" => d % 4 < 2,
            "wdDnDiag" => d < 3,
            "upDiag" | "ltUpDiag" => s.is_multiple_of(4),
            "dkUpDiag" => s % 4 < 2,
            "wdUpDiag" => s < 3,
            "dashDnDiag" => d.is_multiple_of(4) && y % 4 < 2,
            "dashUpDiag" => s.is_multiple_of(4) && y % 4 < 2,
            "cross" | "lgGrid" => x == 0 || y == 0,
            "smGrid" => x.is_multiple_of(4) || y.is_multiple_of(4),
            "dotGrid" => (x.is_multiple_of(2) && y == 0) || (y.is_multiple_of(2) && x == 0),
            "diagCross" => d == 0 || s == 0,
            "openDmnd" => d == 0 || s == 7,
            "solidDmnd" => (x as i32 - 3).abs() + (y as i32 - 3).abs() <= 3,
            "smCheck" => (x / 2 + y / 2).is_multiple_of(2),
            "lgCheck" => (x / 4 + y / 4).is_multiple_of(2),
            "dotDmnd" => (x == 0 && y == 0) || (x == 4 && y == 4),
            "smConfetti" | "lgConfetti" => BAYER[(y * 3) % 8][(x * 5) % 8] < 12,
            "horzBrick" => y == 0 || y == 4 || (x == 0 && y < 4) || (x == 4 && y > 4),
            "diagBrick" => s == 7 || (d == 0 && x < 4),
            "zigZag" => (x as i32 - 4).unsigned_abs() as usize == y % 4,
            "wave" => y == [1, 0, 0, 1, 2, 3, 3, 2][x],
            "trellis" => (x + y).is_multiple_of(2) && y % 4 < 3,
            "weave" => d.is_multiple_of(4) && s % 8 < 4 || s.is_multiple_of(4) && d % 8 >= 4,
            "plaid" => y < 2 || x < 2 && y.is_multiple_of(2),
            "divot" => (x == 1 && y == 1) || (x == 2 && y == 2) || (x == 5 && y == 5),
            "shingle" => s == 7 || (d == 0 && y < 4),
            "sphere" => (x as i32 - 4).pow(2) + (y as i32 - 4).pow(2) <= 9,
            _ => (x + y).is_multiple_of(2),
        }
    };
    let mut tile = Pixmap::new(8, 8).expect("8x8");
    let (f, b) = (sk_color(fg, 1.0).premultiply().to_color_u8(), sk_color(bg, 1.0).premultiply().to_color_u8());
    for y in 0..8 {
        for x in 0..8 {
            let c = if bit(x, y) { f } else { b };
            let i = (y * 8 + x) * 4;
            tile.data_mut()[i..i + 4].copy_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    tile
}

// ---------------------------------------------------------------------------------------------
// Pictures

type ImageKey = (usize, usize, u64, u32, u32);
static IMAGES: LazyLock<Mutex<HashMap<ImageKey, Option<Arc<Pixmap>>>>> = LazyLock::new(Mutex::default);
/// Address, length and edge hash of a media buffer.
type Fingerprint = (usize, usize, u64);
static SVGS: LazyLock<Mutex<HashMap<Fingerprint, Option<Arc<usvg::Tree>>>>> = LazyLock::new(Mutex::default);
const CACHE_ENTRIES: usize = 96;

fn fingerprint(data: &[u8]) -> Fingerprint {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in data.iter().take(64).chain(data.iter().rev().take(64)) {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    (data.as_ptr() as usize, data.len(), hash)
}

fn premultiplied(width: u32, height: u32, mut data: Vec<u8>) -> Option<Pixmap> {
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a != 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    Pixmap::from_vec(data, IntSize::from_wh(width, height)?)
}

fn decode_raster(data: &[u8]) -> Option<Pixmap> {
    let img = ::image::load_from_memory(data).ok()?;
    let img = if img.width() > MAX_IMAGE || img.height() > MAX_IMAGE {
        img.resize(MAX_IMAGE, MAX_IMAGE, ::image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    premultiplied(w, h, rgba.into_raw())
}

/// The picture of `fill` as a pixmap: the SVG (rendered at `want_w`×`want_h` device pixels) when
/// there is one, else the raster image. Cached across frames.
fn image_pixmap(pres: &Presentation, fill: &ImageFill, want_w: u32, want_h: u32) -> Option<Arc<Pixmap>> {
    if let Some(svg) = fill.svg.as_ref().and_then(|k| pres.media.get(k))
        && let Some(tree) = svg_tree(svg)
    {
        let (w, h) = (want_w.clamp(1, 4096), want_h.clamp(1, 4096));
        let (p, l, hash) = fingerprint(svg);
        let key = (p, l, hash, w, h);
        if let Some(hit) = IMAGES.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return hit.clone();
        }
        let mut pixmap = Pixmap::new(w, h)?;
        let size = tree.size();
        resvg::render(&tree, Transform::from_scale(w as f32 / size.width(), h as f32 / size.height()), &mut pixmap.as_mut());
        let out = Some(Arc::new(pixmap));
        cache_insert(key, out.clone());
        return out;
    }
    let data = pres.media.get(fill.image.as_ref()?)?;
    let (p, l, hash) = fingerprint(data);
    let key = (p, l, hash, 0, 0);
    if let Some(hit) = IMAGES.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return hit.clone();
    }
    let out = decode_raster(data).map(Arc::new);
    cache_insert(key, out.clone());
    out
}

fn cache_insert(key: ImageKey, value: Option<Arc<Pixmap>>) {
    let mut cache = IMAGES.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_ENTRIES {
        cache.clear();
    }
    cache.insert(key, value);
}

fn svg_tree(data: &[u8]) -> Option<Arc<usvg::Tree>> {
    let key = fingerprint(data);
    if let Some(hit) = SVGS.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return hit.clone();
    }
    let options = usvg::Options { fontdb: text_layout::font_db(), ..usvg::Options::default() };
    let tree = usvg::Tree::from_data(data, &options).ok().map(Arc::new);
    let mut cache = SVGS.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_ENTRIES {
        cache.clear();
    }
    cache.insert(key, tree.clone());
    tree
}

/// The play badge on a video/audio poster.
fn draw_play_badge(px: &mut PixmapMut, media: &Media, w: f32, h: f32, ts: Transform, alpha: f32) {
    let r = (w.min(h) * 0.12).clamp(8.0, 30.0);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.set_color(sk_color(Color([0, 0, 0, 150]), alpha));
    if let Some(circle) = PathBuilder::from_circle(cx, cy, r) {
        px.fill_path(&circle, &paint, FillRule::Winding, ts, None);
    }
    paint.set_color(sk_color(Color([255, 255, 255, 255]), alpha));
    let mut pb = PathBuilder::new();
    match media.kind {
        MediaKind::Video => {
            pb.move_to(cx - r * 0.35, cy - r * 0.5);
            pb.line_to(cx + r * 0.55, cy);
            pb.line_to(cx - r * 0.35, cy + r * 0.5);
            pb.close();
        }
        MediaKind::Audio => {
            // Speaker: box plus cone.
            pb.move_to(cx - r * 0.55, cy - r * 0.2);
            pb.line_to(cx - r * 0.25, cy - r * 0.2);
            pb.line_to(cx + r * 0.2, cy - r * 0.55);
            pb.line_to(cx + r * 0.2, cy + r * 0.55);
            pb.line_to(cx - r * 0.25, cy + r * 0.2);
            pb.line_to(cx - r * 0.55, cy + r * 0.2);
            pb.close();
        }
    }
    if let Some(path) = pb.finish() {
        px.fill_path(&path, &paint, FillRule::Winding, ts, None);
    }
}

// ---------------------------------------------------------------------------------------------
// Lines

fn dash_pattern(dash: &Dash, cap: LineCap) -> Option<Vec<f32>> {
    let round = cap != LineCap::Flat;
    let pattern: Vec<f32> = match dash {
        Dash::Solid => return None,
        Dash::Custom(pairs) => pairs.iter().flat_map(|&(d, s)| [d, s]).collect(),
        Dash::Preset(name) => match name.as_str() {
            "dot" => vec![1.0, 3.0],
            "dash" => vec![4.0, 3.0],
            "lgDash" => vec![8.0, 3.0],
            "dashDot" => vec![4.0, 3.0, 1.0, 3.0],
            "lgDashDot" => vec![8.0, 3.0, 1.0, 3.0],
            "lgDashDotDot" => vec![8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
            "sysDash" => vec![3.0, 1.0],
            "sysDot" => vec![1.0, 1.0],
            "sysDashDot" => vec![3.0, 1.0, 1.0, 1.0],
            "sysDashDotDot" => vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            _ => return None,
        },
    };
    // Round/square caps add half a width to both ends of every dash.
    Some(pattern.iter().enumerate().map(|(i, v)| if round { if i % 2 == 0 { (v - 1.0).max(0.01) } else { v + 1.0 } } else { v.max(0.01) }).collect())
}

fn stroke_style(line: &Line) -> Stroke {
    let width = line.width.max(0.0);
    let mut stroke = Stroke {
        width,
        line_cap: match line.cap {
            LineCap::Flat => tiny_skia::LineCap::Butt,
            LineCap::Round => tiny_skia::LineCap::Round,
            LineCap::Square => tiny_skia::LineCap::Square,
        },
        line_join: match line.join {
            LineJoin::Round => tiny_skia::LineJoin::Round,
            LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
            LineJoin::Miter(_) => tiny_skia::LineJoin::Miter,
        },
        miter_limit: match line.join {
            LineJoin::Miter(limit) if limit > 0.0 => limit,
            _ => 4.0,
        },
        dash: None,
    };
    if let Some(pattern) = dash_pattern(&line.dash, line.cap)
        && pattern.len() % 2 == 0
    {
        stroke.dash = StrokeDash::new(pattern.iter().map(|v| v * width.max(0.75)).collect(), 0.0);
    }
    stroke
}

/// Arrowhead size multipliers of `sm`/`med`/`lg`.
fn end_size(v: &str) -> f32 {
    match v {
        "sm" => 2.0,
        "lg" => 5.0,
        _ => 3.0,
    }
}

/// Start and end points of an open path with the outward unit directions there.
fn path_ends(path: &Path) -> Option<((Point, Point), (Point, Point))> {
    let mut points: Vec<Point> = Vec::new();
    let mut closed = false;
    for s in path.segments() {
        match s {
            PathSegment::MoveTo(p) | PathSegment::LineTo(p) => points.push(p),
            PathSegment::QuadTo(a, p) => points.extend([a, p]),
            PathSegment::CubicTo(a, b, p) => points.extend([a, b, p]),
            PathSegment::Close => closed = true,
        }
    }
    if closed || points.len() < 2 {
        return None;
    }
    let dir = |from: Point, to: Point| {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let len = (dx * dx + dy * dy).sqrt();
        (len > 1e-4).then(|| Point::from_xy(dx / len, dy / len))
    };
    let first = points[0];
    let head = points[1..].iter().find_map(|&p| dir(p, first))?;
    let last = *points.last()?;
    let tail = points[..points.len() - 1].iter().rev().find_map(|&p| dir(p, last))?;
    Some(((first, head), (last, tail)))
}

/// The path with its first/last point pulled back by `head`/`tail` along the end directions.
fn shorten(path: &Path, head: f32, tail: f32, ends: ((Point, Point), (Point, Point))) -> Option<Path> {
    let segments: Vec<PathSegment> = path.segments().collect();
    let count = segments.len();
    let ((_, hd), (_, td)) = ends;
    let mut pb = PathBuilder::new();
    for (i, s) in segments.into_iter().enumerate() {
        let last = i + 1 == count;
        let pull = |p: Point, d: Point, by: f32| Point::from_xy(p.x - d.x * by, p.y - d.y * by);
        match s {
            PathSegment::MoveTo(p) => {
                let p = if i == 0 { pull(p, hd, head) } else { p };
                pb.move_to(p.x, p.y);
            }
            PathSegment::LineTo(p) => {
                let p = if last { pull(p, td, tail) } else { p };
                pb.line_to(p.x, p.y);
            }
            PathSegment::QuadTo(a, p) => {
                let p = if last { pull(p, td, tail) } else { p };
                pb.quad_to(a.x, a.y, p.x, p.y);
            }
            PathSegment::CubicTo(a, b, p) => {
                let p = if last { pull(p, td, tail) } else { p };
                pb.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y);
            }
            PathSegment::Close => pb.close(),
        }
    }
    pb.finish()
}

/// Arrowhead outline at `tip` pointing along `d`; returns (path, filled).
fn arrowhead(end: &LineEnd, tip: Point, d: Point, line_width: f32) -> Option<(Path, bool)> {
    let lw = line_width.max(1.0);
    let (len, wid) = (end_size(&end.length) * lw, end_size(&end.width) * lw);
    let n = Point::from_xy(-d.y, d.x);
    let at = |along: f32, across: f32| (tip.x + d.x * along + n.x * across, tip.y + d.y * along + n.y * across);
    let mut pb = PathBuilder::new();
    let poly = |pb: &mut PathBuilder, pts: &[(f32, f32)], close: bool| {
        pb.move_to(pts[0].0, pts[0].1);
        for p in &pts[1..] {
            pb.line_to(p.0, p.1);
        }
        if close {
            pb.close();
        }
    };
    let filled = match end.kind.as_str() {
        "triangle" => {
            poly(&mut pb, &[at(0.0, 0.0), at(-len, wid / 2.0), at(-len, -wid / 2.0)], true);
            true
        }
        "stealth" => {
            poly(&mut pb, &[at(0.0, 0.0), at(-len, wid / 2.0), at(-len * 0.6, 0.0), at(-len, -wid / 2.0)], true);
            true
        }
        "diamond" => {
            poly(&mut pb, &[at(len / 2.0, 0.0), at(0.0, wid / 2.0), at(-len / 2.0, 0.0), at(0.0, -wid / 2.0)], true);
            true
        }
        "oval" => {
            let oval = PathBuilder::from_oval(Rect::from_xywh(-0.5, -0.5, 1.0, 1.0)?)?;
            let ts = Transform::from_row(d.x * len, d.y * len, n.x * wid, n.y * wid, tip.x, tip.y);
            return Some((oval.transform(ts)?, true));
        }
        "arrow" => {
            poly(&mut pb, &[at(-len, wid / 2.0), at(0.0, 0.0), at(-len, -wid / 2.0)], false);
            false
        }
        _ => return None,
    };
    Some((pb.finish()?, filled))
}

/// How far the line is pulled back under an arrowhead so it doesn't poke through the tip.
fn pullback(end: Option<&LineEnd>, line_width: f32) -> f32 {
    match end.map(|e| (e.kind.as_str(), end_size(&e.length))) {
        Some(("triangle" | "arrow", l)) => l * line_width.max(1.0) * 0.5,
        Some(("stealth", l)) => l * line_width.max(1.0) * 0.4,
        _ => 0.0,
    }
}

fn stroke_path(ctx: &Ctx, px: &mut PixmapMut, path: &Path, line: &Line, size: (f32, f32), ts: Transform, alpha: f32) {
    if matches!(line.fill, Fill::None) {
        return;
    }
    let stroke = stroke_style(line);
    let ends = if line.head.is_some() || line.tail.is_some() { path_ends(path) } else { None };
    let shortened = ends.and_then(|e| shorten(path, pullback(line.head.as_ref(), line.width), pullback(line.tail.as_ref(), line.width), e));
    let body = shortened.as_ref().unwrap_or(path);
    with_paint(ctx, &line.fill, size, ts, alpha, |paint| {
        px.stroke_path(body, paint, &stroke, ts, None);
        let Some(((start, head_dir), (end, tail_dir))) = ends else { return };
        for (spec, tip, dir) in [(line.head.as_ref(), start, head_dir), (line.tail.as_ref(), end, tail_dir)] {
            let Some((head, filled)) = spec.and_then(|s| arrowhead(s, tip, dir, line.width)) else { continue };
            if filled {
                px.fill_path(&head, paint, FillRule::Winding, ts, None);
                let edge = Stroke { width: line.width.max(0.0) * 0.5, line_join: tiny_skia::LineJoin::Miter, ..Stroke::default() };
                px.stroke_path(&head, paint, &edge, ts, None);
            } else {
                let open = Stroke { dash: None, ..stroke.clone() };
                px.stroke_path(&head, paint, &open, ts, None);
            }
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Shadows

fn box_blur(pixmap: &mut Pixmap, radius: usize) {
    if radius == 0 {
        return;
    }
    let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
    let data = pixmap.data_mut();
    let mut line: Vec<u32> = Vec::new();
    let mut pass = |data: &mut [u8], len: usize, count: usize, index: &dyn Fn(usize, usize) -> usize| {
        for k in 0..count {
            for c in 0..4 {
                line.clear();
                line.extend((0..len).map(|i| u32::from(data[index(k, i) * 4 + c])));
                let div = (2 * radius + 1) as u32;
                let mut sum: u32 = 0;
                let at = |i: isize| if i < 0 || i as usize >= len { 0 } else { line[i as usize] };
                for i in -(radius as isize)..=radius as isize {
                    sum += at(i);
                }
                for i in 0..len {
                    data[index(k, i) * 4 + c] = (sum / div) as u8;
                    sum += at(i as isize + radius as isize + 1);
                    sum -= at(i as isize - radius as isize);
                }
            }
        }
    };
    for _ in 0..3 {
        pass(data, w, h, &|row, i| row * w + i);
        pass(data, h, w, &|col, i| i * w + col);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_shadow(
    ctx: &Ctx,
    px: &mut PixmapMut,
    outline: &Outline,
    filled: bool,
    line: Option<&Line>,
    shadow: &Shadow,
    ts: Transform,
    rotation: f32,
    alpha: f32,
) {
    let dev = device_scale(&ts);
    let blur = shadow.blur * dev;
    let pad = blur.ceil() + 2.0;
    let mut bounds: Option<Rect> = None;
    for sp in &outline.paths {
        let Some(b) = sp.path.clone().transform(ts).map(|p| p.bounds()) else { continue };
        bounds = Some(match bounds {
            Some(a) => Rect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom())).unwrap_or(a),
            None => b,
        });
    }
    let Some(bounds) = bounds else { return };
    let line_pad = line.map_or(0.0, |l| l.width * dev);
    let (bx, by) = ((bounds.left() - pad - line_pad).floor(), (bounds.top() - pad - line_pad).floor());
    let (bw, bh) = ((bounds.width() + 2.0 * (pad + line_pad)).ceil() as u32 + 1, (bounds.height() + 2.0 * (pad + line_pad)).ceil() as u32 + 1);
    if u64::from(bw) * u64::from(bh) > MAX_PIXELS / 4 {
        return;
    }
    let Some(mut layer) = Pixmap::new(bw.max(1), bh.max(1)) else { return };
    let local = Transform::from_translate(-bx, -by).pre_concat(ts);
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    let [r, g, b, _] = shadow.color.0;
    paint.set_color_rgba8(r, g, b, 255);
    for sp in &outline.paths {
        if sp.fill && filled {
            let rule = if sp.even_odd { FillRule::EvenOdd } else { FillRule::Winding };
            layer.fill_path(&sp.path, &paint, rule, local, None);
        }
        if sp.stroke
            && let Some(l) = line
            && !matches!(l.fill, Fill::None)
        {
            layer.stroke_path(&sp.path, &paint, &stroke_style(l), local, None);
        }
    }
    box_blur(&mut layer, (blur / 2.0 / 1.7).round() as usize);
    // The shadow direction is in slide space unless it rotates with the shape.
    let dir = (shadow.direction + if shadow.rotate_with_shape { rotation } else { 0.0 }).to_radians();
    let (dx, dy) = (shadow.distance * dir.cos() * ctx.scale, shadow.distance * dir.sin() * ctx.scale);
    let opacity = alpha * f32::from(shadow.color.0[3]) / 255.0;
    let paint = PixmapPaint { opacity, ..PixmapPaint::default() };
    px.draw_pixmap((bx + dx).round() as i32, (by + dy).round() as i32, layer.as_ref(), &paint, Transform::identity(), None);
}

// ---------------------------------------------------------------------------------------------
// Text

fn draw_text_line(ctx: &Ctx, px: &mut PixmapMut, line: &TextLine, ts: Transform, alpha: f32) {
    text_layout::draw_line(px, line, ts, alpha);
    for seg in line.segs.iter().filter(|s| s.image.is_some()) {
        let fill = ImageFill { image: seg.image.clone(), svg: None, crop: (0.0, 0.0, 0.0, 0.0), alpha: 1.0, tile: false };
        let size = seg.size * 0.8;
        let top = line.baseline - size;
        let Some(rect) = Rect::from_xywh(0.0, 0.0, size, size) else { continue };
        let at = ts.pre_translate(seg.x, top);
        fill_path(ctx, px, &PathBuilder::from_rect(rect), FillRule::Winding, &Fill::Image(fill), (size, size), at, alpha);
    }
}

fn draw_error(ctx: &Ctx, pixmap: &mut Pixmap, opts: &RenderOpts, error: &str) {
    let size = opts.typography.slide;
    let max = ctx.pres.size.width - 72.0;
    let family = "Liberation Sans";
    let mut lines: Vec<String> = Vec::new();
    for word in error.split_whitespace() {
        match lines.last_mut() {
            Some(last) if text_layout::measure(ctx.fonts, family, false, size, &format!("{last} {word}")) <= max => {
                last.push(' ');
                last.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    let ts = Transform::from_scale(ctx.scale, ctx.scale);
    let mut y = 36.0;
    for text in lines {
        let line = text_layout::label(ctx.fonts, family, false, size, opts.palette.text, &text, 36.0, y);
        y += line.height;
        text_layout::draw_line(&mut pixmap.as_mut(), &line, ts, 1.0);
    }
}

// ---------------------------------------------------------------------------------------------
// Tables

/// Row, column and rectangle (x, y, w, h) of a table cell.
type CellBox = (usize, usize, (f32, f32, f32, f32));

/// Cell rectangles (x, y, w, h) of anchor cells, with row heights grown to fit their text.
fn table_cells(table: &Table, fonts: &Fonts) -> Vec<CellBox> {
    let mut col_x = vec![0.0f32];
    for w in &table.columns {
        col_x.push(col_x.last().copied().unwrap_or(0.0) + w);
    }
    let ncols = table.columns.len();
    let span_w = |c: usize, span: u32| col_x[(c + span.max(1) as usize).min(ncols)] - col_x[c.min(ncols)];
    let mut heights: Vec<f32> = table.rows.iter().map(|r| r.height).collect();
    for (ri, row) in table.rows.iter().enumerate() {
        for (ci, cell) in row.cells.iter().enumerate() {
            if cell.h_merge || cell.v_merge || cell.row_span > 1 || ci >= ncols {
                continue;
            }
            let w = span_w(ci, cell.grid_span);
            let layout = text_layout::layout(&cell.text, (0.0, 0.0, w, f32::MAX / 4.0), fonts);
            let (_, t, _, b) = cell.text.body.insets;
            if layout.lines.iter().any(|l| !l.segs.is_empty()) {
                heights[ri] = heights[ri].max(layout.height + t + b);
            }
        }
    }
    let mut row_y = vec![0.0f32];
    for h in &heights {
        row_y.push(row_y.last().copied().unwrap_or(0.0) + h);
    }
    let mut out = Vec::new();
    for (ri, row) in table.rows.iter().enumerate() {
        for (ci, cell) in row.cells.iter().enumerate() {
            if cell.h_merge || cell.v_merge || ci >= ncols {
                continue;
            }
            let w = span_w(ci, cell.grid_span);
            let end = (ri + cell.row_span.max(1) as usize).min(table.rows.len());
            out.push((ri, ci, (col_x[ci], row_y[ri], w, row_y[end] - row_y[ri])));
        }
    }
    out
}

fn draw_table(ctx: &Ctx, px: &mut PixmapMut, table: &Table, xf: &Xfrm, slide_ts: Transform, alpha: f32) {
    let ts = slide_ts.pre_concat(own_transform(xf));
    let (text_ts, mirrored) = text_space(slide_ts, xf);
    let cells = table_cells(table, ctx.fonts);
    for &(ri, ci, (x, y, w, h)) in &cells {
        let cell = &table.rows[ri].cells[ci];
        if let Some(rect) = Rect::from_xywh(0.0, 0.0, w.max(0.01), h.max(0.01)) {
            fill_path(ctx, px, &PathBuilder::from_rect(rect), FillRule::Winding, &cell.fill, (w, h), ts.pre_translate(x, y), alpha);
        }
    }
    for &(ri, ci, (x, y, w, h)) in &cells {
        let cell = &table.rows[ri].cells[ci];
        let edges = [((x, y), (x, y + h)), ((x + w, y), (x + w, y + h)), ((x, y), (x + w, y)), ((x, y + h), (x + w, y + h))];
        for (border, (a, b)) in cell.borders.iter().zip(edges) {
            let Some(line) = border else { continue };
            let mut pb = PathBuilder::new();
            pb.move_to(a.0, a.1);
            pb.line_to(b.0, b.1);
            if let Some(path) = pb.finish() {
                stroke_path(ctx, px, &path, line, (w, h), ts, alpha);
            }
        }
    }
    for &(ri, ci, (x, y, w, h)) in &cells {
        let cell = &table.rows[ri].cells[ci];
        let layout = text_layout::layout(&cell.text, cell_text_rect((x, y, w, h), mirrored.then_some(xf.width)), ctx.fonts);
        let layout_ts = text_ts.pre_concat(layout.to_local);
        for line in &layout.lines {
            draw_text_line(ctx, px, line, layout_ts, alpha);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Text boxes

fn line_box(line: &TextLine, ts: &Transform) -> Option<TextBox> {
    let text: String = line.segs.iter().filter(|s| !s.bullet).map(|s| s.text()).collect();
    if text.trim().is_empty() {
        return None;
    }
    let left = line.segs.iter().filter(|s| !s.bullet).map(|s| s.x).fold(f32::MAX, f32::min);
    let right = line.segs.iter().filter(|s| !s.bullet).map(|s| s.x + s.width).fold(f32::MIN, f32::max);
    let corners = [(left, line.top), (right, line.top), (right, line.top + line.height), (left, line.top + line.height)].map(|(x, y)| map(ts, x, y));
    let (x0, y0) = corners.iter().fold((f32::MAX, f32::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
    let (x1, y1) = corners.iter().fold((f32::MIN, f32::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
    Some(TextBox { x: x0, y: y0, width: x1 - x0, height: y1 - y0, text: text.trim_end().to_owned() })
}

fn collect_boxes(pres: &Presentation, fonts: &Fonts, elements: &[Element], parent: Transform, out: &mut Vec<TextBox>) {
    for e in elements.iter().filter(|e| !e.hidden) {
        let xf = element_box(e, pres.size);
        match &e.kind {
            ElementKind::Group(children) => collect_boxes(pres, fonts, children, parent.pre_concat(group_transform(&xf)), out),
            ElementKind::Shape(shape) => {
                let Some(text) = &shape.text else { continue };
                let (text_ts, mirrored) = text_space(parent, &xf);
                let layout: TextLayout = text_layout::layout(text, text_rect(shape, text, &xf, mirrored), fonts);
                let ts = text_ts.pre_concat(layout.to_local);
                out.extend(layout.lines.iter().filter_map(|l| line_box(l, &ts)));
            }
            ElementKind::Table(table) => {
                let (text_ts, mirrored) = text_space(parent, &xf);
                for (ri, ci, (x, y, w, h)) in table_cells(table, fonts) {
                    let layout = text_layout::layout(&table.rows[ri].cells[ci].text, cell_text_rect((x, y, w, h), mirrored.then_some(xf.width)), fonts);
                    let ts = text_ts.pre_concat(layout.to_local);
                    out.extend(layout.lines.iter().filter_map(|l| line_box(l, &ts)));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::PageSize;

    fn rect_shape(id: u32, xfrm: Xfrm, fill: Color, text: Option<TextBody>) -> Element {
        Element {
            id,
            name: format!("Shape {id}"),
            origin: Origin::Slide,
            hidden: false,
            xfrm,
            placeholder: None,
            link: None,
            kind: ElementKind::Shape(ShapeElement {
                geometry: Geometry::Preset { name: "rect".into(), adjust: Vec::new() },
                fill: Fill::Solid(fill),
                line: None,
                shadow: None,
                text,
                connector: false,
            }),
        }
    }

    fn deck(elements: Vec<Element>) -> (Presentation, SlideModel) {
        let slide = SlideModel { elements, ..SlideModel::default() };
        (Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() }, slide)
    }

    fn xf(x: f32, y: f32, w: f32, h: f32) -> Xfrm {
        Xfrm { x, y, width: w, height: h, ..Xfrm::default() }
    }

    const RED: Color = Color([255, 0, 0, 255]);

    #[test]
    fn shape_states_groups_and_gradients_apply() {
        let fonts = Fonts::none();
        let opts = RenderOpts::default();
        let (pres, slide) = deck(vec![rect_shape(1, xf(10.0, 10.0, 20.0, 20.0), RED, None)]);
        let none = |_: u32, _: usize| None;
        let base = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState::default(), &none).unwrap();
        assert_eq!(base.pixel(20, 20), Some([255, 0, 0, 255]));
        // Offset moves the shape; half opacity blends with the white page; hidden draws nothing.
        let moved = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState { offset: (100.0, 0.0), ..ShapeState::default() }, &none).unwrap();
        assert_eq!((moved.pixel(20, 20), moved.pixel(120, 20)), (Some([255, 255, 255, 255]), Some([255, 0, 0, 255])));
        let faded = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState { opacity: 0.5, ..ShapeState::default() }, &none).unwrap();
        let [r, g, _, _] = faded.pixel(20, 20).unwrap();
        assert!(r == 255 && (120..=135).contains(&g), "{g}");
        // Scale about the centre: 2× covers (0..40); a half-way wipe from the left shows the left half only.
        let big = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState { scale: (2.0, 2.0), ..ShapeState::default() }, &none).unwrap();
        assert_eq!(big.pixel(2, 2), Some([255, 0, 0, 255]));
        let reveal = Some(Reveal { progress: 0.5, from: (-1.0, 0.0) });
        let wiped = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState { reveal, ..ShapeState::default() }, &none).unwrap();
        assert_eq!((wiped.pixel(12, 20), wiped.pixel(27, 20)), (Some([255, 0, 0, 255]), Some([255, 255, 255, 255])));
        // A group flipped horizontally mirrors its child about the group centre and passes its state down.
        let child = rect_shape(2, xf(0.0, 0.0, 20.0, 20.0), RED, None);
        let group = Element { id: 3, kind: ElementKind::Group(vec![child]), xfrm: Xfrm { flip_h: true, ..xf(0.0, 0.0, 100.0, 20.0) }, ..rect_shape(3, xf(0.0, 0.0, 0.0, 0.0), RED, None) };
        let (pres, slide) = deck(vec![group]);
        let state = |id: u32| if id == 3 { ShapeState { offset: (0.0, 50.0), ..ShapeState::default() } } else { ShapeState::default() };
        let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &state, &none).unwrap();
        assert_eq!((page.pixel(90, 60), page.pixel(10, 60), page.pixel(90, 10)), (Some([255, 0, 0, 255]), Some([255; 4]), Some([255; 4])));
        // Composition: group rotation 180° maps the child's top-left corner to the bottom-right.
        let g = group_transform(&Xfrm { rotation: 180.0, ..xf(0.0, 0.0, 100.0, 20.0) });
        let (x, y) = map(&g, 0.0, 0.0);
        assert!((x - 100.0).abs() < 1e-3 && (y - 20.0).abs() < 1e-3);
        // Linear gradient at 90° runs top → bottom.
        let grad = Gradient { stops: vec![(0.0, Color([0, 0, 0, 255])), (1.0, Color([255, 255, 255, 255]))], kind: GradientKind::Linear { angle: 90.0, scaled: false }, rotate_with_shape: true };
        let mut e = rect_shape(1, xf(0.0, 0.0, 200.0, 100.0), RED, None);
        if let ElementKind::Shape(s) = &mut e.kind {
            s.fill = Fill::Gradient(grad);
        }
        let (pres, slide) = deck(vec![e]);
        let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState::default(), &none).unwrap();
        let (top, bottom, left, right) = (page.pixel(100, 2).unwrap()[0], page.pixel(100, 97).unwrap()[0], page.pixel(2, 50).unwrap()[0], page.pixel(197, 50).unwrap()[0]);
        assert!(top < 20 && bottom > 235 && left.abs_diff(right) < 3, "{top} {bottom} {left} {right}");
    }

    #[test]
    fn text_boxes_follow_layout_and_paragraph_states() {
        let fonts = Fonts::none();
        let mut body = text_layout::tests_support::body(&["one", "two"]);
        body.body.insets = (10.0, 5.0, 10.0, 5.0);
        let (pres, slide) = deck(vec![rect_shape(7, xf(20.0, 10.0, 160.0, 80.0), Color([255, 255, 255, 255]), Some(body))]);
        let boxes = text_boxes(&pres, &slide, &fonts);
        assert_eq!(boxes.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
        // Box glyphs: 0.6 × 20 pt per char; lines 20 pt tall starting at the inset.
        assert!((boxes[0].x - 30.0).abs() < 0.01 && (boxes[0].y - 15.0).abs() < 0.01 && (boxes[0].width - 36.0).abs() < 0.01);
        assert!((boxes[1].y - 35.0).abs() < 0.01);
        // Paragraph 1 hidden by its own state: its line leaves no ink.
        let opts = RenderOpts::default();
        let para = |_: u32, i: usize| (i == 1).then(|| ShapeState { visible: false, ..ShapeState::default() });
        let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState::default(), &para).unwrap();
        let ink = |y0: u32, y1: u32| (y0..y1).any(|y| (30..70).any(|x| page.pixel(x, y).is_some_and(|p| p[0] < 128)));
        assert!(ink(15, 35) && !ink(36, 55));
    }
}

#[cfg(test)]
mod flip_and_layer_tests {
    use super::*;
    use crate::docs::PageSize;

    const BLACK: Color = Color([0, 0, 0, 255]);
    const RED: Color = Color([255, 0, 0, 255]);
    const WHITE: Color = Color([255, 255, 255, 255]);

    fn xf(x: f32, y: f32, w: f32, h: f32) -> Xfrm {
        Xfrm { x, y, width: w, height: h, ..Xfrm::default() }
    }

    fn shape(id: u32, xfrm: Xfrm, fill: Fill, text: Option<TextBody>) -> Element {
        Element {
            id,
            name: format!("Shape {id}"),
            origin: Origin::Slide,
            hidden: false,
            xfrm,
            placeholder: None,
            link: None,
            kind: ElementKind::Shape(ShapeElement {
                geometry: Geometry::Preset { name: "rect".into(), adjust: Vec::new() },
                fill,
                line: None,
                shadow: None,
                text,
                connector: false,
            }),
        }
    }

    fn group(id: u32, xfrm: Xfrm, children: Vec<Element>) -> Element {
        Element { kind: ElementKind::Group(children), ..shape(id, xfrm, Fill::None, None) }
    }

    fn render(elements: Vec<Element>, state: &dyn Fn(u32) -> ShapeState) -> Rgba {
        let slide = SlideModel { elements, ..SlideModel::default() };
        let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
        render_slide(&pres, &slide, 1.0, &Fonts::none(), &RenderOpts::default(), state, &|_, _| None).unwrap()
    }

    /// Mean x of pixels matching `want` in rows `y0..y1`.
    fn ink_x(page: &Rgba, y0: u32, y1: u32, want: impl Fn([u8; 4]) -> bool) -> f32 {
        let want = &want;
        let pts: Vec<u32> = (y0..y1).flat_map(|y| (0..200).filter(move |&x| page.pixel(x, y).is_some_and(want))).collect();
        assert!(!pts.is_empty());
        pts.iter().sum::<u32>() as f32 / pts.len() as f32
    }

    /// "aa" in black followed by "bb" in red: reading order is visible as black-then-red ink.
    fn two_tone() -> TextBody {
        let mut body = text_layout::tests_support::body(&["aa"]);
        let mut red = text_layout::tests_support::props(20.0);
        red.color = RED;
        body.paragraphs[0].runs.push(Run { text: "bb".into(), kind: RunKind::Text, props: red });
        body
    }

    #[test]
    fn text_in_flipped_groups_is_not_mirrored() {
        let black = |p: [u8; 4]| p[0] < 80 && p[1] < 80;
        let red = |p: [u8; 4]| p[0] > 200 && p[1] < 80;
        let identity = |_: u32| ShapeState::default();
        // Horizontally flipped group: the text box moves to the mirrored position but still reads
        // left to right.
        let flipped = group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))]);
        let page = render(vec![flipped], &identity);
        let (b, r) = (ink_x(&page, 0, 40, black), ink_x(&page, 0, 40, red));
        assert!(b > 100.0 && b < r, "black {b} red {r}");
        // A vertical group flip turns the text upside down (180°), so the order reverses on screen.
        let upside = group(1, Xfrm { flip_v: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))]);
        let page = render(vec![upside], &identity);
        let (b, r) = (ink_x(&page, 60, 100, black), ink_x(&page, 60, 100, red));
        assert!(b > r, "black {b} red {r}");
        // A flip in the group cancelled by the shape's own flip leaves the text as authored.
        let double = group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, Xfrm { flip_h: true, ..xf(0.0, 0.0, 100.0, 40.0) }, Fill::None, Some(two_tone()))]);
        let page = render(vec![double], &identity);
        assert!(ink_x(&page, 0, 40, black) < ink_x(&page, 0, 40, red));
        // Text boxes report the same (unmirrored) placement as the drawing.
        let slide = SlideModel { elements: vec![group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))])], ..SlideModel::default() };
        let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
        let boxes = text_boxes(&pres, &slide, &Fonts::none());
        assert_eq!(boxes.len(), 1);
        assert!((boxes[0].x - 100.0).abs() < 0.01 && (boxes[0].width - 48.0).abs() < 0.01, "{:?}", (boxes[0].x, boxes[0].width));
    }

    #[test]
    fn unrotated_gradients_stay_upright_under_flips_and_group_rotation() {
        let grad = Fill::Gradient(Gradient { stops: vec![(0.0, BLACK), (1.0, WHITE)], kind: GradientKind::Linear { angle: 0.0, scaled: false }, rotate_with_shape: false });
        let identity = |_: u32| ShapeState::default();
        let dark_left = |page: &Rgba| {
            let (l, r) = (page.pixel(55, 50).unwrap()[0], page.pixel(145, 50).unwrap()[0]);
            assert!(l < 40 && r > 215, "left {l} right {r}");
        };
        // Rotated 90° and flipped: the black → white run still goes left → right on the slide.
        dark_left(&render(vec![shape(1, Xfrm { rotation: 90.0, flip_h: true, ..xf(50.0, 0.0, 100.0, 100.0) }, grad.clone(), None)], &identity));
        dark_left(&render(vec![shape(1, Xfrm { rotation: 45.0, flip_v: true, ..xf(50.0, 0.0, 100.0, 100.0) }, grad.clone(), None)], &identity));
        // Rotation from an enclosing group is undone too.
        let g = group(2, Xfrm { rotation: 90.0, ..xf(50.0, 0.0, 100.0, 100.0) }, vec![shape(1, xf(50.0, 0.0, 100.0, 100.0), grad.clone(), None)]);
        dark_left(&render(vec![g], &identity));
        // With rotWithShape the gradient turns with the shape: 90° makes it run top → bottom.
        let Fill::Gradient(mut turning) = grad else { unreachable!() };
        turning.rotate_with_shape = true;
        let page = render(vec![shape(1, Xfrm { rotation: 90.0, ..xf(50.0, 0.0, 100.0, 100.0) }, Fill::Gradient(turning), None)], &identity);
        let (top, bottom) = (page.pixel(100, 5).unwrap()[0], page.pixel(100, 95).unwrap()[0]);
        assert!(top < 40 && bottom > 215, "top {top} bottom {bottom}");
    }

    #[test]
    fn translucency_and_reveal_layers_cover_only_the_element() {
        let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
        let fonts = Fonts::none();
        let ctx = Ctx { pres: &pres, fonts: &fonts, scale: 2.0, state: &|_| ShapeState::default(), para_state: &|_, _| None };
        let small = shape(1, xf(10.0, 10.0, 20.0, 20.0), Fill::Solid(RED), None);
        let b = element_bounds(&ctx, &small, &small.xfrm, Transform::from_scale(2.0, 2.0)).unwrap();
        assert!(b.left() >= 15.0 && b.right() <= 65.0 && b.width() < 50.0 && b.height() < 50.0, "{b:?}");
        // A translucent group fades as a whole: overlapping children don't double up.
        let children = vec![shape(2, xf(10.0, 10.0, 40.0, 40.0), Fill::Solid(RED), None), shape(3, xf(30.0, 10.0, 40.0, 40.0), Fill::Solid(RED), None)];
        let faded = |id: u32| if id == 1 { ShapeState { opacity: 0.5, ..ShapeState::default() } } else { ShapeState::default() };
        let page = render(vec![group(1, xf(10.0, 10.0, 60.0, 40.0), children)], &faded);
        assert_eq!(page.pixel(20, 30), page.pixel(40, 30));
        assert!(page.pixel(40, 30).unwrap()[1] > 100);
        // A reveal on an offset, translucent shape clips in the layer's own coordinates.
        let wipe = |_: u32| ShapeState { opacity: 0.5, reveal: Some(Reveal { progress: 0.5, from: (-1.0, 0.0) }), ..ShapeState::default() };
        let page = render(vec![shape(1, xf(120.0, 50.0, 40.0, 40.0), Fill::Solid(RED), None)], &wipe);
        let (shown, hidden) = (page.pixel(125, 70).unwrap(), page.pixel(155, 70).unwrap());
        assert!(shown[1] < 200 && hidden == [255; 4], "{shown:?} {hidden:?}");
    }
}
