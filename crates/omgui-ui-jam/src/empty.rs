use iced::widget::{Space, column, container, rich_text, row, scrollable, span};
use iced::{Alignment, Element, Fill, Task};
use omgui_ui_core::{app::{App, Message}, shell};
use omgui_ui_kit::{style::{self, ButtonKind, Surface, Tone}, theme::{ColorRole as C, SpaceRole as S, TextRole as T, sp, text_size, tokens}, widgets as w};
use omgui_ui_session::{hooks, sessions::StateAccess as _};

use super::StateAccess as _;

pub(super) fn notice(text: &str) -> Element<'_, Message> {
    container(w::label(text, T::Body, Tone::Muted)).padding(sp(S::M)).into()
}

pub(super) fn no_jam(app: &App) -> Element<'_, Message> {
    let t = tokens();
    let muted = t.color(C::Text2);
    let mono = t.font(T::Mono);
    let heading = w::label("No jam in this session", T::Heading, Tone::Normal)
        .font(iced::Font { weight: iced::font::Weight::Semibold, ..t.font(T::Heading) });
    let body = rich_text::<(), _, _, _>([
        span("Send ").color(muted), span("jammin").font(mono).color(muted),
        span(" in the chat. The lead session, every agent it delegates to, and you will share a board. Add a graph name, as in ").color(muted),
        span("jammin soc_bringup").font(mono).color(muted), span(", to run a workflow too, or open a saved jam below.").color(muted),
    ]).size(text_size(T::Body)).font(t.font(T::Body));
    let mut page = column![heading, body,
        w::text_button("Put “jammin” in the composer", ButtonKind::Secondary, Some(Message::from(super::Msg::PrimeComposer)))]
        .spacing(sp(S::M));
    let session = app.sessions().active.as_ref().map(|id| id.as_str());
    match app.jam().available.as_ref().filter(|(listed, _)| Some(listed.as_str()) == session).map(|(_, configs)| configs) {
        Some(Ok(configs)) if !configs.is_empty() => {
            page = page.push(w::label("Saved jams", T::Caption, Tone::Faint));
            let rows = column(configs.iter().map(|config| {
                let location = if config.global { "global" } else { "project" };
                let title = row![w::label(config.name.as_str(), T::Mono, Tone::Normal), Space::new().width(Fill), w::label(location, T::Caption, Tone::Faint)]
                    .spacing(sp(S::S)).align_y(Alignment::Center);
                let description = (!config.description.is_empty()).then(|| w::label(config.description.as_str(), T::Caption, Tone::Muted));
                let open = w::text_button("Open", ButtonKind::Accent, Some(Message::from(super::Msg::OpenConfig(config.name.clone()))));
                w::card(row![column![title, description].spacing(sp(S::Xs)).width(Fill), open].spacing(sp(S::M)).align_y(Alignment::Center)).width(Fill).into()
            })).spacing(sp(S::S));
            page = page.push(rows).push(w::label("Open shows the graph without running it: arrange its nodes, describe them, then press Run.", T::Caption, Tone::Muted));
        }
        Some(Ok(_)) => page = page.push(w::label("No saved jams yet. Save a graph from a jam's config list to reuse it here.", T::Caption, Tone::Muted)),
        Some(Err(error)) => page = page.push(w::label(error.as_str(), T::Caption, Tone::Danger)),
        None => {}
    }
    container(scrollable(container(page.max_width(sp(S::Xl) * 16.0 + sp(S::M) * 2.0)).padding(sp(S::Xl) + sp(S::S))).style(style::scrollbar))
        .width(Fill).height(Fill).style(style::container(Surface::Ground)).into()
}

pub(super) fn no_graph() -> Element<'static, Message> {
    container(column![w::label("No graph runs", T::Heading, Tone::Normal),
        w::label("Choose a saved jam config above, or select Blank to start a graph.", T::Body, Tone::Muted)]
        .spacing(sp(S::S))).padding(sp(S::Xl)).into()
}

pub(super) fn prime(app: &mut App) -> Task<Message> {
    let key = app.sessions().active.clone();
    let draft = (hooks::chat(app).draft_text)(app, key.as_ref());
    let insert = if draft.is_empty() || draft.ends_with(char::is_whitespace) { "jammin" } else { " jammin" };
    Task::batch([shell::open_tab(app, "chat"), (hooks::chat(app).script_insert)(app, &key, insert)])
}
