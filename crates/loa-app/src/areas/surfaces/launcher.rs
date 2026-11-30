//! The Surfaces tab's view: one tab per open surface, and the launcher: what is being opened, then one section
//! per way to open a surface.

use super::{Message, State};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole, sp};
use crate::kit::widgets::{Tab, label, tab_strip};
use crate::surface::theme::{self, BROWSER, MCP, VM};
use iced::widget::{button, column, container, row, rule, scrollable, space};
use iced::{Center, Element, Fill};
use loa_contracts::surface::SurfaceMode;
use loa_surfaces::{CaptureMode, Listed};

impl State {
    pub(super) fn view(&self) -> Element<'_, Message> {
        let body = match self.active.as_ref().and_then(|uri| self.surface(uri)) {
            Some(state) => {
                let uri = state.uri().clone();
                state.view().map(move |m| Message::Tab(uri.clone(), m))
            }
            None => self.launcher_view(),
        };
        column![self.strip(), rule::horizontal(1).style(style::rule), body].into()
    }

    /// One tab per open surface, then the launcher button.
    fn strip(&self) -> Element<'_, Message> {
        let tabs = self.tabs.iter().map(|t| {
            let uri = t.state.uri();
            let close = button(tinted(Icon::X, TextRole::Caption, Tone::Muted)).on_press(Message::Close(uri.clone()));
            Tab {
                label: &t.label,
                icon: Some(theme::kind(&t.server, t.state.info.mode).0),
                active: self.active.as_ref() == Some(uri),
                on: Message::Select(uri.clone()),
                id: None,
                trailing: Some(close.padding(sp(Sp::Xs)).style(style::button(ButtonKind::Ghost)).into()),
            }
        });
        let thin = scrollable::Scrollbar::new().width(sp(Sp::Xs) / 2.0).scroller_width(sp(Sp::Xs) / 2.0);
        let tabs = scrollable(tab_strip(tabs)).direction(scrollable::Direction::Horizontal(thin)).style(style::scrollbar(true)).width(Fill);
        let launcher = button(tinted(Icon::Plus, TextRole::Body, Tone::Muted)).on_press(Message::Launcher).padding(sp(Sp::Xs));
        let launcher = launcher.style(style::button(ButtonKind::Tab { active: self.active.is_none() }));
        container(row![tabs, launcher].spacing(sp(Sp::Xs)).align_y(Center)).padding([sp(Sp::Xs), sp(Sp::S)]).into()
    }

    fn launcher_view(&self) -> Element<'_, Message> {
        let status: Option<Element<'_, Message>> = match (&self.error, &self.pending) {
            (Some(error), _) => {
                let error = row![tinted(Icon::TriangleAlert, TextRole::Body, Tone::Danger), label(error, TextRole::Label, Tone::Danger)].spacing(sp(Sp::S));
                Some(container(error).padding(theme::field_padding()).width(Fill).style(style::container(Surface::ErrorBox)).into())
            }
            (None, pending) => pending.as_ref().map(|pending| theme::hint(format!("{pending}…")).into()),
        };
        let content = column![].push(status).push(self.browser_section());
        #[cfg(feature = "remote-video")]
        let content = content.push(super::video::section_view(&self.video));
        let documents = column![
            self.picker.view().map(Message::Picker),
            theme::hint("PDF, XLSX, DOCX, PPTX, PNG, JPEG, GIF, WebP and BMP. Pages render here, so scrolling and zoom stay local."),
        ];
        let content = content.push(section(theme::kind("", SurfaceMode::Document), documents.spacing(sp(Sp::Xs)))).push(self.vm_section());
        let declared: Vec<&Listed> = self.available.iter().filter(|a| a.origin.server() != VM).collect();
        let declared = if declared.is_empty() {
            theme::hint("No MCP server declares a surface. Surface servers added in Tools show up here.").into()
        } else {
            available_rows(declared)
        };
        let content = content.push(section(theme::kind(MCP, SurfaceMode::Pixel), declared));
        scrollable(content.spacing(sp(Sp::L)).padding([sp(Sp::M), sp(Sp::L)])).height(Fill).into()
    }

    fn browser_section(&self) -> Element<'_, Message> {
        let browser = self.hub.config().browser.as_ref();
        let url = theme::field("Search or enter a URL", &self.url, Message::Url);
        let url = if browser.is_some() { url.on_submit(Message::OpenUrl) } else { url };
        let open = theme::action("Open", (browser.is_some() && !self.url.trim().is_empty()).then_some(Message::OpenUrl));
        let capture = self.hub.capture();
        let note = match browser {
            Some(browser) => {
                let sandbox = if browser.sandbox { "" } else { ", without Chrome's sandbox (this kernel restricts user namespaces)" };
                let kind = if capture == CaptureMode::VirtualDisplay { "Headed" } else { "Headless" };
                theme::hint(format!("{kind} {}{sandbox}", browser_name(&browser.executable)))
            }
            None => theme::warning("No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`."),
        };
        // The two captures; the virtual display only where it runs.
        let missing = self.hub.config().virtual_display.as_ref().err();
        let choice = |label, mode, enabled: bool| theme::choice(label, capture == mode, enabled.then_some(Message::Capture(mode)));
        let choices = row![
            theme::hint("Capture"),
            choice("Headless screencast", CaptureMode::Screencast, true),
            choice("Headed on a virtual display", CaptureMode::VirtualDisplay, missing.is_none()),
        ];
        let capture_note = match (missing, capture, self.capture_pending) {
            (Some(why), _, _) => Some(theme::warning(format!("Virtual display unavailable: {why}"))),
            (None, _, true) => Some(theme::hint("The open browser tabs keep the current capture; new tabs use this one once they close.")),
            (None, CaptureMode::VirtualDisplay, false) => Some(theme::hint("Each tab runs headed Chrome on its own Xvfb display, captured raw.")),
            (None, CaptureMode::Screencast, false) => None,
        };
        let form = column![row![url, open].spacing(sp(Sp::Xs)).align_y(Center), note, choices.spacing(sp(Sp::Xs)).align_y(Center)].push(capture_note);
        section(theme::kind(BROWSER, SurfaceMode::Pixel), form.spacing(sp(Sp::Xs)))
    }

    fn vm_section(&self) -> Element<'_, Message> {
        let address = theme::field("host:port, e.g. localhost:5900", &self.address, Message::Address).on_submit(Message::Connect);
        let password = theme::field("Password (if the server asks)", &self.password, Message::Password).on_submit(Message::Connect).secure(true);
        let connect = theme::action("Connect", (!self.address.trim().is_empty()).then_some(Message::Connect));
        let vms: Vec<&Listed> = self.available.iter().filter(|a| a.origin.server() == VM).collect();
        let form = column![address, row![password, connect].spacing(sp(Sp::Xs)).align_y(Center)];
        let form = form.push((!vms.is_empty()).then(|| available_rows(vms))).spacing(sp(Sp::Xs));
        section(theme::kind(VM, SurfaceMode::Pixel), form)
    }
}

