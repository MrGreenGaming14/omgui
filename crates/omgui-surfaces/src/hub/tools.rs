use crate::browser::Tab;
use crate::docker::{self, Approve};
use crate::docs::DataQuery;
use crate::hub::{Opened, SurfaceHub, normalize_url};
use crate::pixels::png_size;
use omgui_contracts_base::surface::{Input, InputEvent, Modifiers, MouseButton, SurfaceMode, SurfaceUri};
use omgui_contracts_base::tools::{OutputBlock, ToolOutput, ToolSpec};
use omgui_util::error::{Context, Errc, Result, fail};
use omgui_util::time::now_us;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(crate) const SCREENSHOT: &str = "surface_screenshot";
pub(crate) const CLICK: &str = "surface_click";
pub(crate) const TYPE: &str = "surface_type";
pub(crate) const SCROLL: &str = "surface_scroll";
const DOCUMENT_DATA: &str = "surface_document_data";

fn pretty<T: serde::Serialize>(value: &T) -> Result<ToolOutput> {
    Ok(ToolOutput::text(serde_json::to_string_pretty(value)?))
}

#[derive(Clone)]
struct Ctx {
    hub: Arc<SurfaceHub>,
    scope: Option<&'static str>,
    owner: Option<String>,
    approval: Option<Approve>,
}

impl Ctx {
    fn uri(&self, uri: &str) -> Result<SurfaceUri> {
        let uri: SurfaceUri = uri.parse()?;
        if uri.server() == docker::SERVER_NAME && self.scope != Some(docker::SERVER_NAME) {
            return fail(Errc::PermissionDenied, "Use the Docker MCP server to access Docker surfaces");
        }
        if uri.server() == docker::PEER_SERVER_NAME {
            return fail(Errc::PermissionDenied, "A shared Docker view is available to the operator only");
        }
        if let Some(scope) = self.scope && uri.server() != scope {
            return fail(Errc::InvalidArgument, format!("{uri} isn't a {scope} surface"));
        }
        if let Some(opened) = self.hub.opened(&uri)
            && !super::visible_to(opened.owner.as_deref(), self.owner.as_deref())
        {
            return fail(Errc::Rejected, format!("{uri} belongs to another session"));
        }
        Ok(uri)
    }

    async fn opened(&self, uri: &str) -> Result<Opened> {
        let opened = self.hub.open(&self.uri(uri)?, self.owner.clone()).await?;
        if !super::visible_to(opened.owner.as_deref(), self.owner.as_deref()) {
            return fail(Errc::Rejected, format!("{} belongs to another session", opened.info.uri));
        }
        Ok(opened)
    }

    async fn check_output(&self, uri: &SurfaceUri) -> Result<()> {
        if self.scope == Some(docker::SERVER_NAME) && uri.name() != "containers" {
            let owner = self.owner.as_deref().ok_or_else(docker::not_approved)?;
            docker::approve_read(self.approval.as_ref(), owner, uri).await?;
        }
        Ok(())
    }

    async fn pixel(&self, uri: &str) -> Result<Opened> {
        let opened = self.opened(uri).await?;
        if opened.info.mode == SurfaceMode::Document {
            return fail(Errc::Unsupported, format!("{} is a document; read it with {DOCUMENT_DATA} or {SCREENSHOT}", opened.info.uri));
        }
        Ok(opened)
    }

    async fn tab(&self, uri: &str) -> Result<Arc<Tab>> {
        self.hub.tab(&self.uri(uri)?).await
    }

    async fn input(&self, opened: &Opened, inputs: impl IntoIterator<Item = Input>) -> Result<()> {
        for input in inputs {
            let seq = self.hub.tool_input_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let event = InputEvent { seq, sent_us: now_us(), input };
            if let Some(pending) = opened.prepare_input(event, true).await? {
                let approve = self.approval.as_ref().ok_or_else(docker::not_approved)?;
                approve(self.owner.clone().unwrap_or_default(), pending.title().to_owned(), pending.detail().to_owned()).await?;
                self.hub.check_docker_owner(self.owner.as_deref())?;
                opened.apply_approved_input(pending).await?;
            }
        }
        Ok(())
    }

    async fn screenshot(&self, uri: &str) -> Result<ToolOutput> {
        self.check_output(&self.uri(uri)?).await?;
        let png = self.opened(uri).await?.surface.screenshot().await?;
        let mut blocks = vec![OutputBlock::Image { mime: "image/png".into(), data: png.clone() }];
        if self.scope.is_none() {
            let dir = &self.hub.config().screenshot_dir;
            std::fs::create_dir_all(dir).context("saving the screenshot")?;
            let path = dir.join(format!("surface-{}-{}.png", std::process::id(), now_us()));
            std::fs::write(&path, &png).context("saving the screenshot")?;
            let size = png_size(&png).map(|(w, h)| format!(" ({w}x{h})")).unwrap_or_default();
            blocks.push(OutputBlock::Text(format!("Screenshot{size} saved to {}", path.display())));
        }
        Ok(ToolOutput { blocks, is_error: false })
    }

