use omgui_ui_session::sessions::StateAccess as _;
use std::path::{Path, PathBuf};

use iced::widget::{column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill, Length, Task};
use omgui_bus::SessionId;
use omgui_contracts::harness::Prompt;
use omgui_harness::native::{self, NativeSession};
use omgui_util::time::ago;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::style::{self, ButtonKind, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole, TextRole, sp, tokens, width};
use omgui_ui_kit::widgets::{badge, card, label, section_header, text_button};
use omgui_ui_core::services::Harnesses;
use omgui_ui_session::sessions::{self as session, Session};
use omgui_ui_session::sessions::transfer::Msg;

const LISTED: usize = 200;

fn own(msg: Msg) -> Message { Message::from(session::Msg::Transfer(msg)) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.import", "Import native session…", "Session", |app, _| show(app)).slash("import", "Import a native session"),
    Command::new("sessions.export", "Export session as native file", "Session", |app, _| export(app, false, None)).shown(omgui_ui_session::sessions::has_active),
    Command::new("sessions.export.native", "", "", export_slash).slash_only().slash("export", "Export the session the way omp does; other harnesses write a native session file"),
    Command::new("sessions.export-xml", "Export session as XML (debug)", "Session", |app, _| export(app, true, None)).shown(omgui_ui_session::sessions::has_active).slash("export-xml", "Export the session as XML for debugging"),
    Command::new("sessions.export-html", "Export session as HTML", "Session", |app, _| export_html(app)).shown(|app| app.sessions().active().and_then(Session::harness_id).is_some_and(|h| app.services.harnesses.has(h, omgui_contracts::harness::Feature::SessionExtras))).slash("export-html", "Export the session as HTML"),
];

fn show(app: &mut App) -> Task<Message> {
    app.sessions_mut().transfer.found = native::discover(&app.services.home);
    app.sessions_mut().transfer.status = None;
    omgui_ui_core::shell::show_screen(app, "sessions")
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let (sessions, services) = app.state_with_services::<super::State>();
    let state = &mut sessions.transfer;
    match msg {
        Msg::Path(path) => state.path = path,
        Msg::ExportPath(path) => state.export_path = path,
        Msg::Refresh => state.found = native::discover(&services.home),
        Msg::Close => return omgui_ui_core::shell::close_screen(app, "sessions"),
        Msg::ImportPath => {
            let path = PathBuf::from(state.path.trim());
            return import(app, &path);
        }
        Msg::Import(path) => return import(app, &path),
        Msg::Export { xml } => {
            let path = Some(state.export_path.trim()).filter(|path| !path.is_empty()).map(PathBuf::from);
            return export(app, xml, path);
        }
    }
    Task::none()
}

fn import(app: &mut App, path: &Path) -> Task<Message> {
    let s = &app.services;
    let result = native::harness_of(path)
        .ok_or_else(|| format!("{} isn't a session file of a known harness", path.display()))
        .and_then(|harness| s.harnesses.adapter(harness).filter(|a| a.capabilities().import).ok_or_else(|| format!("This app can't import {harness} sessions")))
        .and_then(|adapter| {
            let id = super::new_session_id();
            s.library.import(adapter.as_ref(), path, &id, &s.node.key).map(|_| id).map_err(|error| error.to_string())
        });
    match result {
        Ok(id) => {
            app.sessions_mut().transfer.status = Some(format!("Imported {}", path.display()));
            super::open(app, SessionId::from(id))
        }
        Err(error) => {
            app.sessions_mut().transfer.status = Some(format!("Can't import: {error}"));
            app.notify(format!("Can't import: {error}"));
            Task::none()
        }
    }
}

/// omp advertises `/export` and runs it from prompt text; the app's own export stays the fallback.
fn export_slash(app: &mut App, arg: &str) -> Task<Message> {
    let id = app.sessions().active.clone();
    let native = id.as_ref().and_then(|id| app.sessions().get(id.as_str()))
        .is_some_and(|session| omgui_ui_session::sessions::harness_commands(&session.dom).iter().any(|(name, _)| name == "export"));
    match id.filter(|_| native) {
        Some(id) => {
            let text = if arg.is_empty() { "/export".to_owned() } else { format!("/export {arg}") };
            super::send(app, id, Prompt { text, ..Prompt::default() })
        }
        None => export(app, false, None),
    }
}

fn export(app: &mut App, xml: bool, path: Option<PathBuf>) -> Task<Message> {
    let Some(session) = app.sessions().active() else {
        app.notify("Open a session to export it");
        return Task::none();
    };
    let (id, harness) = (app.sessions().active.as_ref().map(ToString::to_string).unwrap_or_default(), session.harness_id().unwrap_or_default().to_owned());
    let extension = if xml { "xml" } else if harness == native::OPENCODE { "json" } else { "jsonl" };
    let s = &app.services;
    let path = path.unwrap_or_else(|| s.dirs.data.join("exports").join(format!("{id}.{extension}")));
    let result = path.parent().map_or(Ok(()), |dir| std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))).and_then(|()| {
        if xml {
            return s.library.export_xml(&id, &path).map_err(|error| error.to_string());
        }
        let adapter = s.harnesses.adapter(&harness).filter(|a| a.capabilities().export).ok_or_else(|| format!("{} sessions can't be exported", s.harnesses.label(&harness)))?;
        s.library.export(adapter.as_ref(), &id, &path).map_err(|error| error.to_string())
    });
    let status = match result {
        Ok(()) => format!("Exported to {}", path.display()),
        Err(error) => format!("Can't export: {error}"),
    };
    app.sessions_mut().transfer.status = Some(status.clone());
    app.notify(status);
    Task::none()
}

