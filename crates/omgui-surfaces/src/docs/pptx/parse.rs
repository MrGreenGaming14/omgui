//! Package → [`Presentation`]: masters, layouts, slides, inheritance, shapes, fills and lines.
//! Text lives in `text.rs`, tables in `table.rs`, charts in `chart.rs`.

use super::model::*;
use super::text::TextLayer;
use super::theme::{ClrMap, Colors, Theme};
use super::timing::{parse_timing, parse_transition};
use super::xml::{self, Node, UNSUPPORTED};
use crate::docs::ooxml::{Package, resolve_target};
use crate::docs::{Format, PageSize, Result, invalid};
use omgui_util::error::Error;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const EMU_PER_POINT: f64 = 12700.0;
pub(crate) const PRESENTATION_PART: &str = "ppt/presentation.xml";
const DEFAULT_SLIDE_SIZE: PageSize = PageSize { width: 720.0, height: 540.0 };

pub(crate) fn pt(emu: f64) -> f32 {
    (emu / EMU_PER_POINT) as f32
}

pub(crate) fn emu_attr(node: &Node, name: &str) -> Option<f32> {
    node.num(name).map(pt)
}

pub(crate) struct Rel {
    pub id: String,
    pub kind: String,
    /// Package part name, or the raw URL when `external`.
    pub target: String,
    pub external: bool,
}

#[derive(Default)]
pub(crate) struct Rels(pub Vec<Rel>);

impl Rels {
    pub fn get(&self, id: &str) -> Option<&Rel> {
        self.0.iter().find(|r| r.id == id)
    }

    pub fn kind(&self, suffix: &str) -> Option<&Rel> {
        self.0.iter().find(|r| r.kind.ends_with(suffix))
    }

    /// Internal part a relationship id points at.
    pub fn part(&self, id: &str) -> Option<&str> {
        self.get(id).filter(|r| !r.external).map(|r| r.target.as_str())
    }
}

pub(crate) struct Master {
    pub root: Node,
    pub rels: Rels,
    pub theme: Theme,
    pub clr_map: ClrMap,
}

impl Master {
    fn empty() -> Self {
        Self { root: Node::default(), rels: Rels::default(), theme: Theme::default(), clr_map: ClrMap::default() }
    }

    /// `txStyles` list for a placeholder family.
    pub fn text_style(&self, kind: &str) -> Option<&Node> {
        let name = match placeholder_family(kind) {
            "title" => "titleStyle",
            "body" => "bodyStyle",
            _ => "otherStyle",
        };
        self.root.path(&["txStyles", name])
    }
}

pub(crate) struct Layout {
    pub root: Node,
    pub rels: Rels,
    pub master: Arc<Master>,
}

/// The part being converted and how its colours and placeholders resolve.
pub(crate) struct Scope<'a> {
    pub rels: &'a Rels,
    pub colors: Colors<'a>,
    pub origin: Origin,
    pub master: &'a Master,
    pub layout: Option<&'a Layout>,
    /// Slide index, for slide-number fields and relative jumps.
    pub index: usize,
}

impl<'a> Scope<'a> {
    pub fn theme(&self) -> &'a Theme {
        self.colors.theme
    }

    fn with_rels(&self, rels: &'a Rels) -> Self {
        Scope { rels, colors: self.colors, origin: self.origin, master: self.master, layout: self.layout, index: self.index }
    }
}

/// Affine map from a part's EMU coordinates to slide points (through enclosing groups).
#[derive(Copy, Clone, Debug)]
pub(crate) struct Map {
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
}

#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct RawXfrm {
    x: f64,
    y: f64,
    cx: f64,
    cy: f64,
    rot: f64,
    flip_h: bool,
    flip_v: bool,
    child: Option<(f64, f64, f64, f64)>,
}

pub(crate) fn raw_xfrm(xfrm: &Node) -> RawXfrm {
    let pair = |name: &str, a: &str, b: &str| xfrm.child(name).map(|n| (n.num(a).unwrap_or(0.0), n.num(b).unwrap_or(0.0)));
    let (x, y) = pair("off", "x", "y").unwrap_or_default();
    let (cx, cy) = pair("ext", "cx", "cy").unwrap_or_default();
    let child = match (pair("chOff", "x", "y"), pair("chExt", "cx", "cy")) {
        (Some((a, b)), Some((c, d))) => Some((a, b, c, d)),
        _ => None,
    };
    RawXfrm {
        x,
        y,
        cx,
        cy,
        rot: xfrm.num("rot").unwrap_or(0.0) / 60_000.0,
        flip_h: xfrm.flag("flipH").unwrap_or(false),
        flip_v: xfrm.flag("flipV").unwrap_or(false),
        child,
    }
}

impl Map {
    pub const ROOT: Map = Map { sx: 1.0 / EMU_PER_POINT, sy: 1.0 / EMU_PER_POINT, tx: 0.0, ty: 0.0 };

    pub fn xfrm(&self, r: &RawXfrm) -> Xfrm {
        Xfrm {
            x: (self.tx + self.sx * r.x) as f32,
            y: (self.ty + self.sy * r.y) as f32,
            width: (self.sx * r.cx) as f32,
            height: (self.sy * r.cy) as f32,
            rotation: r.rot as f32,
            flip_h: r.flip_h,
            flip_v: r.flip_v,
        }
    }

    /// Map for a group's children: `chOff`/`chExt` space onto the group's `off`/`ext`.
    pub fn group(&self, r: &RawXfrm) -> Map {
        let (chx, chy, chcx, chcy) = r.child.unwrap_or((r.x, r.y, r.cx, r.cy));
        let kx = if chcx > 0.0 { r.cx / chcx } else { 1.0 };
        let ky = if chcy > 0.0 { r.cy / chcy } else { 1.0 };
        Map {
            sx: self.sx * kx,
            sy: self.sy * ky,
            tx: self.tx + self.sx * (r.x - chx * kx),
            ty: self.ty + self.sy * (r.y - chy * ky),
        }
    }

