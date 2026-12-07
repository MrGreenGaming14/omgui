use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole, LineRole, Variant, syntax_color, tokens};
use iced::theme::{self, Mode};
use iced::widget::{self as w, button, checkbox, container, markdown as md, overlay::menu, pick_list, rule, scrollable, svg, table, text};
use iced::{Element, Fill};

// Native compound widgets construct their own children with catalog defaults. Scope
// those defaults to omgui without replacing iced's controls or event handling.
pub(crate) struct NativeTheme;
pub(crate) type NativeElement<'a, M> = Element<'a, M, NativeTheme>;

impl NativeTheme {
    pub(crate) fn wrap<'a, M: 'a>(content: impl Into<NativeElement<'a, M>>) -> Element<'a, M> {
        w::themer(None::<Self>, content).into()
    }
}

impl theme::Base for NativeTheme {
    fn default(_: Mode) -> Self { Self }
    fn mode(&self) -> Mode { if tokens().variant == Variant::Dark { Mode::Dark } else { Mode::Light } }
    fn base(&self) -> theme::Style {
        let t = tokens();
        theme::Style { background_color: t.color(ColorRole::Ground), text_color: t.color(ColorRole::Text) }
    }
    fn palette(&self) -> Option<theme::Palette> { Some(tokens().palette()) }
    fn name(&self) -> &str { "omgui native widgets" }
}

impl pick_list::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> <Self as pick_list::Catalog>::Class<'a> {}
    fn style(&self, _: &(), status: pick_list::Status) -> pick_list::Style { style::pick_field(&tokens(), status) }
}

impl menu::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> <Self as menu::Catalog>::Class<'a> {}
    fn style(&self, _: &()) -> menu::Style { style::pick_menu(&tokens()) }
}

impl scrollable::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> Self::Class<'a> {}
    fn style(&self, _: &(), status: scrollable::Status) -> scrollable::Style { style::scrollbar_for(&tokens(), status) }
}

impl container::Catalog for NativeTheme {
    type Class<'a> = Option<Surface>;
    fn default<'a>() -> Self::Class<'a> { None }
    fn style(&self, surface: &Option<Surface>) -> container::Style { surface.map_or_else(container::Style::default, |s| style::surface(&tokens(), s)) }
}

impl text::Catalog for NativeTheme {
    type Class<'a> = Option<Tone>;
    fn default<'a>() -> Self::Class<'a> { None }
    fn style(&self, tone: &Option<Tone>) -> text::Style { text::Style { color: tone.map(|t| tokens().color(t.role())) } }
}

impl rule::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> Self::Class<'a> {}
    fn style(&self, _: &()) -> rule::Style { style::rule_for(&tokens()) }
}

impl checkbox::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> Self::Class<'a> {}
    fn style(&self, _: &(), status: checkbox::Status) -> checkbox::Style {
        // Markdown task marks are content, not disabled inputs.
        let status = match status {
            checkbox::Status::Disabled { is_checked } => checkbox::Status::Active { is_checked },
            status => status,
        };
        style::check_for(&tokens(), status)
    }
}

impl table::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> Self::Class<'a> {}
    fn style(&self, _: &()) -> table::Style {
        let line = tokens().color(ColorRole::Line).into();
        table::Style { separator_x: line, separator_y: line }
    }
}

impl md::Catalog for NativeTheme {
    fn code_block<'a>() -> <Self as container::Catalog>::Class<'a> { Some(Surface::Well) }
}

impl button::Catalog for NativeTheme {
    type Class<'a> = ButtonKind;
    fn default<'a>() -> Self::Class<'a> { ButtonKind::Ghost }
    fn style(&self, kind: &ButtonKind, status: button::Status) -> button::Style { style::button_for(&tokens(), *kind, status) }
}

impl svg::Catalog for NativeTheme {
    type Class<'a> = ();
    fn default<'a>() -> Self::Class<'a> {}
    fn style(&self, _: &(), _: svg::Status) -> svg::Style { svg::Style { color: None } }
}

pub(crate) fn markdown_view(items: &[md::Item], settings: md::Settings) -> Element<'_, md::Uri> {
    NativeTheme::wrap(md::view_with(items, settings, &Markdown))
}

struct Markdown;

impl<'a> md::Viewer<'a, md::Uri, NativeTheme> for Markdown {
    fn on_link_click(url: md::Uri) -> md::Uri { url }

    fn code_block(&self, settings: md::Settings, _: Option<&str>, _: &str, lines: &[md::Text]) -> NativeElement<'a, md::Uri> {
        let t = tokens();
        let mono = settings.style.code_block_font;
        let lines = w::column(lines.iter().map(|line| {
            let spans: Vec<_> = line.spans(settings.style).iter().cloned().map(|mut s| {
                let mut font = s.font.unwrap_or(mono);
                font.family = mono.family;
                s.font = Some(font);
                s.color = s.color.map(|c| syntax_color(c, &t));
                s
            }).collect();
            w::rich_text(spans).font(mono).size(settings.code_size).line_height(t.line(LineRole::Code)).on_link_click(Self::on_link_click).into()
        }));
        let bar = scrollable::Scrollbar::new().width(settings.code_size / 2).scroller_width(settings.code_size / 2);
        let scroll = w::scrollable(w::container(lines).padding(settings.code_size)).direction(scrollable::Direction::Horizontal(bar));
        w::container(scroll).width(Fill).padding(style::surface_padding(Surface::Well, settings.code_size / 4)).class(Some(Surface::Well)).into()
    }
}
