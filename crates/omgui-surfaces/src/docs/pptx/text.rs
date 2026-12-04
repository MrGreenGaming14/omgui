//! Text bodies: `bodyPr` and list-style inheritance, paragraphs, runs, bullets and fields.

use super::model::*;
use super::parse::{Loader, Scope, emu_attr};
use super::xml::Node;

/// One step of text-property inheritance, applied base first.
pub(crate) enum TextLayer<'n> {
    /// A list style (`lstStyle`, `txStyles/*Style`, `defaultTextStyle`): `defPPr` and `lvlNpPr`.
    List(&'n Node),
    /// Overrides from a shape style's `fontRef` or a table style's `tcTxStyle`.
    Font { font: Option<String>, color: Option<Color>, bold: Option<bool>, italic: Option<bool> },
}

fn default_body() -> BodyProps {
    BodyProps {
        insets: (7.2, 3.6, 7.2, 3.6),
        anchor: Anchor::Top,
        anchor_center: false,
        vertical: "horz".into(),
        wrap: true,
        autofit: Autofit::None,
        rotation: 0.0,
        columns: 1,
    }
}

fn apply_body(body: &mut BodyProps, b: &Node) {
    let insets = &mut body.insets;
    for (name, slot) in [("lIns", &mut insets.0), ("tIns", &mut insets.1), ("rIns", &mut insets.2), ("bIns", &mut insets.3)] {
        if let Some(v) = emu_attr(b, name) {
            *slot = v;
        }
    }
    match b.attr("anchor") {
        Some("ctr") => body.anchor = Anchor::Middle,
        Some("b") => body.anchor = Anchor::Bottom,
        Some(_) => body.anchor = Anchor::Top,
        None => {}
    }
    if let Some(c) = b.flag("anchorCtr") {
        body.anchor_center = c;
    }
    if let Some(v) = b.attr("vert") {
        body.vertical = v.to_owned();
    }
    if let Some(w) = b.attr("wrap") {
        body.wrap = w != "none";
    }
    if let Some(r) = b.num("rot") {
        body.rotation = r as f32 / 60_000.0;
    }
    if let Some(n) = b.int("numCol") {
        body.columns = n.max(1) as u32;
    }
    for c in &b.children {
        match c.name.as_str() {
            "noAutofit" => body.autofit = Autofit::None,
            "spAutoFit" => body.autofit = Autofit::Shape,
            "normAutofit" => {
                body.autofit = Autofit::Normal {
                    font_scale: c.num("fontScale").unwrap_or(100_000.0) as f32 / 100_000.0,
                    line_reduction: c.num("lnSpcReduction").unwrap_or(0.0) as f32 / 100_000.0,
                }
            }
            _ => {}
        }
    }
}

fn spacing(n: &Node) -> Option<Spacing> {
    if let Some(p) = n.child("spcPct") {
        return Some(Spacing::Percent(p.num("val").unwrap_or(100_000.0) as f32 / 100_000.0));
    }
    n.child("spcPts").map(|p| Spacing::Points(p.num("val").unwrap_or(0.0) as f32 / 100.0))
}

/// `arabicPeriod`, `alphaLcParenR`, `romanUcPlain`, … for number `n`.
pub(crate) fn auto_number(scheme: &str, n: u32) -> String {
    let alpha = |n: u32| {
        let n = n.max(1) - 1;
        let letter = char::from(b'A' + (n % 26) as u8);
        letter.to_string().repeat((n / 26 + 1) as usize)
    };
    let roman = |mut n: u32| {
        let mut out = String::new();
        for (v, s) in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")] {
            while n >= v {
                out.push_str(s);
                n -= v;
            }
        }
        out
    };
    let (body, rest) = if let Some(r) = scheme.strip_prefix("alphaLc") {
        (alpha(n).to_lowercase(), r)
    } else if let Some(r) = scheme.strip_prefix("alphaUc") {
        (alpha(n), r)
    } else if let Some(r) = scheme.strip_prefix("romanLc") {
        (roman(n).to_lowercase(), r)
    } else if let Some(r) = scheme.strip_prefix("romanUc") {
        (roman(n), r)
    } else {
        (n.to_string(), scheme.strip_prefix("arabic").unwrap_or("Period"))
    };
    match rest {
        "ParenR" => format!("{body})"),
        "ParenBoth" => format!("({body})"),
        "Plain" => body,
        "Minus" => format!("- {body} -"),
        _ => format!("{body}."),
    }
}