    /// Map for a part drawn inside a frame at `r` whose own coordinates start at the frame origin.
    fn offset(&self, r: &RawXfrm) -> Map {
        Map { tx: self.tx + self.sx * r.x, ty: self.ty + self.sy * r.y, ..*self }
    }
}

pub(crate) fn placeholder_family(kind: &str) -> &str {
    match kind {
        "ctrTitle" | "title" => "title",
        "subTitle" | "obj" | "body" => "body",
        other => other,
    }
}

/// The non-visual properties of a shape-like element (`nvSpPr`, `nvPicPr`, …).
fn non_visual(node: &Node) -> Option<&Node> {
    node.children.iter().find(|c| c.name.starts_with("nv") && c.name.ends_with("Pr"))
}

pub(crate) fn placeholder_of(node: &Node) -> Option<Placeholder> {
    let ph = non_visual(node)?.child("nvPr")?.child("ph")?;
    Some(Placeholder {
        kind: ph.attr("type").unwrap_or("obj").to_owned(),
        idx: ph.int("idx").map(|i| i.max(0) as u32),
    })
}

fn find_placeholder<'n>(root: &'n Node, kind: &str, idx: Option<u32>) -> Option<&'n Node> {
    let tree = root.path(&["cSld", "spTree"])?;
    let with_ph = || tree.children.iter().filter_map(|c| Some((c, placeholder_of(c)?)));
    if let Some(idx) = idx
        && let Some((node, _)) = with_ph().find(|(_, p)| p.idx == Some(idx))
    {
        return Some(node);
    }
    let family = placeholder_family(kind);
    with_ph().find(|(_, p)| p.kind == kind).or_else(|| with_ph().find(|(_, p)| placeholder_family(&p.kind) == family)).map(|(n, _)| n)
}

/// The master and layout shapes a placeholder inherits from, base first.
pub(crate) fn placeholder_sources<'a>(s: &Scope<'a>, ph: &Placeholder) -> Vec<&'a Node> {
    match s.origin {
        Origin::Slide => {
            let layout = s.layout.and_then(|l| find_placeholder(&l.root, &ph.kind, ph.idx));
            let kind = layout.and_then(placeholder_of).map_or_else(|| ph.kind.clone(), |p| p.kind);
            find_placeholder(&s.master.root, &kind, None).into_iter().chain(layout).collect()
        }
        Origin::Layout => find_placeholder(&s.master.root, &ph.kind, None).into_iter().collect(),
        Origin::Master => Vec::new(),
    }
}

pub(crate) struct Loader<'b> {
    pkg: RefCell<Package<'b>>,
    /// Slide index → part (`None` when the presentation relationship is missing).
    pub slide_parts: Vec<Option<String>>,
    pub default_text: Option<Node>,
    pub table_styles: Option<Node>,
    masters: RefCell<HashMap<String, Arc<Master>>>,
    layouts: RefCell<HashMap<String, Arc<Layout>>>,
    pub media: RefCell<HashMap<String, Arc<[u8]>>>,
    /// Problems of the slide being converted.
    pub notices: RefCell<Vec<String>>,
    /// Shape trees currently being converted (the part's `spTree`, then one per nested group or SmartArt).
    pub tree_depth: std::cell::Cell<usize>,
}

/// Deepest group (`p:grpSp`/SmartArt) nesting converted; deeper content would recurse once per level
/// in conversion, rendering and drop, so it is left out with a notice.
pub(crate) const MAX_GROUP_DEPTH: usize = 64;

pub(crate) fn parse_presentation(bytes: &[u8]) -> Result<Presentation> {
    let mut pkg = Package::open(bytes, Format::Pptx)?;
    let root = pkg.parsed(PRESENTATION_PART, xml::parse)?.ok_or_else(|| pkg.invalid(format!("{PRESENTATION_PART} is missing")))?;
    let size = match root.child("sldSz") {
        Some(sz) => {
            let (Some(cx), Some(cy)) = (sz.num("cx"), sz.num("cy")) else {
                return Err(pkg.invalid("p:sldSz lacks cx or cy"));
            };
            if cx <= 0.0 || cy <= 0.0 {
                return Err(pkg.invalid(format!("slide size {cx} x {cy} EMU is not positive")));
            }
            PageSize { width: pt(cx), height: pt(cy) }
        }
        None => DEFAULT_SLIDE_SIZE,
    };
    let rels = read_rels(&mut pkg, PRESENTATION_PART)?;
    let mut ids = Vec::new();
    for sld in root.child("sldIdLst").into_iter().flat_map(|l| l.all("sldId")) {
        let rid = sld.rel_attr("id").ok_or_else(|| pkg.invalid("p:sldId lacks r:id"))?;
        ids.push((sld.attr("id").unwrap_or_default().to_owned(), rid.to_owned()));
    }
    let slide_parts: Vec<Option<String>> =
        ids.iter().map(|(_, rid)| rels.get(rid).filter(|r| r.kind.ends_with("/slide")).map(|r| r.target.clone())).collect();
    let mut sections = Vec::new();
    for ext in root.child("extLst").into_iter().flat_map(|l| l.all("ext")) {
        for section in ext.child("sectionLst").into_iter().flat_map(|l| l.all("section")) {
            let slides = section
                .child("sldIdLst")
                .into_iter()
                .flat_map(|l| l.all("sldId"))
                .filter_map(|s| ids.iter().position(|(id, _)| Some(id.as_str()) == s.attr("id")))
                .collect();
            sections.push(Section { name: section.attr("name").unwrap_or_default().to_owned(), slides });
        }
    }
    let table_styles = match rels.kind("/tableStyles") {
        Some(r) => pkg.parsed(&r.target, xml::parse).ok().flatten(),
        None => None,
    };
    let loader = Loader {
        pkg: RefCell::new(pkg),
        default_text: root.child("defaultTextStyle").cloned(),
        table_styles,
        slide_parts,
        masters: RefCell::default(),
        layouts: RefCell::default(),
        media: RefCell::default(),
        notices: RefCell::default(),
        tree_depth: std::cell::Cell::new(0),
    };
    let mut slides = Vec::with_capacity(ids.len());
    for (index, (_, rid)) in ids.iter().enumerate() {
        loader.notices.borrow_mut().clear();
        let part = loader.slide_parts[index].clone();
        let parsed = match &part {
            Some(part) => loader.slide(index, part),
            None => Err(invalid(Format::Pptx, format!("slide relationship {rid} is missing"))),
        };
        let mut slide = parsed.unwrap_or_else(|e| SlideModel { error: Some(e.msg.clone()), ..SlideModel::default() });
        slide.index = index;
        slide.part = part.unwrap_or_default();
        slide.section = sections.iter().position(|s| s.slides.contains(&index));
        slide.unsupported.extend(loader.notices.borrow_mut().drain(..));
        slides.push(slide);
    }
    Ok(Presentation { size, slides, sections, media: loader.media.into_inner() })
}

