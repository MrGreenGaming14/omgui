use crate::style::Tone;
use crate::theme::{ColorRole, IconSpec, TextRole, for_theme};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, Widget};
use iced::advanced::{renderer, svg as render_svg};
use iced::widget::svg::{self, Handle, Svg};
use iced::{Color, ContentFit, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};
use std::borrow::Cow;
use std::cell::RefCell;

macro_rules! icons {
    ($($name:ident = $file:literal $(=> $fallback:literal)?),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon { $($name),+ }
        const SVGS: &[&[u8]] = &[$(include_bytes!(concat!("../icons/", icons!(@asset $file $(=> $fallback)?), ".svg"))),+];
        const FALLBACKS: &[Option<&str>] = &[$(icons!(@fallback $file $(=> $fallback)?)),+];
        impl Icon {
            pub const NAMES: &'static [&'static str] = &[$($file),+];
            pub fn parse(name: &str) -> Option<Self> {
                match name {
                    $($file => Some(Icon::$name),)+
                    _ => None,
                }
            }
        }
    };
    (@asset $file:literal => $fallback:literal) => { $fallback };
    (@asset $file:literal) => { $file };
    (@fallback $file:literal => $fallback:literal) => { Some($fallback) };
    (@fallback $file:literal) => { None };
}

icons! {
    ArrowUp = "arrow-up", Bot = "bot", Brain = "brain", Check = "check", ChevronDown = "chevron-down",
    ChevronLeft = "chevron-left", ChevronRight = "chevron-right", ChevronUp = "chevron-up", CircleDot = "circle-dot",
    Cpu = "cpu", ExternalLink = "external-link", FileText = "file-text", Files = "files", Folder = "folder",
    Gauge = "gauge", GitCompare = "git-compare", GitFork = "git-fork", Globe = "globe", Image = "image",
    LoaderCircle = "loader-circle", Maximize = "maximize-2", Mic = "mic", MicOff = "mic-off", Minimize = "minimize-2", Monitor = "monitor",
    Paperclip = "paperclip", PanelRight = "panel-right", PanelRightClose = "panel-right-close",
    Pin = "pin", Plus = "plus", Search = "search", Settings = "settings-2", Shield = "shield",
    SlidersHorizontal = "sliders-horizontal", Sparkles = "sparkles", Square = "square", Terminal = "terminal",
    TriangleAlert = "triangle-alert", Wrench = "wrench", X = "x",
    Play = "play", Zap = "zap", Eye = "eye", GripVertical = "grip-vertical",
    CircleCheck = "circle-check", CircleX = "circle-x", CircleSlash = "circle-slash", CircleDashed = "circle-dashed",
    Clock = "clock", Timer = "timer", RefreshCw = "refresh-cw", RotateCcw = "rotate-ccw",
    GitBranch = "git-branch", GitPullRequest = "git-pull-request", GitCommit = "git-commit-horizontal",
    Circle = "circle", House = "house", ArrowLeft = "arrow-left", Ellipsis = "ellipsis", FileCode = "file-code",
    Pencil = "pencil", Chat = "chat" => "sparkles",
    Panels = "panels", Layout = "layout",
}

/// Icon handles for one theme generation. Rebuilt only when `generation()`
/// changes (i.e. on a theme load), so byte work happens once per theme.
struct IconCache {
    generation: u64,
    handles: std::sync::Arc<[Handle]>,
    /// One notice for unknown files in a custom icon folder.
    notices: Vec<String>,
}

thread_local! {
    static ICON_CACHE: RefCell<Option<IconCache>> = const { RefCell::new(None) };
}

/// Rewrites every `stroke-width="2"` in `svg` to `stroke-width="<width>"`.
/// The built-in Lucide icons set this on the root element (and no other
/// stroke width appears), so this is exact for them; a custom file keeps any
/// other stroke width it declares.
fn rewrite_stroke(svg: &[u8], width: f32) -> Vec<u8> {
    let needle = b"stroke-width=\"2\"";
    let replacement = format!("stroke-width=\"{}\"", width);
    let mut out = Vec::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(pos) = rest.windows(needle.len()).position(|w| w == needle) {
        out.extend_from_slice(&rest[..pos]);
        out.extend_from_slice(replacement.as_bytes());
        rest = &rest[pos + needle.len()..];
    }
    out.extend_from_slice(rest);
    out
}

/// The bytes behind icon `i` under `spec`: `<dir>/<name>.svg` when the custom
/// set has that file, otherwise the built-in Lucide SVG, with `stroke` applied.
fn icon_bytes(spec: &IconSpec, i: usize) -> Cow<'static, [u8]> {
    let name = Icon::NAMES[i];
    let custom = spec.dir.as_ref().and_then(|dir| {
        let read = |name| std::fs::read(dir.join(format!("{name}.svg"))).ok();
        read(name).or_else(|| FALLBACKS[i].and_then(read))
    });
    let mut bytes = custom.map_or(Cow::Borrowed(SVGS[i]), Cow::Owned);
    if let Some(stroke) = spec.stroke {
        if stroke != 2.0 {
            bytes = Cow::Owned(rewrite_stroke(&bytes, stroke));
        }
    }
    bytes
}

