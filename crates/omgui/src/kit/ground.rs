//! The theme ground: `color.ground`, gradient, image, pattern and tint, drawn behind the tiles.
//!
//! The image is decoded off the UI thread (`sync` starts the decode when the active image path or mtime
//! changes, stale results are ignored), downscaled to [`MAX_SIDE`], refused above [`MAX_BYTES`], and
//! sampled down to a 64×64 thumbnail that the contrast check reads. The canvas geometry is cached per
//! slot and rebuilt only when its size, the theme generation or the decoded image changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

use iced::widget::canvas::{self, Cache, Geometry, Stroke};
use iced::widget::image::Handle;
use iced::widget::{canvas as canvas_widget, container, space, stack};
use iced::{Background, Color, Degrees, Element, Fill, Point, Rectangle, Renderer, Size, Task, Theme, mouse};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::theme::{ColorRole, GroundAlign, GroundAttach, GroundFit, GroundSpec, PatternKind, TokenSet, generation, tokens};

/// Longest side kept after decoding; larger images are downscaled once.
pub const MAX_SIDE: u32 = 3840;
/// Largest image file read; bigger files are refused.
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
const SAMPLE: u32 = 64;
const MAX_CELLS: f32 = 200_000.0;

/// A decoded ground image.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub handle: Handle,
    pub size: (u32, u32),
    /// RGBA thumbnail (at most 64×64) for the contrast check.
    pub samples: Arc<[[u8; 4]]>,
    /// Set when the image was downscaled.
    pub notice: Option<String>,
}

pub type Outcome = Result<Decoded, String>;

/// Reads and decodes `path`; blocking, run it off the UI thread.
pub fn decode(path: &Path) -> Outcome { decode_limited(path, MAX_BYTES, MAX_SIDE) }

fn decode_limited(path: &Path, max_bytes: u64, max_side: u32) -> Outcome {
    let fail = |why: String| format!("Theme: can't use the ground image {}: {why}", path.display());
    let len = std::fs::metadata(path).map_err(|e| fail(e.to_string()))?.len();
    if len > max_bytes {
        return Err(fail(format!("the file is {:.1} MB and images over {} MB are refused", len as f64 / 1_048_576.0, max_bytes / 1_048_576)));
    }
    let image = ::image::ImageReader::open(path).map_err(|e| fail(e.to_string()))?
        .with_guessed_format().map_err(|e| fail(e.to_string()))?
        .decode().map_err(|e| fail(e.to_string()))?;
    let mut rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(fail("the image is empty".into()));
    }
    let mut notice = None;
    if width.max(height) > max_side {
        let scale = max_side as f32 / width.max(height) as f32;
        let (w, h) = (((width as f32 * scale).round() as u32).max(1), ((height as f32 * scale).round() as u32).max(1));
        rgba = ::image::imageops::resize(&rgba, w, h, ::image::imageops::FilterType::Triangle);
        notice = Some(format!("Theme: the ground image {} is {width}×{height}; downscaled to {w}×{h}", path.display()));
    }
    let (width, height) = rgba.dimensions();
    let thumb = ::image::imageops::thumbnail(&rgba, width.min(SAMPLE), height.min(SAMPLE));
    let samples: Arc<[[u8; 4]]> = thumb.as_raw().chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
    Ok(Decoded { handle: Handle::from_rgba(width, height, rgba.into_raw()), size: (width, height), samples, notice })
}

// ---------------------------------------------------------------- contrast

type Rgb = [f32; 3];

fn lin(c: f32) -> f32 { if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) } }

/// WCAG relative luminance of an sRGB colour.
pub fn luminance(c: Rgb) -> f32 { 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]) }

/// WCAG contrast ratio between two luminances.
pub fn ratio(a: f32, b: f32) -> f32 { (a.max(b) + 0.05) / (a.min(b) + 0.05) }

fn over(top: [f32; 4], under: Rgb) -> Rgb {
    let a = top[3];
    [top[0] * a + under[0] * (1.0 - a), top[1] * a + under[1] * (1.0 - a), top[2] * a + under[2] * (1.0 - a)]
}

fn rgba(c: Color) -> [f32; 4] { [c.r, c.g, c.b, c.a] }

