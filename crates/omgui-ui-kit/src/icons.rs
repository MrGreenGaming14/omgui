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
        const SVGS: &[&[u8]] = &[$(include_bytes!(concat!("../../omgui/icons/", icons!(@asset $file $(=> $fallback)?), ".svg"))),+];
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
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn set_icon(spec: IconSpec) {
        let mut t = (*crate::theme::tokens()).clone();
        t.icon = spec;
        crate::theme::set_active(t);
    }

    fn temp_dir() -> PathBuf {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "omgui-icons-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn no_icon_keys_keep_builtin_bytes() {
        set_icon(IconSpec { stroke: None, scale: 1.0, dir: None });
        for (i, name) in Icon::NAMES.iter().enumerate() {
            assert_eq!(icon_bytes(&crate::theme::tokens().icon, i).as_ref(), SVGS[i], "{name}");
        }
    }

    #[test]
    fn stroke_rewrites_only_stroke_width_two() {
        set_icon(IconSpec { stroke: Some(1.5), scale: 1.0, dir: None });
        for (i, name) in Icon::NAMES.iter().enumerate() {
            let bytes = icon_bytes(&crate::theme::tokens().icon, i);
            assert_eq!(bytes.as_ref(), rewrite_stroke(SVGS[i], 1.5), "{name}");
            assert!(
                bytes.as_ref().windows(b"stroke-width=\"1.5\"".len()).any(|w| w == b"stroke-width=\"1.5\""),
                "{name}: stroke width not rewritten"
            );
        }
        // Explicit 2.0 equals the default: byte-identical.
        set_icon(IconSpec { stroke: Some(2.0), scale: 1.0, dir: None });
        for (i, name) in Icon::NAMES.iter().enumerate() {
            assert_eq!(icon_bytes(&crate::theme::tokens().icon, i).as_ref(), SVGS[i], "{name}");
        }
        assert_eq!(
            rewrite_stroke(b"<svg stroke-width=\"2\"><g stroke-width=\"2\"/></svg>", 1.25).as_slice(),
            b"<svg stroke-width=\"1.25\"><g stroke-width=\"1.25\"/></svg>"
        );
        assert_eq!(rewrite_stroke(b"<svg stroke-width=\"4\"/>", 1.0).as_slice(), b"<svg stroke-width=\"4\"/>");
    }

    #[test]
    fn custom_dir_loads_files_and_falls_back_to_lucide() {
        let dir = temp_dir();
        fs::write(
            dir.join("check.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" stroke-width=\"2\"><path d=\"M0 0h24v24H0z\"/></svg>",
        )
        .unwrap();
        fs::write(dir.join("bogus.svg"), "<svg/>").unwrap();
        fs::write(dir.join("README.txt"), "not an icon").unwrap();
        set_icon(IconSpec { stroke: None, scale: 1.0, dir: Some(dir.clone()) });

        let custom = fs::read(dir.join("check.svg")).unwrap();
        assert_eq!(
            icon_bytes(&crate::theme::tokens().icon, Icon::Check as usize).as_ref(),
            custom.as_slice()
        );
        // Missing files fall back to the built-ins.
        assert_eq!(
            icon_bytes(&crate::theme::tokens().icon, Icon::Bot as usize).as_ref(),
            SVGS[Icon::Bot as usize]
        );
        assert_eq!(
            icon_bytes(&crate::theme::tokens().icon, Icon::X as usize).as_ref(),
            SVGS[Icon::X as usize]
        );

        // Unknown names produce one notice, drained on read.
        assert_eq!(
            icon_notices(),
            vec![format!("Icon set \"custom\" in {}: unknown icon file(s) ignored: bogus", dir.display())]
        );
        assert!(icon_notices().is_empty(), "notices are drained");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn custom_chat_does_not_replace_the_model_picker_glyph() {
        let dir = temp_dir();
        let spec = IconSpec { dir: Some(dir.clone()), ..IconSpec::default() };
        assert_eq!(icon_bytes(&spec, Icon::Chat as usize), icon_bytes(&spec, Icon::Sparkles as usize));
        fs::write(dir.join("sparkles.svg"), "<svg/>").unwrap();
        let sparkles = icon_bytes(&spec, Icon::Sparkles as usize);
        let fallback = icon_bytes(&spec, Icon::Chat as usize);
        let custom_chat = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0h12v8H4l-4 4z\"/></svg>";
        fs::write(dir.join("chat.svg"), custom_chat).unwrap();
        assert_eq!(fallback, sparkles);
        assert_eq!(icon_bytes(&spec, Icon::Chat as usize).as_ref(), custom_chat);
        assert_eq!(icon_bytes(&spec, Icon::Sparkles as usize), sparkles);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scale_multiplies_icon_sizes() {
        set_icon(IconSpec { stroke: None, scale: 1.5, dir: None });
        assert_eq!(scaled(16.0), 24.0);
        assert_eq!(scaled(1.0), 1.5);
        set_icon(IconSpec { stroke: Some(2.0), scale: 0.5, dir: None });
        assert_eq!(scaled(20.0), 10.0);
        assert_eq!(scaled(0.0), 0.0);
    }
}
