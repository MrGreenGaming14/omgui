mod anim;
mod chart;
mod draw_chart;
mod geometry;
pub mod model;
mod parse;
mod render;
mod table;
mod text;
mod text_layout;
mod theme;
mod timing;
mod xml;

use crate::docs::raster::Fonts;
use crate::docs::{DataQuery, PageAnimation, PageLink, PageSize, Paged, RenderOpts, Result, Rgba, TextBox, json, page_at};
use model::{Element, ElementKind, LinkTarget, Presentation, SlideModel};
use std::fmt::Write as _;

#[derive(Clone, Debug)]
pub struct PptxDoc {
    model: Presentation,
    slides: Vec<Slide>,
}

/// The `slides` query's view of a slide.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Slide {
    pub index: usize,
    pub title: Option<String>,
    pub body: Vec<String>,
    pub notes: Option<String>,
    pub shapes: Vec<Shape>,
    pub hidden: bool,
    pub section: Option<String>,
    /// Why the slide could not be read.
    pub error: Option<String>,
    /// Summaries of the effects each click step runs, in order.
    pub builds: Vec<Vec<String>>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ShapeKind {
    Text,
    Picture,
    Table,
    Chart,
    #[default]
    Other,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Shape {
    pub id: u32,
    pub name: String,
    pub kind: ShapeKind,
    pub placeholder: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub paragraphs: Vec<String>,
    pub image: Option<String>,
}

fn is_title(placeholder: Option<&str>) -> bool {
    matches!(placeholder, Some("title" | "ctrTitle"))
}

fn text_paragraphs(text: &model::TextBody) -> impl Iterator<Item = String> + '_ {
    text.paragraphs.iter().map(|p| p.runs.iter().map(|r| r.text.as_str()).collect())
}

fn flatten<'a>(elements: &'a [Element], out: &mut Vec<&'a Element>) {
    for e in elements {
        match &e.kind {
            ElementKind::Group(children) => flatten(children, out),
            _ => out.push(e),
        }
    }
}

fn shape_view(e: &Element) -> Shape {
    let (kind, paragraphs, image) = match &e.kind {
        ElementKind::Shape(s) => {
            let paragraphs: Vec<String> = s.text.as_ref().map(|t| text_paragraphs(t).collect()).unwrap_or_default();
            let text = e.placeholder.is_some() || paragraphs.iter().any(|p| !p.trim().is_empty());
            (if text { ShapeKind::Text } else { ShapeKind::Other }, paragraphs, None)
        }
        ElementKind::Picture(p) => (ShapeKind::Picture, Vec::new(), p.fill.image.clone()),
        ElementKind::Table(t) => {
            let rows = t
                .rows
                .iter()
                .map(|row| {
                    let cells: Vec<String> = row
                        .cells
                        .iter()
                        .map(|c| text_paragraphs(&c.text).filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join(" "))
                        .collect();
                    cells.join(" | ")
                })
                .collect();
            (ShapeKind::Table, rows, None)
        }
        ElementKind::Chart(c) => (ShapeKind::Chart, c.title.iter().cloned().collect(), None),
        ElementKind::Group(_) => (ShapeKind::Other, Vec::new(), None),
    };
    Shape {
        id: e.id,
        name: e.name.clone(),
        kind,
        placeholder: e.placeholder.as_ref().map(|p| p.kind.clone()),
        x: e.xfrm.x,
        y: e.xfrm.y,
        width: e.xfrm.width,
        height: e.xfrm.height,
        paragraphs,
        image,
    }
}