/// What the contrast check looks at.
pub struct Input<'a> {
    pub ground: Color,
    /// What shows through a translucent ground: black for dark themes, white for light ones.
    pub backdrop: Rgb,
    pub gradient: &'a [Color],
    /// The image thumbnail and its opacity.
    pub image: Option<(&'a [[u8; 4]], f32)>,
    pub pattern: Option<Color>,
    pub tint: Option<Color>,
    pub text: Color,
    pub min: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Fine(f32),
    /// The tint (colour and alpha) that replaces the theme's.
    Tinted { tint: Color, before: f32, after: f32 },
    Plain { before: f32 },
}

/// Worst-case contrast of `text` against backgrounds whose luminance spans `lo..=hi`.
fn worst(text: f32, lo: f32, hi: f32) -> f32 {
    if (lo..=hi).contains(&text) { 1.0 } else { ratio(text, lo).min(ratio(text, hi)) }
}

/// Estimates the contrast of the text colour against the composed ground (darkest and brightest samples),
/// and finds the smallest light or dark tint that reaches `min` when it falls short.
pub fn evaluate(input: &Input) -> Verdict {
    let base = over(rgba(input.ground), input.backdrop);
    let unders: Vec<Rgb> = if input.gradient.is_empty() { vec![base] } else { input.gradient.iter().map(|c| over(rgba(*c), base)).collect() };
    let (mut lo, mut hi) = ([1.0; 3], [0.0; 3]);
    let (mut lo_l, mut hi_l) = (f32::MAX, f32::MIN);
    let mut track = |c: Rgb| {
        let l = luminance(c);
        if l < lo_l { (lo, lo_l) = (c, l); }
        if l > hi_l { (hi, hi_l) = (c, l); }
    };
    for under in &unders {
        track(*under);
        if let Some((pixels, opacity)) = input.image {
            for p in pixels {
                track(over([p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0, p[3] as f32 / 255.0 * opacity], *under));
            }
        }
        if let Some(pattern) = input.pattern { track(over(rgba(pattern), *under)); }
    }
    let text = luminance([input.text.r, input.text.g, input.text.b]);
    let through = |tint: Option<[f32; 4]>| {
        let f = |c: Rgb| tint.map_or(c, |t| over(t, c));
        let (a, b) = (luminance(f(lo)), luminance(f(hi)));
        worst(text, a.min(b), a.max(b))
    };
    let before = through(input.tint.map(rgba));
    if input.min <= 0.0 || before >= input.min { return Verdict::Fine(before) }
    let best = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]].into_iter()
        .map(|c: Rgb| (c, through(Some([c[0], c[1], c[2], 1.0]))))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("two candidates");
    if best.1 < input.min { return Verdict::Plain { before } }
    let alpha = (1..=100).map(|i| i as f32 / 100.0).find(|a| through(Some([best.0[0], best.0[1], best.0[2], *a])) >= input.min).unwrap_or(1.0);
    let tint = Color::from_rgba(best.0[0], best.0[1], best.0[2], alpha); // lint:allow computed tint, not a theme literal
    Verdict::Tinted { tint, before, after: through(Some([best.0[0], best.0[1], best.0[2], alpha])) }
}

// ------------------------------------------------------------------- state

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fix {
    None,
    Tint(Color),
    Plain,
}

#[derive(Clone, Copy, Debug)]
struct Analysis {
    key: (u64, u64),
    fix: Fix,
}

struct Slot {
    cache: Cache,
    drawn: Cell<Option<(u64, u64)>>,
}

/// The ground image and its contrast verdict; lives in `Shell`.
#[derive(Default)]
pub struct State {
    wanted: Option<(PathBuf, Option<SystemTime>)>,
    ticket: u64,
    /// Bumped whenever the decoded image changes, to invalidate caches and the contrast verdict.
    serial: u64,
    image: Option<Decoded>,
    loaded: Option<PathBuf>,
    loading: bool,
    failed: bool,
    analysis: Option<Analysis>,
    contrast_notice: Option<String>,
    slots: RefCell<HashMap<u64, Rc<Slot>>>,
}

impl State {
    pub fn loading(&self) -> bool { self.loading }
    pub fn failed(&self) -> bool { self.failed }
    pub fn image(&self) -> Option<&Decoded> { self.image.as_ref() }

