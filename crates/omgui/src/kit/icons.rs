use crate::kit::style::Tone;
use crate::kit::theme::{TextRole, for_theme};
use iced::widget::svg::{self, Handle, Svg};
use iced::{Color, Length, Theme};
use std::sync::LazyLock;

macro_rules! icons {
    ($($name:ident = $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon { $($name),+ }
        const SVGS: &[&[u8]] = &[$(include_bytes!(concat!("../../icons/", $file, ".svg"))),+];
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
}

static HANDLES: LazyLock<Vec<Handle>> = LazyLock::new(|| SVGS.iter().map(|svg| Handle::from_memory(*svg)).collect());

pub fn tinted<'a>(icon: Icon, size: TextRole, tone: Tone) -> Svg<'a, Theme> {
    sized(icon, crate::kit::theme::tokens().text(size)).style(crate::kit::style::tint(tone))
}

pub fn icon<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> { sized(icon, size).style(crate::kit::style::tint(Tone::Normal)) }

pub fn muted<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> {
    sized(icon, size).style(|theme: &Theme, _| {
        let t = for_theme(theme);
        svg::Style { color: Some(t.color(Tone::Normal.role()).scale_alpha(t.alpha(crate::kit::theme::AlphaRole::Muted))) }
    })
}

pub fn colored<'a>(icon: Icon, size: f32, color: Color) -> Svg<'a, Theme> { sized(icon, size).style(move |_: &Theme, _| svg::Style { color: Some(color) }) }

fn sized<'a>(icon: Icon, size: f32) -> Svg<'a, Theme> { Svg::new(HANDLES[icon as usize].clone()).width(Length::Fixed(size)).height(Length::Fixed(size)) }
