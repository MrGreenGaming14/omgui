//! Passive transcript previews. Never launch a browser, open an offered VM, start the
//! hub or its MCP servers, attach the tile's streaming viewer or send input just because
//! a message became visible.
use super::*;
use crate::local_image::{session_document, session_path};
use omgui_surfaces::Origin;
use omgui_surfaces::docs::{DocPreview, Fonts, preview_bytes, preview_page};
use sha2::{Digest, Sha256};

const EDGE: u32 = 640;
static RENDERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Session documents preview without the hub, so they bring their own fonts.
static FONTS: LazyLock<Fonts> = LazyLock::new(Fonts::system);

/// Held by the blocking render itself, so a slow render keeps its slot until it ends.
async fn render_permit() -> tokio::sync::SemaphorePermit<'static> {
    RENDERS.acquire().await.expect("preview semaphore stays open")
}

fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(base, _)| base)
}

#[napi(object)]
pub struct SurfacePreview {
    pub data: Buffer,
    pub width: u32,
    pub height: u32,
    pub pages: u32,
    pub uri: Option<String>,
}

impl SurfacePreview {
    fn from_page(page: DocPreview, uri: Option<String>) -> Self {
        Self { data: page.png.into(), width: page.width, height: page.height, pages: page.pages as u32, uri }
    }
}

#[derive(PartialEq)]
pub(super) struct SnapshotFile {
    path: PathBuf,
    digest: [u8; 32],
}

async fn snapshot_file(path: PathBuf, bytes: Vec<u8>) -> Result<(SnapshotFile, Vec<u8>)> {
    blocking(move || Ok((SnapshotFile { path, digest: Sha256::digest(&bytes).into() }, bytes))).await
}

/// The workspace's hub if something already started it.
async fn running(data_dir: String) -> Result<Option<Arc<Surfaces>>> {
    let lease = Lease::acquire(data_dir).await?;
    let cell = WORKSPACES.locked().get(lease.data_dir()).cloned();
    drop(lease);
    Ok(cell.and_then(|cell| cell.get().cloned()).filter(|surfaces| !surfaces.closed.load(Ordering::Acquire)))
}

impl Surfaces {
    fn visible_file(&self, path: &Path, session: &str) -> Option<Opened> {
        let files = self.files.locked();
        files.iter().filter(|(_, file)| file.path == path).find_map(|(uri, _)| self.visible(uri, Some(session)).ok())
    }

    fn visible_snapshot(&self, file: &SnapshotFile, session: &str) -> Option<Opened> {
        let snapshots = self.snapshots.locked();
        snapshots.iter().filter(|(_, f)| *f == file).find_map(|(uri, _)| self.visible(uri, Some(session)).ok())
    }

    async fn visible_url(&self, url: &str, session: &str) -> Option<Opened> {
        let url = without_fragment(url);
        for opened in self.hub.open_surfaces() {
            if !matches!(opened.origin, Origin::Browser) || !visible_to(opened.owner.as_deref(), Some(session)) { continue; }
            let Ok(tab) = self.hub.tab(&opened.info.uri).await else { continue };
            if tab.current_url().await.is_ok_and(|current| without_fragment(&current) == url) { return Some(opened); }
        }
        None
    }

    async fn capture(&self, opened: &Opened) -> Result<SurfacePreview> {
        let uri = Some(opened.info.uri.to_string());
        let fonts = self.hub.config().fonts.clone();
        let page = if opened.info.mode == SurfaceMode::Document {
            let paper = self.paper(opened).await?;
            let permit = render_permit().await;
            blocking(move || {
                let _permit = permit;
                preview_page(paper.pages.as_ref(), &fonts, EDGE).map_err(surface_error("Preview the page"))
            }).await?
        } else {
            // Prefer the picture the tile already shows. A third-party MCP surface without
            // one gets no thumbnail: capturing it would call that server's tool just because
            // a card scrolled into view.
            let viewer = self.viewers.locked().get(&opened.info.uri).cloned();
            let shown = match viewer {
                Some(viewer) => blocking(move || viewer.encoded().map_err(surface_error("Read the picture"))).await?,
                None => None,
            };
            let picture: Vec<u8> = match shown {
                Some(encoded) => encoded.data.into(),
                None if matches!(opened.origin, Origin::Mcp(_)) => return Err(invalid("This surface has no preview")),
                None => tokio::time::timeout(Duration::from_secs(5), opened.surface.screenshot()).await
                    .map_err(|_| invalid("Capturing the surface timed out"))?
                    .map_err(surface_error("Capture the surface"))?
                    .into(),
            };
            let permit = render_permit().await;
            blocking(move || {
                let _permit = permit;
                let reader = image::ImageReader::new(std::io::Cursor::new(&picture)).with_guessed_format()
                    .map_err(|_| invalid("Invalid surface picture"))?;
                let name = match reader.format() {
                    Some(image::ImageFormat::Png) => "frame.png",
                    Some(image::ImageFormat::Jpeg) => "frame.jpg",
                    _ => return Err(invalid("Invalid surface picture")),
                };
                let (width, height) = reader.into_dimensions().map_err(|_| invalid("Invalid surface picture"))?;
                if width > MAX_EDGE || height > MAX_EDGE || u64::from(width) * u64::from(height) > MAX_PAGE_PIXELS as u64 {
                    return Err(invalid("Surface picture is too large"));
                }
                preview_bytes(name, &picture, &fonts, EDGE).map_err(surface_error("Preview the surface"))
            }).await?
        };
        Ok(SurfacePreview::from_page(page, uri))
    }
}

