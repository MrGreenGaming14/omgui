//! The source behind a document: OOXML package parts as indented XML, PDF page content streams and objects.

use crate::docs::ooxml::{Package, each_element, find_attr, xml_reader};
use crate::docs::{Format, invalid, request};
use omgui_util::error::{Errc, Error, Result};
use quick_xml::events::Event;
use std::fmt::Write;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::Object;
use std::io::Cursor;

/// Largest text `part_text` returns.
pub const MAX_TEXT: usize = 8 << 20;

const OBJECTS: &str = "objects";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Part {
    pub name: String,
    /// "xml", "pdf", "html" or "text".
    pub language: &'static str,
}

pub fn has_source(format: Format) -> bool {
    matches!(format, Format::Pdf | Format::Docx | Format::Xlsx | Format::Pptx)
}

pub fn parts(format: Format, bytes: &[u8]) -> Result<Vec<Part>> {
    match format {
        Format::Pdf => {
            let count = open_pdf(bytes)?.pages().len();
            let pages = (1..=count).map(|n| Part { name: format!("page {n}"), language: "pdf" });
            Ok(pages.chain([Part { name: OBJECTS.into(), language: "pdf" }]).collect())
        }
        Format::Docx | Format::Xlsx | Format::Pptx => {
            let zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| invalid(format, e))?;
            let names = zip.file_names().map(|n| n.map(|n| n.into_owned())).collect::<std::result::Result<Vec<_>, _>>();
            let mut names: Vec<String> = names.map_err(|e| invalid(format, e))?.into_iter().filter(|n| is_xml(n)).collect();
            let pages = page_parts(format, bytes)?;
            names.sort_by_cached_key(|name| (rank(name, &pages), pages.iter().position(|p| p == name), natural(name)));
            Ok(names.into_iter().map(|name| Part { name, language: "xml" }).collect())
        }
        _ => Err(no_source(format)),
    }
}

pub fn part_text(format: Format, bytes: &[u8], part: &str) -> Result<String> {
    let text = match format {
        Format::Pdf => pdf_text(bytes, part)?,
        Format::Docx | Format::Xlsx | Format::Pptx => {
            if !is_xml(part) {
                return Err(request(format!("{part} is a binary part, not XML")));
            }
            let mut package = Package::open(bytes, format)?;
            let data = package.read(part)?.ok_or_else(|| missing(format, part))?;
            if data.len() > MAX_TEXT {
                return Err(too_big(part, data.len()));
            }
            let xml = std::str::from_utf8(&data).map_err(|_| invalid(format, format!("{part} is not UTF-8 XML")))?;
            pretty_xml(xml).map_err(|m| invalid(format, format!("{part}: {m}")))?
        }
        _ => return Err(no_source(format)),
    };
    limit(part, text)
}

pub fn part_for_page(format: Format, bytes: &[u8], page: usize) -> Option<String> {
    match format {
        Format::Pdf => (page < open_pdf(bytes).ok()?.pages().len()).then(|| format!("page {}", page + 1)),
        Format::Docx => page_parts(format, bytes).ok()?.into_iter().next(),
        Format::Xlsx | Format::Pptx => page_parts(format, bytes).ok()?.into_iter().nth(page),
        _ => None,
    }
}

pub fn page_for_part(format: Format, bytes: &[u8], part: &str) -> Option<usize> {
    match format {
        Format::Pdf => {
            let n: usize = part.strip_prefix("page ")?.parse().ok()?;
            (n >= 1 && n <= open_pdf(bytes).ok()?.pages().len()).then(|| n - 1)
        }
        Format::Docx | Format::Xlsx | Format::Pptx => {
            let pages = page_parts(format, bytes).ok()?;
            let index = pages.iter().position(|p| p == part)?;
            Some(if format == Format::Docx { 0 } else { index })
        }
        _ => None,
    }
}

fn open_pdf(bytes: &[u8]) -> Result<Pdf> {
    Pdf::new(bytes.to_vec()).map_err(|_| invalid(Format::Pdf, "not a readable PDF document"))
}

fn no_source(format: Format) -> Error {
    request(format!("{format} files have no source"))
}

fn missing(format: Format, part: &str) -> Error {
    Error::new(Errc::NotFound, format!("the {format} file has no part `{part}`"))
}

fn limit(part: &str, text: String) -> Result<String> {
    if text.len() > MAX_TEXT {
        return Err(too_big(part, text.len()));
    }
    Ok(text)
}

fn too_big(part: &str, len: usize) -> Error {
    let size = len as f64 / f64::from(1 << 20);
    request(format!("{part} is {size:.1} MiB of text, more than the {} MiB limit", MAX_TEXT >> 20))
}

fn is_xml(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    ["xml", "rels", "vml"].iter().any(|x| ext.eq_ignore_ascii_case(x))
}

/// The parts holding the document's pages, in page order: slides, worksheets, or the main document.
fn page_parts(format: Format, bytes: &[u8]) -> Result<Vec<String>> {
    let mut package = Package::open(bytes, format)?;
    let main = package.rels("")?.into_iter().find(|r| r.kind.ends_with("/officeDocument")).map(|r| r.target);
    let Some(main) = main else { return Ok(Vec::new()) };
    let (list, kind) = match format {
        Format::Docx => return Ok(vec![main]),
        Format::Pptx => ("sldId", "/slide"),
        _ => ("sheet", "/worksheet"),
    };
    let rels = package.rels(&main)?;
    let ids = package.parsed(&main, |xml| {
        let mut ids = Vec::new();
        each_element(xml, |e| {
            if e.local_name().as_ref() == list
                && let Some(id) = find_attr(e, |k| k.as_ref().ends_with(":id"))?
            {
                ids.push(id.into_owned());
            }
            Ok(())
        })?;
        Ok(ids)
    })?;
    let target = |id: &String| rels.iter().find(|r| &r.id == id && r.kind.ends_with(kind)).map(|r| r.target.clone());
    Ok(ids.unwrap_or_default().iter().filter_map(target).collect())
}