    /// Points the state at the image `spec` names now (and its mtime). Returns the ticket to decode for
    /// when something changed.
    fn request(&mut self, wanted: Option<(PathBuf, Option<SystemTime>)>) -> Option<(u64, PathBuf)> {
        if self.wanted == wanted { return None }
        self.wanted.clone_from(&wanted);
        self.ticket += 1;
        self.failed = false;
        match wanted {
            Some((path, _)) => {
                self.loading = true;
                Some((self.ticket, path))
            }
            None => {
                self.loading = false;
                if self.image.take().is_some() { self.serial += 1; }
                self.loaded = None;
                None
            }
        }
    }

    /// Takes a decode result; results of an older request are ignored. Returns the notices to show.
    fn finish(&mut self, ticket: u64, outcome: Outcome) -> Vec<String> {
        if ticket != self.ticket { return Vec::new() }
        self.loading = false;
        self.serial += 1;
        match outcome {
            Ok(decoded) => {
                let notice = decoded.notice.clone();
                self.loaded = self.wanted.as_ref().map(|(path, _)| path.clone());
                self.image = Some(decoded);
                self.failed = false;
                notice.into_iter().collect()
            }
            Err(error) => {
                self.image = None;
                self.loaded = None;
                self.failed = true;
                vec![error]
            }
        }
    }

    fn image_for(&self, spec: &GroundSpec) -> Option<&Decoded> {
        let path = spec.image.as_ref()?;
        self.image.as_ref().filter(|_| self.loaded.as_ref() == Some(path))
    }

    fn fix(&self) -> Fix {
        self.analysis.filter(|a| a.key.0 == generation()).map_or(Fix::None, |a| a.fix)
    }

    fn slot(&self, id: u64) -> Rc<Slot> {
        let mut slots = self.slots.borrow_mut();
        if slots.len() > 64 { slots.clear(); }
        Rc::clone(slots.entry(id).or_insert_with(|| Rc::new(Slot { cache: Cache::new(), drawn: Cell::new(None) })))
    }

    /// Runs the contrast check when the theme or the image changed since the last run. Returns one notice
    /// when the verdict is new.
    pub fn analyze(&mut self, t: &TokenSet) -> Option<String> {
        let Some(spec) = t.active_ground() else {
            self.analysis = None;
            self.contrast_notice = None;
            return None;
        };
        let key = (generation(), self.serial);
        if self.analysis.is_some_and(|a| a.key == key) { return None }
        let gradient: Vec<Color> = spec.gradient.as_ref().map(|g| g.stops.iter().map(|(p, _)| t.paint(*p)).collect()).unwrap_or_default();
        let samples = self.image_for(spec).map(|d| Arc::clone(&d.samples));
        let verdict = evaluate(&Input {
            ground: t.color(ColorRole::Ground),
            backdrop: if t.is_dark() { [0.0; 3] } else { [1.0; 3] },
            gradient: &gradient,
            image: samples.as_deref().map(|s| (s, spec.opacity)),
            pattern: spec.pattern.as_ref().map(|p| t.paint(p.color)),
            tint: spec.tint.map(|p| t.paint(p)),
            text: t.color(ColorRole::Text),
            min: spec.min_contrast,
        });
        let (fix, text) = match verdict {
            Verdict::Fine(_) => (Fix::None, None),
            Verdict::Tinted { tint, before, after } => (
                Fix::Tint(tint),
                Some(format!(
                    "Theme: the background leaves text at {before:.1}:1 contrast (minimum {}:1); added a {} tint at {:.0}% opacity, which reaches {after:.1}:1. Set window.ground.min_contrast = 0 to turn the check off",
                    spec.min_contrast, if tint.r > 0.5 { "light" } else { "dark" }, tint.a * 100.0,
                )),
            ),
            Verdict::Plain { before } => (
                Fix::Plain,
                Some(format!("Theme: the background leaves text at {before:.1}:1 contrast (minimum {}:1) and no tint can fix it; showing a plain background", spec.min_contrast)),
            ),
        };
        self.analysis = Some(Analysis { key, fix });
        if text == self.contrast_notice { return None }
        self.contrast_notice.clone_from(&text);
        text
    }
}

