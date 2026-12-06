use crate::docs::{Fonts, Format, PageSize, Paged, json, open_pages, request, source};
use crate::{mode_error, not_found};
use async_trait::async_trait;
use bytes::Bytes;
use omgui_contracts_base::surface::{Document, Frame, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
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
    /// The file's source: with neither field, the list of parts; else one part's text, by name or by page.
    Source {
        #[serde(default)]
        part: Option<String>,
        #[serde(default)]
        page: Option<usize>,
    },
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
        let Loaded { format, parsed, bytes } = &*loaded;
        if let DataQuery::Info = query {
            let pages = (0..parsed.page_count()).map(|i| parsed.page_size(i)).collect::<Result<_>>()?;
            return json(&DocInfo { uri, name, path, format: *format, mime: format.mime(), pages });
        }
        if let DataQuery::Source { part, page } = query {
            return source_answer(*format, bytes, part, page);
        }
        let what = match query {
            DataQuery::Info => "info",
            DataQuery::Text { .. } => "page text",
            DataQuery::Sheets => "sheets",
            DataQuery::Cells { .. } => "cells",
            DataQuery::Outline => "outline",
            DataQuery::Slides => "slides",
            DataQuery::Source { .. } => "source",
        };
        parsed.query(&query).unwrap_or_else(|| Err(request(format!("{format} files have no {what}"))))
    }

    fn mode_error(&self) -> Error {
        mode_error(&self.0.uri, SurfaceMode::Document)
    }
}

fn source_answer(format: Format, bytes: &[u8], part: Option<String>, page: Option<usize>) -> Result<Value> {
    #[derive(Serialize)]
    struct Listed {
        name: String,
        language: &'static str,
        page: Option<usize>,
    }
    if !source::has_source(format) {
        return Err(request(format!("{format} files have no source")));
    }
    let part = match (part, page) {
        (Some(part), _) => part,
        (None, Some(page)) => source::part_for_page(format, bytes, page)
            .ok_or_else(|| request(format!("page {page} is out of range or has no source part")))?,
        (None, None) => {
            let parts = source::parts(format, bytes)?.into_iter();
            let listed: Vec<Listed> = parts
                .map(|p| Listed { page: source::page_for_part(format, bytes, &p.name), name: p.name, language: p.language })
                .collect();
            return json(&listed);
        }
    };
    let text = source::part_text(format, bytes, &part)?;
    let language = if format == Format::Pdf { "pdf" } else { "xml" };
    Ok(serde_json::json!({ "part": part, "language": language, "page": source::page_for_part(format, bytes, &part), "text": text }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_queries_list_parts_and_answer_text_by_part_or_page() {
        let query: DataQuery = serde_json::from_value(json!({ "kind": "source", "page": 0 })).unwrap();
        assert_eq!(query, DataQuery::Source { part: None, page: Some(0) });
        let pdf = source::tests::tiny_pdf();
        let listed = source_answer(Format::Pdf, &pdf, None, None).unwrap();
        assert_eq!(listed, json!([{ "name": "page 1", "language": "pdf", "page": 0 }, { "name": "objects", "language": "pdf", "page": null }]));
        let by_page = source_answer(Format::Pdf, &pdf, None, Some(0)).unwrap();
        assert_eq!((&by_page["part"], &by_page["language"], &by_page["page"]), (&json!("page 1"), &json!("pdf"), &json!(0)));
        assert!(by_page["text"].as_str().unwrap().contains("(Hello) Tj"));
        let objects = source_answer(Format::Pdf, &pdf, Some("objects".into()), None).unwrap();
        assert_eq!(objects["page"], Value::Null);
        assert_eq!(source_answer(Format::Pdf, &pdf, None, Some(4)).unwrap_err().code, Errc::InvalidArgument);
        assert_eq!(source_answer(Format::Png, b"", None, None).unwrap_err().code, Errc::InvalidArgument);
    }
}