fn read_rels(pkg: &mut Package<'_>, part: &str) -> Result<Rels> {
    let path = resolve_target(part, &format!("_rels/{}.rels", part.rsplit('/').next().unwrap_or(part)));
    let Some(root) = pkg.parsed(&path, xml::parse)? else { return Ok(Rels::default()) };
    let mut rels = Vec::new();
    for r in root.all("Relationship") {
        let (Some(id), Some(kind), Some(target)) = (r.attr("Id"), r.attr("Type"), r.attr("Target")) else {
            return Err(pkg.invalid(format!("{path}: Relationship lacks Id, Type or Target")));
        };
        let external = r.attr("TargetMode") == Some("External");
        let target = if external { target.to_owned() } else { resolve_target(part, target) };
        rels.push(Rel { id: id.to_owned(), kind: kind.to_owned(), target, external });
    }
    Ok(Rels(rels))
}

impl<'b> Loader<'b> {
    pub fn invalid(&self, message: impl std::fmt::Display) -> Error {
        invalid(Format::Pptx, message)
    }

    pub fn xml(&self, part: &str) -> Result<Option<Node>> {
        self.pkg.borrow_mut().parsed(part, xml::parse)
    }

    pub fn rels(&self, part: &str) -> Result<Rels> {
        read_rels(&mut self.pkg.borrow_mut(), part)
    }

    pub fn notice(&self, message: String) {
        let mut notices = self.notices.borrow_mut();
        if !notices.contains(&message) {
            notices.push(message);
        }
    }

    /// Loads a media part into the presentation's media map; `None` when the part is missing.
    pub fn want(&self, part: &str) -> Option<String> {
        if self.media.borrow().contains_key(part) {
            return Some(part.to_owned());
        }
        match self.pkg.borrow_mut().read(part) {
            Ok(Some(bytes)) => {
                self.media.borrow_mut().insert(part.to_owned(), bytes.into());
                Some(part.to_owned())
            }
            Ok(None) => {
                self.notice(format!("{part} is missing"));
                None
            }
            Err(e) => {
                self.notice(e.msg);
                None
            }
        }
    }

    fn master(&self, part: &str) -> Result<Arc<Master>> {
        if let Some(m) = self.masters.borrow().get(part) {
            return Ok(m.clone());
        }
        let root = self.xml(part)?.ok_or_else(|| self.invalid(format!("slide master {part} is missing")))?;
        let rels = self.rels(part)?;
        let theme = match rels.kind("/theme") {
            Some(r) => self.xml(&r.target)?.map(|t| Theme::parse(&t)).unwrap_or_default(),
            None => Theme::default(),
        };
        let clr_map = root.child("clrMap").map(ClrMap::parse).unwrap_or_default();
        let master = Arc::new(Master { root, rels, theme, clr_map });
        self.masters.borrow_mut().insert(part.to_owned(), master.clone());
        Ok(master)
    }

    fn layout(&self, part: &str) -> Result<Arc<Layout>> {
        if let Some(l) = self.layouts.borrow().get(part) {
            return Ok(l.clone());
        }
        let root = self.xml(part)?.ok_or_else(|| self.invalid(format!("slide layout {part} is missing")))?;
        let rels = self.rels(part)?;
        let master = match rels.kind("/slideMaster") {
            Some(r) => self.master(&r.target.clone())?,
            None => Arc::new(Master::empty()),
        };
        let layout = Arc::new(Layout { root, rels, master });
        self.layouts.borrow_mut().insert(part.to_owned(), layout.clone());
        Ok(layout)
    }

    fn slide(&self, index: usize, part: &str) -> Result<SlideModel> {
        let root = self.xml(part)?.ok_or_else(|| self.invalid(format!("slide part {part} is missing")))?;
        let rels = self.rels(part)?;
        let layout = match rels.kind("/slideLayout") {
            Some(r) => Some(self.layout(&r.target)?),
            None => None,
        };
        let master = layout.as_ref().map_or_else(|| Arc::new(Master::empty()), |l| l.master.clone());
        let layout_map = master.clr_map.overridden(layout.as_ref().and_then(|l| l.root.child("clrMapOvr")));
        let map = layout_map.overridden(root.child("clrMapOvr"));
        let colors = Colors { theme: &master.theme, map: &map, placeholder: None };
        let scope = |rels, origin| Scope { rels, colors, origin, master: &master, layout: layout.as_deref(), index };

        let show_master = root.flag("showMasterSp").unwrap_or(true);
        let mut elements = Vec::new();
        if show_master {
            if layout.as_ref().is_none_or(|l| l.root.flag("showMasterSp").unwrap_or(true)) {
                elements.extend(self.tree_of(&scope(&master.rels, Origin::Master), &master.root)?);
            }
            if let Some(l) = &layout {
                elements.extend(self.tree_of(&scope(&l.rels, Origin::Layout), &l.root)?);
            }
        }
        elements.extend(self.tree_of(&scope(&rels, Origin::Slide), &root)?);

        let chain = std::iter::once((&root, &rels))
            .chain(layout.as_deref().map(|l| (&l.root, &l.rels)))
            .chain(std::iter::once((&master.root, &master.rels)));
        let background = chain.into_iter().find_map(|(node, rels)| self.background(&scope(rels, Origin::Slide), node));

        let notes = match rels.kind("/notesSlide") {
            Some(r) => self.xml(&r.target)?.and_then(|n| notes_text(&n)),
            None => None,
        };
        Ok(SlideModel {
            index,
            part: part.to_owned(),
            hidden: root.attr("show").is_some_and(|v| v == "0" || v == "false"),
            section: None,
            background,
            elements,
            notes,
            timing: root.child("timing").map(|t| parse_timing(t, colors)),
            transition: root.child("transition").map(parse_transition),
            error: None,
            unsupported: Vec::new(),
        })
    }