fn export_html(app: &mut App) -> Task<Message> {
    let Some(session) = app.sessions().active() else {
        app.notify("Open a session to export it");
        return Task::none();
    };
    let Some(running) = session.harness.clone() else {
        app.notify("HTML export needs the session running");
        return Task::none();
    };
    let id = app.sessions().active.as_ref().map(ToString::to_string).unwrap_or_default();
    let path = app.services.dirs.data.join("exports").join(format!("{id}.html"));
    let output = Some(path.to_string_lossy().into_owned());
    Task::perform(
        async move { running.export_html(output).await.map(|p| format!("Exported HTML to {p}")).map_err(|e| format!("Can't export HTML: {}", e.msg)) },
        |result| Message::from(super::Msg::Notify(result)),
    )
}

pub fn view_screen(app: &App) -> Element<'_, Message> {
    let state = &app.sessions().transfer;
    let now = omgui_util::time::now_ms();
    let heading = |s| label(s, TextRole::Heading, Tone::Normal);
    let hint = |s: String| label(s, TextRole::Caption, Tone::Muted);
    let input = |placeholder, value, on: fn(String) -> Msg| text_input(placeholder, value).on_input(move |s| own(on(s))).font(tokens().font(TextRole::Body)).padding(sp(SpaceRole::S)).style(style::input);
    let header = section_header("Import and export sessions", [text_button("Rescan", ButtonKind::Secondary, Some(own(Msg::Refresh))), text_button("Done", ButtonKind::Secondary, Some(own(Msg::Close)))]);
    let import = text_button("Import", ButtonKind::Primary, (!state.path.trim().is_empty()).then_some(own(Msg::ImportPath)));
    let picker = column![
        heading("Import a session file"),
        hint("An omp, Claude Code or Codex JSONL session, or a file `opencode export <id>` wrote.".to_owned()),
        row![input("/path/to/session.jsonl", &state.path, Msg::Path).on_submit(own(Msg::ImportPath)), import].spacing(sp(SpaceRole::S)).align_y(Alignment::Center),
    ];
    let found_title = match state.found.len() {
        0 => "No native sessions found in ~/.omp, ~/.claude or ~/.codex".to_owned(),
        n => format!("Sessions on this machine ({n})"),
    };
    let list = column(state.found.iter().take(LISTED).map(|session| found_row(&app.services.harnesses, session, now))).spacing(sp(SpaceRole::Xs));
    let more = state.found.len().saturating_sub(LISTED);
    let more = (more > 0).then(|| hint(format!("{more} older sessions are not listed; import them by path.")));
    let found = column![label(found_title, TextRole::Heading, Tone::Normal), scrollable(list).height(Length::Fixed(width(LayoutRole::ListWidth)))].push(more);
    let active = app.sessions().active().map(|s| (app.sessions().active.as_ref().map_or("", SessionId::as_str), s.harness_id().unwrap_or("unknown")));
    let export: Element<'_, Message> = match active {
        Some((id, harness)) => {
            let buttons = [text_button(format!("Export {harness} file"), ButtonKind::Secondary, Some(own(Msg::Export { xml: false }))), text_button("Export XML (debug)", ButtonKind::Secondary, Some(own(Msg::Export { xml: true })))];
            let fields = row![input("Export path", &state.export_path, Msg::ExportPath)].extend(buttons).spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
            column![heading("Export this session"), hint(format!("{id} on {harness}. Leave the path empty to write into the app's exports folder.")), fields].spacing(sp(SpaceRole::S)).into()
        }
        None => label("Open a session to export it.", TextRole::Label, Tone::Muted).into(),
    };
    let cards = [picker.spacing(sp(SpaceRole::S)).into(), found.spacing(sp(SpaceRole::S)).into(), export].map(|body: Element<'_, Message>| card(body).width(Fill).into());
    let status = state.status.as_deref().map(|status| hint(status.to_owned()));
    let body = column![header].extend(cards).push(status).spacing(sp(SpaceRole::L)).max_width(width(LayoutRole::ContentWidth));
    scrollable(container(body).center_x(Fill).padding(sp(SpaceRole::Xl))).height(Fill).into()
}

fn found_row<'a>(harnesses: &'a Harnesses, session: &'a NativeSession, now: i64) -> Element<'a, Message> {
    let name = session.title.clone().or_else(|| session.path.file_name().map(|name| name.to_string_lossy().into_owned())).unwrap_or_default();
    let detail = match &session.project {
        Some(project) => format!("{project} · {}", ago(now, session.modified)),
        None => ago(now, session.modified),
    };
    let harness = harnesses.label(session.harness);
    let text = column![label(name, TextRole::Body, Tone::Normal).wrapping(text::Wrapping::None), label(detail, TextRole::Caption, Tone::Muted).wrapping(text::Wrapping::None)];
    row![badge(harness, Tone::Normal), text.width(Fill), text_button("Import", ButtonKind::Secondary, Some(own(Msg::Import(session.path.clone()))))]
        .spacing(sp(SpaceRole::S)).padding(sp(SpaceRole::Xs)).align_y(Alignment::Center).into()
}
