//! Slide drawing on the shared `raster::Canvas`: backgrounds, solid boxes, pictures, table and chart
//! frames, wrapped text in run colours.

use super::model::*;
use crate::docs::raster::{Canvas, Fonts};
use crate::docs::{PageSize, RenderOpts, Result, Rgba};

type Rect32 = (f32, f32, f32, f32);

pub(crate) fn render_slide(doc: &Presentation, slide: &SlideModel, scale: f32, fonts: &Fonts, opts: &RenderOpts) -> Result<Rgba> {
    let (width, height) = doc.size.pixels(scale);
    let page = match &slide.background {
        Some(Fill::Solid(c)) => *c,
        Some(Fill::Gradient(g)) => g.stops.first().map_or(opts.palette.page, |s| s.1),
        _ => opts.palette.page,
    };
    let mut canvas = Canvas::new(width, height, page);
    if let Some(error) = &slide.error {
        let size = opts.typography.slide * scale;
        let max = (doc.size.width - 2.0 * 36.0) * scale;
        let mut top = 36.0 * scale;
        for line in fonts.wrap(error, size, false, max.max(1.0)) {
            canvas.draw_text(fonts, opts.text(size), 36.0 * scale, top, line);
            top += fonts.line_height(size);
        }
        return Ok(canvas.into_rgba());
    }
    for element in &slide.elements {
        draw(doc, &mut canvas, fonts, opts, element, scale);
    }
    Ok(canvas.into_rgba())
}

fn placeholder_box(element: &Element, slide: PageSize) -> Option<Rect32> {
    let x = &element.xfrm;
    if x.width > 0.0 && x.height > 0.0 {
        return Some((x.x, x.y, x.width, x.height));
    }
    let ph = element.placeholder.as_ref()?;
    let (w, h) = (slide.width, slide.height);
    Some(if matches!(ph.kind.as_str(), "title" | "ctrTitle") {
        (w * 0.05, h * 0.04, w * 0.9, h * 0.16)
    } else {
        (w * 0.05, h * 0.24, w * 0.9, h * 0.7)
    })
}

fn draw(doc: &Presentation, canvas: &mut Canvas, fonts: &Fonts, opts: &RenderOpts, element: &Element, scale: f32) {
    if element.hidden {
        return;
    }
    if let ElementKind::Group(children) = &element.kind {
        for child in children {
            draw(doc, canvas, fonts, opts, child, scale);
        }
        return;
    }
    let Some((x, y, w, h)) = placeholder_box(element, doc.size) else { return };
    let px = (x * scale, y * scale, w * scale, h * scale);
    match &element.kind {
        ElementKind::Shape(shape) => {
            if let Fill::Solid(c) = shape.fill {
                canvas.fill_rect(px.0, px.1, px.2, px.3, c);
            }
            if let Some(line) = &shape.line
                && let Fill::Solid(c) = line.fill
                && !shape.connector
            {
                canvas.stroke_rect(px.0, px.1, px.2, px.3, line.width * scale, c);
            }
            if let Some(text) = &shape.text {
                draw_text(canvas, fonts, text, px, scale);
            }
        }
        ElementKind::Picture(pic) => draw_picture(doc, canvas, opts, pic.fill.image.as_deref(), px),
        ElementKind::Table(table) => {
            let mut top = px.1;
            for row in &table.rows {
                let mut left = px.0;
                let rh = row.height * scale;
                for (cell, cw) in row.cells.iter().zip(&table.columns) {
                    let cw = cw * scale;
                    if let Fill::Solid(c) = cell.fill
                        && !cell.h_merge
                        && !cell.v_merge
                    {
                        canvas.fill_rect(left, top, cw, rh, c);
                    }
                    canvas.stroke_rect(left, top, cw, rh, scale, opts.palette.grid);
                    if !cell.h_merge && !cell.v_merge {
                        draw_text(canvas, fonts, &cell.text, (left, top, cw, rh), scale);
                    }
                    left += cw;
                }
                top += rh;
            }
        }
        ElementKind::Chart(_) => canvas.stroke_rect(px.0, px.1, px.2, px.3, scale, opts.palette.grid),
        ElementKind::Group(_) => {}
    }
}

fn draw_picture(doc: &Presentation, canvas: &mut Canvas, opts: &RenderOpts, path: Option<&str>, (x, y, w, h): Rect32) {
    let decoded = path.and_then(|p| doc.media.get(p)).and_then(|bytes| ::image::load_from_memory(bytes).ok());
    match decoded {
        Some(img) => {
            let img = img.into_rgba8();
            canvas.blit(&Rgba { width: img.width(), height: img.height(), data: img.into_raw() }, x, y, w, h)
        }
        None => canvas.fill_rect(x, y, w, h, opts.palette.rule),
    }
}

fn draw_text(canvas: &mut Canvas, fonts: &Fonts, text: &TextBody, (x, y, w, _): Rect32, scale: f32) {
    let (l, t, r, _) = text.body.insets;
    let font_scale = match text.body.autofit {
        Autofit::Normal { font_scale, .. } => font_scale,
        _ => 1.0,
    };
    let left = x + l * scale;
    let max_width = (w - (l + r) * scale).max(1.0);
    let bottom = canvas.height() as f32;
    let mut top = y + t * scale;
    for paragraph in &text.paragraphs {
        let props = paragraph.runs.first().map_or(&paragraph.end, |r| &r.props);
        let size = props.size * font_scale * scale;
        let mut line_text: String = paragraph.runs.iter().map(|r| r.text.as_str()).collect();
        if let Some(b) = &paragraph.bullet {
            line_text = format!("{} {line_text}", b.text);
        }
        let style = crate::docs::raster::TextStyle { size, bold: props.bold, color: props.color };
        for line in line_text.split('\n') {
            let wrapped = fonts.wrap(line, size, props.bold, max_width);
            let lines = if wrapped.is_empty() { vec![""] } else { wrapped };
            for line in lines {
                if top >= bottom {
                    return;
                }
                if !line.is_empty() {
                    canvas.draw_text(fonts, style, left, top, line);
                }
                top += fonts.line_height(size);
            }
        }
    }
}
