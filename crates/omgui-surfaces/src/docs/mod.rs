pub mod docx;
mod images;
mod ooxml;
pub mod pdf;
pub mod pptx;
pub mod raster;
pub mod source;
mod server;
pub mod xlsx;

pub use raster::{DocPalette, DocTypography, Fonts, RenderOpts};
pub use server::{DataQuery, DocSurface, DocsServer, SERVER_NAME};

use ::image::ImageFormat;
use omgui_util::error::{Errc, Error, Result};
use serde_json::Value;
use std::path::Path;

pub(crate) fn invalid(format: Format, message: impl std::fmt::Display) -> Error {
    Error::new(Errc::Parse, format!("invalid {format} file: {message}"))
}

pub(crate) fn request(message: impl Into<String>) -> Error {
    Error::new(Errc::InvalidArgument, message)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Pdf,
    Xlsx,
    Docx,
    Pptx,
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
}

#[derive(Clone, Copy, Debug)]
pub enum Sniff {
    Magic(&'static [u8]),
    ZipPart(&'static [u8]),
    Image(ImageFormat),
}

pub struct DocFormat {
    pub format: Format,
    pub name: &'static str,
    pub mime: &'static str,
    pub exts: &'static [&'static str],
    pub sniff: Sniff,
    pub open: fn(Format, &[u8]) -> Result<Box<dyn Paged>>,
}

macro_rules! formats {
    ($($format:ident $name:literal $mime:expr, [$($ext:literal),*], $sniff:expr, $open:expr;)*) => {
        pub static FORMATS: &[DocFormat] = &[$(DocFormat {
            format: Format::$format, name: $name, mime: $mime, exts: &[$($ext),*], sniff: $sniff, open: $open,
        }),*];
    };
}

macro_rules! parse {
    ($doc:ty) => {
        |_, bytes| Ok(Box::new(<$doc>::parse(bytes)?))
    };
}

formats! {
    Pdf "PDF" "application/pdf", ["pdf"], Sniff::Magic(b"%PDF-"), parse!(pdf::PdfDoc);
    Xlsx "XLSX" "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", ["xlsx", "xlsm"], Sniff::ZipPart(b"xl/workbook.xml"), parse!(xlsx::XlsxDoc);
    Docx "DOCX" "application/vnd.openxmlformats-officedocument.wordprocessingml.document", ["docx"], Sniff::ZipPart(b"word/document.xml"), parse!(docx::DocxDoc);
    Pptx "PPTX" "application/vnd.openxmlformats-officedocument.presentationml.presentation", ["pptx"], Sniff::ZipPart(b"ppt/presentation.xml"), parse!(pptx::PptxDoc);
    Png "PNG" "image/png", ["png"], Sniff::Image(ImageFormat::Png), images::open;
    Jpeg "JPEG" "image/jpeg", ["jpg", "jpeg"], Sniff::Image(ImageFormat::Jpeg), images::open;
    Gif "GIF" "image/gif", ["gif"], Sniff::Image(ImageFormat::Gif), images::open;
    Webp "WebP" "image/webp", ["webp"], Sniff::Image(ImageFormat::WebP), images::open;
    Bmp "BMP" "image/bmp", ["bmp"], Sniff::Image(ImageFormat::Bmp), images::open;
}

impl Format {
    pub fn spec(self) -> &'static DocFormat {
        FORMATS.iter().find(|f| f.format == self).expect("every format is registered")
    }

    pub fn mime(self) -> &'static str {
        self.spec().mime
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        FORMATS.iter().find(|f| f.mime.eq_ignore_ascii_case(mime)).map(|f| f.format)
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        FORMATS.iter().find(|f| f.exts.iter().any(|e| e.eq_ignore_ascii_case(ext))).map(|f| f.format)
    }

    pub fn detect(path: &Path, bytes: &[u8]) -> Option<Self> {
        Self::from_path(path).or_else(|| Self::sniff(bytes))
    }

    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        let image = ::image::guess_format(bytes).ok();
        let zip = bytes.starts_with(b"PK\x03\x04");
        let matches = |sniff: Sniff| match sniff {
            Sniff::Magic(magic) => bytes.starts_with(magic),
            Sniff::ZipPart(part) => zip && bytes.windows(part.len()).any(|w| w == part),
            Sniff::Image(format) => image == Some(format),
        };
        FORMATS.iter().find(|f| matches(f.sniff)).map(|f| f.format)
    }

    pub fn is_image(self) -> bool {
        matches!(self.spec().sniff, Sniff::Image(_))
    }
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.spec().name)
    }
}

pub use crate::pixels::RgbaImage as Rgba;

#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

impl PageSize {
    pub fn pixels(self, scale: f32) -> (u32, u32) {
        let px = |v: f32| ((v * scale).round() as u32).max(1);
        (px(self.width), px(self.height))
    }
}

