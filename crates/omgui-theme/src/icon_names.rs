/// Defines the icon names common to both renderers and their optional asset aliases.
#[doc(hidden)]
#[macro_export]
macro_rules! theme_icons {
    ($define:ident) => {
        $define! {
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
    };
}

macro_rules! assets {
    ($($name:ident = $file:literal $(=> $fallback:literal)?),+ $(,)?) => {
        pub const ICONS: &[(&str, Option<&str>)] = &[$(($file, assets!(@fallback $($fallback)?))),+];
    };
    (@fallback $file:literal) => { Some($file) };
    (@fallback) => { None };
}

theme_icons!(assets);
