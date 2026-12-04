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
pub(crate) mod tests {
    use super::*;
    use std::io::Write as _;

    fn zip_parts(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn rels(entries: &[(&str, &str, &str)]) -> Vec<u8> {
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let body: String = entries
            .iter()
            .map(|(id, kind, target)| format!(r#"<Relationship Id="{id}" Type="{rel}/{kind}" Target="{target}"/>"#))
            .collect();
        format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#).into_bytes()
    }

    const R: &str = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

    fn names(parts: &[Part]) -> Vec<&str> {
        parts.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn ooxml_parts_are_ordered_paged_and_pretty_printed() {
        let slide = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><a:t xml:space="preserve"> Q&amp;A  </a:t><a:t> </a:t><a:off x="1"  y="2"/><a:e></a:e></p:cSld></p:sld>"#;
        let pptx = zip_parts(&[
            ("[Content_Types].xml", b"<Types/>".to_vec()),
            ("_rels/.rels", rels(&[("rId1", "officeDocument", "ppt/presentation.xml")])),
            ("ppt/presentation.xml", format!(r#"<p:presentation xmlns:p="urn:p" {R}><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#).into_bytes()),
            ("ppt/_rels/presentation.xml.rels", rels(&[("rId2", "slide", "slides/slide2.xml"), ("rId3", "slide", "slides/slide10.xml"), ("rId4", "theme", "theme/theme1.xml")])),
            ("ppt/slides/slide2.xml", slide.to_vec()),
            ("ppt/slides/slide10.xml", slide.to_vec()),
            ("ppt/slideMasters/slideMaster1.xml", b"<m/>".to_vec()),
            ("ppt/slideLayouts/slideLayout10.xml", b"<l/>".to_vec()),
            ("ppt/slideLayouts/slideLayout2.xml", b"<l/>".to_vec()),
            ("ppt/theme/theme1.xml", b"<t/>".to_vec()),
            ("ppt/media/image1.png", b"\x89PNG".to_vec()),
        ]);
        let listed = parts(Format::Pptx, &pptx).unwrap();
        assert_eq!(names(&listed), [
            "ppt/slides/slide10.xml", "ppt/slides/slide2.xml", "ppt/slideLayouts/slideLayout2.xml", "ppt/slideLayouts/slideLayout10.xml",
            "ppt/slideMasters/slideMaster1.xml", "ppt/theme/theme1.xml", "_rels/.rels", "ppt/_rels/presentation.xml.rels",
            "[Content_Types].xml", "ppt/presentation.xml",
        ]);
        assert!(listed.iter().all(|p| p.language == "xml"));
        for page in 0..2 {
            let part = part_for_page(Format::Pptx, &pptx, page).unwrap();
            assert_eq!(page_for_part(Format::Pptx, &pptx, &part), Some(page));
        }
        assert_eq!(part_for_page(Format::Pptx, &pptx, 2), None);
        assert_eq!(page_for_part(Format::Pptx, &pptx, "ppt/theme/theme1.xml"), None);
        assert_eq!(part_text(Format::Pptx, &pptx, "ppt/slides/slide2.xml").unwrap(), concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<p:sld xmlns:p=\"urn:p\" xmlns:a=\"urn:a\">\n",
            "  <p:cSld>\n",
            "    <a:t xml:space=\"preserve\"> Q&amp;A  </a:t>\n",
            "    <a:t> </a:t>\n",
            "    <a:off x=\"1\"  y=\"2\"/>\n",
            "    <a:e></a:e>\n",
            "  </p:cSld>\n",
            "</p:sld>\n",
        ));
        assert_eq!(part_text(Format::Pptx, &pptx, "ppt/media/image1.png").unwrap_err().code, Errc::InvalidArgument);
        assert_eq!(part_text(Format::Pptx, &pptx, "ppt/slides/slide9.xml").unwrap_err().code, Errc::NotFound);

        let docx = zip_parts(&[
            ("_rels/.rels", rels(&[("rId1", "officeDocument", "word/document.xml")])),
            ("word/styles.xml", b"<s/>".to_vec()),
            ("word/_rels/document.xml.rels", rels(&[])),
            ("word/document.xml", b"<w:document xmlns:w=\"urn:w\"/>".to_vec()),
            ("word/theme/theme1.xml", b"<t/>".to_vec()),
        ]);
        let listed = parts(Format::Docx, &docx).unwrap();
        assert_eq!(names(&listed), ["word/document.xml", "word/theme/theme1.xml", "_rels/.rels", "word/_rels/document.xml.rels", "word/styles.xml"]);
        assert_eq!(part_for_page(Format::Docx, &docx, 3).as_deref(), Some("word/document.xml"));
        assert_eq!(page_for_part(Format::Docx, &docx, "word/document.xml"), Some(0));

        let xlsx = zip_parts(&[
            ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
            ("xl/workbook.xml", format!(r#"<workbook {R}><sheets><sheet name="B" sheetId="2" r:id="rId2"/><sheet name="C" sheetId="3" r:id="rId3"/><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#).into_bytes()),
            ("xl/_rels/workbook.xml.rels", rels(&[("rId1", "worksheet", "worksheets/sheet1.xml"), ("rId2", "worksheet", "worksheets/sheet2.xml"), ("rId3", "chartsheet", "chartsheets/sheet1.xml")])),
            ("xl/worksheets/sheet1.xml", b"<worksheet/>".to_vec()),
            ("xl/worksheets/sheet2.xml", b"<worksheet/>".to_vec()),
            ("xl/chartsheets/sheet1.xml", b"<chartsheet/>".to_vec()),
            ("xl/styles.xml", b"<styleSheet/>".to_vec()),
        ]);
        let listed = parts(Format::Xlsx, &xlsx).unwrap();
        assert_eq!(names(&listed)[..2], ["xl/worksheets/sheet2.xml", "xl/worksheets/sheet1.xml"]);
        assert_eq!(part_for_page(Format::Xlsx, &xlsx, 1).as_deref(), Some("xl/worksheets/sheet1.xml"));
        assert_eq!(page_for_part(Format::Xlsx, &xlsx, "xl/worksheets/sheet2.xml"), Some(0));

        let huge = format!("<w:document xmlns:w=\"urn:w\"><w:t>{}</w:t></w:document>", "x".repeat(MAX_TEXT));
        let docx = zip_parts(&[("word/document.xml", huge.into_bytes())]);
        let error = part_text(Format::Docx, &docx, "word/document.xml").unwrap_err();
        assert_eq!(error.code, Errc::InvalidArgument);
        assert!(error.msg.contains("8 MiB"), "{error}");
        assert!(!has_source(Format::Png) && has_source(Format::Pdf));
        assert_eq!(parts(Format::Png, b"").unwrap_err().code, Errc::InvalidArgument);
    }

    #[test]
    fn pretty_printing_deep_nesting_is_bounded() {
        // 200k nested elements: 1.4 MiB of XML that would indent to ~40 GiB.
        let n = 200_000;
        let xml = format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
        let out = pretty_xml(&xml).unwrap();
        assert!(out.len() <= MAX_TEXT + 2 * n + 8, "{}", out.len());
        let docx = zip_parts(&[("word/document.xml", xml.into_bytes())]);
        let error = part_text(Format::Docx, &docx, "word/document.xml").unwrap_err();
        assert_eq!(error.code, Errc::InvalidArgument);
        assert!(error.msg.contains("8 MiB"), "{error}");
    }

    /// A one-page PDF whose page content is an array of a FlateDecode stream and a plain one.
    pub(crate) fn tiny_pdf() -> Vec<u8> {
        let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        deflate.write_all(b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET").unwrap();
        let packed = deflate.finish().unwrap();
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        let mut object = |pdf: &mut Vec<u8>, body: &[u8]| {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };
        object(&mut pdf, b"<< /Type /Catalog /Pages 2 0 R >>");
        object(&mut pdf, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        object(&mut pdf, b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [4 0 R 5 0 R] >>");
        let mut flated = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", packed.len()).into_bytes();
        flated.extend_from_slice(&packed);
        flated.extend_from_slice(b"\nendstream");
        object(&mut pdf, &flated);
        object(&mut pdf, b"<< /Length 8 >>\nstream\n0 0 m S\nendstream");
        let xref = pdf.len();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1);
        for offset in &offsets {
            table.push_str(&format!("{offset:010} 00000 n \n"));
        }
        table.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1));
        pdf.extend_from_slice(table.as_bytes());
        pdf
    }

    #[test]
    fn pdf_parts_decode_page_streams_and_list_objects() {
        let pdf = tiny_pdf();
        let listed = parts(Format::Pdf, &pdf).unwrap();
        assert_eq!(names(&listed), ["page 1", "objects"]);
        assert!(listed.iter().all(|p| p.language == "pdf"));
        let page = part_text(Format::Pdf, &pdf, "page 1").unwrap();
        assert!(page.starts_with("BT /F1 12 Tf 72 700 Td (Hello) Tj ET"), "{page}");
        assert!(page.contains("0 0 m S"), "{page}");
        let objects = part_text(Format::Pdf, &pdf, "objects").unwrap();
        assert!(objects.contains("/Catalog") && objects.contains("/FlateDecode") && objects.contains("stream ("), "{objects}");
        assert!(!objects.contains("Hello"));
        assert_eq!(part_for_page(Format::Pdf, &pdf, 0).as_deref(), Some("page 1"));
        assert_eq!(page_for_part(Format::Pdf, &pdf, "page 1"), Some(0));
        assert_eq!((part_for_page(Format::Pdf, &pdf, 1), page_for_part(Format::Pdf, &pdf, "page 2")), (None, None));
        assert_eq!(part_text(Format::Pdf, &pdf, "page 2").unwrap_err().code, Errc::NotFound);
    }
}