/// One click step of a page's animation: the effects it starts run for `duration_ms` in total.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct AnimationStep {
    pub duration_ms: u32,
    /// Starts without a click, right after the previous step (or as the slide opens for the first step).
    pub auto: bool,
    /// What the step does, for agents and the step list: "Fade in Title 1", "Fly out Picture 3", …
    pub summary: Vec<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransitionKind { Cut, Fade, Push, Wipe, Cover, Uncover, Split, Zoom }

/// The transition into a page, with the direction its kind uses.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub duration_ms: u32,
    /// Unit vector the incoming page moves along (push, wipe, cover, uncover); `(0, 0)` when the kind has none.
    pub direction: (f32, f32),
}

/// A page's builds and the transition into it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct PageAnimation {
    pub steps: Vec<AnimationStep>,
    pub transition: Option<Transition>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "target")]
pub enum LinkTarget { Url(String), Page(usize) }

/// A clickable region of a page, in page points.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct PageLink {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub target: LinkTarget,
}

pub trait Paged: Send + Sync {
    fn page_count(&self) -> usize;

    fn page_size(&self, index: usize) -> Result<PageSize>;

    fn render(&self, index: usize, scale: f32, fonts: &Fonts, opts: &RenderOpts) -> Result<Rgba>;

    fn render_page(&self, index: usize, scale: f32, fonts: &Fonts) -> Result<Rgba> {
        self.render(index, scale, fonts, &RenderOpts::default())
    }

    fn query(&self, _query: &DataQuery) -> Option<Result<Value>> {
        None
    }

    /// The builds and transition of page `index`; `None` for pages that never animate.
    fn animation(&self, _index: usize) -> Option<PageAnimation> {
        None
    }

    /// Page `index` part-way through its animation: `step` click steps are complete and the
    /// next one has run for `elapsed_ms` (0 = not started). With no animation this is `render`.
    fn render_frame(&self, index: usize, scale: f32, fonts: &Fonts, opts: &RenderOpts, _step: usize, _elapsed_ms: u32) -> Result<Rgba> {
        self.render(index, scale, fonts, opts)
    }

    /// Clickable regions of page `index`.
    fn links(&self, _index: usize) -> Vec<PageLink> {
        Vec::new()
    }

    /// Speaker notes of page `index`.
    fn notes(&self, _index: usize) -> Option<String> {
        None
    }

    /// Whether page `index` is hidden in presentation (decks); viewers show it dimmed.
    fn hidden(&self, _index: usize) -> bool {
        false
    }

    /// Problems on page `index` a viewer should show: a parse error, or content that isn't drawn.
    fn notices(&self, _index: usize) -> Vec<String> {
        Vec::new()
    }

    /// Laid-out lines of text on page `index` in page points, for search highlighting.
    fn text_boxes(&self, _index: usize) -> Vec<TextBox> {
        Vec::new()
    }
}

/// One laid-out line of text on a page, in page points.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TextBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub text: String,
}

pub(crate) fn json<T: serde::Serialize + ?Sized>(value: &T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub(crate) fn page_at<T>(pages: &[T], index: usize) -> Result<&T> {
    let count = pages.len();
    pages.get(index).ok_or_else(|| request(format!("page {index} is out of range, the document has {count}")))
}

pub fn open_pages(format: Format, bytes: &[u8]) -> Result<Box<dyn Paged>> {
    (format.spec().open)(format, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_detected_by_extension_mime_and_magic() {
        let mut zip = b"PK\x03\x04....".to_vec();
        zip.extend_from_slice(b"word/document.xml");
        let png = crate::pixels::encode_png(1, 1, &[0; 4]).unwrap();
        let cases: &[(&str, &[u8], Option<Format>)] = &[
            ("upload", &zip, Some(Format::Docx)),
            ("a.PDF", b"", Some(Format::Pdf)),
            ("b.xlsm", b"", Some(Format::Xlsx)),
            ("c.jpeg", b"", Some(Format::Jpeg)),
            ("noext", b"%PDF-1.7", Some(Format::Pdf)),
            ("noext", b"PK\x03\x04 other zip", None),
            ("noext", &png, Some(Format::Png)),
            ("notes.txt", b"plain", None),
        ];
        for (path, bytes, want) in cases {
            assert_eq!(Format::detect(Path::new(path), bytes), *want, "{path}");
        }
        for spec in FORMATS {
            assert_eq!(Format::from_mime(&spec.mime.to_uppercase()), Some(spec.format));
            assert_eq!(spec.format.to_string(), spec.name);
        }
        assert!(Format::Gif.is_image() && !Format::Pptx.is_image());
    }
}