/// Reaches the ground state in [`App`].
pub trait StateAccess {
    fn ground(&self) -> &State;
    fn ground_mut(&mut self) -> &mut State;
}

impl StateAccess for App {
    fn ground(&self) -> &State { self.state() }
    fn ground_mut(&mut self) -> &mut State { self.state_mut() }
}

#[derive(Clone, Debug)]
pub enum Msg {
    /// The image decode `sync` started finished.
    Decoded(u64, Outcome),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> {
        match self {
            Msg::Decoded(ticket, outcome) => decoded(app, ticket, outcome),
        }
        Task::none()
    }
}

/// Called from the 500 ms profile tick: drains icon notices, starts a decode when the active image
/// (path or mtime) changed and refreshes the contrast verdict.
pub(crate) fn sync(app: &mut App) -> Task<Message> {
    let t = tokens();
    for notice in omgui_ui_kit::icons::icon_notices() { app.add_notice(notice); }
    let wanted = t.active_ground().and_then(|g| g.image.clone()).map(|path| {
        let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        (path, stamp)
    });
    let task = match app.ground_mut().request(wanted) {
        Some((ticket, path)) => Task::perform(
            async move { tokio::task::spawn_blocking(move || decode(&path)).await.unwrap_or_else(|e| Err(format!("Theme: ground image decode failed: {e}"))) },
            move |outcome| Message::from(Msg::Decoded(ticket, outcome)),
        ),
        None => Task::none(),
    };
    if let Some(text) = app.ground_mut().analyze(&t) { app.add_notice(text); }
    task
}

/// A decode finished.
pub(crate) fn decoded(app: &mut App, ticket: u64, outcome: Outcome) {
    for notice in app.ground_mut().finish(ticket, outcome) { app.add_notice(notice); }
    if let Some(text) = app.ground_mut().analyze(&tokens()) { app.add_notice(text); }
}

// ------------------------------------------------------------------ layout

/// Where an image of size `image` lands inside `bounds`.
pub fn place(image: Size, bounds: Size, fit: GroundFit, align: GroundAlign) -> Rectangle {
    let scale = match fit {
        GroundFit::Fill => return Rectangle::new(Point::ORIGIN, bounds),
        GroundFit::Cover => (bounds.width / image.width).max(bounds.height / image.height),
        GroundFit::Contain => (bounds.width / image.width).min(bounds.height / image.height),
        GroundFit::Center | GroundFit::Tile => 1.0,
    };
    let size = Size::new(image.width * scale, image.height * scale);
    let (ax, ay) = match align {
        GroundAlign::Center => (0.5, 0.5),
        GroundAlign::Top => (0.5, 0.0),
        GroundAlign::Bottom => (0.5, 1.0),
        GroundAlign::Left => (0.0, 0.5),
        GroundAlign::Right => (1.0, 0.5),
        GroundAlign::TopLeft => (0.0, 0.0),
        GroundAlign::TopRight => (1.0, 0.0),
        GroundAlign::BottomLeft => (0.0, 1.0),
        GroundAlign::BottomRight => (1.0, 1.0),
    };
    Rectangle::new(Point::new((bounds.width - size.width) * ax, (bounds.height - size.height) * ay), size)
}

/// The rectangles a tiled image repeats into, the first aligned like a centred image would be.
pub fn tiles(image: Size, bounds: Size, align: GroundAlign) -> Vec<Rectangle> {
    let tile = Size::new(image.width.max(16.0), image.height.max(16.0));
    let origin = place(tile, bounds, GroundFit::Tile, align);
    let (x0, y0) = (origin.x.rem_euclid(tile.width) - tile.width, origin.y.rem_euclid(tile.height) - tile.height);
    let mut out = Vec::new();
    let mut y = y0;
    while y < bounds.height {
        let mut x = x0;
        while x < bounds.width {
            out.push(Rectangle::new(Point::new(x, y), tile));
            x += tile.width;
        }
        y += tile.height;
    }
    out
}

/// One mark of a procedural pattern; `shade` indexes [`SHADES`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub at: Point,
    pub radius: f32,
    pub shade: usize,
}

const SHADES: [f32; 3] = [0.45, 0.7, 1.0];

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn unit(x: u64) -> f32 { (x >> 40) as f32 / (1u64 << 24) as f32 }

