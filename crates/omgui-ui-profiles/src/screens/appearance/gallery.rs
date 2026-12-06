mod contrast;

use std::borrow::Cow;

use iced::widget::{column, container, operation, row, scrollable, text, text_editor};
use iced::{Element, Fill, Task};

use omgui_ui_core::app::{App, FeatureMsg, Message};
use omgui_ui_kit::icons::Icon;
use omgui_ui_kit::style::{self, ButtonKind as B, Surface, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as S, TextRole as T, sp, text_size, tokens, width};
use omgui_ui_kit::widgets::{self as w, Tab};

use super::StateAccess;

const FOCUS_FIELD: &str = "appearance.gallery.focus";
const SAMPLE_MESSAGE: &str = "The accessibility review is ready for a second look.";
const NARROW_WIDTH: f32 = 360.0;
const TABS: [(&str, Icon); 10] = [
    ("Conversation", Icon::Sparkles),
    ("Review notes", Icon::FileText),
    ("Project files", Icon::Files),
    ("Terminal output", Icon::Terminal),
    ("Design brief", Icon::FileText),
    ("Release checklist", Icon::Check),
    ("Accessibility", Icon::FileText),
    ("Test results", Icon::FileText),
    ("Build log", Icon::Terminal),
    ("Reference material", Icon::Files),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Session {
    #[default]
    Review,
    Release,
    BugTriage,
    Research,
    Archive,
    Transcripts,
    Keyboard,
    Experiments,
    Draft,
}

impl Session {
    const ALL: [Self; 9] = [
        Self::Review, Self::Release, Self::BugTriage, Self::Research, Self::Archive,
        Self::Transcripts, Self::Keyboard, Self::Experiments, Self::Draft,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Review => "Design review",
            Self::Release => "Release planning",
            Self::BugTriage => "Bug triage",
            Self::Research => "Theme research",
            Self::Archive => "Archived notes",
            Self::Transcripts => "Transcript examples",
            Self::Keyboard => "Keyboard review",
            Self::Experiments => "Layout experiments",
            Self::Draft => "Untitled sample",
        }
    }
}

impl std::fmt::Display for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.name()) }
}

pub(super) struct State {
    open: bool,
    narrow: bool,
    session: Session,
    created: bool,
    tab: &'static str,
    draft: text_editor::Content,
    sample: Option<Cow<'static, str>>,
    confirming: bool,
    field: Cow<'static, str>,
    enlarged: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            narrow: false,
            session: Session::default(),
            created: false,
            tab: TABS[0].0,
            draft: text_editor::Content::new(),
            sample: Some(SAMPLE_MESSAGE.into()),
            confirming: false,
            field: "Editable preview".into(),
            enlarged: false,
        }
    }
}

#[derive(Clone, Debug)]
enum Msg {
    Toggle,
    Narrow(bool),
    Session(Session),
    NewSession,
    Tab(&'static str),
    Compose(text_editor::Action),
    Send,
    AskDelete,
    CancelDelete,
    Delete,
    FocusField,
    Field(String),
    Enlarge(bool),
}

impl FeatureMsg for Msg {
    fn update(self, app: &mut App) -> Task<Message> { app.appearance_mut().gallery.update(self) }
}

impl State {
    fn can_send(&self) -> bool { self.draft.lines().any(|line| !line.text.trim().is_empty()) }

    fn sample_size(&self, role: T) -> f32 {
        text_size(role) * if self.enlarged { 2.0 } else { 1.0 }
    }

    fn split_layout(&self, available: f32) -> bool {
        !self.narrow && available >= 38.0 * self.sample_size(T::Label) + sp(S::M)
    }

    fn label<'a>(&self, value: impl text::IntoFragment<'a>, role: T, tone: Tone) -> text::Text<'a> {
        w::label(value, role, tone).size(self.sample_size(role))
    }

    fn sessions(&self) -> &'static [Session] {
        if self.created { &Session::ALL } else { &Session::ALL[..Session::ALL.len() - 1] }
    }

    fn update(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Toggle => {
                self.open = !self.open;
                self.confirming = false;
            }
            Msg::Narrow(narrow) => {
                self.narrow = narrow;
                self.confirming = false;
            }
            Msg::Session(session) => self.session = session,
            Msg::NewSession => {
                self.created = true;
                self.session = Session::Draft;
                self.tab = TABS[0].0;
            }
            Msg::Tab(tab) => self.tab = tab,
            Msg::Compose(action) => self.draft.perform(action),
            Msg::Send if self.can_send() => {
                self.sample = Some(self.draft.text().into());
                self.draft = text_editor::Content::new();
                self.confirming = false;
            }
            Msg::AskDelete if self.sample.is_some() => self.confirming = !self.confirming,
            Msg::CancelDelete => self.confirming = false,
            Msg::Delete if self.confirming => {
                self.sample = None;
                self.confirming = false;
            }
            Msg::FocusField => return operation::focus(FOCUS_FIELD),
            Msg::Field(field) => self.field = field.into(),
            Msg::Enlarge(enlarged) => self.enlarged = enlarged,
            Msg::Send | Msg::AskDelete | Msg::Delete => {}
        }
        Task::none()
    }
}

