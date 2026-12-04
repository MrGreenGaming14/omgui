//! Shape outlines: DrawingML preset geometries (`prstGeom` with their `avLst` adjust values and text
//! rectangles) and custom geometry paths, built as tiny-skia paths in the shape's local box
//! (`0..w` × `0..h`, points).

use super::model::{GeomPath, PathCommand};
use std::f32::consts::PI;
use tiny_skia::{Path, PathBuilder};

/// One drawable part of a shape outline.
pub(crate) struct SubPath {
    pub path: Path,
    pub fill: bool,
    pub stroke: bool,
    pub even_odd: bool,
    /// Fill shading of this part (`darken`/`lighten` path modifiers): 1 = as is, < 1 darker, > 1 lighter.
    pub shade: f32,
}

pub(crate) struct Outline {
    pub paths: Vec<SubPath>,
    /// Text rectangle (left, top, right, bottom) in the local box.
    pub text: (f32, f32, f32, f32),
    /// `false` when the preset is unknown and the outline is the fallback rectangle.
    pub known: bool,
}

/// Path builder with DrawingML `arcTo` semantics (angles are visual angles on the ellipse).
struct Pb {
    pb: PathBuilder,
    cur: (f32, f32),
    start: (f32, f32),
    open: bool,
}

/// The parametric angle (radians) of the point at visual angle `deg` on an ellipse with radii `wr`, `hr`.
fn param(wr: f32, hr: f32, deg: f32) -> f32 {
    let a = deg.to_radians();
    (wr * a.sin()).atan2(hr * a.cos())
}

/// Point at visual angle `deg` on the ellipse centred at `(cx, cy)`.
fn on_ellipse(cx: f32, cy: f32, wr: f32, hr: f32, deg: f32) -> (f32, f32) {
    let t = param(wr, hr, deg);
    (cx + wr * t.cos(), cy + hr * t.sin())
}

impl Pb {
    fn new() -> Self {
        Self { pb: PathBuilder::new(), cur: (0.0, 0.0), start: (0.0, 0.0), open: false }
    }

    fn m(&mut self, x: f32, y: f32) -> &mut Self {
        self.pb.move_to(x, y);
        (self.cur, self.start, self.open) = ((x, y), (x, y), true);
        self
    }

    fn l(&mut self, x: f32, y: f32) -> &mut Self {
        if !self.open {
            return self.m(x, y);
        }
        self.pb.line_to(x, y);
        self.cur = (x, y);
        self
    }