    fn tool<A, F, Fut>(&self, name: &str, description: &str, run: F) -> ToolSpec
    where
        A: DeserializeOwned + JsonSchema + Send + 'static,
        F: Fn(Ctx, A) -> Fut + Send + Sync + Clone + 'static,
        Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
    {
        let ctx = self.clone();
        ToolSpec::typed(name, description, move |call, args| {
            let c = Ctx { owner: (!call.session_id.is_empty()).then_some(call.session_id), ..ctx.clone() };
            let run = run.clone();
            async move {
                if c.scope == Some(docker::SERVER_NAME) {
                    c.hub.check_docker_owner(c.owner.as_deref())?;
                }
                run(c, args).await
            }
        })
    }

}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UriArgs {
    uri: String,
}

#[derive(Copy, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ClickButton {
    #[default]
    Left,
    Middle,
    Right,
}

#[derive(Copy, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ModifierKey {
    Shift,
    Ctrl,
    Alt,
    Meta,
}

impl TryFrom<MouseButton> for ClickButton {
    type Error = MouseButton;
    fn try_from(b: MouseButton) -> std::result::Result<Self, MouseButton> {
        match b {
            MouseButton::Left => Ok(Self::Left),
            MouseButton::Middle => Ok(Self::Middle),
            MouseButton::Right => Ok(Self::Right),
            MouseButton::Back | MouseButton::Forward => Err(b),
        }
    }
}

impl From<ClickButton> for MouseButton {
    fn from(b: ClickButton) -> Self {
        match b {
            ClickButton::Left => Self::Left,
            ClickButton::Middle => Self::Middle,
            ClickButton::Right => Self::Right,
        }
    }
}

pub(crate) fn modifier_keys(m: Modifiers) -> Vec<ModifierKey> {
    let all = [(m.shift, ModifierKey::Shift), (m.ctrl, ModifierKey::Ctrl), (m.alt, ModifierKey::Alt), (m.meta, ModifierKey::Meta)];
    all.into_iter().filter_map(|(on, k)| on.then_some(k)).collect()
}

fn modifiers(keys: &[ModifierKey]) -> Modifiers {
    let has = |k| keys.contains(&k);
    Modifiers { shift: has(ModifierKey::Shift), ctrl: has(ModifierKey::Ctrl), alt: has(ModifierKey::Alt), meta: has(ModifierKey::Meta) }
}