#[napi]
pub(crate) async fn surfaces_preview(data_dir: String, session: String, kind: String, value: String) -> Result<Option<SurfacePreview>> {
    validate_session_id(&session)?;
    let surfaces = running(data_dir.clone()).await?;
    // A file this session already shows may live outside its folder (an agent opened
    // it by absolute path). Matching the open surface reads no file.
    let shown = surfaces.as_ref().filter(|_| kind == "file" && Path::new(&value).is_absolute())
        .and_then(|surfaces| surfaces.visible_file(Path::new(&value), &session));
    let opened = match (kind.as_str(), &surfaces) {
        ("surface" | "url", None) => return Ok(None),
        ("surface", Some(surfaces)) => surfaces.visible(&uri_arg(&value)?, Some(&session)).ok(),
        ("url", Some(surfaces)) => {
            let url = web_url(&value)?;
            tokio::time::timeout(Duration::from_secs(3), surfaces.visible_url(&url, &session)).await.unwrap_or(None)
        }
        ("file", _) if shown.is_some() => shown,
        ("file", _) if is_html(Path::new(&value)) => {
            let Some(surfaces) = &surfaces else { return Ok(None) };
            let Some(path) = session_path(data_dir, session.clone(), value).await? else { return Ok(None) };
            surfaces.visible_file(&path, &session)
        }
        ("file", _) => {
            let Some((path, bytes)) = session_document(data_dir, session.clone(), value).await? else { return Ok(None) };
            let (file, bytes) = snapshot_file(path, bytes).await?;
            let uri = surfaces.as_ref()
                .and_then(|s| s.visible_file(&file.path, &session).or_else(|| s.visible_snapshot(&file, &session)))
                .map(|opened| opened.info.uri.to_string());
            let permit = render_permit().await;
            return blocking(move || {
                let _permit = permit;
                let Some(name) = file.path.file_name().and_then(|s| s.to_str()) else { return Ok(None) };
                Ok(preview_bytes(name, &bytes, &FONTS, EDGE).ok().map(|page| SurfacePreview::from_page(page, uri)))
            }).await;
        }
        _ => return Err(invalid("Invalid preview kind")),
    };
    let (Some(surfaces), Some(opened)) = (surfaces, opened) else { return Ok(None) };
    Ok(surfaces.capture(&opened).await.ok())
}

/// A click rechecks ownership, path and contents. Never hand the dialog-only file
/// opener a string from Markdown, or put a transcript path on the file watcher.
#[napi]
pub(crate) async fn surfaces_open_session_file(data_dir: String, session: String, target: String) -> Result<String> {
    let missing = || invalid("This file is unavailable in the session folder");
    let surfaces = surfaces(data_dir.clone()).await?;
    // A file the agent opened by absolute path outside the session folder is already
    // shown to this session; focusing it reads nothing.
    if Path::new(&target).is_absolute() && let Some(opened) = surfaces.visible_file(Path::new(&target), &session) {
        return surfaces.entry_json(&opened);
    }
    let (path, bytes) = session_document(data_dir, session.clone(), target).await?.ok_or_else(missing)?;
    let _opening = surfaces.snapshot_open.lock().await;
    surfaces.ensure_running()?;
    if let Some(opened) = surfaces.visible_file(&path, &session) { return surfaces.entry_json(&opened); }
    let (file, bytes) = snapshot_file(path, bytes).await?;
    if let Some(opened) = surfaces.visible_snapshot(&file, &session) { return surfaces.entry_json(&opened); }
    // The file changed since this session opened it: replace its older copies instead
    // of collecting one tab per version.
    let stale: Vec<SurfaceUri> = surfaces.snapshots.locked().iter()
        .filter(|(uri, f)| f.path == file.path
            && surfaces.hub.opened(uri).is_some_and(|opened| opened.owner.as_deref() == Some(session.as_str())))
        .map(|(uri, _)| uri.clone())
        .collect();
    let name = file.path.file_name().and_then(|s| s.to_str()).ok_or_else(missing)?;
    let opened = surfaces.hub.open_document_bytes(name, bytes, Some(session.clone())).await.map_err(surface_error("Open the document"))?;
    let entry = surfaces.opened_entry(opened.clone(), Some(&session))?;
    surfaces.snapshots.locked().insert(opened.info.uri, file);
    // An older copy the user already closed needs no second close.
    for uri in stale {
        let _ = surfaces.hub.close(&uri).await;
    }
    surfaces.prune();
    Ok(entry)
}