    fn c(&mut self, a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> &mut Self {
        if !self.open {
            self.m(self.cur.0, self.cur.1);
        }
        self.pb.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
        self.cur = p;
        self
    }

    fn q(&mut self, a: (f32, f32), p: (f32, f32)) -> &mut Self {
        if !self.open {
            self.m(self.cur.0, self.cur.1);
        }
        self.pb.quad_to(a.0, a.1, p.0, p.1);
        self.cur = p;
        self
    }

    fn z(&mut self) -> &mut Self {
        if self.open {
            self.pb.close();
            self.cur = self.start;
            self.open = false;
        }
        self
    }

    /// Elliptic arc from parametric angle `t0` to `t1` (radians) about `(cx, cy)`, as cubic segments.
    fn param_arc(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, t0: f32, t1: f32) {
        let pieces = (((t1 - t0).abs() - 1e-3) / (PI / 2.0)).ceil().max(1.0) as usize;
        let step = (t1 - t0) / pieces as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut t = t0;
        for _ in 0..pieces {
            let (s0, c0, s1, c1) = (t.sin(), t.cos(), (t + step).sin(), (t + step).cos());
            let p1 = (cx + rx * (c0 - k * s0), cy + ry * (s0 + k * c0));
            let p2 = (cx + rx * (c1 + k * s1), cy + ry * (s1 - k * c1));
            self.c(p1, p2, (cx + rx * c1, cy + ry * s1));
            t += step;
        }
    }

    /// DrawingML `arcTo`: radii in path space (`wr`, `hr`), scaled by `sx`, `sy` to the box.
    fn arc_scaled(&mut self, wr: f32, hr: f32, st: f32, sw: f32, sx: f32, sy: f32) -> &mut Self {
        if sw == 0.0 {
            return self;
        }
        let (rx, ry) = (wr * sx, hr * sy);
        if rx.abs() < 1e-6 || ry.abs() < 1e-6 {
            let (a, s) = ((st + sw).to_radians(), st.to_radians());
            return self.l(self.cur.0 + rx * (a.cos() - s.cos()), self.cur.1 + ry * (a.sin() - s.sin()));
        }
        let t0 = param(wr, hr, st);
        let mut t1 = if sw.abs() >= 360.0 { t0 + sw.signum() * 2.0 * PI } else { param(wr, hr, st + sw) };
        if sw.abs() < 360.0 {
            while sw > 0.0 && t1 <= t0 {
                t1 += 2.0 * PI;
            }
            while sw < 0.0 && t1 >= t0 {
                t1 -= 2.0 * PI;
            }
        }
        let (cx, cy) = (self.cur.0 - rx * t0.cos(), self.cur.1 - ry * t0.sin());
        self.param_arc(cx, cy, rx, ry, t0, t1);
        self
    }

    fn arc(&mut self, wr: f32, hr: f32, st: f32, sw: f32) -> &mut Self {
        self.arc_scaled(wr, hr, st, sw, 1.0, 1.0)
    }

    fn ellipse(&mut self, l: f32, t: f32, r: f32, b: f32) -> &mut Self {
        let (cx, cy, rx, ry) = ((l + r) / 2.0, (t + b) / 2.0, (r - l) / 2.0, (b - t) / 2.0);
        self.m(cx + rx, cy);
        self.param_arc(cx, cy, rx, ry, 0.0, 2.0 * PI);
        self.z()
    }

    fn poly(&mut self, points: &[(f32, f32)]) -> &mut Self {
        for (i, &(x, y)) in points.iter().enumerate() {
            if i == 0 { self.m(x, y) } else { self.l(x, y) };
        }
        self.z()
    }

    fn finish(self) -> Option<Path> {
        self.pb.finish()
    }
}

fn sub(pb: Pb, fill: bool, stroke: bool) -> Option<SubPath> {
    Some(SubPath { path: pb.finish()?, fill, stroke, even_odd: false, shade: 1.0 })
}

fn shaded(pb: Pb, shade: f32) -> Option<SubPath> {
    sub(pb, true, false).map(|s| SubPath { shade, ..s })
}

fn even_odd(pb: Pb) -> Option<SubPath> {
    sub(pb, true, true).map(|s| SubPath { even_odd: true, ..s })
}

/// Corner treatment for the rectangle family.
#[derive(Copy, Clone)]
enum Corner {
    Square,
    Round(f32),
    Snip(f32),
}

/// A rectangle with per-corner rounding/snipping: top-left, top-right, bottom-right, bottom-left.
fn corner_rect(w: f32, h: f32, corners: [Corner; 4]) -> Pb {
    let mut pb = Pb::new();
    let size = |c: Corner| match c {
        Corner::Square => 0.0,
        Corner::Round(r) | Corner::Snip(r) => r,
    };
    let [tl, tr, br, bl] = corners;
    pb.m(size(tl), 0.0).l(w - size(tr), 0.0);
    let corner = |pb: &mut Pb, c: Corner, start_angle: f32, end: (f32, f32)| match c {
        Corner::Square => {}
        Corner::Round(r) => {
            pb.arc(r, r, start_angle, 90.0);
        }
        Corner::Snip(_) => {
            pb.l(end.0, end.1);
        }
    };
    corner(&mut pb, tr, 270.0, (w, size(tr)));
    pb.l(w, h - size(br));
    corner(&mut pb, br, 0.0, (w - size(br), h));
    pb.l(size(bl), h);
    corner(&mut pb, bl, 90.0, (0.0, h - size(bl)));
    pb.l(0.0, size(tl));
    corner(&mut pb, tl, 180.0, (size(tl), 0.0));
    pb.z();
    pb
}

/// A star with `n` points, inner radius `inner` (fraction of the outer), stretched to the box.
fn star(w: f32, h: f32, n: usize, inner: f32) -> (Pb, (f32, f32, f32, f32)) {
    let points: Vec<(f32, f32)> = (0..2 * n)
        .map(|i| {
            let a = -PI / 2.0 + PI * i as f32 / n as f32;
            let r = if i % 2 == 0 { 1.0 } else { inner };
            (r * a.cos(), r * a.sin())
        })
        .collect();
    let (min_x, max_x) = points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (min_y, max_y) = points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let map = |(x, y): (f32, f32)| ((x - min_x) / (max_x - min_x) * w, (y - min_y) / (max_y - min_y) * h);
    let mut pb = Pb::new();
    pb.poly(&points.iter().map(|&p| map(p)).collect::<Vec<_>>());
    let r = inner * std::f32::consts::FRAC_1_SQRT_2;
    let (l, t) = map((-r, -r));
    let (rr, b) = map((r, r));
    (pb, (l, t, rr, b))
}

/// Base points of a callout wedge on the box edge nearest the tip, ordered along a clockwise walk.
fn wedge(w: f32, h: f32, tip: (f32, f32)) -> Option<(usize, [(f32, f32); 3])> {
    let (dx, dy) = ((tip.0 - w / 2.0) / w, (tip.1 - h / 2.0) / h);
    if dx.abs() <= 0.5 && dy.abs() <= 0.5 {
        return None;
    }
    let span = |len: f32, positive: bool| if positive { (len * 7.0 / 12.0, len * 10.0 / 12.0) } else { (len * 2.0 / 12.0, len * 5.0 / 12.0) };
    Some(if dy.abs() > dx.abs() {
        let (a, b) = span(w, dx > 0.0);
        if dy < 0.0 { (0, [(a, 0.0), tip, (b, 0.0)]) } else { (2, [(b, h), tip, (a, h)]) }
    } else {
        let (a, b) = span(h, dy > 0.0);
        if dx > 0.0 { (1, [(w, a), tip, (w, b)]) } else { (3, [(0.0, b), tip, (0.0, a)]) }
    })
}

fn wedge_rect(w: f32, h: f32, tip: (f32, f32), r: f32) -> Pb {
    let side = wedge(w, h, tip);
    let at = |s: usize| side.filter(|(i, _)| *i == s).map(|(_, p)| p);
    let mut pb = Pb::new();
    pb.m(r, 0.0);
    if let Some(p) = at(0) {
        pb.l(p[0].0, p[0].1).l(p[1].0, p[1].1).l(p[2].0, p[2].1);
    }
    pb.l(w - r, 0.0);
    if r > 0.0 {
        pb.arc(r, r, 270.0, 90.0);
    }
    if let Some(p) = at(1) {
        pb.l(p[0].0, p[0].1).l(p[1].0, p[1].1).l(p[2].0, p[2].1);
    }
    pb.l(w, h - r);
    if r > 0.0 {
        pb.arc(r, r, 0.0, 90.0);
    }
    if let Some(p) = at(2) {
        pb.l(p[0].0, p[0].1).l(p[1].0, p[1].1).l(p[2].0, p[2].1);
    }
    pb.l(r, h);
    if r > 0.0 {
        pb.arc(r, r, 90.0, 90.0);
    }
    if let Some(p) = at(3) {
        pb.l(p[0].0, p[0].1).l(p[1].0, p[1].1).l(p[2].0, p[2].1);
    }
    pb.l(0.0, r);
    if r > 0.0 {
        pb.arc(r, r, 180.0, 90.0);
    }
    pb.z();
    pb
}

fn normalize_sweep(st: f32, end: f32) -> f32 {
    let sw = (end - st).rem_euclid(360.0);
    if sw == 0.0 { 360.0 } else { sw }
}

/// Smooth curve through the corner points of a bent connector (curved connectors 4 and 5).
fn smooth(points: &[(f32, f32)]) -> Pb {
    let mut pb = Pb::new();
    pb.m(points[0].0, points[0].1);
    let mid = |a: (f32, f32), b: (f32, f32)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    for i in 1..points.len() - 1 {
        let end = if i + 1 == points.len() - 1 { points[i + 1] } else { mid(points[i], points[i + 1]) };
        pb.q(points[i], end);
    }
    pb
}

/// The outline of preset `name` in a `w`×`h` box; unknown presets are drawn as rectangles.
pub(crate) fn preset(name: &str, adjust: &[(String, f64)], w: f32, h: f32) -> Outline {
    // Adjust values are fractions here (file values / 100000); `default` is already a fraction.
    let adj = |key: &str, default: f32| {
        let alt = if key == "adj" { "adj1" } else if key == "adj1" { "adj" } else { key };
        adjust.iter().find(|(k, _)| k == key || k == alt).map_or(default, |(_, v)| *v as f32 / 100000.0)
    };
    let ang = |key: &str, default: f32| adjust.iter().find(|(k, _)| k == key).map_or(default, |(_, v)| *v as f32) / 60000.0;
    let ss = w.min(h);
    let (hc, vc, wd2, hd2) = (w / 2.0, h / 2.0, w / 2.0, h / 2.0);
    let full = (0.0, 0.0, w, h);
    let mut known = true;
    let paths: Vec<Option<SubPath>>;
    let mut text = full;
    let one = |pb: Pb| vec![sub(pb, true, true)];
    let k = std::f32::consts::FRAC_1_SQRT_2;
    let inscribed = (hc - wd2 * k, vc - hd2 * k, hc + wd2 * k, vc + hd2 * k);
    match name {
        "rect" | "flowChartProcess" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
            paths = one(pb);
        }
        "roundRect" | "flowChartAlternateProcess" => {
            let r = if name == "roundRect" { ss * adj("adj", 0.16667).clamp(0.0, 0.5) } else { ss / 6.0 };
            paths = one(corner_rect(w, h, [Corner::Round(r); 4]));
            let i = r * 0.29289;
            text = (i, i, w - i, h - i);
        }
        "round1Rect" | "round2SameRect" | "round2DiagRect" | "snip1Rect" | "snip2SameRect" | "snip2DiagRect" | "snipRoundRect" => {
            let (a1, a2) = match name {
                "round1Rect" | "snip1Rect" => (adj("adj", 0.16667), 0.0),
                "round2SameRect" | "snip2SameRect" => (adj("adj1", 0.16667), adj("adj2", 0.0)),
                "round2DiagRect" => (adj("adj1", 0.16667), adj("adj2", 0.0)),
                "snip2DiagRect" => (adj("adj1", 0.0), adj("adj2", 0.16667)),
                _ => (adj("adj1", 0.16667), adj("adj2", 0.16667)),
            };
            let (r1, r2) = (ss * a1.clamp(0.0, 0.5), ss * a2.clamp(0.0, 0.5));
            let pick = |r: f32, round: bool| if r <= 0.0 { Corner::Square } else if round { Corner::Round(r) } else { Corner::Snip(r) };
            let corners = match name {
                "round1Rect" => [Corner::Square, pick(r1, true), Corner::Square, Corner::Square],
                "snip1Rect" => [Corner::Square, pick(r1, false), Corner::Square, Corner::Square],
                "round2SameRect" => [pick(r1, true), pick(r1, true), pick(r2, true), pick(r2, true)],
                "snip2SameRect" => [pick(r1, false), pick(r1, false), pick(r2, false), pick(r2, false)],
                "round2DiagRect" => [pick(r1, true), pick(r2, true), pick(r1, true), pick(r2, true)],
                "snip2DiagRect" => [pick(r1, false), pick(r2, false), pick(r1, false), pick(r2, false)],
                _ => [pick(r1, true), pick(r2, false), Corner::Square, Corner::Square],
            };
            paths = one(corner_rect(w, h, corners));
            let i = r1.max(r2) * 0.29289;
            text = (i, i, w - i, h - i);
        }
        "ellipse" | "flowChartConnector" => {
            let mut pb = Pb::new();
            pb.ellipse(0.0, 0.0, w, h);
            paths = one(pb);
            text = inscribed;
        }
        "triangle" | "flowChartExtract" => {
            let a = if name == "triangle" { adj("adj", 0.5) } else { 0.5 };
            let x = w * a;
            let mut pb = Pb::new();
            pb.poly(&[(x, 0.0), (w, h), (0.0, h)]);
            paths = one(pb);
            text = (x / 2.0, vc, x / 2.0 + w / 2.0, h);
        }
        "flowChartMerge" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (hc, h)]);
            paths = one(pb);
            text = (w / 4.0, 0.0, w * 3.0 / 4.0, vc);
        }
        "rtTriangle" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, h), (0.0, h)]);
            paths = one(pb);
            text = (w / 12.0, h * 7.0 / 12.0, w * 7.0 / 12.0, h * 11.0 / 12.0);
        }
        "parallelogram" | "flowChartInputOutput" => {
            let x = if name == "parallelogram" { ss * adj("adj", 0.25) } else { w / 5.0 };
            let mut pb = Pb::new();
            pb.poly(&[(x, 0.0), (w, 0.0), (w - x, h), (0.0, h)]);
            paths = one(pb);
            text = (x / 2.0, h * x / w / 2.0, w - x / 2.0, h - h * x / w / 2.0);
        }
        "trapezoid" => {
            let x = ss * adj("adj", 0.25);
            let mut pb = Pb::new();
            pb.poly(&[(0.0, h), (x, 0.0), (w - x, 0.0), (w, h)]);
            paths = one(pb);
            text = (x / 3.0 * 2.0, x / 3.0 * 2.0 * h / w, w - x / 3.0 * 2.0, h);
        }
        "flowChartManualOperation" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w * 0.8, h), (w * 0.2, h)]);
            paths = one(pb);
            text = (w * 0.2, 0.0, w * 0.8, h);
        }
        "diamond" | "flowChartDecision" => {
            let mut pb = Pb::new();
            pb.poly(&[(hc, 0.0), (w, vc), (hc, h), (0.0, vc)]);
            paths = one(pb);
            text = (w / 4.0, h / 4.0, w * 3.0 / 4.0, h * 3.0 / 4.0);
        }
        "flowChartSort" => {
            let mut pb = Pb::new();
            pb.poly(&[(hc, 0.0), (w, vc), (hc, h), (0.0, vc)]);
            let mut line = Pb::new();
            line.m(0.0, vc).l(w, vc);
            paths = vec![sub(pb, true, true), sub(line, false, true)];
            text = (w / 4.0, h / 4.0, w * 3.0 / 4.0, h * 3.0 / 4.0);
        }
        "pentagon" | "homePlate" if name == "pentagon" => {
            let (c18, c36) = (18f32.to_radians().cos(), 36f32.to_radians().cos());
            let pts: Vec<(f32, f32)> = (0..5)
                .map(|k| {
                    let a = (-90.0 + 72.0 * k as f32).to_radians();
                    (hc + wd2 * a.cos() / c18, h / (1.0 + c36) * (1.0 + a.sin()))
                })
                .collect();
            let mut pb = Pb::new();
            pb.poly(&pts);
            paths = one(pb);
            text = (pts[4].0, pts[1].1, pts[1].0, h);
        }
        "homePlate" | "chevron" => {
            let x = ss * adj("adj", 0.5);
            let mut pb = Pb::new();
            if name == "chevron" {
                pb.poly(&[(0.0, 0.0), (w - x, 0.0), (w, vc), (w - x, h), (0.0, h), (x, vc)]);
                text = (x, 0.0, w - x, h);
            } else {
                pb.poly(&[(0.0, 0.0), (w - x, 0.0), (w, vc), (w - x, h), (0.0, h)]);
                text = (0.0, 0.0, (w - x + w) / 2.0, h);
            }
            paths = one(pb);
        }
        "hexagon" | "flowChartPreparation" => {
            let x = if name == "hexagon" { ss * adj("adj", 0.25) } else { w / 5.0 };
            let mut pb = Pb::new();
            pb.poly(&[(0.0, vc), (x, 0.0), (w - x, 0.0), (w, vc), (w - x, h), (x, h)]);
            paths = one(pb);
            text = (x / 2.0, h / 4.0, w - x / 2.0, h * 3.0 / 4.0);
        }
        "octagon" => {
            let x = ss * adj("adj", 0.29289);
            let mut pb = Pb::new();
            pb.poly(&[(x, 0.0), (w - x, 0.0), (w, x), (w, h - x), (w - x, h), (x, h), (0.0, h - x), (0.0, x)]);
            paths = one(pb);
            text = (x / 2.0, x / 2.0, w - x / 2.0, h - x / 2.0);
        }
        "plus" | "mathPlus" => {
            let x = ss * if name == "plus" { adj("adj", 0.25) } else { 0.5 - adj("adj1", 0.2352) / 2.0 };
            let mut pb = Pb::new();
            pb.poly(&[
                (x, 0.0), (w - x, 0.0), (w - x, x), (w, x), (w, h - x), (w - x, h - x),
                (w - x, h), (x, h), (x, h - x), (0.0, h - x), (0.0, x), (x, x),
            ]);
            paths = one(pb);
            text = (0.0, x, w, h - x);
        }
        "star4" | "star5" | "star6" | "star7" | "star8" | "star10" | "star12" | "star16" | "star24" | "star32" => {
            let n: usize = name[4..].parse().unwrap_or(5);
            let default = match n {
                4 => 0.125,
                5 => 0.19098,
                6 => 0.28868,
                7 => 0.34601,
                10 => 0.42533,
                _ => 0.375,
            };
            let (pb, t) = star(w, h, n, adj("adj", default) * 2.0);
            paths = one(pb);
            text = t;
        }
        "rightArrow" | "leftArrow" | "upArrow" | "downArrow" => {
            let (a1, a2) = (adj("adj1", 0.5), adj("adj2", 0.5));
            let horizontal = matches!(name, "rightArrow" | "leftArrow");
            let (len, thick) = if horizontal { (w, h) } else { (h, w) };
            let head = (ss * a2).min(len);
            let (s1, s2) = (thick / 2.0 - thick * a1 / 2.0, thick / 2.0 + thick * a1 / 2.0);
            // Built pointing to +length, then mapped.
            let pts = [(0.0, s1), (len - head, s1), (len - head, 0.0), (len, thick / 2.0), (len - head, thick), (len - head, s2), (0.0, s2)];
            let map = |(a, b): (f32, f32)| match name {
                "rightArrow" => (a, b),
                "leftArrow" => (w - a, b),
                "downArrow" => (b, a),
                _ => (b, h - a),
            };
            let mut pb = Pb::new();
            pb.poly(&pts.map(map));
            paths = one(pb);
            let dx = if thick > 0.0 { head * (s1 / (thick / 2.0)) } else { 0.0 };
            let (p, q) = (map((0.0, s1)), map((len - head + dx, s2)));
            text = (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1));
        }
        "leftRightArrow" | "upDownArrow" => {
            let (a1, a2) = (adj("adj1", 0.5), adj("adj2", 0.5));
            let horizontal = name == "leftRightArrow";
            let (len, thick) = if horizontal { (w, h) } else { (h, w) };
            let head = (ss * a2).min(len / 2.0);
            let (s1, s2) = (thick / 2.0 - thick * a1 / 2.0, thick / 2.0 + thick * a1 / 2.0);
            let pts = [
                (0.0, thick / 2.0), (head, 0.0), (head, s1), (len - head, s1), (len - head, 0.0), (len, thick / 2.0),
                (len - head, thick), (len - head, s2), (head, s2), (head, thick),
            ];
            let map = |(a, b): (f32, f32)| if horizontal { (a, b) } else { (b, a) };
            let mut pb = Pb::new();
            pb.poly(&pts.map(map));
            paths = one(pb);
            let (p, q) = (map((head / 2.0, s1)), map((len - head / 2.0, s2)));
            text = (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1));
        }
        "wedgeRectCallout" | "wedgeRoundRectCallout" => {
            let tip = (hc + w * adj("adj1", -0.20833), vc + h * adj("adj2", 0.625));
            let r = if name == "wedgeRoundRectCallout" { ss * adj("adj3", 0.16667) } else { 0.0 };
            paths = one(wedge_rect(w, h, tip, r));
            let i = r * 0.29289;
            text = (i, i, w - i, h - i);
        }
        "wedgeEllipseCallout" => {
            let tip = (hc + w * adj("adj1", -0.20833), vc + h * adj("adj2", 0.625));
            let mut pb = Pb::new();
            let (dx, dy) = ((tip.0 - hc) / wd2, (tip.1 - vc) / hd2);
            if dx * dx + dy * dy <= 1.0 {
                pb.ellipse(0.0, 0.0, w, h);
            } else {
                let t = dy.atan2(dx);
                let d = 11f32.to_radians();
                pb.m(hc + wd2 * (t + d).cos(), vc + hd2 * (t + d).sin());
                pb.param_arc(hc, vc, wd2, hd2, t + d, t + 2.0 * PI - d);
                pb.l(tip.0, tip.1).z();
            }
            paths = one(pb);
            text = inscribed;
        }
        "cloud" | "cloudCallout" => {
            let n = 10;
            let mut pb = Pb::new();
            let pt = |t: f32, r: f32| (hc + wd2 * r * t.cos(), vc + hd2 * r * t.sin());
            let step = 2.0 * PI / n as f32;
            let (r0, rc) = (0.86, 1.1);
            let first = pt(0.0, r0);
            pb.m(first.0, first.1);
            for i in 0..n {
                let t = i as f32 * step;
                pb.c(pt(t + step * 0.1, rc), pt(t + step * 0.9, rc), pt(t + step, r0));
            }
            pb.z();
            paths = one(pb);
            text = inscribed;
        }
        "heart" => {
            let (dx1, dx2, y1) = (w * 49.0 / 48.0, w * 10.0 / 48.0, -h / 3.0);
            let mut pb = Pb::new();
            pb.m(hc, h / 4.0);
            pb.c((hc + dx2, y1), (hc + dx1, h / 4.0), (hc, h));
            pb.c((hc - dx1, h / 4.0), (hc - dx2, y1), (hc, h / 4.0));
            pb.z();
            paths = one(pb);
            text = (w / 4.0, h / 4.0, w * 3.0 / 4.0, h * 3.0 / 4.0);
        }
        "lightningBolt" => {
            const P: [(f32, f32); 11] = [
                (8458.0, 0.0), (12960.0, 7380.0), (11050.0, 8110.0), (16200.0, 13100.0), (14000.0, 14000.0),
                (21600.0, 21600.0), (10000.0, 14800.0), (12100.0, 13900.0), (5300.0, 9200.0), (7700.0, 8300.0), (0.0, 3900.0),
            ];
            let mut pb = Pb::new();
            pb.poly(&P.map(|(x, y)| (x / 21600.0 * w, y / 21600.0 * h)));
            paths = one(pb);
            text = (w * 0.38, h * 0.32, w * 0.6, h * 0.6);
        }
        "sun" => {
            let a = adj("adj", 0.25).clamp(0.125, 0.46875);
            let rc = 0.5 - a * 0.9;
            let mut pb = Pb::new();
            pb.ellipse(hc - wd2 * rc * 2.0, vc - hd2 * rc * 2.0, hc + wd2 * rc * 2.0, vc + hd2 * rc * 2.0);
            for k in 0..8 {
                let t = (k as f32 * 45.0).to_radians();
                let d = 7f32.to_radians();
                let p = |t: f32, r: f32| (hc + wd2 * r * t.cos(), vc + hd2 * r * t.sin());
                let base = rc * 2.0 + 0.08;
                pb.poly(&[p(t, 1.0), p(t + d, base + 0.05), p(t - d, base + 0.05)]);
            }
            paths = one(pb);
            text = (hc - wd2 * rc * 1.4, vc - hd2 * rc * 1.4, hc + wd2 * rc * 1.4, vc + hd2 * rc * 1.4);
        }
        "moon" => {
            let g = ss * adj("adj", 0.5);
            let mut pb = Pb::new();
            pb.m(w, 0.0).arc(w, hd2, 270.0, -180.0).arc(w - g, hd2, 90.0, 180.0).z();
            paths = one(pb);
            text = (g * 0.3, h / 4.0, g * 0.9, h * 3.0 / 4.0);
        }
        "donut" | "flowChartOr" | "flowChartSummingJunction" if name == "donut" => {
            let d = ss * adj("adj", 0.25);
            let mut pb = Pb::new();
            pb.ellipse(0.0, 0.0, w, h).ellipse(d, d, w - d, h - d);
            paths = vec![even_odd(pb)];
            text = inscribed;
        }
        "flowChartOr" | "flowChartSummingJunction" => {
            let mut pb = Pb::new();
            pb.ellipse(0.0, 0.0, w, h);
            let mut lines = Pb::new();
            if name == "flowChartOr" {
                lines.m(hc, 0.0).l(hc, h).m(0.0, vc).l(w, vc);
            } else {
                let (l, t, r, b) = inscribed;
                lines.m(l, t).l(r, b).m(r, t).l(l, b);
            }
            paths = vec![sub(pb, true, true), sub(lines, false, true)];
            text = inscribed;
        }
        "noSmoking" => {
            let d = ss * adj("adj", 0.1875);
            let (rx, ry) = (wd2 - d, hd2 - d);
            let mut pb = Pb::new();
            pb.ellipse(0.0, 0.0, w, h);
            let len = (w * w + h * h).sqrt().max(1e-6);
            let n = (-h / len, w / len);
            for sign in [1.0f32, -1.0] {
                let pts: Vec<(f32, f32)> = (0..96)
                    .map(|i| i as f32 / 96.0 * 2.0 * PI)
                    .map(|t| (rx * t.cos(), ry * t.sin()))
                    .filter(|p| sign * (p.0 * n.0 + p.1 * n.1) > d / 2.0)
                    .map(|p| (hc + p.0, vc + p.1))
                    .collect();
                if pts.len() > 2 {
                    // Rotate the sampled run so it does not wrap through the band.
                    let split = (1..pts.len())
                        .find(|&i| {
                            let (a, b) = (pts[i - 1], pts[i]);
                            ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() > ss / 8.0
                        })
                        .unwrap_or(0);
                    let mut ordered = pts[split..].to_vec();
                    ordered.extend_from_slice(&pts[..split]);
                    pb.poly(&ordered);
                }
            }
            paths = vec![even_odd(pb)];
            text = inscribed;
        }
        "blockArc" => {
            let (st, end) = (ang("adj1", 180.0 * 60000.0), ang("adj2", 0.0));
            let d = ss * adj("adj3", 0.25);
            let sw = normalize_sweep(st, end);
            let (iw, ih) = ((wd2 - d).max(0.0), (hd2 - d).max(0.0));
            let mut pb = Pb::new();
            let p0 = on_ellipse(hc, vc, wd2, hd2, st);
            pb.m(p0.0, p0.1).arc(wd2, hd2, st, sw);
            let p1 = on_ellipse(hc, vc, iw, ih, st + sw);
            pb.l(p1.0, p1.1).arc(iw, ih, st + sw, -sw).z();
            paths = one(pb);
        }
        "arc" | "chord" | "pie" => {
            let (d1, d2) = match name {
                "arc" => (270.0, 0.0),
                "chord" => (45.0, 270.0),
                _ => (0.0, 270.0),
            };
            let (st, end) = (ang("adj1", d1 * 60000.0), ang("adj2", d2 * 60000.0));
            let sw = normalize_sweep(st, end);
            let p0 = on_ellipse(hc, vc, wd2, hd2, st);
            let mut pb = Pb::new();
            pb.m(p0.0, p0.1).arc(wd2, hd2, st, sw);
            match name {
                "arc" => {
                    let mut fill = Pb::new();
                    fill.m(p0.0, p0.1).arc(wd2, hd2, st, sw).l(hc, vc).z();
                    paths = vec![sub(fill, true, false), sub(pb, false, true)];
                }
                "chord" => {
                    pb.z();
                    paths = one(pb);
                }
                _ => {
                    pb.l(hc, vc).z();
                    paths = one(pb);
                }
            }
            text = inscribed;
        }
        "frame" => {
            let d = ss * adj("adj1", 0.125);
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]).poly(&[(d, d), (w - d, d), (w - d, h - d), (d, h - d)]);
            paths = vec![even_odd(pb)];
            text = (d, d, w - d, h - d);
        }
        "can" | "flowChartMagneticDisk" => {
            let y = if name == "can" { ss * adj("adj", 0.25) / 2.0 } else { h / 6.0 };
            let mut body = Pb::new();
            body.m(0.0, y).l(0.0, h - y).arc(wd2, y, 180.0, -180.0).l(w, y).arc(wd2, y, 0.0, -180.0).z();
            let mut top = Pb::new();
            top.ellipse(0.0, 0.0, w, 2.0 * y);
            let mut top_fill = Pb::new();
            top_fill.ellipse(0.0, 0.0, w, 2.0 * y);
            let lighter = if name == "can" { 1.2 } else { 1.0 };
            paths = vec![
                sub(body, true, true),
                shaded(top_fill, lighter),
                sub(top, false, true),
            ];
            text = (0.0, 2.0 * y, w, h - y);
        }
        "cube" => {
            let d = ss * adj("adj", 0.25);
            let mut front = Pb::new();
            front.poly(&[(0.0, d), (w - d, d), (w - d, h), (0.0, h)]);
            let mut top = Pb::new();
            top.poly(&[(0.0, d), (d, 0.0), (w, 0.0), (w - d, d)]);
            let mut right = Pb::new();
            right.poly(&[(w - d, d), (w, 0.0), (w, h - d), (w - d, h)]);
            let mut outline = Pb::new();
            outline.poly(&[(0.0, d), (d, 0.0), (w, 0.0), (w, h - d), (w - d, h), (0.0, h)]).m(0.0, d).l(w - d, d).l(w, 0.0).m(w - d, d).l(w - d, h);
            paths = vec![sub(front, true, false), shaded(top, 1.2), shaded(right, 0.8), sub(outline, false, true)];
            text = (0.0, d, w - d, h);
        }
        "bevel" => {
            let d = ss * adj("adj", 0.125);
            let quad = |pts: &[(f32, f32)]| {
                let mut pb = Pb::new();
                pb.poly(pts);
                pb
            };
            let mut outline = quad(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
            outline.poly(&[(d, d), (w - d, d), (w - d, h - d), (d, h - d)]).m(0.0, 0.0).l(d, d).m(w, 0.0).l(w - d, d).m(w, h).l(w - d, h - d).m(0.0, h).l(d, h - d);
            paths = vec![
                sub(quad(&[(d, d), (w - d, d), (w - d, h - d), (d, h - d)]), true, false),
                shaded(quad(&[(0.0, 0.0), (w, 0.0), (w - d, d), (d, d)]), 1.2),
                shaded(quad(&[(w, 0.0), (w, h), (w - d, h - d), (w - d, d)]), 0.8),
                shaded(quad(&[(w, h), (0.0, h), (d, h - d), (w - d, h - d)]), 0.6),
                shaded(quad(&[(0.0, h), (0.0, 0.0), (d, d), (d, h - d)]), 1.1),
                sub(outline, false, true),
            ];
            text = (d, d, w - d, h - d);
        }
        "flowChartTerminator" => {
            let r = (w * 3475.0 / 21600.0).min(hd2);
            let mut pb = Pb::new();
            pb.m(r, 0.0).l(w - r, 0.0).arc(r, hd2, 270.0, 180.0).l(r, h).arc(r, hd2, 90.0, 180.0).z();
            paths = one(pb);
            text = (w * 1018.0 / 21600.0, h * 3163.0 / 21600.0, w * 20582.0 / 21600.0, h * 18437.0 / 21600.0);
        }
        "flowChartDocument" => {
            let s = |x: f32, y: f32| (x / 21600.0 * w, y / 21600.0 * h);
            let mut pb = Pb::new();
            pb.m(0.0, 0.0).l(w, 0.0).l(s(21600.0, 17322.0).0, s(21600.0, 17322.0).1);
            pb.c(s(10800.0, 17322.0), s(10800.0, 23922.0), s(0.0, 20172.0)).z();
            paths = one(pb);
            text = (0.0, 0.0, w, h * 17322.0 / 21600.0);
        }
        "flowChartPredefinedProcess" | "flowChartInternalStorage" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
            let mut lines = Pb::new();
            if name == "flowChartPredefinedProcess" {
                lines.m(w / 8.0, 0.0).l(w / 8.0, h).m(w * 7.0 / 8.0, 0.0).l(w * 7.0 / 8.0, h);
                text = (w / 8.0, 0.0, w * 7.0 / 8.0, h);
            } else {
                lines.m(w / 8.0, 0.0).l(w / 8.0, h).m(0.0, h / 8.0).l(w, h / 8.0);
                text = (w / 8.0, h / 8.0, w, h);
            }
            paths = vec![sub(pb, true, true), sub(lines, false, true)];
        }
        "flowChartManualInput" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, h / 5.0), (w, 0.0), (w, h), (0.0, h)]);
            paths = one(pb);
            text = (0.0, h / 5.0, w, h);
        }
        "flowChartOffpageConnector" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w, h * 0.8), (hc, h), (0.0, h * 0.8)]);
            paths = one(pb);
            text = (0.0, 0.0, w, h * 0.8);
        }
        "flowChartPunchedCard" => {
            let mut pb = Pb::new();
            pb.poly(&[(w / 5.0, 0.0), (w, 0.0), (w, h), (0.0, h), (0.0, h / 5.0)]);
            paths = one(pb);
            text = (0.0, h / 5.0, w, h);
        }
        "flowChartPunchedTape" => {
            let mut pb = Pb::new();
            let a = h / 10.0;
            pb.m(0.0, a).c((w / 4.0, a * 3.0), (w / 4.0, -a), (hc, a)).c((w * 3.0 / 4.0, a * 3.0), (w * 3.0 / 4.0, -a), (w, a));
            pb.l(w, h - a).c((w * 3.0 / 4.0, h - a * 3.0), (w * 3.0 / 4.0, h + a), (hc, h - a)).c((w / 4.0, h - a * 3.0), (w / 4.0, h + a), (0.0, h - a)).z();
            paths = one(pb);
            text = (0.0, h / 5.0, w, h * 0.8);
        }
        "flowChartCollate" => {
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (hc, vc), (w, h), (0.0, h), (hc, vc)]);
            paths = one(pb);
            text = (w / 4.0, h / 4.0, w * 3.0 / 4.0, h * 3.0 / 4.0);
        }
        "flowChartDelay" => {
            let mut pb = Pb::new();
            pb.m(0.0, 0.0).l(hc, 0.0).arc(wd2, hd2, 270.0, 180.0).l(0.0, h).z();
            paths = one(pb);
            text = (0.0, h * 0.15, w * 0.85, h * 0.85);
        }
        _ if name.starts_with("actionButton") => {
            let mut button = Pb::new();
            button.poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
            // Icon in the centred square of 3/4 the short side.
            let d = ss * 0.375;
            let p = |x: f32, y: f32| (hc + x * d, vc + y * d);
            let mut icon = Pb::new();
            match &name["actionButton".len()..] {
                "ForwardNext" => {
                    icon.poly(&[p(-0.75, -0.75), p(0.75, 0.0), p(-0.75, 0.75)]);
                }
                "BackPrevious" => {
                    icon.poly(&[p(0.75, -0.75), p(-0.75, 0.0), p(0.75, 0.75)]);
                }
                "Beginning" => {
                    icon.poly(&[p(0.75, -0.75), p(-0.4, 0.0), p(0.75, 0.75)]).poly(&[p(-0.75, -0.75), p(-0.55, -0.75), p(-0.55, 0.75), p(-0.75, 0.75)]);
                }
                "End" => {
                    icon.poly(&[p(-0.75, -0.75), p(0.4, 0.0), p(-0.75, 0.75)]).poly(&[p(0.55, -0.75), p(0.75, -0.75), p(0.75, 0.75), p(0.55, 0.75)]);
                }
                "Home" => {
                    icon.poly(&[p(0.0, -0.75), p(0.75, 0.0), p(0.5, 0.0), p(0.5, 0.75), p(-0.5, 0.75), p(-0.5, 0.0), p(-0.75, 0.0)]);
                }
                "Information" | "Help" => {
                    icon.ellipse(hc - 0.75 * d, vc - 0.75 * d, hc + 0.75 * d, vc + 0.75 * d);
                }
                "Return" => {
                    icon.poly(&[p(0.75, -0.6), p(0.75, 0.6), p(-0.4, 0.6), p(-0.4, 0.75), p(-0.75, 0.4), p(-0.4, 0.05), p(-0.4, 0.2), p(0.35, 0.2), p(0.35, -0.6)]);
                }
                "Document" => {
                    icon.poly(&[p(-0.55, -0.75), p(0.25, -0.75), p(0.55, -0.45), p(0.55, 0.75), p(-0.55, 0.75)]);
                }
                "Sound" => {
                    icon.poly(&[p(-0.75, -0.25), p(-0.3, -0.25), p(0.2, -0.75), p(0.2, 0.75), p(-0.3, 0.25), p(-0.75, 0.25)]);
                }
                "Movie" => {
                    icon.poly(&[p(-0.75, -0.45), p(0.35, -0.45), p(0.35, -0.15), p(0.75, -0.45), p(0.75, 0.45), p(0.35, 0.15), p(0.35, 0.45), p(-0.75, 0.45)]);
                }
                _ => {}
            }
            let icon_line = Pb { pb: icon.pb.clone(), ..Pb::new() };
            paths = vec![sub(button, true, true), shaded(icon, 0.6), sub(icon_line, false, true)];
        }
        "line" | "straightConnector1" => {
            let mut pb = Pb::new();
            pb.m(0.0, 0.0).l(w, h);
            paths = vec![sub(pb, false, true)];
        }
        "bentConnector2" | "bentConnector3" | "bentConnector4" | "bentConnector5" | "curvedConnector2" | "curvedConnector3"
        | "curvedConnector4" | "curvedConnector5" => {
            let (a1, a2, a3) = (adj("adj1", 0.5), adj("adj2", 0.5), adj("adj3", 0.5));
            let points: Vec<(f32, f32)> = match &name[name.len() - 1..] {
                "2" => vec![(0.0, 0.0), (w, 0.0), (w, h)],
                "3" => vec![(0.0, 0.0), (w * a1, 0.0), (w * a1, h), (w, h)],
                "4" => vec![(0.0, 0.0), (w * a1, 0.0), (w * a1, h * a2), (w, h * a2), (w, h)],
                _ => vec![(0.0, 0.0), (w * a1, 0.0), (w * a1, h * a2), (w * a3, h * a2), (w * a3, h), (w, h)],
            };
            let pb = if name.starts_with("bent") {
                let mut pb = Pb::new();
                for &(x, y) in &points {
                    pb.l(x, y);
                }
                pb
            } else if name == "curvedConnector2" {
                let mut pb = Pb::new();
                pb.m(0.0, 0.0).c((w / 2.0, 0.0), (w, h / 2.0), (w, h));
                pb
            } else if name == "curvedConnector3" {
                let x1 = w * a1;
                let mut pb = Pb::new();
                pb.m(0.0, 0.0).c((x1 / 2.0, 0.0), (x1, h / 4.0), (x1, vc)).c((x1, h * 3.0 / 4.0), ((w + x1) / 2.0, h), (w, h));
                pb
            } else {
                smooth(&points)
            };
            paths = vec![sub(pb, false, true)];
        }
        _ => {
            known = false;
            let mut pb = Pb::new();
            pb.poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]);
            paths = one(pb);
        }
    }
    Outline { paths: paths.into_iter().flatten().collect(), text, known }
}

