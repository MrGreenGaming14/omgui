//! The `docs` surface server: opens files as document mode surfaces.

use crate::docs::{Fonts, Format, PageSize, Paged, json, open_pages, request};
use crate::{mode_error, not_found};
use async_trait::async_trait;
use bytes::Bytes;
use loa_contracts::surface::{Document, Frame, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use loa_util::LockExt;
use loa_util::error::{Context, Errc, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Server part of the `surface://docs/<id>` uris.
pub const SERVER_NAME: &str = "docs";

/// Scale of `surface_screenshot` pages: keeps 10 pt text legible while a Letter page stays under 1200 px.
const SCREENSHOT_SCALE: f32 = 1.5;

/// Structured data the agent tools ask a document surface for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataQuery {
    /// Format, MIME type, page count and page sizes. Every format.
    Info,
    /// Page text (PDF, one entry per page or just `page`), document text (DOCX) or slide text (PPTX).
    Text {
        #[serde(default)]
        page: Option<usize>,
    },
    /// XLSX: sheet names and used sizes.
    Sheets,
    /// XLSX: cells of `range` (A1 notation) in `sheet` (default: the first).
    Cells {
        #[serde(default)]
        sheet: Option<String>,
        range: String,
    },
    /// DOCX: paragraphs with style, heading level, list level and runs, and tables.
    Outline,
    /// PPTX: slides in presentation order with their shapes, text and notes.
    Slides,
}

/// Answer to [`DataQuery::Info`].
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
    format: Format,
    fonts: Fonts,
    bytes: Bytes,
    parsed: Box<dyn Paged>,
}

/// One open document. Cheap to clone.
#[derive(Clone)]
pub struct DocSurface(Arc<Inner>);

impl DocSurface {
    /// Answers a structured data query as JSON; a query the format doesn't offer is `Errc::InvalidArgument`.
    pub async fn data(&self, query: DataQuery) -> Result<Value> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.answer(query)).await?
    }

    fn answer(&self, query: DataQuery) -> Result<Value> {
        let Inner { uri, name, path, format, parsed, .. } = &*self.0;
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
        let Inner { uri, name, format, parsed, .. } = &*self.0;
        let (width, height) = parsed.page_size(0).map(|s| s.pixels(1.0)).unwrap_or((1, 1));
        let mime = Some(format.mime().to_owned());
        SurfaceInfo { uri: uri.clone(), name: name.clone(), width, height, mode: SurfaceMode::Document, mime }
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
        Ok(Document { name: self.0.name.clone(), mime: self.0.format.mime().to_owned(), data: self.0.bytes.clone() })
    }

    /// The first page as PNG. Images are returned at their own size, a PNG file as it is.
    async fn screenshot(&self) -> Result<Bytes> {
        if self.0.format == Format::Png {
            return Ok(self.0.bytes.clone());
        }
        let this = self.clone();
        let scale = if this.0.format.is_image() { 1.0 } else { SCREENSHOT_SCALE };
        let png = tokio::task::spawn_blocking(move || this.0.parsed.render_page(0, scale, &this.0.fonts)?.to_png()).await??;
        Ok(Bytes::from(png))
    }
}

/// The `docs` surface server. Files are opened explicitly with [`DocsServer::open_file`].
pub struct DocsServer {
    fonts: Fonts,
    next_id: AtomicU64,
    surfaces: Mutex<HashMap<SurfaceUri, DocSurface>>,
}

impl DocsServer {
    /// `fonts` draws text in XLSX, DOCX and PPTX renderings; pass [`Fonts::system`] in the app.
    pub fn new(fonts: Fonts) -> Self {
        Self { fonts, next_id: AtomicU64::new(1), surfaces: Mutex::new(HashMap::new()) }
    }

    /// Opens the file at `path` as `surface://docs/<id>`, its format from the extension or else the magic bytes.
    /// The file is parsed now, so a broken file fails here.
    pub async fn open_file(&self, path: impl Into<PathBuf>) -> Result<DocSurface> {
        let path = path.into();
        let read = path.clone();
        let (format, bytes, parsed) = tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(&read).with_context(|| format!("reading {}", read.display()))?;
            let format = Format::detect(&read, &bytes)
                .ok_or_else(|| Error::new(Errc::Unsupported, format!("unsupported file type `{}`", read.display())))?;
            let parsed = open_pages(format, &bytes)?;
            Ok::<_, Error>((format, Bytes::from(bytes), parsed))
        })
        .await??;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let uri = SurfaceUri::new(SERVER_NAME, &id.to_string())?;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let inner = Inner { uri: uri.clone(), name, path, format, fonts: self.fonts.clone(), bytes, parsed };
        let surface = DocSurface(Arc::new(inner));
        self.surfaces.locked().insert(uri, surface.clone());
        Ok(surface)
    }

    pub fn close(&self, uri: &SurfaceUri) {
        self.surfaces.locked().remove(uri);
    }

    /// The open surface at `uri`, typed, for data queries.
    pub fn surface(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.surfaces.locked().get(uri).cloned().ok_or_else(|| not_found(uri))
    }
}