fn rank(name: &str, pages: &[String]) -> u8 {
    let file = name.rsplit('/').next().unwrap_or(name);
    if pages.iter().any(|p| p == name) {
        0
    } else if name.ends_with(".rels") {
        4
    } else if name.contains("Layouts/") {
        1
    } else if name.contains("Masters/") {
        2
    } else if file.starts_with("theme") {
        3
    } else {
        5
    }
}

/// Sort key comparing digit runs by value, so `slide10` follows `slide9`.
fn natural(name: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let text_end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let digits_end = rest[text_end..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |i| text_end + i);
        key.push((rest[..text_end].to_owned(), rest[text_end..digits_end].parse().unwrap_or(0)));
        rest = &rest[digits_end..];
    }
    key
}

/// Re-indents XML with two spaces per level, keeping markup, attributes, namespaces and text verbatim.
/// Stops once the output passes `MAX_TEXT`, so deep nesting cannot blow up the indentation quadratically;
/// the caller's `limit` then rejects the over-long result.
fn pretty_xml(xml: &str) -> std::result::Result<String, String> {
    let mut reader = xml_reader(xml);
    let mut out = String::with_capacity(xml.len() + xml.len() / 4);
    let mut depth = 0usize;
    // Whether the current line ends in an open tag whose content has not started, and whether text was written in it.
    let (mut open, mut inline) = (false, false);
    let mut pending_space = String::new();
    let utf8 = |s: &str| Ok::<_, String>(s.to_owned());
    let newline = |out: &mut String, depth: usize| {
        if !out.is_empty() {
            out.push('\n');
        }
        out.extend(std::iter::repeat_n("  ", depth));
    };
    loop {
        if out.len() > MAX_TEXT {
            return Ok(out);
        }
        let event = reader.read_event().map_err(|e| e.to_string())?;
        if !matches!(event, Event::Text(_)) && !matches!(event, Event::End(_)) {
            pending_space.clear();
        }
        match event {
            Event::Eof => break,
            Event::Start(e) => {
                newline(&mut out, depth);
                write!(out, "<{}>", utf8(&e)?).ok();
                depth += 1;
                (open, inline) = (true, false);
            }
            Event::End(e) => {
                depth = depth.saturating_sub(1);
                if open && !inline {
                    out.push_str(&pending_space);
                } else if !inline {
                    newline(&mut out, depth);
                }
                pending_space.clear();
                write!(out, "</{}>", utf8(&e)?).ok();
                (open, inline) = (false, false);
            }
            Event::Empty(e) => {
                newline(&mut out, depth);
                write!(out, "<{}/>", utf8(&e)?).ok();
                (open, inline) = (false, false);
            }
            Event::Text(t) => {
                let text = utf8(&t)?;
                if text.trim().is_empty() && !inline {
                    pending_space.push_str(&text);
                } else {
                    out.push_str(&std::mem::take(&mut pending_space));
                    out.push_str(&text);
                    inline = true;
                }
            }
            Event::GeneralRef(r) => {
                write!(out, "&{};", utf8(&r)?).ok();
                inline = true;
            }
            Event::CData(c) => {
                write!(out, "<![CDATA[{}]]>", utf8(&c)?).ok();
                inline = true;
            }
            Event::Comment(c) => {
                newline(&mut out, depth);
                write!(out, "<!--{}-->", utf8(&c)?).ok();
            }
            Event::Decl(d) => {
                newline(&mut out, depth);
                write!(out, "<?{}?>", utf8(&d)?).ok();
            }
            Event::PI(p) => {
                newline(&mut out, depth);
                write!(out, "<?{}?>", utf8(&p)?).ok();
            }
            Event::DocType(d) => {
                newline(&mut out, depth);
                write!(out, "<!DOCTYPE {}>", utf8(&d)?).ok();
            }
        }
    }
    out.push('\n');
    Ok(out)
}

fn pdf_text(bytes: &[u8], part: &str) -> Result<String> {
    let pdf = open_pdf(bytes)?;
    if part == OBJECTS {
        let mut out = String::new();
        for (n, object) in pdf.objects().into_iter().enumerate() {
            match object {
                Object::Stream(stream) => {
                    writeln!(out, "% object {}\n{}\nstream ({} bytes)\n", n + 1, stream.dict(), stream.raw_data().len()).ok();
                }
                other => {
                    writeln!(out, "% object {}\n{other}\n", n + 1).ok();
                }
            }
            if out.len() > MAX_TEXT {
                break;
            }
        }
        return Ok(out);
    }
    let count = pdf.pages().len();
    let index = part
        .strip_prefix("page ")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| (1..=count).contains(n))
        .ok_or_else(|| missing(Format::Pdf, part))?;
    let stream = pdf.pages()[index - 1].page_stream().unwrap_or_default();
    Ok(String::from_utf8_lossy(stream).into_owned())
}

#[cfg(test)]
pub(crate) mod tests;