fn own(msg: Msg) -> Message { Message::from(msg) }

pub(super) fn view(app: &App) -> Element<'_, Message> {
    let s = &app.appearance().gallery;
    w::collapsible("Appearance gallery", s.open, own(Msg::Toggle), || {
        let width_button = |name, narrow| {
            let kind = if s.narrow == narrow { B::Primary } else { B::Secondary };
            w::text_button(name, kind, Some(own(Msg::Narrow(narrow))))
        };
        column![
            w::label("Try the current theme with sample data. Nothing here changes your settings or sessions.", T::Body, Tone::Muted),
            row![width_button("Narrow", true), width_button("Wide", false)].spacing(sp(S::S)).wrap(),
            w::check(s.enlarged, "Enlarge sample text (200%)", |on| own(Msg::Enlarge(on))),
            w::width_responsive(move |available| {
                let split = s.split_layout(available);
                let body = preview(s);
                let workspace: Element<'_, Message> = if split {
                    let nav_width = width(LayoutRole::NavWidth).min(available / 3.0);
                    row![sidebar(s, nav_width), body].spacing(sp(S::S)).width(Fill).into()
                } else {
                    let picker = w::pick(s.sessions(), Some(s.session), "Sample session", |session| own(Msg::Session(session)));
                    column![s.label("Sample sessions", T::Label, Tone::Muted), new_session(), picker, body].spacing(sp(S::S)).into()
                };
                let previews = container(column![workspace, w::section(None, "Control states", controls(s))].spacing(sp(S::M))).width(Fill);
                if s.narrow { previews.max_width(NARROW_WIDTH).into() } else { previews.into() }
            }),
            w::section(None, "Text contrast", contrast::view(&app.shell.theme)),
        ].spacing(sp(S::M)).into()
    })
}

fn new_session<'a>() -> Element<'a, Message> {
    w::new_session(Some("Sample only".into()), Some(own(Msg::NewSession)))
}

fn sidebar(s: &State, width: f32) -> Element<'_, Message> {
    let mut sessions = column![].spacing(sp(S::Xs));
    for &session in s.sessions() {
        let heading = match session {
            Session::Review => Some("RECENT"),
            Session::Research => Some("EARLIER"),
            _ => None,
        };
        if let Some(heading) = heading {
            sessions = sessions.push(container(s.label(heading, T::Caption, Tone::Muted)).padding(sp(S::Xs)));
        }
        let title = s.label(session.name(), T::Body, Tone::Normal);
        sessions = sessions.push(w::row_button(title, s.session == session, own(Msg::Session(session))));
    }
    let list = w::sidebar_list(scrollable(sessions).height(Fill));
    let list = container(list).height(13.0 * s.sample_size(T::Body));
    let body = column![s.label("Sample sessions", T::Heading, Tone::Normal), new_session(), list].spacing(sp(S::Xs));
    container(body).width(width).padding(style::surface_padding(Surface::Side, sp(S::S))).style(style::container(Surface::Side)).into()
}

fn preview(s: &State) -> Element<'_, Message> {
    let tabs = w::tile_tab_strip(TABS.into_iter().map(|(tab, icon)| Tab {
        label: tab,
        icon: Some(icon),
        active: s.tab == tab,
        on: own(Msg::Tab(tab)),
        id: None,
        trailing: None,
    }));
    let message = match &s.sample {
        Some(text) => s.label(text.as_ref(), T::Body, Tone::Normal),
        None => s.label("Sample deleted. Send another sample to restore the preview.", T::Body, Tone::Muted),
    };
    w::card(column![
        s.label(s.session.name(), T::Title, Tone::Normal),
        s.label("Sample tabs · Scroll horizontally for more", T::Caption, Tone::Muted),
        w::tab_scroll(tabs),
        s.label(s.tab, T::Heading, Tone::Normal),
        message,
        delete_sample(s),
        composer(s),
    ].spacing(sp(S::S))).width(Fill).into()
}