/// Whether `name` is a preset this module draws (others fall back to a rectangle).
pub(crate) fn is_known(name: &str) -> bool {
    preset(name, &[], 100.0, 100.0).known
}

/// Custom geometry paths scaled from their own path space to the `w`×`h` box.
pub(crate) fn custom(paths: &[GeomPath], w: f32, h: f32) -> Outline {
    let mut out = Vec::new();
    for gp in paths {
        let sx = if gp.width > 0.0 { w / gp.width as f32 } else { 1.0 };
        let sy = if gp.height > 0.0 { h / gp.height as f32 } else { 1.0 };
        let p = |x: f64, y: f64| (x as f32 * sx, y as f32 * sy);
        let mut pb = Pb::new();
        for cmd in &gp.commands {
            match *cmd {
                PathCommand::MoveTo(x, y) => {
                    let (x, y) = p(x, y);
                    pb.m(x, y);
                }
                PathCommand::LineTo(x, y) => {
                    let (x, y) = p(x, y);
                    pb.l(x, y);
                }
                PathCommand::CubicTo(a, b, c) => {
                    pb.c(p(a.0, a.1), p(b.0, b.1), p(c.0, c.1));
                }
                PathCommand::QuadTo(a, b) => {
                    pb.q(p(a.0, a.1), p(b.0, b.1));
                }
                PathCommand::ArcTo { wr, hr, start, sweep } => {
                    pb.arc_scaled(wr as f32, hr as f32, start as f32, sweep as f32, sx, sy);
                }
                PathCommand::Close => {
                    pb.z();
                }
            }
        }
        if let Some(path) = pb.finish() {
            out.push(SubPath { path, fill: gp.fill, stroke: gp.stroke, even_odd: false, shade: 1.0 });
        }
    }
    Outline { paths: out, text: (0.0, 0.0, w, h), known: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(o: &Outline) -> (f32, f32, f32, f32) {
        o.paths.iter().filter_map(|p| p.path.compute_tight_bounds()).fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |a, b| {
            (a.0.min(b.left()), a.1.min(b.top()), a.2.max(b.right()), a.3.max(b.bottom()))
        })
    }

    fn near(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5 && (a.2 - b.2).abs() < 0.5 && (a.3 - b.3).abs() < 0.5
    }

    #[test]
    fn presets_fill_their_box_and_follow_adjust_values() {
        for name in ["rect", "roundRect", "ellipse", "triangle", "diamond", "pentagon", "hexagon", "octagon", "plus", "star5", "star12",
            "rightArrow", "upArrow", "leftRightArrow", "chevron", "heart", "can", "cube", "frame", "donut", "cloud", "actionButtonHome"]
        {
            let o = preset(name, &[], 200.0, 100.0);
            assert!(o.known, "{name}");
            let b = bounds(&o);
            assert!(near((b.0, b.1, b.2, b.3.min(100.0)), (0.0, 0.0, 200.0, 100.0)) || name == "cloud" || name == "heart", "{name}: {b:?}");
            let (l, t, r, bt) = o.text;
            assert!(l >= -0.01 && t >= -0.01 && r <= 200.01 && bt <= 100.01 && l < r && t < bt, "{name} text {:?}", o.text);
        }
        // Rounded corner radius follows `adj` (fraction of the short side): 0 → square corners.
        let square = preset("roundRect", &[("adj".into(), 0.0)], 100.0, 50.0);
        assert_eq!(square.text, (0.0, 0.0, 100.0, 50.0));
        let round = preset("roundRect", &[("adj".into(), 50000.0)], 100.0, 50.0);
        assert!((round.text.0 - 25.0 * 0.29289).abs() < 1e-3);
        // Arrow head length is ss * adj2, shaft thickness h * adj1.
        let arrow = preset("rightArrow", &[("adj1".into(), 20000.0), ("adj2".into(), 100000.0)], 300.0, 100.0);
        assert!(arrow.paths[0].path.points().iter().any(|p| (p.x - 200.0).abs() < 1e-3 && (p.y - 40.0).abs() < 1e-3));
        // Pie from 0° to 90° covers the bottom-right quadrant only.
        let pie = bounds(&preset("pie", &[("adj1".into(), 0.0), ("adj2".into(), 90.0 * 60000.0)], 100.0, 100.0));
        assert!(near(pie, (50.0, 50.0, 100.0, 100.0)), "{pie:?}");
        // Connectors are stroke-only; unknown presets fall back to a rectangle.
        let bent = preset("bentConnector3", &[("adj1".into(), 25000.0)], 100.0, 40.0);
        assert!(!bent.paths[0].fill && bent.paths[0].path.points().iter().any(|p| p.x == 25.0));
        assert!(!preset("noSuchShape", &[], 10.0, 10.0).known && is_known("star8") && !is_known("ribbon2"));
    }

    #[test]
    fn custom_paths_scale_and_arc() {
        let gp = GeomPath {
            width: 10.0,
            height: 10.0,
            fill: true,
            stroke: true,
            commands: vec![PathCommand::MoveTo(0.0, 5.0), PathCommand::ArcTo { wr: 5.0, hr: 5.0, start: 180.0, sweep: 180.0 }, PathCommand::Close],
        };
        let b = bounds(&custom(&[gp], 100.0, 40.0));
        assert!(near(b, (0.0, 0.0, 100.0, 20.0)), "{b:?}");
    }
}