    fn background(&self, s: &Scope<'_>, root: &Node) -> Option<Fill> {
        let bg = root.path(&["cSld", "bg"])?;
        if let Some(pr) = bg.child("bgPr") {
            return self.fill_in(s, s.colors, pr, &Fill::None);
        }
        let r = bg.child("bgRef")?;
        let idx = r.int("idx")?;
        let theme = s.theme();
        let entry = match idx {
            1001.. => theme.bg_fills.get((idx - 1001) as usize),
            1..=999 => theme.fills.get((idx - 1) as usize),
            _ => None,
        }?;
        self.fill_node(s, s.colors.with_placeholder(s.colors.color_in(r)), entry, &Fill::None)
    }

    /// Drawn elements of a part's `spTree`: everything on slides, non-placeholders on masters and layouts.
    fn tree_of(&self, s: &Scope<'_>, root: &Node) -> Result<Vec<Element>> {
        let Some(tree) = root.path(&["cSld", "spTree"]) else { return Ok(Vec::new()) };
        self.tree(s, tree, &Map::ROOT, &Fill::None)
    }

    pub fn tree(&self, s: &Scope<'_>, tree: &Node, map: &Map, group_fill: &Fill) -> Result<Vec<Element>> {
        // The part's own tree is depth 1, so groups may nest MAX_GROUP_DEPTH levels below it.
        let depth = self.tree_depth.get();
        if depth > MAX_GROUP_DEPTH {
            self.notice(format!("groups nested deeper than {MAX_GROUP_DEPTH} levels are not shown"));
            return Ok(Vec::new());
        }
        self.tree_depth.set(depth + 1);
        let out = self.tree_children(s, tree, map, group_fill);
        self.tree_depth.set(depth);
        out
    }

    fn tree_children(&self, s: &Scope<'_>, tree: &Node, map: &Map, group_fill: &Fill) -> Result<Vec<Element>> {
        let mut out = Vec::new();
        for child in &tree.children {
            if s.origin != Origin::Slide && placeholder_of(child).is_some() {
                continue;
            }
            if let Some(element) = self.element(s, child, map, group_fill)? {
                out.push(element);
            }
        }
        Ok(out)
    }

