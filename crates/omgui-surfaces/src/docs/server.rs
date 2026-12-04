use crate::docs::{Fonts, Format, PageSize, Paged, json, open_pages, request};
use crate::{mode_error, not_found};
use async_trait::async_trait;
use bytes::Bytes;
use omgui_contracts::surface::{Document, Frame, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const SERVER_NAME: &str = "docs";

const SCREENSHOT_SCALE: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataQuery {
    Info,
    Text {
        #[serde(default)]
        page: Option<usize>,
    },
    Sheets,
    Cells {
        #[serde(default)]
        sheet: Option<String>,
        range: String,
    },
    Outline,
    Slides,
}

#[derive(Serialize)]
struct DocInfo<'a> {
    uri: &'a SurfaceUri,
    name: &'a str,
    path: &'a Path,
    format: Format,
    mime: &'static str,
    pages: Vec<PageSize>,
}

struct Inner {
    uri: SurfaceUri,
    name: String,
    path: PathBuf,
    fonts: Fonts,
    loaded: Mutex<Arc<Loaded>>,
}

struct Loaded {
    format: Format,
    bytes: Bytes,
    parsed: Box<dyn Paged>,
}

fn load(path: &Path) -> Result<Loaded> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let format = Format::detect(path, &bytes)
        .ok_or_else(|| Error::new(Errc::Unsupported, format!("unsupported file type `{}`", path.display())))?;
    Ok(Loaded { parsed: open_pages(format, &bytes)?, format, bytes: Bytes::from(bytes) })
}

#[derive(Clone)]
pub struct DocSurface(Arc<Inner>);

impl DocSurface {
    pub async fn data(&self, query: DataQuery) -> Result<Value> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.answer(query)).await?
    }

    /// Re-reads the file after it changed; a file that fails to parse leaves the last version up.
    pub async fn reload(&self) -> Result<()> {
        let path = self.0.path.clone();
        let loaded = tokio::task::spawn_blocking(move || load(&path)).await??;
        *self.0.loaded.locked() = Arc::new(loaded);
        Ok(())
    }

    fn loaded(&self) -> Arc<Loaded> {
        self.0.loaded.locked().clone()
    }

    fn answer(&self, query: DataQuery) -> Result<Value> {
        let Inner { uri, name, path, .. } = &*self.0;
        let loaded = self.loaded();
        let Loaded { format, parsed, .. } = &*loaded;
        if let DataQuery::Info = query {
            let pages = (0..parsed.page_count()).map(|i| parsed.page_size(i)).collect::<Result<_>>()?;
            return json(&DocInfo { uri, name, path, format: *format, mime: format.mime(), pages });
        }
        let what = match query {
            DataQuery::Info => "info",
            DataQuery::Text { .. } => "page text",
            DataQuery::Sheets => "sheets",
            DataQuery::Cells { .. } => "cells",
            DataQuery::Outline => "outline",
            DataQuery::Slides => "slides",
        };
        parsed.query(&query).unwrap_or_else(|| Err(request(format!("{format} files have no {what}"))))
    }

    fn mode_error(&self) -> Error {
        mode_error(&self.0.uri, SurfaceMode::Document)
    }
}

#[async_trait]
impl Surface for DocSurface {
    fn info(&self) -> SurfaceInfo {
        let loaded = self.loaded();
        let Loaded { format, parsed, .. } = &*loaded;
        let (width, height) = parsed.page_size(0).map(|s| s.pixels(1.0)).unwrap_or((1, 1));
        let mime = Some(format.mime().to_owned());
        SurfaceInfo { uri: self.0.uri.clone(), name: self.0.name.clone(), width, height, mode: SurfaceMode::Document, mime }
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        Err(self.mode_error())
    }

    async fn request_keyframe(&self) -> Result<()> {
        Err(self.mode_error())
    }

    async fn input(&self, _event: InputEvent) -> Result<()> {
        Err(self.mode_error())
    }

    async fn document(&self) -> Result<Document> {
        let loaded = self.loaded();
        Ok(Document { name: self.0.name.clone(), mime: loaded.format.mime().to_owned(), data: loaded.bytes.clone() })
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let (this, loaded) = (self.clone(), self.loaded());
        if loaded.format == Format::Png {
            return Ok(loaded.bytes.clone());
        }
        let scale = if loaded.format.is_image() { 1.0 } else { SCREENSHOT_SCALE };
        let png = tokio::task::spawn_blocking(move || loaded.parsed.render_page(0, scale, &this.0.fonts)?.to_png()).await??;
        Ok(Bytes::from(png))
    }
}

pub struct DocsServer {
    fonts: Fonts,
    next_id: AtomicU64,
    surfaces: Mutex<HashMap<SurfaceUri, DocSurface>>,
}

impl DocsServer {
    pub fn new(fonts: Fonts) -> Self {
        Self { fonts, next_id: AtomicU64::new(1), surfaces: Mutex::new(HashMap::new()) }
    }

    pub async fn open_file(&self, path: impl Into<PathBuf>) -> Result<DocSurface> {
        let path = path.into();
        let read = path.clone();
        let loaded = tokio::task::spawn_blocking(move || load(&read)).await??;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let uri = SurfaceUri::new(SERVER_NAME, &id.to_string())?;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let inner = Inner { uri: uri.clone(), name, path, fonts: self.fonts.clone(), loaded: Mutex::new(Arc::new(loaded)) };
        let surface = DocSurface(Arc::new(inner));
        self.surfaces.locked().insert(uri, surface.clone());
        Ok(surface)
    }

    pub fn close(&self, uri: &SurfaceUri) {
        self.surfaces.locked().remove(uri);
    }

    pub fn surface(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.surfaces.locked().get(uri).cloned().ok_or_else(|| not_found(uri))
    }
}