/// Dot and star positions for `bounds`. Stars hash their cell with the seed, so they stay put when the
/// window is resized and are the same on every run.
pub fn marks(kind: PatternKind, bounds: Size, spacing: f32, size: f32, seed: u64) -> Vec<Mark> {
    let spacing = spacing.max(((bounds.width * bounds.height) / MAX_CELLS).sqrt()).max(2.0);
    let radius = size / 2.0;
    let (cols, rows) = ((bounds.width / spacing).ceil() as u32, (bounds.height / spacing).ceil() as u32);
    let mut out = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            match kind {
                PatternKind::Dots => out.push(Mark { at: Point::new((col as f32 + 0.5) * spacing, (row as f32 + 0.5) * spacing), radius, shade: 2 }),
                PatternKind::Stars => {
                    let h = mix(seed ^ mix(((col as u64) << 32) | row as u64));
                    if unit(h) > 0.6 { continue }
                    let (jx, jy, r, s) = (unit(mix(h)), unit(mix(h ^ 1)), unit(mix(h ^ 2)), mix(h ^ 3) % 3);
                    out.push(Mark { at: Point::new((col as f32 + jx) * spacing, (row as f32 + jy) * spacing), radius: radius * (0.6 + 0.8 * r), shade: s as usize });
                }
                PatternKind::Grid => {}
            }
        }
    }
    out
}

// ------------------------------------------------------------------ drawing

struct ImageLayer {
    image: Decoded,
    fit: GroundFit,
    align: GroundAlign,
    opacity: f32,
}

struct PatternLayer {
    kind: PatternKind,
    color: Color,
    spacing: f32,
    size: f32,
    seed: u64,
}

struct Art {
    slot: Rc<Slot>,
    key: (u64, u64),
    image: Option<ImageLayer>,
    pattern: Option<PatternLayer>,
}

impl Art {
    fn paint(&self, frame: &mut canvas::Frame) {
        let bounds = frame.size();
        if let Some(layer) = &self.image {
            let size = Size::new(layer.image.size.0 as f32, layer.image.size.1 as f32);
            let draw = |frame: &mut canvas::Frame, at: Rectangle| frame.draw_image(at, canvas::Image::new(layer.image.handle.clone()).opacity(layer.opacity));
            if layer.fit == GroundFit::Tile {
                for at in tiles(size, bounds, layer.align) { draw(frame, at); }
            } else {
                draw(frame, place(size, bounds, layer.fit, layer.align));
            }
        }
        if let Some(pattern) = &self.pattern {
            if pattern.kind == PatternKind::Grid {
                let spacing = pattern.spacing.max(((bounds.width * bounds.height) / MAX_CELLS).sqrt()).max(2.0);
                let lines = canvas::Path::new(|b| {
                    let mut x = 0.0;
                    while x <= bounds.width {
                        b.move_to(Point::new(x, 0.0));
                        b.line_to(Point::new(x, bounds.height));
                        x += spacing;
                    }
                    let mut y = 0.0;
                    while y <= bounds.height {
                        b.move_to(Point::new(0.0, y));
                        b.line_to(Point::new(bounds.width, y));
                        y += spacing;
                    }
                });
                frame.stroke(&lines, Stroke::default().with_color(pattern.color).with_width(pattern.size));
            } else {
                let marks = marks(pattern.kind, bounds, pattern.spacing, pattern.size, pattern.seed);
                for (shade, factor) in SHADES.iter().enumerate() {
                    let path = canvas::Path::new(|b| {
                        for mark in marks.iter().filter(|m| m.shade == shade) { b.circle(mark.at, mark.radius); }
                    });
                    frame.fill(&path, pattern.color.scale_alpha(*factor));
                }
            }
        }
    }
}

impl<M> canvas::Program<M> for Art {
    type State = ();