    fn element(&self, s: &Scope<'_>, node: &Node, map: &Map, group_fill: &Fill) -> Result<Option<Element>> {
        match node.name.as_str() {
            "sp" | "cxnSp" | "pic" | "graphicFrame" | "grpSp" => {}
            "contentPart" => {
                self.notice("ink (p:contentPart) is not drawn".to_owned());
                return Ok(None);
            }
            UNSUPPORTED => {
                self.notice(unsupported_message(node.attr("requires").unwrap_or_default()));
                return Ok(None);
            }
            _ => return Ok(None),
        }
        let nv = non_visual(node);
        let c_nv = nv.and_then(|n| n.child("cNvPr"));
        let placeholder = placeholder_of(node);
        let sources = placeholder.as_ref().map(|ph| placeholder_sources(s, ph)).unwrap_or_default();
        let own_xfrm = match node.name.as_str() {
            "graphicFrame" => node.child("xfrm"),
            "grpSp" => node.path(&["grpSpPr", "xfrm"]),
            _ => node.path(&["spPr", "xfrm"]),
        };
        let raw = own_xfrm
            .or_else(|| sources.iter().rev().find_map(|n| n.path(&["spPr", "xfrm"])))
            .map(raw_xfrm)
            .unwrap_or_default();
        let name = c_nv.and_then(|c| c.attr("name")).unwrap_or_default().to_owned();
        let kind = match node.name.as_str() {
            "grpSp" => {
                let pr = node.child("grpSpPr");
                let fill = pr.and_then(|p| self.fill_in(s, s.colors, p, group_fill)).unwrap_or_else(|| group_fill.clone());
                ElementKind::Group(self.tree(s, node, &map.group(&raw), &fill)?)
            }
            "pic" => ElementKind::Picture(self.picture(s, node, &sources, &raw)),
            "graphicFrame" => match self.graphic_frame(s, node, map, &raw, &name)? {
                Some(kind) => kind,
                None => return Ok(None),
            },
            _ => ElementKind::Shape(self.shape(s, node, &sources, placeholder.as_ref(), map, &raw, group_fill)),
        };
        Ok(Some(Element {
            id: c_nv.and_then(|c| c.int("id")).unwrap_or(0).max(0) as u32,
            name,
            origin: s.origin,
            hidden: c_nv.and_then(|c| c.flag("hidden")).unwrap_or(false),
            xfrm: map.xfrm(&raw),
            placeholder,
            link: c_nv.and_then(|c| c.child("hlinkClick")).and_then(|h| self.link(s, h)),
            kind,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn shape(
        &self,
        s: &Scope<'_>,
        node: &Node,
        sources: &[&Node],
        placeholder: Option<&Placeholder>,
        map: &Map,
        raw: &RawXfrm,
        group_fill: &Fill,
    ) -> ShapeElement {
        let sp_pr = node.child("spPr");
        let props: Vec<&Node> = sources.iter().filter_map(|n| n.child("spPr")).chain(sp_pr).collect();
        let style = node.child("style");
        let geometry = props.iter().rev().find_map(|p| geometry(p, raw)).unwrap_or_else(rect_geometry);
        let fill = props
            .iter()
            .rev()
            .find_map(|p| self.fill_in(s, s.colors, p, group_fill))
            .or_else(|| self.style_fill(s, style))
            .unwrap_or_default();
        let line = self.line(s, style, &props);
        let shadow = self.shadow(s, style, &props);
        let text = node.child("txBody").map(|tx| {
            let mut layers = Vec::new();
            let mut bodies: Vec<&Node> = Vec::new();
            match placeholder {
                Some(ph) => {
                    layers.extend(s.master.text_style(&ph.kind).map(TextLayer::List));
                    for src in sources {
                        layers.extend(src.path(&["txBody", "lstStyle"]).map(TextLayer::List));
                        bodies.extend(src.path(&["txBody", "bodyPr"]));
                    }
                }
                None => layers.extend(self.default_text.as_ref().map(TextLayer::List)),
            }
            layers.extend(self.font_ref(s, style));
            let mut body = self.text_body(s, tx, &bodies, layers);
            if let Some(t) = node.child("txXfrm") {
                body.rect = Some(map.xfrm(&raw_xfrm(t)));
            }
            body
        });
        ShapeElement { geometry, fill, line, shadow, text, connector: node.name == "cxnSp" }
    }

    pub fn font_ref<'n>(&self, s: &Scope<'_>, style: Option<&'n Node>) -> Option<TextLayer<'n>> {
        let r = style?.child("fontRef")?;
        let font = match r.attr("idx") {
            Some("major") => Some(s.theme().major.clone()),
            Some("minor") => Some(s.theme().minor.clone()),
            _ => None,
        };
        Some(TextLayer::Font { font, color: s.colors.color_in(r), bold: None, italic: None })
    }

    fn style_fill(&self, s: &Scope<'_>, style: Option<&Node>) -> Option<Fill> {
        let r = style?.child("fillRef")?;
        let idx = r.int("idx")?;
        let entry = match idx {
            1001.. => s.theme().bg_fills.get((idx - 1001) as usize),
            1..=999 => s.theme().fills.get((idx - 1) as usize),
            _ => return Some(Fill::None),
        }?;
        self.fill_node(s, s.colors.with_placeholder(s.colors.color_in(r)), entry, &Fill::None)
    }

    /// Line from the style's `lnRef`, then each `spPr/a:ln` layer (base first).
    pub fn line(&self, s: &Scope<'_>, style: Option<&Node>, props: &[&Node]) -> Option<Line> {
        let mut line = Line {
            width: 0.75,
            fill: Fill::None,
            dash: Dash::Solid,
            cap: LineCap::Flat,
            join: LineJoin::Round,
            head: None,
            tail: None,
            compound: "sng".into(),
        };
        let mut any = false;
        if let Some(r) = style.and_then(|st| st.child("lnRef"))
            && let Some(idx) = r.int("idx").filter(|i| *i > 0)
            && let Some(entry) = s.theme().lines.get((idx - 1) as usize)
        {
            self.apply_line(s, s.colors.with_placeholder(s.colors.color_in(r)), &mut line, entry);
            any = true;
        }
        for ln in props.iter().filter_map(|p| p.child("ln")) {
            self.apply_line(s, s.colors, &mut line, ln);
            any = true;
        }
        (any && line.fill != Fill::None).then_some(line)
    }

    pub fn apply_line(&self, s: &Scope<'_>, colors: Colors<'_>, line: &mut Line, ln: &Node) {
        if let Some(w) = emu_attr(ln, "w") {
            line.width = w;
        }
        match ln.attr("cap") {
            Some("rnd") => line.cap = LineCap::Round,
            Some("sq") => line.cap = LineCap::Square,
            Some("flat") => line.cap = LineCap::Flat,
            _ => {}
        }
        if let Some(c) = ln.attr("cmpd") {
            line.compound = c.to_owned();
        }
        for c in &ln.children {
            match c.name.as_str() {
                "prstDash" => {
                    line.dash = match c.attr("val") {
                        Some("solid") | None => Dash::Solid,
                        Some(v) => Dash::Preset(v.to_owned()),
                    }
                }
                "custDash" => {
                    let pct = |n: &Node, a| n.num(a).unwrap_or(0.0) as f32 / 100_000.0;
                    line.dash = Dash::Custom(c.all("ds").map(|d| (pct(d, "d"), pct(d, "sp"))).collect());
                }
                "round" => line.join = LineJoin::Round,
                "bevel" => line.join = LineJoin::Bevel,
                "miter" => line.join = LineJoin::Miter(c.num("lim").map_or(8.0, |l| l as f32 / 100_000.0)),
                "headEnd" | "tailEnd" => {
                    let end = c.attr("type").filter(|t| *t != "none").map(|kind| LineEnd {
                        kind: kind.to_owned(),
                        width: c.attr("w").unwrap_or("med").to_owned(),
                        length: c.attr("len").unwrap_or("med").to_owned(),
                    });
                    if c.name == "headEnd" { line.head = end } else { line.tail = end }
                }
                _ => {
                    if let Some(fill) = self.fill_node(s, colors, c, &Fill::None) {
                        line.fill = fill;
                    }
                }
            }
        }
    }

    pub fn shadow(&self, s: &Scope<'_>, style: Option<&Node>, props: &[&Node]) -> Option<Shadow> {
        if let Some(effects) = props.iter().rev().find_map(|p| p.child("effectLst")) {
            return effects.child("outerShdw").map(|o| outer_shadow(s.colors, o));
        }
        let r = style?.child("effectRef")?;
        let entry = s.theme().effects.get((r.int("idx")? - 1).max(0) as usize).filter(|_| r.int("idx") > Some(0))?;
        let o = entry.path(&["effectLst", "outerShdw"])?;
        Some(outer_shadow(s.colors.with_placeholder(s.colors.color_in(r)), o))
    }

    pub fn fill_in(&self, s: &Scope<'_>, colors: Colors<'_>, parent: &Node, group_fill: &Fill) -> Option<Fill> {
        parent.children.iter().find_map(|c| self.fill_node(s, colors, c, group_fill))
    }

    /// One fill element; `None` when `node` is not a fill.
    pub fn fill_node(&self, s: &Scope<'_>, colors: Colors<'_>, node: &Node, group_fill: &Fill) -> Option<Fill> {
        Some(match node.name.as_str() {
            "noFill" => Fill::None,
            "solidFill" => Fill::Solid(colors.color_in(node).unwrap_or(Color([0, 0, 0, 255]))),
            "gradFill" => {
                let mut stops: Vec<(f32, Color)> = node
                    .child("gsLst")
                    .into_iter()
                    .flat_map(|l| l.all("gs"))
                    .filter_map(|g| Some((g.num("pos").unwrap_or(0.0) as f32 / 100_000.0, colors.color_in(g)?)))
                    .collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                let kind = match node.child("path") {
                    Some(p) => {
                        let r = p.child("fillToRect");
                        let f = |a| r.and_then(|r| r.num(a)).unwrap_or(0.0) as f32 / 100_000.0;
                        GradientKind::Path { shape: p.attr("path").unwrap_or("circle").to_owned(), focus: (f("l"), f("t"), f("r"), f("b")) }
                    }
                    None => {
                        let lin = node.child("lin");
                        GradientKind::Linear {
                            angle: lin.and_then(|l| l.num("ang")).unwrap_or(0.0) as f32 / 60_000.0,
                            scaled: lin.and_then(|l| l.flag("scaled")).unwrap_or(false),
                        }
                    }
                };
                Fill::Gradient(Gradient { stops, kind, rotate_with_shape: node.flag("rotWithShape").unwrap_or(true) })
            }
            "pattFill" => {
                let color = |name, default| node.child(name).and_then(|c| colors.color_in(c)).unwrap_or(Color(default));
                Fill::Pattern {
                    preset: node.attr("prst").unwrap_or("pct5").to_owned(),
                    foreground: color("fgClr", [0, 0, 0, 255]),
                    background: color("bgClr", [255, 255, 255, 255]),
                }
            }
            "blipFill" => Fill::Image(self.image_fill(s, node)),
            "grpFill" => group_fill.clone(),
            _ => return None,
        })
    }

    pub fn image_fill(&self, s: &Scope<'_>, blip_fill: &Node) -> ImageFill {
        let blip = blip_fill.child("blip");
        let part = |n: Option<&Node>| n.and_then(|b| b.rel_attr("embed")).and_then(|id| s.rels.part(id)).map(str::to_owned);
        let image = part(blip);
        let svg = part(blip.and_then(|b| b.find("svgBlip"))).and_then(|p| self.want(&p));
        let lower = image.as_deref().unwrap_or_default().to_ascii_lowercase();
        if svg.is_none() && [".emf", ".wmf", ".emz", ".wmz"].iter().any(|e| lower.ends_with(e)) {
            self.notice(format!("{} is an EMF/WMF picture and is not drawn", image.as_deref().unwrap_or_default()));
        }
        if blip.is_some_and(|b| b.rel_attr("link").is_some() && b.rel_attr("embed").is_none()) {
            self.notice("a linked (external) picture is not drawn".to_owned());
        }
        let crop = blip_fill.child("srcRect").map_or((0.0, 0.0, 0.0, 0.0), |r| {
            let f = |a| r.num(a).unwrap_or(0.0) as f32 / 100_000.0;
            (f("l"), f("t"), f("r"), f("b"))
        });
        ImageFill {
            image: image.and_then(|p| self.want(&p)),
            svg,
            crop,
            alpha: blip.and_then(|b| b.child("alphaModFix")).map_or(1.0, |a| a.num("amt").unwrap_or(100_000.0) as f32 / 100_000.0),
            tile: blip_fill.child("tile").is_some(),
        }
    }

    fn picture(&self, s: &Scope<'_>, node: &Node, sources: &[&Node], raw: &RawXfrm) -> Picture {
        let props: Vec<&Node> = sources.iter().filter_map(|n| n.child("spPr")).chain(node.child("spPr")).collect();
        let style = node.child("style");
        let fill = node.child("blipFill").map_or(
            ImageFill { image: None, svg: None, crop: (0.0, 0.0, 0.0, 0.0), alpha: 1.0, tile: false },
            |b| self.image_fill(s, b),
        );
        let nv_pr = non_visual(node).and_then(|n| n.child("nvPr"));
        let media = nv_pr.and_then(|pr| {
            let (kind, el) = [("videoFile", MediaKind::Video), ("quickTimeFile", MediaKind::Video), ("audioFile", MediaKind::Audio), ("wavAudioFile", MediaKind::Audio)]
                .into_iter()
                .find_map(|(name, kind)| pr.child(name).map(|el| (kind, el)))?;
            let rid = pr.find("media").and_then(|m| m.rel_attr("embed")).or_else(|| el.rel_attr("link").or_else(|| el.rel_attr("embed")));
            Some(Media { kind, target: rid.and_then(|id| s.rels.get(id)).map(|r| r.target.clone()) })
        });
        Picture {
            fill,
            geometry: props.iter().rev().find_map(|p| geometry(p, raw)).unwrap_or_else(rect_geometry),
            line: self.line(s, style, &props),
            shadow: self.shadow(s, style, &props),
            media,
        }
    }

    fn graphic_frame(&self, s: &Scope<'_>, node: &Node, map: &Map, raw: &RawXfrm, name: &str) -> Result<Option<ElementKind>> {
        let Some(data) = node.path(&["graphic", "graphicData"]) else { return Ok(None) };
        if let Some(tbl) = data.child("tbl") {
            return Ok(Some(ElementKind::Table(self.table(s, tbl))));
        }
        if let Some(chart) = data.child("chart") {
            let Some(part) = chart.rel_attr("id").and_then(|id| s.rels.part(id)).map(str::to_owned) else {
                self.notice(format!("chart {name} has no chart part"));
                return Ok(None);
            };
            return match self.xml(&part)? {
                Some(root) => Ok(Some(ElementKind::Chart(super::chart::parse_chart(&root, s.colors)))),
                None => {
                    self.notice(format!("chart part {part} is missing"));
                    Ok(None)
                }
            };
        }
        if let Some(ids) = data.child("relIds") {
            return self.smart_art(s, ids, map, raw, name);
        }
        if let Some(ole) = data.find("oleObj") {
            let prog = ole.attr("progId").unwrap_or("object");
            let Some(pic) = ole.find("pic") else {
                self.notice(format!("OLE object {name} ({prog}) has no preview picture and is not drawn"));
                return Ok(None);
            };
            self.notice(format!("OLE object {name} ({prog}) is shown as its preview picture"));
            return Ok(Some(ElementKind::Picture(self.picture(s, pic, &[], raw))));
        }
        let uri = data.attr("uri").unwrap_or("unknown");
        self.notice(format!("{name}: graphic {uri} is not drawn"));
        Ok(None)
    }

    /// SmartArt: the pre-rendered `dsp:drawing` part's shapes, placed in the frame.
    fn smart_art(&self, s: &Scope<'_>, ids: &Node, map: &Map, raw: &RawXfrm, name: &str) -> Result<Option<ElementKind>> {
        let mut drawing = None;
        if let Some(data_part) = ids.rel_attr("dm").and_then(|id| s.rels.part(id))
            && let Some(data) = self.xml(data_part)?
        {
            drawing = data.find("dataModelExt").and_then(|e| e.attr("relId")).and_then(|id| s.rels.part(id)).map(str::to_owned);
        }
        let drawing = drawing.or_else(|| {
            let mut all = s.rels.0.iter().filter(|r| r.kind.ends_with("/diagramDrawing"));
            match (all.next(), all.next()) {
                (Some(only), None) => Some(only.target.clone()),
                _ => None,
            }
        });
        let Some(part) = drawing else {
            self.notice(format!("SmartArt {name} has no drawing part and is not drawn"));
            return Ok(None);
        };
        let Some(root) = self.xml(&part)? else {
            self.notice(format!("SmartArt drawing {part} is missing"));
            return Ok(None);
        };
        let rels = self.rels(&part)?;
        let inner = s.with_rels(&rels);
        let tree = root.find("spTree").cloned().unwrap_or_default();
        Ok(Some(ElementKind::Group(self.tree(&inner, &tree, &map.offset(raw), &Fill::None)?)))
    }

    /// Resolves `hlinkClick` to a URL or a slide.
    pub fn link(&self, s: &Scope<'_>, h: &Node) -> Option<LinkTarget> {
        let action = h.attr("action").unwrap_or_default();
        let last = self.slide_parts.len().saturating_sub(1);
        if let Some(jump) = action.strip_prefix("ppaction://hlinkshowjump?jump=") {
            return Some(LinkTarget::Page(match jump {
                "nextslide" => (s.index + 1).min(last),
                "previousslide" => s.index.saturating_sub(1),
                "firstslide" => 0,
                "lastslide" => last,
                _ => return None,
            }));
        }
        let rel = s.rels.get(h.rel_attr("id")?)?;
        if action.starts_with("ppaction://hlinksldjump") || (!rel.external && rel.kind.ends_with("/slide")) {
            return self.slide_parts.iter().position(|p| p.as_deref() == Some(rel.target.as_str())).map(LinkTarget::Page);
        }
        if action.starts_with("ppaction://") {
            return None;
        }
        rel.external.then(|| LinkTarget::Url(rel.target.clone()))
    }
}

fn unsupported_message(requires: &str) -> String {
    let what = match requires.split_whitespace().next().unwrap_or_default() {
        "am3d" => "3D model",
        "cx" | "cx1" | "cx2" | "cx3" | "cx4" | "cx5" | "cx6" | "cx7" | "cx8" => "chart (chartex)",
        "a14" => "equation",
        "aink" | "p14ink" => "ink",
        "v" => "VML object",
        _ => "content",
    };
    format!("{what} requiring \"{requires}\" is shown as its fallback")
}

fn outer_shadow(colors: Colors<'_>, o: &Node) -> Shadow {
    let pct = |a| o.num(a).unwrap_or(100_000.0) as f32 / 100_000.0;
    Shadow {
        blur: emu_attr(o, "blurRad").unwrap_or(0.0),
        distance: emu_attr(o, "dist").unwrap_or(0.0),
        direction: o.num("dir").unwrap_or(0.0) as f32 / 60_000.0,
        color: colors.color_in(o).unwrap_or(Color([0, 0, 0, 255])),
        scale: (pct("sx"), pct("sy")),
        rotate_with_shape: o.flag("rotWithShape").unwrap_or(true),
    }
}

fn notes_text(root: &Node) -> Option<String> {
    let tree = root.path(&["cSld", "spTree"])?;
    let mut lines = Vec::new();
    for sp in &tree.children {
        if placeholder_of(sp).is_none_or(|p| p.kind != "body") {
            continue;
        }
        for p in sp.child("txBody").into_iter().flat_map(|t| t.all("p")) {
            let text: String = p
                .children
                .iter()
                .map(|r| match r.name.as_str() {
                    "r" | "fld" => r.child("t").map_or("", |t| t.text.as_str()),
                    "br" => "\n",
                    _ => "",
                })
                .collect();
            if !text.trim().is_empty() {
                lines.push(text);
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn rect_geometry() -> Geometry {
    Geometry::Preset { name: "rect".into(), adjust: Vec::new() }
}

fn geometry(sp_pr: &Node, raw: &RawXfrm) -> Option<Geometry> {
    if let Some(p) = sp_pr.child("prstGeom") {
        let adjust = p
            .child("avLst")
            .into_iter()
            .flat_map(|l| l.all("gd"))
            .filter_map(|g| {
                let v = g.attr("fmla")?.strip_prefix("val ")?.trim().parse().ok()?;
                Some((g.attr("name")?.to_owned(), v))
            })
            .collect();
        return Some(Geometry::Preset { name: p.attr("prst").unwrap_or("rect").to_owned(), adjust });
    }
    let c = sp_pr.child("custGeom")?;
    let (w, h) = (raw.cx, raw.cy);
    let mut guides = builtin_guides(w, h);
    for list in ["avLst", "gdLst"] {
        for g in c.child(list).into_iter().flat_map(|l| l.all("gd")) {
            if let (Some(name), Some(fmla)) = (g.attr("name"), g.attr("fmla")) {
                let v = eval_guide(fmla, &guides);
                guides.insert(name.to_owned(), v);
            }
        }
    }
    let val = |s: Option<&str>| s.map_or(0.0, |s| s.trim().parse().unwrap_or_else(|_| guides.get(s).copied().unwrap_or(0.0)));
    let point = |n: &Node| n.child("pt").map_or((0.0, 0.0), |p| (val(p.attr("x")), val(p.attr("y"))));
    let paths = c
        .child("pathLst")
        .into_iter()
        .flat_map(|l| l.all("path"))
        .map(|p| {
            let commands = p
                .children
                .iter()
                .filter_map(|cmd| {
                    let pts: Vec<(f64, f64)> = cmd.all("pt").map(|q| (val(q.attr("x")), val(q.attr("y")))).collect();
                    Some(match cmd.name.as_str() {
                        "moveTo" => {
                            let (x, y) = point(cmd);
                            PathCommand::MoveTo(x, y)
                        }
                        "lnTo" => {
                            let (x, y) = point(cmd);
                            PathCommand::LineTo(x, y)
                        }
                        "cubicBezTo" if pts.len() == 3 => PathCommand::CubicTo(pts[0], pts[1], pts[2]),
                        "quadBezTo" if pts.len() == 2 => PathCommand::QuadTo(pts[0], pts[1]),
                        "arcTo" => PathCommand::ArcTo {
                            wr: val(cmd.attr("wR")),
                            hr: val(cmd.attr("hR")),
                            start: val(cmd.attr("stAng")) / 60_000.0,
                            sweep: val(cmd.attr("swAng")) / 60_000.0,
                        },
                        "close" => PathCommand::Close,
                        _ => return None,
                    })
                })
                .collect();
            let size = |a, d| p.num(a).filter(|v| *v > 0.0).unwrap_or(d);
            GeomPath {
                width: size("w", w),
                height: size("h", h),
                fill: p.attr("fill") != Some("none"),
                stroke: p.flag("stroke").unwrap_or(true),
                commands,
            }
        })
        .collect();
    Some(Geometry::Custom(paths))
}

fn builtin_guides(w: f64, h: f64) -> HashMap<String, f64> {
    let (ss, ls) = (w.min(h), w.max(h));
    let mut g: HashMap<String, f64> = [
        ("w", w), ("h", h), ("ss", ss), ("ls", ls), ("l", 0.0), ("t", 0.0), ("r", w), ("b", h),
        ("hc", w / 2.0), ("vc", h / 2.0), ("cd2", 10_800_000.0), ("cd4", 5_400_000.0), ("cd8", 2_700_000.0),
        ("3cd4", 16_200_000.0), ("3cd8", 8_100_000.0), ("5cd8", 13_500_000.0), ("7cd8", 18_900_000.0),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for d in [2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0, 24.0, 32.0] {
        g.insert(format!("wd{d}"), w / d);
        g.insert(format!("hd{d}"), h / d);
        g.insert(format!("ssd{d}"), ss / d);
    }
    g
}

/// Evaluates a DrawingML guide formula (angles in 60000ths of a degree).
pub(crate) fn eval_guide(fmla: &str, guides: &HashMap<String, f64>) -> f64 {
    let mut parts = fmla.split_whitespace();
    let op = parts.next().unwrap_or("val");
    let args: Vec<f64> = parts.map(|t| t.parse().unwrap_or_else(|_| guides.get(t).copied().unwrap_or(0.0))).collect();
    let a = |i: usize| args.get(i).copied().unwrap_or(0.0);
    let rad = |v: f64| (v / 60_000.0).to_radians();
    match op {
        "*/" => if a(2) == 0.0 { 0.0 } else { a(0) * a(1) / a(2) },
        "+-" => a(0) + a(1) - a(2),
        "+/" => if a(2) == 0.0 { 0.0 } else { (a(0) + a(1)) / a(2) },
        "?:" => if a(0) > 0.0 { a(1) } else { a(2) },
        "abs" => a(0).abs(),
        "at2" => a(1).atan2(a(0)).to_degrees() * 60_000.0,
        "cat2" => a(0) * a(2).atan2(a(1)).cos(),
        "sat2" => a(0) * a(2).atan2(a(1)).sin(),
        "cos" => a(0) * rad(a(1)).cos(),
        "sin" => a(0) * rad(a(1)).sin(),
        "tan" => a(0) * rad(a(1)).tan(),
        "max" => a(0).max(a(1)),
        "min" => a(0).min(a(1)),
        "mod" => (a(0) * a(0) + a(1) * a(1) + a(2) * a(2)).sqrt(),
        "pin" => a(1).clamp(a(0).min(a(2)), a(2).max(a(0))),
        "sqrt" => a(0).max(0.0).sqrt(),
        _ => a(0),
    }
}
