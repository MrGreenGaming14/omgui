//! The resolved presentation model: every inherited property (master → layout → slide, theme
//! colours and fonts, table styles) is already applied, so the renderer and the animation engine
//! read concrete values. Lengths are points, angles degrees, colours concrete RGBA.

pub use crate::docs::LinkTarget;
pub use crate::docs::raster::Color;
use crate::docs::PageSize;
use std::collections::HashMap;
use std::sync::Arc;

/// What an animation does to one shape at one instant; the renderer applies it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeState {
    pub visible: bool,
    pub opacity: f32,
    /// Points.
    pub offset: (f32, f32),
    pub scale: (f32, f32),
    /// Degrees, added to the shape's own rotation.
    pub rotation: f32,
    pub reveal: Option<Reveal>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reveal {
    /// 0..=1
    pub progress: f32,
    /// Unit vector the wipe starts from.
    pub from: (f32, f32),
}

impl Default for ShapeState {
    fn default() -> Self {
        Self { visible: true, opacity: 1.0, offset: (0.0, 0.0), scale: (1.0, 1.0), rotation: 0.0, reveal: None }
    }
}

#[derive(Clone, Debug)]
pub struct Presentation {
    pub size: PageSize,
    pub slides: Vec<SlideModel>,
    pub sections: Vec<Section>,
    /// Package part name → bytes, for every picture, SVG, poster and media part shapes reference.
    pub media: HashMap<String, Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: String,
    /// Indices into `Presentation::slides`.
    pub slides: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct SlideModel {
    pub index: usize,
    /// The part this slide came from (`ppt/slides/slide3.xml`).
    pub part: String,
    /// `show="0"`: skipped in presentation.
    pub hidden: bool,
    /// Index into `Presentation::sections`.
    pub section: Option<usize>,
    /// Resolved slide → layout → master background; `None` = page colour.
    pub background: Option<Fill>,
    /// Master shapes, then layout shapes (unless `showMasterSp="0"` hides them), then the slide's own.
    /// Placeholders of the master and layout are prompts, never drawn, so they are not listed.
    pub elements: Vec<Element>,
    pub notes: Option<String>,
    pub timing: Option<Timing>,
    pub transition: Option<SlideTransition>,
    /// The slide failed to parse; `elements` is empty and the viewer shows this message.
    pub error: Option<String>,
    /// Content that is not drawn (or only as a fallback picture): OLE, 3D models, ink, EMF, …
    pub unsupported: Vec<String>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    Master,
    Layout,
    #[default]
    Slide,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// `cNvPr id`; animations target it.
    pub id: u32,
    pub name: String,
    pub origin: Origin,
    /// `cNvPr hidden="1"`: never drawn.
    pub hidden: bool,
    pub xfrm: Xfrm,
    pub placeholder: Option<Placeholder>,
    /// Click action of the whole shape (`cNvPr/a:hlinkClick`).
    pub link: Option<LinkTarget>,
    pub kind: ElementKind,
}

/// Placement in slide points. Group children are already mapped into slide space through every
/// enclosing group's `chOff`/`chExt`; a group's own `rot`/`flip` still has to be applied by the
/// renderer around the group box's centre (children's rotations are their own).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Xfrm {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Clockwise degrees about the box centre.
    pub rotation: f32,
    pub flip_h: bool,
    pub flip_v: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placeholder {
    /// `type` attribute (`title`, `body`, `ctrTitle`, `sldNum`, …); `obj` when absent.
    pub kind: String,
    pub idx: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ElementKind {
    Shape(ShapeElement),
    Picture(Picture),
    Table(Table),
    Chart(Chart),
    Group(Vec<Element>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeElement {
    pub geometry: Geometry,
    pub fill: Fill,
    pub line: Option<Line>,
    pub shadow: Option<Shadow>,
    pub text: Option<TextBody>,
    /// `p:cxnSp`.
    pub connector: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    /// `prstGeom`: the preset name (`rect`, `roundRect`, `rightArrow`, …) and its `avLst` adjust values.
    Preset { name: String, adjust: Vec<(String, f64)> },
    /// `custGeom`, guides already evaluated.
    Custom(Vec<GeomPath>),
}

/// One `a:path`: coordinates are in its own `width`×`height` space (the path's `w`/`h`, or the
/// shape's size in EMU when those are absent); scale them to the shape box.
#[derive(Clone, Debug, PartialEq)]
pub struct GeomPath {
    pub width: f64,
    pub height: f64,
    pub fill: bool,
    pub stroke: bool,
    pub commands: Vec<PathCommand>,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PathCommand {
    MoveTo(f64, f64),
    LineTo(f64, f64),
    CubicTo((f64, f64), (f64, f64), (f64, f64)),
    QuadTo((f64, f64), (f64, f64)),
    /// Elliptical arc from the current point: radii, start angle and sweep in degrees.
    ArcTo { wr: f64, hr: f64, start: f64, sweep: f64 },
    Close,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Fill {
    #[default]
    None,
    Solid(Color),
    Gradient(Gradient),
    Pattern { preset: String, foreground: Color, background: Color },
    Image(ImageFill),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// Stop position 0..=1 and colour.
    pub stops: Vec<(f32, Color)>,
    pub kind: GradientKind,
    pub rotate_with_shape: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    /// Clockwise degrees from left→right.
    Linear { angle: f32, scaled: bool },
    /// `path="circle"|"rect"|"shape"`; `focus` is the `fillToRect` (l, t, r, b fractions).
    Path { shape: String, focus: (f32, f32, f32, f32) },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageFill {
    /// Key into `Presentation::media`; `None` when the part is missing or external.
    pub image: Option<String>,
    /// SVG alternative (`asvg:svgBlip`) to prefer over `image`.
    pub svg: Option<String>,
    /// `srcRect` crop fractions (left, top, right, bottom); negative values extend.
    pub crop: (f32, f32, f32, f32),
    /// `alphaModFix`: 0..=1.
    pub alpha: f32,
    /// `a:tile` instead of stretch.
    pub tile: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub width: f32,
    pub fill: Fill,
    pub dash: Dash,
    pub cap: LineCap,
    pub join: LineJoin,
    pub head: Option<LineEnd>,
    pub tail: Option<LineEnd>,
    /// `cmpd` (`sng`, `dbl`, `thickThin`, …).
    pub compound: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dash {
    Solid,
    /// `prstDash` name (`dash`, `sysDot`, `lgDashDot`, …).
    Preset(String),
    /// `custDash`: (dash, space) pairs as multiples of the line width.
    Custom(Vec<(f32, f32)>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LineCap {
    Flat,
    Round,
    Square,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum LineJoin {
    Round,
    Bevel,
    Miter(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineEnd {
    /// `triangle`, `stealth`, `diamond`, `oval`, `arrow`.
    pub kind: String,
    /// `sm`, `med`, `lg`.
    pub width: String,
    pub length: String,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Shadow {
    pub blur: f32,
    pub distance: f32,
    /// Degrees, clockwise from +x.
    pub direction: f32,
    pub color: Color,
    pub scale: (f32, f32),
    pub rotate_with_shape: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub fill: ImageFill,
    /// Clip geometry (usually `rect`).
    pub geometry: Geometry,
    pub line: Option<Line>,
    pub shadow: Option<Shadow>,
    /// Video or audio this picture is the poster of.
    pub media: Option<Media>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub kind: MediaKind,
    /// Package part (embedded) or URL (linked).
    pub target: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextBody {
    pub body: BodyProps,
    pub paragraphs: Vec<Paragraph>,
    /// Text rectangle overriding the shape box (SmartArt `txXfrm`), in slide points.
    pub rect: Option<Xfrm>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BodyProps {
    /// Left, top, right, bottom.
    pub insets: (f32, f32, f32, f32),
    pub anchor: Anchor,
    pub anchor_center: bool,
    /// `vert` (`horz`, `vert`, `vert270`, `eaVert`, `wordArtVert`, …).
    pub vertical: String,
    pub wrap: bool,
    pub autofit: Autofit,
    /// Extra text rotation, degrees.
    pub rotation: f32,
    pub columns: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Anchor {
    Top,
    Middle,
    Bottom,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Autofit {
    None,
    /// `normAutofit`: font scale and line spacing reduction, both fractions.
    Normal { font_scale: f32, line_reduction: f32 },
    /// `spAutoFit`: the box grows to the text.
    Shape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub props: ParaProps,
    pub runs: Vec<Run>,
    /// Run properties of the paragraph end (`endParaRPr`), for the height of empty lines.
    pub end: RunProps,
    /// The formatted bullet (`•`, `3.`, `iv)`), already numbered; `None` = no bullet.
    pub bullet: Option<BulletText>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParaProps {
    /// 0-based outline level.
    pub level: u32,
    pub align: Align,
    pub indent: f32,
    pub margin_left: f32,
    pub space_before: Spacing,
    pub space_after: Spacing,
    pub line_spacing: Spacing,
    pub rtl: bool,
    pub bullet: Bullet,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
    Distributed,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Spacing {
    /// Multiple of single spacing (1.0 = 100%).
    Percent(f32),
    Points(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bullet {
    pub kind: BulletKind,
    /// `buFont` typeface; `None` follows the text.
    pub font: Option<String>,
    /// `buClr`; `None` follows the text.
    pub color: Option<Color>,
    /// `buSzPct` fraction of the text size.
    pub size: f32,
    /// `buSzPts`: absolute size in points, over `size`.
    pub size_points: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BulletKind {
    None,
    Char(String),
    /// `scheme` is the `buAutoNum type` (`arabicPeriod`, `alphaLcParenR`, …).
    AutoNumber { scheme: String, start_at: u32 },
    /// `buBlip`.
    Picture(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BulletText {
    pub text: String,
    pub font: Option<String>,
    pub color: Color,
    /// Points.
    pub size: f32,
    /// Picture bullet image (media key).
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    /// Run text; `"\n"` for `a:br`; the field's resolved text for `a:fld`.
    pub text: String,
    pub kind: RunKind,
    pub props: RunProps,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunKind {
    Text,
    Break,
    /// `a:fld type`: slide numbers are already resolved, date fields keep their cached text.
    Field(Field),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Field {
    SlideNumber,
    DateTime(String),
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunProps {
    /// Points, before `normAutofit` scaling.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    /// `u` value (`sng`, `dbl`, `wavy`, …); `None` = not underlined.
    pub underline: Option<String>,
    /// `sngStrike`/`dblStrike`.
    pub strike: Option<String>,
    /// Superscript (> 0) / subscript (< 0) offset as a fraction of the size.
    pub baseline: f32,
    /// `cap="all"|"small"`.
    pub caps: Option<String>,
    /// Resolved latin typeface (theme `+mj-lt`/`+mn-lt` substituted).
    pub font: String,
    pub color: Color,
    pub highlight: Option<Color>,
    /// Extra spacing between characters, points.
    pub spacing: f32,
    pub link: Option<LinkTarget>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// `gridCol` widths, points.
    pub columns: Vec<f32>,
    pub rows: Vec<TableRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    pub height: f32,
    pub cells: Vec<TableCell>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableCell {
    pub grid_span: u32,
    pub row_span: u32,
    /// Covered by the cell to the left / above (not drawn; its anchor draws the merged area).
    pub h_merge: bool,
    pub v_merge: bool,
    /// Explicit `tcPr` fill over the table style's.
    pub fill: Fill,
    /// Left, right, top, bottom; `None` = no border.
    pub borders: [Option<Line>; 4],
    /// Left, right, top, bottom margins.
    pub margins: (f32, f32, f32, f32),
    pub text: TextBody,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: Option<String>,
    pub legend: Option<LegendPosition>,
    pub plots: Vec<ChartPlot>,
    pub axes: Vec<Axis>,
    /// Default text size of the chart (`c:txPr` `defRPr sz`), points.
    pub text_size: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChartPlot {
    pub kind: ChartKind,
    /// `clustered`, `stacked`, `percentStacked`, `standard`.
    pub grouping: String,
    /// `varyColors`: one colour per point (pies).
    pub vary_colors: bool,
    pub series: Vec<Series>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChartKind {
    /// `horizontal`: `barDir="bar"`; columns otherwise.
    Bar { horizontal: bool },
    Line,
    Pie { doughnut: bool },
    Area,
    Scatter,
    Radar,
    Bubble,
    /// Any other plot element name (`stockChart`, `surfaceChart`, …).
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: Option<String>,
    pub categories: Vec<String>,
    /// Cached values, one per category; `None` for blanks.
    pub values: Vec<Option<f64>>,
    /// Scatter/bubble x values.
    pub x_values: Vec<Option<f64>>,
    /// Explicit or theme-accent colour.
    pub color: Color,
    /// Per-point colours (`dPt`, or accents when `vary_colors`).
    pub point_colors: Vec<Color>,
    /// Whether the series line is drawn (false when `spPr/a:ln` has `noFill`).
    pub line: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LegendPosition {
    Right,
    Left,
    Top,
    Bottom,
    TopRight,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    /// `catAx`, `valAx`, `dateAx`, `serAx`.
    pub kind: String,
    pub deleted: bool,
    /// `axPos` (`b`, `l`, `t`, `r`).
    pub position: String,
}

/// `p:transition`.
#[derive(Clone, Debug, PartialEq)]
pub struct SlideTransition {
    /// Effect element name (`fade`, `push`, `wipe`, p14's `vortex`, `ripple`, …); `None` = cut.
    pub effect: Option<String>,
    /// `spd`: `slow`, `med`, `fast`.
    pub speed: String,
    /// `p14:dur` in ms, else the speed's duration.
    pub duration_ms: u32,
    /// `dir` of the effect (`l`, `r`, `u`, `d`, `lu`, `in`, `out`, `horz`, `vert`, …).
    pub direction: Option<String>,
    /// Remaining effect attributes (`thruBlk`, `orient`, `pattern`, …).
    pub options: Vec<(String, String)>,
    pub advance_on_click: bool,
    pub advance_after_ms: Option<u32>,
}

/// `p:timing`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    /// The root `par` (`nodeType="tmRoot"`).
    pub root: Option<TimeNode>,
    pub builds: Vec<BuildParagraph>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimeNode {
    Par(Container),
    Seq(Sequence),
    Excl(Container),
    Behavior(Behavior),
    /// `p:audio`/`p:video`/`p:cmd` (play media, OLE verbs, …).
    Media { common: CommonTime, target: Option<Target>, command: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Container {
    pub common: CommonTime,
    pub children: Vec<TimeNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sequence {
    pub common: CommonTime,
    pub children: Vec<TimeNode>,
    pub concurrent: bool,
    /// `nextAc`/`prevAc` (`seek`, `none`).
    pub next_action: Option<String>,
    pub prev_action: Option<String>,
    pub next_conditions: Vec<Condition>,
    pub prev_conditions: Vec<Condition>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommonTime {
    pub id: u32,
    pub preset_class: Option<PresetClass>,
    pub preset_id: Option<u32>,
    pub preset_subtype: Option<u32>,
    pub node_type: Option<NodeType>,
    /// `dur`; `None` = unspecified (inherit), `Some(Indefinite)` = indefinite.
    pub duration: Option<Time>,
    /// `repCount`, in repetitions (`1000` in the file = 1); `f32::INFINITY` for indefinite.
    pub repeat_count: Option<f32>,
    /// `fill` (`remove`, `freeze`, `hold`, `transition`).
    pub fill: Option<String>,
    pub restart: Option<String>,
    pub accelerate: f32,
    pub decelerate: f32,
    pub auto_reverse: bool,
    pub group_id: Option<u32>,
    pub start: Vec<Condition>,
    pub end: Vec<Condition>,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Time {
    Ms(u32),
    Indefinite,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    /// `delay`: ms, or indefinite (waits for a click).
    pub delay: Time,
    /// `evt` (`onBegin`, `onEnd`, `onClick`, `onNext`, `begin`, `end`, …).
    pub event: Option<String>,
    /// `tn val` (time node reference) or shape trigger.
    pub node: Option<u32>,
    pub target: Option<Target>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PresetClass {
    Entrance,
    Exit,
    Emphasis,
    Path,
    Verb,
    MediaCall,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeType {
    ClickEffect,
    WithEffect,
    AfterEffect,
    MainSequence,
    InteractiveSequence,
    ClickPar,
    WithGroup,
    AfterGroup,
    TimingRoot,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub shape: u32,
    pub sub: TargetSub,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TargetSub {
    Whole,
    Background,
    /// `txEl/pRg`: paragraphs `start..=end`.
    Paragraphs(u32, u32),
    /// `txEl/charRg`.
    Characters(u32, u32),
    /// `subSp`: SmartArt/graphic sub-shape id.
    SubShape(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Behavior {
    pub common: CommonTime,
    pub target: Option<Target>,
    /// `attrNameLst` (`style.visibility`, `ppt_x`, `ppt_y`, `ppt_w`, `r`, `style.opacity`, …).
    pub attributes: Vec<String>,
    /// `additive` (`base`, `sum`, `repl`, …).
    pub additive: Option<String>,
    pub kind: BehaviorKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BehaviorKind {
    /// `p:set`.
    Set(AnimValue),
    /// `p:anim`: `tavLst` keyframes or from/to/by.
    Anim {
        calc_mode: Option<String>,
        value_type: Option<String>,
        from: Option<String>,
        to: Option<String>,
        by: Option<String>,
        keyframes: Vec<Keyframe>,
    },
    /// `p:animEffect`: `transition` (`in`, `out`, `none`) and `filter` (`fade`, `wipe(down)`, `dissolve`, …).
    Effect { transition: Option<String>, filter: Option<String>, progress: Option<AnimValue> },
    /// `p:animScale`: percentages (1.0 = 100%).
    Scale { from: Option<(f32, f32)>, to: Option<(f32, f32)>, by: Option<(f32, f32)>, zoom_contents: bool },
    /// `p:animRot`: degrees.
    Rotate { from: Option<f32>, to: Option<f32>, by: Option<f32> },
    /// `p:animMotion`: path in slide fractions.
    Motion { path: Vec<MotionSegment>, origin: Option<String>, path_edit_mode: Option<String>, rotate: f32 },
    /// `p:animClr`.
    Color { space: Option<String>, direction: Option<String>, from: Option<Color>, to: Option<Color>, by: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    /// 0..=1 of the duration; `None` = indefinite (`tm` absent).
    pub time: Option<f32>,
    pub value: AnimValue,
    /// Formula applied to `$` (`#ppt_x+...`).
    pub formula: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnimValue {
    Str(String),
    Float(f64),
    Int(i64),
    Bool(bool),
    Color(Color),
    None,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum MotionSegment {
    Move(f32, f32),
    Line(f32, f32),
    Cubic((f32, f32), (f32, f32), (f32, f32)),
    Close,
}

/// `p:bldP`: how a shape's text builds.
#[derive(Clone, Debug, PartialEq)]
pub struct BuildParagraph {
    pub shape: u32,
    pub group_id: u32,
    /// `build` (`whole`, `p` by paragraph, `cust`, `allAtOnce`).
    pub build: String,
    pub animate_background: bool,
    pub reverse: bool,
}