    fn draw(&self, _: &(), renderer: &Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<Geometry> {
        if self.slot.drawn.get() != Some(self.key) {
            self.slot.cache.clear();
            self.slot.drawn.set(Some(self.key));
        }
        vec![self.slot.cache.draw(renderer, bounds.size(), |frame| self.paint(frame))]
    }
}

fn fill<'a, M: 'a>(background: Background) -> Element<'a, M> {
    container(space()).width(Fill).height(Fill).style(move |_| container::Style { background: Some(background), ..container::Style::default() }).into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The root of a window: draws everything for `attach = window`, only `color.ground` for `attach = tile`.
    Root,
    /// A detached tab window: it is one tile, so it draws the full ground whatever `attach` says.
    Detached,
    /// A pane body: draws everything for `attach = tile`, nothing for `attach = window`.
    Tile(u64),
}

fn linear(spec: &GroundSpec, t: &TokenSet) -> Option<Background> {
    let gradient = spec.gradient.as_ref()?;
    let mut linear = iced::gradient::Linear::new(Degrees(gradient.angle));
    for (paint, offset) in &gradient.stops { linear = linear.add_stop(*offset, t.paint(*paint)); }
    Some(Background::Gradient(iced::Gradient::Linear(linear)))
}

fn layers<'a, M: 'a>(app: &'a App, mode: Mode) -> Option<Element<'a, M>> {
    let t = tokens();
    let spec = t.active_ground()?;
    let state = app.ground();
    let fix = state.fix();
    let ground = fill(Background::Color(t.color(ColorRole::Ground)));
    if fix == Fix::Plain {
        return (!matches!(mode, Mode::Tile(_))).then_some(ground);
    }
    let (id, base) = match (mode, spec.attach) {
        (Mode::Root, GroundAttach::Tile) => return Some(ground),
        (Mode::Detached, _) => (u64::MAX - 1, true),
        (Mode::Tile(_), GroundAttach::Window) => return None,
        (Mode::Root, GroundAttach::Window) => (u64::MAX, true),
        (Mode::Tile(id), GroundAttach::Tile) => (id, false),
    };
    let mut parts: Vec<Element<'a, M>> = Vec::new();
    if base { parts.push(ground); }
    if let Some(background) = linear(spec, &t) { parts.push(fill(background)); }
    let image = state.image_for(spec).map(|image| ImageLayer { image: image.clone(), fit: spec.fit, align: spec.align, opacity: spec.opacity });
    let pattern = spec.pattern.as_ref().map(|p| PatternLayer { kind: p.kind, color: t.paint(p.color), spacing: p.spacing * t.space_scale, size: p.size, seed: p.seed });
    if image.is_some() || pattern.is_some() {
        let art = Art { slot: state.slot(id), key: (generation(), state.serial), image, pattern };
        parts.push(canvas_widget(art).width(Fill).height(Fill).into());
    }
    let tint = match fix {
        Fix::Tint(color) => Some(color),
        _ => spec.tint.map(|p| t.paint(p)),
    };
    if let Some(tint) = tint { parts.push(fill(Background::Color(tint))); }
    Some(stack(parts).width(Fill).height(Fill).into())
}

/// Wraps `content` with the active ground layers (color.ground, gradient, image, pattern, tint), drawn for
/// `attach = window`. With `attach = tile` only `color.ground` is drawn here and each pane body draws the rest.
/// Returns `content` unchanged when there is no active ground.
pub fn layer<'a, M: 'a>(app: &'a App, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let content = content.into();
    match layers(app, Mode::Root) {
        Some(ground) => stack![ground, content].width(Fill).height(Fill).into(),
        None => content,
    }
}

/// Wraps a detached tab window (one tile) with the full ground, whatever `attach` is.
pub fn detached<'a, M: 'a>(app: &'a App, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let content = content.into();
    match layers(app, Mode::Detached) {
        Some(ground) => stack![ground, content].width(Fill).height(Fill).into(),
        None => content,
    }
}

/// Wraps one pane body with the ground for `attach = tile`; unchanged for `attach = window` or no ground.
pub fn tile<'a, M: 'a>(app: &'a App, pane: impl Hash, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let content = content.into();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pane.hash(&mut hasher);
    match layers(app, Mode::Tile(hasher.finish())) {
        Some(ground) => stack![ground, content].width(Fill).height(Fill).into(),
        None => content,
    }
}

/// Whether [`layer`] wraps its content right now.
pub fn active(app: &App) -> bool { layers::<Message>(app, Mode::Root).is_some() }

#[cfg(test)]
mod tests;