fn joined_text<'a>(paragraphs: impl Iterator<Item = &'a String>) -> Option<String> {
    let lines: Vec<&str> = paragraphs.map(String::as_str).filter(|p| !p.trim().is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn slide_view(model: &Presentation, slide: &SlideModel) -> Slide {
    let mut leaves = Vec::new();
    let own: Vec<Element> = slide.elements.iter().filter(|e| e.origin == model::Origin::Slide).cloned().collect();
    flatten(&own, &mut leaves);
    let shapes: Vec<Shape> = leaves.into_iter().map(shape_view).collect();
    let title_at = shapes.iter().position(|s| is_title(s.placeholder.as_deref()));
    let title = title_at.and_then(|i| joined_text(shapes[i].paragraphs.iter()));
    let body = shapes
        .iter()
        .enumerate()
        .filter(|&(i, s)| {
            Some(i) != title_at && matches!(s.kind, ShapeKind::Text | ShapeKind::Table) && s.placeholder.as_deref() != Some("sldNum")
        })
        .flat_map(|(_, s)| s.paragraphs.iter().filter(|p| !p.trim().is_empty()).cloned())
        .collect();
    Slide {
        index: slide.index,
        title,
        body,
        notes: slide.notes.clone(),
        shapes,
        hidden: slide.hidden,
        section: slide.section.and_then(|i| model.sections.get(i)).map(|s| s.name.clone()),
        error: slide.error.clone(),
        builds: anim::SlideAnimation::new(model, slide).steps().into_iter().map(|s| s.summary).collect(),
    }
}

impl PptxDoc {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let model = parse::parse_presentation(bytes)?;
        let slides = model.slides.iter().map(|s| slide_view(&model, s)).collect();
        Ok(Self { model, slides })
    }

    /// The resolved presentation model the renderer and animation engine draw from.
    pub fn model(&self) -> &Presentation {
        &self.model
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for slide in &self.slides {
            if !out.is_empty() {
                out.push('\n');
            }
            let _ = writeln!(out, "Slide {}", slide.index + 1);
            for line in slide.title.iter().chain(&slide.body) {
                let _ = writeln!(out, "{line}");
            }
            if let Some(notes) = &slide.notes {
                let _ = writeln!(out, "Notes: {notes}");
            }
        }
        out
    }
}

fn collect_links(elements: &[Element], out: &mut Vec<PageLink>) {
    for e in elements.iter().filter(|e| !e.hidden) {
        let x = &e.xfrm;
        let mut push = |target: &LinkTarget| {
            if !out.iter().any(|l| l.target == *target && (l.x, l.y, l.width, l.height) == (x.x, x.y, x.width, x.height)) {
                out.push(PageLink { x: x.x, y: x.y, width: x.width, height: x.height, target: target.clone() });
            }
        };
        if let Some(target) = &e.link {
            push(target);
        }
        match &e.kind {
            ElementKind::Shape(s) => {
                for run in s.text.iter().flat_map(|t| &t.paragraphs).flat_map(|p| &p.runs) {
                    if let Some(target) = &run.props.link {
                        push(target);
                    }
                }
            }
            ElementKind::Group(children) => collect_links(children, out),
            _ => {}
        }
    }
}

impl Paged for PptxDoc {
    fn page_count(&self) -> usize {
        self.model.slides.len()
    }

    fn page_size(&self, index: usize) -> Result<PageSize> {
        page_at(&self.model.slides, index).map(|_| self.model.size)
    }

    fn query(&self, query: &DataQuery) -> Option<Result<serde_json::Value>> {
        Some(match query {
            DataQuery::Text { page: Some(index) } => page_at(&self.slides, *index).and_then(json),
            DataQuery::Text { page: None } => json(&self.text()),
            DataQuery::Slides => json(&self.slides),
            _ => return None,
        })
    }

    /// The slide as edited: every shape shown, no animation applied.
    fn render(&self, index: usize, scale: f32, fonts: &Fonts, opts: &RenderOpts) -> Result<Rgba> {
        let slide = page_at(&self.model.slides, index)?;
        render::render_slide(&self.model, slide, scale, fonts, opts, &|_| model::ShapeState::default(), &|_, _| None)
    }

    fn animation(&self, index: usize) -> Option<PageAnimation> {
        let slide = self.model.slides.get(index)?;
        let steps = anim::SlideAnimation::new(&self.model, slide).steps();
        let transition = slide.transition.as_ref().map(|t| anim::transition(t).0);
        (!steps.is_empty() || transition.is_some()).then_some(PageAnimation { steps, transition })
    }

    fn render_frame(&self, index: usize, scale: f32, fonts: &Fonts, opts: &RenderOpts, step: usize, elapsed_ms: u32) -> Result<Rgba> {
        let slide = page_at(&self.model.slides, index)?;
        let frame = anim::SlideAnimation::new(&self.model, slide).frame(step, elapsed_ms);
        render::render_slide(&self.model, slide, scale, fonts, opts, &|id| frame.shape(id), &|id, i| frame.paragraph(id, i))
    }

    fn text_boxes(&self, index: usize) -> Vec<TextBox> {
        let Some(slide) = self.model.slides.get(index) else { return Vec::new() };
        // Same faces the viewer renders with, loaded once per process.
        static FONTS: std::sync::LazyLock<Fonts> = std::sync::LazyLock::new(Fonts::system);
        render::text_boxes(&self.model, slide, &FONTS)
    }

    fn links(&self, index: usize) -> Vec<PageLink> {
        let mut out = Vec::new();
        if let Some(slide) = self.model.slides.get(index) {
            collect_links(&slide.elements, &mut out);
        }
        out
    }

    fn notes(&self, index: usize) -> Option<String> {
        self.model.slides.get(index)?.notes.clone()
    }

    fn hidden(&self, index: usize) -> bool {
        self.model.slides.get(index).is_some_and(|s| s.hidden)
    }

    fn notices(&self, index: usize) -> Vec<String> {
        let Some(slide) = self.model.slides.get(index) else { return Vec::new() };
        let transition = slide.transition.as_ref().and_then(|t| anim::transition(t).1);
        slide
            .error
            .iter()
            .map(|e| format!("slide could not be read: {e}"))
            .chain(slide.unsupported.iter().cloned())
            .chain(render::notices(slide))
            .chain(transition)
            .chain(anim::SlideAnimation::new(&self.model, slide).notices())
            .collect()
    }
}

#[cfg(test)]
mod tests;