fn composer(s: &State) -> Element<'_, Message> {
    let body_size = s.sample_size(T::Body);
    let line_height = tokens().line_height;
    let padding = style::editor_bare_padding(sp(S::S));
    let editor = text_editor(&s.draft)
        .placeholder("Write a sample message…")
        .size(body_size)
        .font(tokens().font(T::Body))
        .line_height(text::LineHeight::Relative(line_height))
        .height(3.0 * body_size * line_height + padding.top + padding.bottom)
        .padding(padding)
        .style(style::editor_flat)
        .on_action(|action| own(Msg::Compose(action)));
    let send = w::text_button("Send sample", B::Accent, s.can_send().then(|| own(Msg::Send)));
    container(column![editor, send].spacing(sp(S::Xs)))
        .width(Fill)
        .padding(style::surface_padding(Surface::Raised, sp(S::S)))
        .style(style::container(Surface::Raised))
        .into()
}

fn delete_sample(s: &State) -> Element<'_, Message> {
    let ask = w::text_button("Delete sample…", B::Ghost, s.sample.is_some().then(|| own(Msg::AskDelete)));
    let dialog = s.confirming.then(|| {
        let buttons = row![
            w::text_button("Cancel", B::Ghost, Some(own(Msg::CancelDelete))),
            w::text_button("Delete sample", B::Danger, Some(own(Msg::Delete))),
        ].spacing(sp(S::S)).wrap();
        container(column![
            s.label("Delete this sample message?", T::Heading, Tone::Normal),
            s.label("This only removes the message shown in this gallery.", T::Body, Tone::Muted),
            buttons,
        ].spacing(sp(S::S)))
            .width(width(LayoutRole::PopupWidth).min(400.0))
            .padding(style::surface_padding(Surface::Popup, sp(S::M)))
            .style(style::container(Surface::Popup))
            .into()
    });
    w::popover(ask, dialog).own_width().on_dismiss(own(Msg::CancelDelete)).into()
}

fn controls(s: &State) -> Element<'_, Message> {
    let field = w::field("Sample field", &s.field, |text| own(Msg::Field(text))).size(s.sample_size(T::Body)).id(FOCUS_FIELD);
    w::card(column![
        field,
        row![
            w::text_button("Focus sample field", B::Secondary, Some(own(Msg::FocusField))),
            w::text_button("Disabled action", B::Primary, None),
        ].spacing(sp(S::S)).wrap(),
    ].spacing(sp(S::S))).width(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_stacks_when_enlarged_text_needs_more_room() {
        let mut s = State::default();
        let wide_enough_at_regular_size = 50.0 * text_size(T::Label) + sp(S::M);
        assert!(s.split_layout(wide_enough_at_regular_size));
        let _ = s.update(Msg::Enlarge(true));
        assert!(!s.split_layout(wide_enough_at_regular_size));
        assert!(s.split_layout(wide_enough_at_regular_size * 2.0));
        let _ = s.update(Msg::Narrow(true));
        assert!(!s.split_layout(wide_enough_at_regular_size * 2.0));
    }

    #[test]
    fn destructive_preview_requires_current_confirmation() {
        let mut s = State::default();
        let _ = s.update(Msg::Toggle);
        let _ = s.update(Msg::AskDelete);
        let _ = s.update(Msg::CancelDelete);
        let _ = s.update(Msg::Delete);
        assert_eq!(s.sample.as_deref(), Some(SAMPLE_MESSAGE));

        let _ = s.update(Msg::AskDelete);
        let _ = s.update(Msg::Toggle);
        let _ = s.update(Msg::Toggle);
        let _ = s.update(Msg::Delete);
        assert_eq!(s.sample.as_deref(), Some(SAMPLE_MESSAGE));

        let _ = s.update(Msg::AskDelete);
        let _ = s.update(Msg::Delete);
        assert!(s.sample.is_none());
        assert!(!s.confirming);
    }

    #[test]
    fn sample_composer_ignores_whitespace_and_can_replace_deleted_message() {
        let mut s = State::default();
        let _ = s.update(Msg::AskDelete);
        let _ = s.update(Msg::Delete);
        s.draft = text_editor::Content::with_text(" \n\t");
        let _ = s.update(Msg::Send);
        assert!(s.sample.is_none());
        assert!(!s.draft.is_empty());

        s.draft = text_editor::Content::with_text("First line\nSecond line");
        let _ = s.update(Msg::Send);
        assert_eq!(s.sample.as_deref(), Some("First line\nSecond line"));
        assert!(s.draft.is_empty());
    }

    #[test]
    fn a_sample_session_survives_switching_the_layout_and_selection() {
        let mut s = State::default();
        assert!(!s.sessions().contains(&Session::Draft));
        let _ = s.update(Msg::NewSession);
        assert_eq!(s.session, Session::Draft);
        let _ = s.update(Msg::Session(Session::Review));
        let _ = s.update(Msg::Narrow(true));
        assert_eq!(s.session, Session::Review);
        assert!(s.sessions().contains(&Session::Draft));
    }
}