impl Loader<'_> {
    /// `tx` is the `txBody`; `bodies` the inherited `bodyPr`s (base first); `layers` the inherited
    /// list styles and overrides, to which the body's own `lstStyle` is appended.
    pub(crate) fn text_body<'n>(&self, s: &Scope<'_>, tx: &'n Node, bodies: &[&Node], mut layers: Vec<TextLayer<'n>>) -> TextBody {
        let mut body = default_body();
        for b in bodies.iter().copied().chain(tx.child("bodyPr")) {
            apply_body(&mut body, b);
        }
        layers.extend(tx.child("lstStyle").map(TextLayer::List));
        let mut counters: Vec<Option<(String, u32)>> = vec![None; 9];
        let mut paragraphs = Vec::new();
        for p in tx.all("p") {
            let ppr = p.child("pPr");
            let level = ppr.and_then(|n| n.int("lvl")).unwrap_or(0).clamp(0, 8) as usize;
            let (mut props, mut base) = self.resolve_level(s, &layers, level);
            if let Some(ppr) = ppr {
                self.apply_ppr(s, &mut props, ppr);
                if let Some(d) = ppr.child("defRPr") {
                    self.apply_rpr(s, &mut base, d);
                }
            }
            props.level = level as u32;
            let mut runs = Vec::new();
            let mut end = base.clone();
            for c in &p.children {
                let mut rp = base.clone();
                if let Some(r) = c.child("rPr") {
                    self.apply_rpr(s, &mut rp, r);
                }
                let text = || c.child("t").map(|t| t.text.clone()).unwrap_or_default();
                let (text, kind) = match c.name.as_str() {
                    "r" => (text(), RunKind::Text),
                    "br" => ("\n".to_owned(), RunKind::Break),
                    "fld" => match c.attr("type").unwrap_or_default() {
                        "slidenum" => ((s.index + 1).to_string(), RunKind::Field(Field::SlideNumber)),
                        t if t.starts_with("datetime") => (text(), RunKind::Field(Field::DateTime(t.to_owned()))),
                        t => (text(), RunKind::Field(Field::Other(t.to_owned()))),
                    },
                    "endParaRPr" => {
                        self.apply_rpr(s, &mut end, c);
                        continue;
                    }
                    _ => continue,
                };
                runs.push(Run { text, kind, props: rp });
            }
            for deeper in counters.iter_mut().skip(level + 1) {
                *deeper = None;
            }
            let has_text = runs.iter().any(|r| !r.text.trim().is_empty());
            let bullet = has_text.then(|| self.bullet_text(&props, &runs, &mut counters[level])).flatten();
            if !has_text && !matches!(props.bullet.kind, BulletKind::AutoNumber { .. }) {
                counters[level] = None;
            }
            paragraphs.push(Paragraph { props, runs, end, bullet });
        }
        TextBody { body, paragraphs, rect: None }
    }

    fn bullet_text(&self, props: &ParaProps, runs: &[Run], counter: &mut Option<(String, u32)>) -> Option<BulletText> {
        let first = &runs.iter().find(|r| !r.text.trim().is_empty())?.props;
        let b = &props.bullet;
        let (text, image) = match &b.kind {
            BulletKind::None => {
                *counter = None;
                return None;
            }
            BulletKind::Char(c) => {
                *counter = None;
                (c.clone(), None)
            }
            BulletKind::Picture(img) => {
                *counter = None;
                (String::new(), img.clone())
            }
            BulletKind::AutoNumber { scheme, start_at } => {
                let n = match counter {
                    Some((s, n)) if s == scheme => *n + 1,
                    _ => *start_at,
                };
                *counter = Some((scheme.clone(), n));
                (auto_number(scheme, n), None)
            }
        };
        Some(BulletText {
            text,
            font: b.font.clone().or_else(|| Some(first.font.clone())),
            color: b.color.unwrap_or(first.color),
            size: b.size_points.unwrap_or(first.size * b.size),
            image,
        })
    }

    fn resolve_level(&self, s: &Scope<'_>, layers: &[TextLayer<'_>], level: usize) -> (ParaProps, RunProps) {
        let mut props = ParaProps {
            level: level as u32,
            align: Align::Left,
            indent: 0.0,
            margin_left: 0.0,
            space_before: Spacing::Points(0.0),
            space_after: Spacing::Points(0.0),
            line_spacing: Spacing::Percent(1.0),
            rtl: false,
            bullet: Bullet { kind: BulletKind::None, font: None, color: None, size: 1.0, size_points: None },
        };
        let mut run = RunProps {
            size: 18.0,
            bold: false,
            italic: false,
            underline: None,
            strike: None,
            baseline: 0.0,
            caps: None,
            font: s.theme().minor.clone(),
            color: s.colors.scheme("tx1"),
            highlight: None,
            spacing: 0.0,
            link: None,
        };
        let lvl = format!("lvl{}pPr", level + 1);
        for layer in layers {
            match layer {
                TextLayer::List(list) => {
                    for p in [list.child("defPPr"), list.child(&lvl)].into_iter().flatten() {
                        self.apply_ppr(s, &mut props, p);
                        if let Some(d) = p.child("defRPr") {
                            self.apply_rpr(s, &mut run, d);
                        }
                    }
                }
                TextLayer::Font { font, color, bold, italic } => {
                    if let Some(f) = font {
                        run.font = f.clone();
                    }
                    if let Some(c) = color {
                        run.color = *c;
                    }
                    if let Some(b) = bold {
                        run.bold = *b;
                    }
                    if let Some(i) = italic {
                        run.italic = *i;
                    }
                }
            }
        }
        (props, run)
    }

    fn apply_ppr(&self, s: &Scope<'_>, p: &mut ParaProps, n: &Node) {
        if let Some(a) = n.attr("algn") {
            p.align = match a {
                "ctr" => Align::Center,
                "r" => Align::Right,
                "just" | "justLow" => Align::Justify,
                "dist" | "thaiDist" => Align::Distributed,
                _ => Align::Left,
            };
        }
        if let Some(v) = emu_attr(n, "indent") {
            p.indent = v;
        }
        if let Some(v) = emu_attr(n, "marL") {
            p.margin_left = v;
        }
        if let Some(r) = n.flag("rtl") {
            p.rtl = r;
        }
        for c in &n.children {
            let b = &mut p.bullet;
            match c.name.as_str() {
                "spcBef" => p.space_before = spacing(c).unwrap_or(p.space_before),
                "spcAft" => p.space_after = spacing(c).unwrap_or(p.space_after),
                "lnSpc" => p.line_spacing = spacing(c).unwrap_or(p.line_spacing),
                "buNone" => b.kind = BulletKind::None,
                "buChar" => b.kind = BulletKind::Char(c.attr("char").unwrap_or("•").to_owned()),
                "buAutoNum" => {
                    b.kind = BulletKind::AutoNumber {
                        scheme: c.attr("type").unwrap_or("arabicPeriod").to_owned(),
                        start_at: c.int("startAt").unwrap_or(1).max(1) as u32,
                    }
                }
                "buBlip" => {
                    let part = c.find("blip").and_then(|bl| bl.rel_attr("embed")).and_then(|id| s.rels.part(id)).map(str::to_owned);
                    b.kind = BulletKind::Picture(part.and_then(|p| self.want(&p)));
                }
                "buFont" => b.font = c.attr("typeface").map(|t| s.theme().font(t)),
                "buFontTx" => b.font = None,
                "buClr" => b.color = s.colors.color_in(c),
                "buClrTx" => b.color = None,
                "buSzPct" => {
                    b.size = c.num("val").unwrap_or(100_000.0) as f32 / 100_000.0;
                    b.size_points = None;
                }
                "buSzPts" => b.size_points = c.num("val").map(|v| v as f32 / 100.0),
                "buSzTx" => {
                    b.size = 1.0;
                    b.size_points = None;
                }
                _ => {}
            }
        }
    }

    pub(crate) fn apply_rpr(&self, s: &Scope<'_>, r: &mut RunProps, n: &Node) {
        if let Some(sz) = n.num("sz").filter(|v| *v > 0.0) {
            r.size = sz as f32 / 100.0;
        }
        if let Some(b) = n.flag("b") {
            r.bold = b;
        }
        if let Some(i) = n.flag("i") {
            r.italic = i;
        }
        if let Some(u) = n.attr("u") {
            r.underline = (u != "none").then(|| u.to_owned());
        }
        if let Some(st) = n.attr("strike") {
            r.strike = (st != "noStrike").then(|| st.to_owned());
        }
        if let Some(b) = n.num("baseline") {
            r.baseline = b as f32 / 100_000.0;
        }
        if let Some(c) = n.attr("cap") {
            r.caps = (c != "none").then(|| c.to_owned());
        }
        if let Some(sp) = n.num("spc") {
            r.spacing = sp as f32 / 100.0;
        }
        for c in &n.children {
            match c.name.as_str() {
                "latin" => {
                    if let Some(t) = c.attr("typeface").filter(|t| !t.is_empty()) {
                        r.font = s.theme().font(t);
                    }
                }
                "solidFill" => {
                    if let Some(color) = s.colors.color_in(c) {
                        r.color = color;
                    }
                }
                "gradFill" => {
                    if let Some(color) = c.child("gsLst").and_then(|l| l.children.first()).and_then(|g| s.colors.color_in(g)) {
                        r.color = color;
                    }
                }
                "noFill" => r.color.0[3] = 0,
                "highlight" => r.highlight = s.colors.color_in(c),
                "hlinkClick" => {
                    r.link = self.link(s, c);
                    if r.link.is_some() && n.child("solidFill").is_none() {
                        r.color = s.colors.scheme("hlink");
                        r.underline.get_or_insert_with(|| "sng".to_owned());
                    }
                }
                _ => {}
            }
        }
    }
}