fn build_handles() -> (std::sync::Arc<[Handle]>, Vec<String>) {
    let spec = crate::theme::tokens().icon.clone();
    let handles: Vec<Handle> = (0..SVGS.len()).map(|i| Handle::from_memory(icon_bytes(&spec, i))).collect();

    let mut notices = Vec::new();
    if let Some(dir) = &spec.dir {
        let mut unknown: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("svg") {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        if !Icon::NAMES.contains(&stem) {
                            unknown.push(stem.to_owned());
                        }
                    }
                }
            }
        }
        if !unknown.is_empty() {
            unknown.sort();
            notices.push(format!(
                "Icon set \"custom\" in {}: unknown icon file(s) ignored: {}",
                dir.display(),
                unknown.join(", ")
            ));
        }
    }
    (std::sync::Arc::from(handles), notices)
}

pub(crate) fn handles() -> std::sync::Arc<[Handle]> {
    let current = crate::theme::generation();
    ICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.as_ref().map_or(true, |c| c.generation != current) {
            let (handles, notices) = build_handles();
            *cache = Some(IconCache { generation: current, handles, notices });
        }
        cache.as_ref().unwrap().handles.clone()
    })
}

/// Notices produced by the last icon rebuild (unknown files in a custom icon
/// folder). Calling this drains them, so the shell can surface each once.
pub fn icon_notices() -> Vec<String> {
    ICON_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.as_ref().is_none_or(|c| c.generation != crate::theme::generation()) {
            let (handles, notices) = build_handles();
            *cache = Some(IconCache { generation: crate::theme::generation(), handles, notices });
        }
        std::mem::take(&mut cache.as_mut().unwrap().notices)
    })
}

/// `size` × `icon.scale`. Exposed so call sites that pass literal sizes keep
/// working while the theme controls the multiplier.
pub(crate) fn scaled(size: f32) -> f32 { size * crate::theme::tokens().icon.scale }

pub fn tinted<'a>(icon: Icon, size: TextRole, tone: Tone) -> Svg<'a, Theme> {
    sized(icon, crate::theme::tokens().text(size)).style(crate::style::tint(tone))
}

pub fn icon<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> { sized(icon, size).style(crate::style::tint(Tone::Normal)) }

pub fn muted<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> {
    sized(icon, size).style(|theme: &Theme, _| {
        let t = for_theme(theme);
        svg::Style { color: Some(t.color(Tone::Normal.role()).scale_alpha(t.alpha(crate::theme::AlphaRole::Muted))) }
    })
}

pub fn colored<'a>(icon: Icon, size: f32, color: Color) -> Svg<'a, Theme> { sized(icon, size).style(move |_: &Theme, _| svg::Style { color: Some(color) }) }

/// `icon` at text role `size`, drawn in colour role `role` of the theme it renders under.
pub fn painted<'a>(icon: Icon, size: TextRole, role: ColorRole) -> Svg<'a, Theme> {
    sized(icon, crate::theme::tokens().text(size)).style(move |theme: &Theme, _| svg::Style { color: Some(for_theme(theme).color(role)) })
}

fn sized<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> {
    let size = scaled(size);
    Svg::new(handles()[icon as usize].clone()).width(Length::Fixed(size)).height(Length::Fixed(size))
}

/// Symbolic icon using the enclosing widget's resolved foreground.
pub(crate) fn inherited<'a, M: 'a>(icon: Icon, role: TextRole) -> Element<'a, M> {
    Element::new(InheritedIcon {
        handle: handles()[icon as usize].clone(),
        size: scaled(crate::theme::tokens().text(role)),
    })
}

// Accessibility: decorative icon; the enclosing control provides the label.
struct InheritedIcon {
    handle: Handle,
    size: f32,
}

impl<M> Widget<M, Theme, Renderer> for InheritedIcon {
    fn size(&self) -> Size<Length> { Size::new(Length::Fixed(self.size), Length::Fixed(self.size)) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, self.size, self.size)
    }

    fn draw(&self, _: &Tree, renderer: &mut Renderer, _: &Theme, style: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle) {
        use render_svg::Renderer as _;
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else { return };
        let measured = renderer.measure_svg(&self.handle);
        if measured.width == 0 || measured.height == 0 { return; }
        let size = ContentFit::Contain.fit(Size::new(measured.width as f32, measured.height as f32), bounds.size());
        let centered = Point::new(bounds.center_x() - size.width / 2.0, bounds.center_y() - size.height / 2.0);
        renderer.draw_svg(render_svg::Svg {
            handle: self.handle.clone(),
            color: Some(style.text_color),
            rotation: iced::Radians(0.0),
            opacity: 1.0,
        }, Rectangle::new(centered, size), clip);
    }
}

#[cfg(test)]
mod tests;