fn one() -> u32 {
    1
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClickArgs {
    pub(crate) uri: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    #[serde(default)]
    pub(crate) button: ClickButton,
    #[serde(default = "one")]
    #[schemars(range(min = 1, max = 3))]
    pub(crate) count: u32,
    #[serde(default)]
    pub(crate) modifiers: Vec<ModifierKey>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypeArgs {
    pub(crate) uri: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) submit: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScrollArgs {
    pub(crate) uri: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    #[serde(default)]
    pub(crate) dx: f32,
    #[serde(default)]
    pub(crate) dy: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UrlArgs {
    url: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NavigateArgs {
    uri: String,
    url: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: std::path::PathBuf,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DataArgs {
    uri: String,
    query: DataQuery,
}

pub(crate) fn scoped(hub: &Arc<SurfaceHub>, scope: Option<&'static str>) -> Vec<ToolSpec> {
    scoped_with_approval(hub, scope, None)
}

pub(crate) fn scoped_with_approval(hub: &Arc<SurfaceHub>, scope: Option<&'static str>, approval: Option<Approve>) -> Vec<ToolSpec> {
    let c = Ctx { hub: hub.clone(), scope, owner: None, approval };
    let within = |server: &str| scope.is_none_or(|s| s == server);
    let mut tools = vec![
        c.tool("surface_list", "List the surfaces open in the app (browser tabs, documents, VMs) with their uri, size and mode.", |c, _: NoArgs| async move {
            let listed = c.hub.list().await;
            let rows: Vec<Value> = listed
                .iter()
                .filter(|l| c.scope.map_or(!matches!(l.info.uri.server(), docker::SERVER_NAME | docker::PEER_SERVER_NAME), |s| l.info.uri.server() == s)
                    && super::visible_to(l.owner.as_deref(), c.owner.as_deref()))
                .map(|l| {
                    let i = &l.info;
                    json!({ "uri": i.uri.as_str(), "name": i.name, "width": i.width, "height": i.height,
                            "mode": i.mode.as_str(), "mime": i.mime, "server": l.origin.server(), "open": l.open })
                })
                .collect();
            pretty(&rows)
        }),
        c.tool(SCREENSHOT, "Capture the surface as a PNG image.", |c, a: UriArgs| async move { c.screenshot(&a.uri).await }),
    ];
    if scope != Some(crate::docs::SERVER_NAME) {
        tools.push(c.tool(CLICK, "Click at a point of the surface, in surface pixels.", |c, a: ClickArgs| async move {
            if !(1..=3).contains(&a.count) {
                return fail(Errc::InvalidArgument, format!("bad arguments for {CLICK}: count must be 1, 2 or 3"));
            }
            let opened = c.pixel(&a.uri).await?;
            let modifiers = modifiers(&a.modifiers);
            let button = MouseButton::from(a.button);
            let presses = (0..a.count).flat_map(|_| [true, false]);
            let clicks = presses.map(|pressed| Input::MouseButton { x: a.x, y: a.y, button, pressed, modifiers });
            c.input(&opened, std::iter::once(Input::MouseMove { x: a.x, y: a.y }).chain(clicks)).await?;
            Ok(ToolOutput::text(format!("Clicked ({}, {}) on {}", a.x, a.y, opened.info.uri)))
        }));
        tools.push(c.tool(TYPE, "Type text into the focused element of the surface.", |c, a: TypeArgs| async move {
            let opened = c.pixel(&a.uri).await?;
            let enter = |pressed| Input::Key { key: "Enter".into(), code: "Enter".into(), pressed, modifiers: Modifiers::default() };
            let submit = if a.submit { vec![enter(true), enter(false)] } else { Vec::new() };
            c.input(&opened, std::iter::once(Input::Text { text: a.text.clone() }).chain(submit)).await?;
            Ok(ToolOutput::text(format!("Typed {} characters on {}", a.text.chars().count(), opened.info.uri)))
        }));
        tools.push(c.tool(SCROLL, "Scroll at a point of the surface. Positive dy scrolls the content down.", |c, a: ScrollArgs| async move {
            let opened = c.pixel(&a.uri).await?;
            c.input(&opened, [Input::Scroll { x: a.x, y: a.y, dx: a.dx, dy: a.dy, modifiers: Modifiers::default() }]).await?;
            Ok(ToolOutput::text(format!("Scrolled ({}, {}) at ({}, {}) on {}", a.dx, a.dy, a.x, a.y, opened.info.uri)))
        }));
    }
    if within(crate::browser::SERVER_NAME) {
        let open = "Open a new browser tab at a URL. The user sees it in the Surfaces panel. Returns its surface uri.";
        tools.push(c.tool("surface_open_browser", open, |c, a: UrlArgs| async move {
            let opened = c.hub.open_browser(&a.url, c.owner.clone()).await?;
            let title = opened.surface.info().name;
            pretty(&json!({ "uri": opened.info.uri.as_str(), "title": title, "width": opened.info.width, "height": opened.info.height }))
        }));
        let navigate = "Load a URL in a browser surface and wait for it. Returns the new URL and title.";
        tools.push(c.tool("surface_navigate", navigate, |c, a: NavigateArgs| async move {
            pretty(&c.tab(&a.uri).await?.navigate(&normalize_url(&a.url)).await?)
        }));
        let text = "The URL, title and readable text of the page in a browser surface.";
        tools.push(c.tool("surface_page_text", text, |c, a: UriArgs| async move {
            let tab = c.tab(&a.uri).await?;
            let (info, text) = (tab.page_info().await?, tab.page_text().await?);
            Ok(ToolOutput::text(format!("URL: {}\nTitle: {}\n\n{text}", info.url, info.title)))
        }));
        let elements = "The interactive elements of the page in a browser surface (role, name and box in surface pixels), to aim clicks.";
        tools.push(c.tool("surface_elements", elements, |c, a: UriArgs| async move { pretty(&c.tab(&a.uri).await?.outline().await?) }));
    }
    if within(crate::docs::SERVER_NAME) {
        let data = "Structured data of a document surface. query.kind is one of: info (any file), text (PDF pages, DOCX, PPTX slides; optional page from 0), sheets (XLSX), cells (XLSX; range in A1 notation, optional sheet), outline (DOCX), slides (PPTX), source (PDF, DOCX, XLSX, PPTX: without part or page, the list of parts with their page; with part (a name from that list) or page (from 0), that part's text: indented XML for Office parts, the decoded content stream for a PDF page, object dictionaries for the PDF part `objects`; at most 8 MiB).";
        tools.push(c.tool(DOCUMENT_DATA, data, |c, a: DataArgs| async move {
            let document = c.hub.document(&c.uri(&a.uri)?)?;
            pretty(&document.data(a.query).await?)
        }));
        let show = "Show the user a local file, as clicking its link in the chat would: PDF, Office and image files render in the Surfaces panel, HTML in its browser, Markdown and SVG render in an editor tab, other text opens in the editor. Call it once you finish creating or changing a file the user should see; an open preview reloads by itself when the file changes. `path` must be absolute. If the user is viewing another session, the file opens when they switch to yours.";
        tools.push(c.tool("surface_open_file", show, |c, a: PathArgs| async move {
            if !a.path.is_absolute() || !a.path.is_file() {
                return fail(Errc::InvalidArgument, format!("{} isn't an absolute path to a file", a.path.display()));
            }
            let shown = format!("Showing {} to the user", a.path.display());
            c.hub.emit(super::HubEvent::Show { path: a.path, owner: c.owner });
            Ok(ToolOutput::text(shown))
        }));
    }
    tools
}
