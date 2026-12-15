pub use crate::docs::LinkTarget;
pub use crate::docs::raster::Color;
use crate::docs::PageSize;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeState {
    pub visible: bool,
    pub opacity: f32,
    pub offset: (f32, f32),
    pub scale: (f32, f32),
    pub rotation: f32,
    pub reveal: Option<Reveal>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reveal {
    pub progress: f32,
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
    pub media: HashMap<String, Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: String,
    pub slides: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct SlideModel {
    pub index: usize,
    pub part: String,
    pub hidden: bool,
    pub section: Option<usize>,
    pub background: Option<Fill>,
    pub elements: Vec<Element>,
    pub notes: Option<String>,
    pub timing: Option<Timing>,
    pub transition: Option<SlideTransition>,
    pub error: Option<String>,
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
    pub id: u32,
    pub name: String,
    pub origin: Origin,
    pub hidden: bool,
    pub xfrm: Xfrm,
    pub placeholder: Option<Placeholder>,
    pub link: Option<LinkTarget>,
    pub kind: ElementKind,
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Xfrm {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub rotation: f32,
    pub flip_h: bool,
    pub flip_v: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placeholder {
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
    pub connector: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Preset { name: String, adjust: Vec<(String, f64)> },
    Custom(Vec<GeomPath>),
}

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
    pub stops: Vec<(f32, Color)>,
    pub kind: GradientKind,
    pub rotate_with_shape: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    Linear { angle: f32, scaled: bool },
    Path { shape: String, focus: (f32, f32, f32, f32) },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageFill {
    pub image: Option<String>,
    pub svg: Option<String>,
    pub crop: (f32, f32, f32, f32),
    pub alpha: f32,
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
    pub compound: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dash {
    Solid,
    Preset(String),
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
    pub kind: String,
    pub width: String,
    pub length: String,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Shadow {
    pub blur: f32,
    pub distance: f32,
    pub direction: f32,
    pub color: Color,
    pub scale: (f32, f32),
    pub rotate_with_shape: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub fill: ImageFill,
    pub geometry: Geometry,
    pub line: Option<Line>,
    pub shadow: Option<Shadow>,
    pub media: Option<Media>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub kind: MediaKind,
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
    pub rect: Option<Xfrm>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BodyProps {
    pub insets: (f32, f32, f32, f32),
    pub anchor: Anchor,
    pub anchor_center: bool,
    pub vertical: String,
    pub wrap: bool,
    pub autofit: Autofit,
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
    Normal { font_scale: f32, line_reduction: f32 },
    Shape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    pub props: ParaProps,
    pub runs: Vec<Run>,
    pub end: RunProps,
    pub bullet: Option<BulletText>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParaProps {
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
    Percent(f32),
    Points(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bullet {
    pub kind: BulletKind,
    pub font: Option<String>,
    pub color: Option<Color>,
    pub size: f32,
    pub size_points: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BulletKind {
    None,
    Char(String),
    AutoNumber { scheme: String, start_at: u32 },
    Picture(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BulletText {
    pub text: String,
    pub font: Option<String>,
    pub color: Color,
    pub size: f32,
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub kind: RunKind,
    pub props: RunProps,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunKind {
    Text,
    Break,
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
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: Option<String>,
    pub strike: Option<String>,
    pub baseline: f32,
    pub caps: Option<String>,
    pub font: String,
    pub color: Color,
    pub highlight: Option<Color>,
    pub spacing: f32,
    pub link: Option<LinkTarget>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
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
    pub h_merge: bool,
    pub v_merge: bool,
    pub fill: Fill,
    pub borders: [Option<Line>; 4],
    pub margins: (f32, f32, f32, f32),
    pub text: TextBody,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub title: Option<String>,
    pub legend: Option<LegendPosition>,
    pub plots: Vec<ChartPlot>,
    pub axes: Vec<Axis>,
    pub text_size: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChartPlot {
    pub kind: ChartKind,
    pub grouping: String,
    pub vary_colors: bool,
    pub series: Vec<Series>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChartKind {
    Bar { horizontal: bool },
    Line,
    Pie { doughnut: bool },
    Area,
    Scatter,
    Radar,
    Bubble,
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: Option<String>,
    pub categories: Vec<String>,
    pub values: Vec<Option<f64>>,
    pub x_values: Vec<Option<f64>>,
    pub color: Color,
    pub point_colors: Vec<Color>,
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
    pub kind: String,
    pub deleted: bool,
    pub position: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlideTransition {
    pub effect: Option<String>,
    pub speed: String,
    pub duration_ms: u32,
    pub direction: Option<String>,
    pub options: Vec<(String, String)>,
    pub advance_on_click: bool,
    pub advance_after_ms: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    pub root: Option<TimeNode>,
    pub builds: Vec<BuildParagraph>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimeNode {
    Par(Container),
    Seq(Sequence),
    Excl(Container),
    Behavior(Behavior),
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
    pub duration: Option<Time>,
    pub repeat_count: Option<f32>,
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
    pub delay: Time,
    pub event: Option<String>,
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
    Paragraphs(u32, u32),
    Characters(u32, u32),
    SubShape(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Behavior {
    pub common: CommonTime,
    pub target: Option<Target>,
    pub attributes: Vec<String>,
    pub additive: Option<String>,
    pub kind: BehaviorKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BehaviorKind {
    Set(AnimValue),
    Anim {
        calc_mode: Option<String>,
        value_type: Option<String>,
        from: Option<String>,
        to: Option<String>,
        by: Option<String>,
        keyframes: Vec<Keyframe>,
    },
    Effect { transition: Option<String>, filter: Option<String>, progress: Option<AnimValue> },
    Scale { from: Option<(f32, f32)>, to: Option<(f32, f32)>, by: Option<(f32, f32)>, zoom_contents: bool },
    Rotate { from: Option<f32>, to: Option<f32>, by: Option<f32> },
    Motion { path: Vec<MotionSegment>, origin: Option<String>, path_edit_mode: Option<String>, rotate: f32 },
    Color { space: Option<String>, direction: Option<String>, from: Option<Color>, to: Option<Color>, by: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub time: Option<f32>,
    pub value: AnimValue,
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

#[derive(Clone, Debug, PartialEq)]
pub struct BuildParagraph {
    pub shape: u32,
    pub group_id: u32,
    pub build: String,
    pub animate_background: bool,
    pub reverse: bool,
}
