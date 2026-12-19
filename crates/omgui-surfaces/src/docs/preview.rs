use super::{Fonts, Format, Paged, Rgba, invalid, open_pages, request};
use omgui_util_api::error::{Errc, Result};
use std::path::Path;

pub const MAX_PREVIEW_EDGE: u32 = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocPreview {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub pages: usize,
}

pub fn preview_page(pages: &dyn Paged, fonts: &Fonts, max_edge: u32) -> Result<DocPreview> {
    let count = pages.page_count();
    if count == 0 {
        return Err(request("the document has no pages"));
    }
    let size = pages.page_size(0)?;
    let longest = size.width.max(size.height);
    if !(size.width.is_finite() && size.height.is_finite() && longest > 0.0) {
        return Err(request("the first page has no usable size"));
    }
    let max_edge = max_edge.clamp(1, MAX_PREVIEW_EDGE);
    let scale = (max_edge as f32 / longest).min(1.0);
    let (width, height) = size.pixels(1.0);
    let picture = fit(pages.render_page(0, scale, fonts)?, max_edge)?;
    Ok(DocPreview { png: picture.to_png()?, width, height, pages: count })
}

fn fit(picture: Rgba, max_edge: u32) -> Result<Rgba> {
    let longest = picture.width.max(picture.height);
    if longest <= max_edge {
        return Ok(picture);
    }
    let side = |edge: u32| ((u64::from(edge) * u64::from(max_edge)).div_ceil(u64::from(longest)) as u32).clamp(1, max_edge);
    let (width, height) = (side(picture.width), side(picture.height));
    let image = ::image::RgbaImage::from_raw(picture.width, picture.height, picture.data)
        .ok_or_else(|| request("the page picture is malformed"))?;
    let data = ::image::imageops::resize(&image, width, height, ::image::imageops::FilterType::Triangle).into_raw();
    Ok(Rgba { width, height, data })
}

pub fn preview_bytes(name: &str, bytes: &[u8], fonts: &Fonts, max_edge: u32) -> Result<DocPreview> {
    let name = Path::new(name).file_name().map_or(Path::new(name), Path::new);
    let format = Format::detect(name, bytes)
        .ok_or_else(|| omgui_util_api::error::err(Errc::Unsupported, format!("unsupported file type `{}`", name.display())))?;
    let pages = open_pages(format, bytes)?;
    if pages.page_count() == 0 {
        return Err(invalid(format, "no pages"));
    }
    let mut preview = preview_page(&*pages, fonts, max_edge)?;
    if format.is_image() {
        preview.pages = 0;
    }
    Ok(preview)
}

#[cfg(test)]
mod tests;
