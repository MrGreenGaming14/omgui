use crate::docs::{Fonts, Format, PageSize, Paged, RenderOpts, Result, Rgba, Sniff, invalid, page_at};

struct ImageDoc {
    pixels: ::image::RgbaImage,
}

pub(crate) fn open(format: Format, bytes: &[u8]) -> Result<Box<dyn Paged>> {
    let Sniff::Image(image_format) = format.spec().sniff else { return Err(invalid(format, "not an image format")) };
    let image = ::image::load_from_memory_with_format(bytes, image_format).map_err(|e| invalid(format, e))?;
    Ok(Box::new(ImageDoc { pixels: image.into_rgba8() }))
}

impl Paged for ImageDoc {
    fn page_count(&self) -> usize {
        1
    }

    fn page_size(&self, index: usize) -> Result<PageSize> {
        page_at(&[()], index)?;
        Ok(PageSize { width: self.pixels.width() as f32, height: self.pixels.height() as f32 })
    }

    fn render(&self, index: usize, scale: f32, _: &Fonts, _: &RenderOpts) -> Result<Rgba> {
        let (width, height) = self.page_size(index)?.pixels(scale);
        let data = if (width, height) == self.pixels.dimensions() {
            self.pixels.as_raw().clone()
        } else {
            ::image::imageops::resize(&self.pixels, width, height, ::image::imageops::FilterType::Triangle).into_raw()
        };
        Ok(Rgba { width, height, data })
    }
}

#[cfg(test)]
mod tests;