fn available_rows(available: Vec<&Listed>) -> Element<'_, Message> {
    column(available.into_iter().map(|available| {
        let info = &available.info;
        let size = if info.width > 0 { format!("{}×{}", info.width, info.height) } else { info.mode.as_str().to_owned() };
        let row = row![theme::body(&info.name), theme::chip(available.origin.server(), Tone::Faint), space::horizontal(), theme::hint(size)];
        theme::list_row(row.spacing(sp(Sp::S)).align_y(Center), Message::OpenAvailable(info.uri.clone())).into()
    }))
    .into()
}

/// A launcher section: the kind's icon and title over `body`.
pub(super) fn section<'a>((icon, title): (Icon, &'static str), body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![row![theme::icon(icon), theme::body(title)].spacing(sp(Sp::S)).align_y(Center), body.into()].spacing(sp(Sp::S)).into()
}

/// How the launcher names the browser: Playwright's builds by their kind, others by their executable name.
fn browser_name(executable: &std::path::Path) -> String {
    let path = executable.to_string_lossy();
    if path.contains("ms-playwright/chromium_headless_shell") {
        return "Chromium headless shell (Playwright)".to_owned();
    }
    if path.contains("ms-playwright/chromium") {
        return "Chromium (Playwright)".to_owned();
    }
    executable.file_name().map_or_else(|| path.into_owned(), |n| n.to_string_lossy().into_owned())
}
