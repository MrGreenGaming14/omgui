use super::model::*;
use super::*;
use omgui_util::error::Errc;
use std::io::{Cursor, Write};

const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

fn zip_parts(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// `(id, kind, target)`; a target starting with `http` is external.
fn rels(entries: &[(&str, &str, &str)]) -> Vec<u8> {
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let body: String = entries
        .iter()
        .map(|(id, kind, target)| {
            let mode = if target.starts_with("http") { r#" TargetMode="External""# } else { "" };
            let kind = if kind.starts_with("http") { (*kind).to_owned() } else { format!("{rel}/{kind}") };
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"{mode}/>"#)
        })
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#).into_bytes()
}

fn tree_with(root: &str, attrs: &str, before: &str, shapes: &str, after: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><p:{root} {NS} {attrs}><p:cSld>{before}<p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld>{after}</p:{root}>"#).into_bytes()
}

fn tree(root: &str, shapes: &str) -> Vec<u8> {
    tree_with(root, "", "", shapes, "")
}

fn presentation(slides: usize, extra: &str) -> Vec<u8> {
    let ids: String = (0..slides).map(|i| format!(r#"<p:sldId id="{}" r:id="rId{}"/>"#, 256 + i, i + 1)).collect();
    format!(r#"<p:presentation {NS}><p:sldIdLst>{ids}</p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/>{extra}</p:presentation>"#).into_bytes()
}

fn presentation_rels(slides: usize) -> Vec<u8> {
    let entries: Vec<(String, String)> = (0..slides).map(|i| (format!("rId{}", i + 1), format!("slides/slide{}.xml", i + 1))).collect();
    let refs: Vec<(&str, &str, &str)> = entries.iter().map(|(id, t)| (id.as_str(), "slide", t.as_str())).collect();
    rels(&refs)
}

fn sp(id: u32, name: &str, ph: &str, xfrm: &str, rest: &str) -> String {
    format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr>{xfrm}</p:spPr>{rest}</p:sp>"#)
}

fn xfrm(x: i64, y: i64, cx: i64, cy: i64) -> String {
    format!(r#"<a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>"#)
}

fn png() -> Vec<u8> {
    let mut png = Cursor::new(Vec::new());
    ::image::RgbaImage::from_pixel(4, 4, ::image::Rgba([255, 0, 0, 255])).write_to(&mut png, ::image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn sample() -> Vec<u8> {
    let presentation = format!(
        r#"<p:presentation {NS}><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#
    );
    let first = tree("sld", concat!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="457200" y="274320"/><a:ext cx="10972800" cy="1143000"/></a:xfrm></p:spPr>"#,
        r#"<p:txBody><a:p><a:r><a:rPr sz="4000" b="1"/><a:t>Quarterly results &amp; plans</a:t></a:r></a:p></p:txBody></p:sp>"#,
        r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content 2"/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/>"#,
        r#"<p:txBody><a:p><a:r><a:t>Revenue up</a:t></a:r></a:p><a:p><a:r><a:t>Costs</a:t></a:r><a:br/><a:r><a:t>down</a:t></a:r></a:p><a:p><a:endParaRPr/></a:p></p:txBody></p:sp>"#,
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="4" name="Group 3"/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="1270000" y="4445000"/><a:ext cx="2540000" cy="2540000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm></p:grpSpPr>"#,
        r#"<p:pic><p:nvPicPr><p:cNvPr id="5" name="Picture 4"/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/></p:blipFill><p:spPr><a:xfrm><a:off x="127000" y="0"/><a:ext cx="635000" cy="635000"/></a:xfrm></p:spPr></p:pic></p:grpSp>"#,
    ));
    let second = tree("sld", r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12192000" cy="1270000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>Second</a:t></a:r></a:p></p:txBody></p:sp>"#);
    let layout = tree("sldLayout", r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content Placeholder 2"/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="838200" y="1825625"/><a:ext cx="10515600" cy="4351338"/></a:xfrm></p:spPr></p:sp>"#);
    let notes = tree("notes", r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image"/><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr></p:sp><p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes"/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Speaker notes here</a:t></a:r></a:p></p:txBody></p:sp>"#);
    zip_parts(&[
        ("ppt/presentation.xml", presentation.into_bytes()),
        ("ppt/_rels/presentation.xml.rels", rels(&[("rId2", "slide", "slides/slide1.xml"), ("rId3", "slide", "/ppt/slides/slide2.xml")])),
        ("ppt/slides/slide1.xml", second),
        ("ppt/slides/slide2.xml", first),
        (
            "ppt/slides/_rels/slide2.xml.rels",
            rels(&[
                ("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml"),
                ("rId2", "image", "../media/image1.png"),
                ("rId3", "notesSlide", "../notesSlides/notesSlide1.xml"),
            ]),
        ),
        ("ppt/slideLayouts/slideLayout1.xml", layout),
        ("ppt/notesSlides/notesSlide1.xml", notes),
        ("ppt/media/image1.png", png()),
    ])
}

#[test]
fn a_presentation_round_trips_to_slides_shapes_text_and_pixels() {
    let doc = PptxDoc::parse(&sample()).unwrap();
    assert_eq!((doc.model.size, doc.page_count()), (PageSize { width: 960.0, height: 540.0 }, 2));
    assert_eq!(
        doc.text(),
        "Slide 1\nQuarterly results & plans\nRevenue up\nCosts\ndown\nNotes: Speaker notes here\n\nSlide 2\nSecond\n"
    );
    let shapes = &doc.slides[0].shapes;
    let geometry: Vec<_> = shapes
        .iter()
        .map(|s| (s.id, s.name.as_str(), s.kind, s.x.round(), s.y.round(), s.width.round(), s.height.round()))
        .collect();
    assert_eq!(
        geometry,
        [
            (2, "Title 1", ShapeKind::Text, 36.0, 22.0, 864.0, 90.0),
            (3, "Content 2", ShapeKind::Text, 66.0, 144.0, 828.0, 343.0),
            (5, "Picture 4", ShapeKind::Picture, 120.0, 350.0, 100.0, 100.0),
        ]
    );
    let ElementKind::Shape(title) = &doc.model.slides[0].elements[0].kind else { panic!("title shape") };
    let run = &title.text.as_ref().unwrap().paragraphs[0].runs[0].props;
    assert_eq!((run.size, run.bold, run.color), (40.0, true, Color([0, 0, 0, 255])));
    assert_eq!(shapes[2].image.as_deref(), Some("ppt/media/image1.png"));
    assert_eq!((doc.notes(0).as_deref(), doc.notes(1)), (Some("Speaker notes here"), None));

    let page = doc.render_page(0, 0.5, &Fonts::none()).unwrap();
    assert_eq!((page.width, page.height), (480, 270));
    assert_eq!(page.pixel(85, 200), Some([255, 0, 0, 255]));
    assert_eq!(page.pixel(50, 200), Some([255, 255, 255, 255]));
    let dark = |y0: u32, y1| (y0..y1).any(|y| (0..480).any(|x| page.pixel(x, y).is_some_and(|p| p[0] < 128)));
    assert!(dark(10, 56) && dark(72, 160) && !dark(57, 70));
    assert_eq!(doc.render_page(2, 1.0, &Fonts::none()).unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(PptxDoc::parse(&zip_parts(&[])).err().map(|e| e.code), Some(Errc::Parse));
}

fn theme() -> Vec<u8> {
    format!(
        concat!(
            r#"<a:theme {NS} name="T"><a:themeElements><a:clrScheme name="c">"#,
            r#"<a:dk1><a:srgbClr val="101010"/></a:dk1><a:lt1><a:srgbClr val="FAFAFA"/></a:lt1><a:dk2><a:srgbClr val="202020"/></a:dk2><a:lt2><a:srgbClr val="EEEEEE"/></a:lt2>"#,
            r#"<a:accent1><a:srgbClr val="0000FF"/></a:accent1><a:accent2><a:srgbClr val="00FF00"/></a:accent2><a:accent3><a:srgbClr val="FF0000"/></a:accent3>"#,
            r#"<a:accent4><a:srgbClr val="FFFF00"/></a:accent4><a:accent5><a:srgbClr val="00FFFF"/></a:accent5><a:accent6><a:srgbClr val="FF00FF"/></a:accent6>"#,
            r#"<a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme>"#,
            r#"<a:fontScheme name="f"><a:majorFont><a:latin typeface="Head Font"/></a:majorFont><a:minorFont><a:latin typeface="Body Font"/></a:minorFont></a:fontScheme>"#,
            r#"<a:fmtScheme name="m"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"><a:shade val="50000"/></a:schemeClr></a:solidFill></a:fillStyleLst>"#,
            r#"<a:lnStyleLst><a:ln w="12700" cap="rnd"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="sysDot"/></a:ln></a:lnStyleLst>"#,
            r#"<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst><a:outerShdw blurRad="50800" dist="38100" dir="5400000"><a:srgbClr val="000000"><a:alpha val="40000"/></a:srgbClr></a:outerShdw></a:effectLst></a:effectStyle></a:effectStyleLst>"#,
            r#"<a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
        ),
        NS = NS
    )
    .into_bytes()
}

#[test]
fn masters_layouts_and_theme_resolve_into_slides() {
    let master = tree_with(
        "sldMaster",
        "",
        r#"<p:bg><p:bgRef idx="1001"><a:schemeClr val="accent1"/></p:bgRef></p:bg>"#,
        &[
            sp(2, "Master Title", r#"<p:ph type="title"/>"#, &xfrm(457200, 274638, 8229600, 1143000), ""),
            sp(3, "Master Body", r#"<p:ph type="body" idx="1"/>"#, &xfrm(457200, 1600200, 8229600, 4525963), r#"<p:txBody><a:bodyPr anchor="ctr" lIns="0"/><a:lstStyle/><a:p/></p:txBody>"#),
            sp(9, "Logo Bar", "", &(xfrm(0, 0, 9144000, 254000) + r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:schemeClr val="accent3"/></a:solidFill>"#), ""),
        ]
        .concat(),
        concat!(
            r#"<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>"#,
            r#"<p:txStyles><p:titleStyle><a:lvl1pPr algn="ctr"><a:defRPr sz="4400"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mj-lt"/></a:defRPr></a:lvl1pPr></p:titleStyle>"#,
            r#"<p:bodyStyle><a:lvl1pPr marL="228600" indent="-228600"><a:spcBef><a:spcPts val="1000"/></a:spcBef><a:buFont typeface="Arial"/><a:buChar char="•"/><a:defRPr sz="2800"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/></a:defRPr></a:lvl1pPr>"#,
            r#"<a:lvl2pPr marL="685800"><a:lnSpc><a:spcPct val="90000"/></a:lnSpc><a:buAutoNum type="alphaLcParenR"/><a:defRPr sz="2400"/></a:lvl2pPr></p:bodyStyle><p:otherStyle/></p:txStyles>"#
        ),
    );
    let layout = tree(
        "sldLayout",
        &[
            sp(2, "Title 1", r#"<p:ph type="title"/>"#, "", ""),
            sp(3, "Content", r#"<p:ph idx="1"/>"#, &xfrm(1270000, 1270000, 6350000, 3810000), r#"<p:txBody><a:bodyPr><a:normAutofit fontScale="92500" lnSpcReduction="10000"/></a:bodyPr><a:lstStyle><a:lvl1pPr><a:defRPr sz="2000" b="1"/></a:lvl1pPr></a:lstStyle><a:p/></p:txBody>"#),
            sp(7, "Layout Stripe", "", &xfrm(0, 6604000, 9144000, 254000), r#"<p:style><a:lnRef idx="1"><a:schemeClr val="accent2"/></a:lnRef><a:fillRef idx="2"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="2"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"><a:schemeClr val="lt1"/></a:fontRef></p:style>"#),
        ]
        .concat(),
    );
    let first = tree(
        "sld",
        &[
            sp(2, "Title", r#"<p:ph type="title"/>"#, "", r#"<p:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="en-US"/><a:t>Inherited</a:t></a:r></a:p></p:txBody>"#),
            sp(
                3,
                "Body",
                r#"<p:ph idx="1"/>"#,
                "",
                concat!(
                    r#"<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Point</a:t></a:r></a:p>"#,
                    r#"<a:p><a:pPr lvl="1"/><a:r><a:t>first</a:t></a:r></a:p><a:p><a:pPr lvl="1"/><a:r><a:rPr sz="1200" i="1" u="sng"><a:solidFill><a:schemeClr val="accent1"><a:lumMod val="50000"/></a:schemeClr></a:solidFill><a:hlinkClick r:id="rId3" action="ppaction://hlinksldjump"/></a:rPr><a:t>second</a:t></a:r></a:p>"#,
                    r#"<a:p><a:pPr lvl="1"/><a:endParaRPr/></a:p><a:p><a:pPr lvl="1"/><a:r><a:t>third</a:t></a:r><a:fld id="{X}" type="slidenum"><a:t>‹#›</a:t></a:fld></a:p></p:txBody>"#
                ),
            ),
            sp(
                4,
                "Button",
                "",
                &(xfrm(635000, 5080000, 1270000, 635000) + r#"<a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 25000"/></a:avLst></a:prstGeom>"#),
                r#"<p:style><a:lnRef idx="1"><a:schemeClr val="accent2"/></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent2"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent2"/></a:effectRef><a:fontRef idx="major"><a:schemeClr val="lt1"/></a:fontRef></p:style><p:txBody><a:bodyPr/><a:p><a:r><a:t>Go</a:t></a:r></a:p></p:txBody>"#,
            )
            .replace(r#"name="Button"/>"#, r#"name="Button"><a:hlinkClick r:id="rId4"/></p:cNvPr>"#),
        ]
        .concat(),
    );
    let second = tree_with(
        "sld",
        r#"show="0" showMasterSp="0""#,
        r#"<p:bg><p:bgPr><a:gradFill rotWithShape="1"><a:gsLst><a:gs pos="100000"><a:schemeClr val="accent2"/></a:gs><a:gs pos="0"><a:srgbClr val="000000"/></a:gs></a:gsLst><a:lin ang="5400000" scaled="0"/></a:gradFill><a:effectLst/></p:bgPr></p:bg>"#,
        &sp(2, "Title", r#"<p:ph type="title"/>"#, "", r#"<p:txBody><a:bodyPr/><a:p><a:r><a:t>Swapped</a:t></a:r></a:p></p:txBody>"#),
        r#"<p:clrMapOvr><a:overrideClrMapping bg1="dk1" tx1="lt1" bg2="dk2" tx2="lt2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>"#,
    );
    let sections = r#"<p:extLst><p:ext uri="{521415D9-36F7-43E2-AB2F-B90AF26B5E84}"><p14:sectionLst xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><p14:section name="Intro" id="{A}"><p14:sldIdLst><p14:sldId id="256"/></p14:sldIdLst></p14:section><p14:section name="Backup" id="{B}"><p14:sldIdLst><p14:sldId id="257"/></p14:sldIdLst></p14:section></p14:sectionLst></p:ext></p:extLst>"#;
    let slide_rels = rels(&[
        ("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml"),
        ("rId3", "slide", "slide2.xml"),
        ("rId4", "hyperlink", "https://example.com/deck"),
    ]);
    let bytes = zip_parts(&[
        ("ppt/presentation.xml", presentation(2, sections)),
        ("ppt/_rels/presentation.xml.rels", presentation_rels(2)),
        ("ppt/slides/slide1.xml", first),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels),
        ("ppt/slides/slide2.xml", second),
        ("ppt/slides/_rels/slide2.xml.rels", rels(&[("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml")])),
        ("ppt/slideLayouts/slideLayout1.xml", layout),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", rels(&[("rId1", "slideMaster", "../slideMasters/slideMaster1.xml")])),
        ("ppt/slideMasters/slideMaster1.xml", master),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels", rels(&[("rId1", "theme", "../theme/theme1.xml")])),
        ("ppt/theme/theme1.xml", theme()),
    ]);
    let doc = PptxDoc::parse(&bytes).unwrap();
    let rgb = |c: u32| Color([(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]);
    let slide = &doc.model.slides[0];
    assert_eq!(slide.background, Some(Fill::Solid(rgb(0x0000FF))));
    let names: Vec<_> = slide.elements.iter().map(|e| (e.name.as_str(), e.origin)).collect();
    assert_eq!(
        names,
        [("Logo Bar", Origin::Master), ("Layout Stripe", Origin::Layout), ("Title", Origin::Slide), ("Body", Origin::Slide), ("Button", Origin::Slide)]
    );
    let shape = |i: usize| match &slide.elements[i].kind {
        ElementKind::Shape(s) => s,
        _ => panic!("shape {i}"),
    };
    assert_eq!(shape(0).fill, Fill::Solid(rgb(0xFF0000)));
    let stripe = shape(1);
    assert_eq!(stripe.fill, Fill::Solid(rgb(0x0000BC)));
    let line = stripe.line.as_ref().unwrap();
    assert_eq!((line.width, line.cap, &line.dash, &line.fill), (1.0, LineCap::Round, &Dash::Preset("sysDot".into()), &Fill::Solid(rgb(0x00FF00))));
    let shadow = stripe.shadow.unwrap();
    assert_eq!((shadow.blur, shadow.distance, shadow.direction, shadow.color), (4.0, 3.0, 90.0, Color([0, 0, 0, 102])));

    // Title: geometry from the master (the layout's title has none), style from master txStyles.
    let title = &slide.elements[2];
    assert_eq!((title.xfrm.x, title.xfrm.y.round(), title.xfrm.width), (36.0, 22.0, 648.0));
    let title_text = shape(2).text.as_ref().unwrap();
    let props = &title_text.paragraphs[0].runs[0].props;
    assert_eq!((title_text.paragraphs[0].props.align, props.size, props.font.as_str(), props.color), (Align::Center, 44.0, "Head Font", rgb(0x101010)));

    // Body: layout xfrm and lstStyle over the master's body placeholder and bodyStyle.
    assert_eq!((slide.elements[3].xfrm.x, slide.elements[3].xfrm.width), (100.0, 500.0));
    let body = shape(3).text.as_ref().unwrap();
    assert_eq!((body.body.anchor, body.body.insets.0, body.body.autofit), (Anchor::Middle, 0.0, Autofit::Normal { font_scale: 0.925, line_reduction: 0.1 }));
    let p0 = &body.paragraphs[0];
    assert_eq!((p0.props.margin_left, p0.props.indent, p0.props.space_before), (18.0, -18.0, Spacing::Points(10.0)));
    assert_eq!((p0.runs[0].props.size, p0.runs[0].props.bold, p0.runs[0].props.font.as_str()), (20.0, true, "Body Font"));
    let bullet = p0.bullet.as_ref().unwrap();
    assert_eq!((bullet.text.as_str(), bullet.font.as_deref(), bullet.size), ("•", Some("Arial"), 20.0));
    let bullets: Vec<_> = body.paragraphs.iter().map(|p| p.bullet.as_ref().map(|b| b.text.as_str())).collect();
    assert_eq!(bullets, [Some("•"), Some("a)"), Some("b)"), None, Some("c)")]);
    assert_eq!((body.paragraphs[1].props.level, body.paragraphs[1].props.line_spacing, body.paragraphs[1].runs[0].props.size), (1, Spacing::Percent(0.9), 24.0));
    let second_run = &body.paragraphs[2].runs[0].props;
    assert_eq!(
        (second_run.size, second_run.italic, second_run.underline.as_deref(), second_run.color, &second_run.link),
        (12.0, true, Some("sng"), rgb(0x000080), &Some(LinkTarget::Page(1)))
    );
    let fields: Vec<_> = body.paragraphs[4].runs.iter().map(|r| (r.text.as_str(), &r.kind)).collect();
    assert_eq!(fields, [("third", &RunKind::Text), ("1", &RunKind::Field(Field::SlideNumber))]);

    // Non-placeholder shape: theme style matrix and fontRef, preset geometry and adjusts.
    let button = shape(4);
    assert_eq!(button.geometry, Geometry::Preset { name: "roundRect".into(), adjust: vec![("adj".into(), 25000.0)] });
    assert_eq!((button.fill.clone(), button.shadow), (Fill::Solid(rgb(0x00FF00)), None));
    let go = &button.text.as_ref().unwrap().paragraphs[0].runs[0].props;
    assert_eq!((go.font.as_str(), go.color), ("Head Font", rgb(0xFAFAFA)));
    assert_eq!(
        doc.links(0),
        [
            PageLink { x: 50.0, y: 400.0, width: 100.0, height: 50.0, target: LinkTarget::Url("https://example.com/deck".into()) },
            PageLink { x: 100.0, y: 100.0, width: 500.0, height: 300.0, target: LinkTarget::Page(1) },
        ]
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
    );

    // Second slide: hidden, own gradient background, master shapes hidden, colour map swapped.
    let hidden = &doc.model.slides[1];
    assert!(doc.hidden(1) && !doc.hidden(0));
    let Some(Fill::Gradient(g)) = &hidden.background else { panic!("gradient background") };
    assert_eq!((g.stops.clone(), &g.kind), (vec![(0.0, rgb(0)), (1.0, rgb(0x00FF00))], &GradientKind::Linear { angle: 90.0, scaled: false }));
    assert_eq!(hidden.elements.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Title"]);
    let ElementKind::Shape(swapped) = &hidden.elements[0].kind else { panic!() };
    assert_eq!(swapped.text.as_ref().unwrap().paragraphs[0].runs[0].props.color, rgb(0xFAFAFA));
    assert_eq!(doc.model.sections.iter().map(|s| (s.name.as_str(), s.slides.clone())).collect::<Vec<_>>(), [("Intro", vec![0]), ("Backup", vec![1])]);
    assert_eq!((doc.slides[0].section.as_deref(), doc.slides[1].hidden), (Some("Intro"), true));
}

#[test]
fn groups_tables_charts_smartart_and_media_resolve() {
    let group = concat!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="10" name="Outer"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm rot="5400000" flipH="1"><a:off x="1270000" y="1270000"/><a:ext cx="2540000" cy="1270000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm><a:solidFill><a:srgbClr val="336699"/></a:solidFill></p:grpSpPr>"#,
        r#"<p:sp><p:nvSpPr><p:cNvPr id="11" name="Child"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm flipV="1"><a:off x="635000" y="0"/><a:ext cx="635000" cy="635000"/></a:xfrm><a:custGeom><a:avLst/><a:gdLst><a:gd name="half" fmla="*/ w 1 2"/></a:gdLst><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo><a:pt x="half" y="100"/></a:lnTo><a:arcTo wR="10" hR="10" stAng="0" swAng="5400000"/><a:cubicBezTo><a:pt x="1" y="2"/><a:pt x="3" y="4"/><a:pt x="5" y="6"/></a:cubicBezTo><a:close/></a:path></a:pathLst></a:custGeom><a:grpFill/></p:spPr></p:sp>"#,
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="12" name="Inner"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="635000"/><a:ext cx="635000" cy="635000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm></p:grpSpPr>"#,
        r#"<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="13" name="Line"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr><a:xfrm><a:off x="1270000" y="0"/><a:ext cx="1270000" cy="0"/></a:xfrm><a:prstGeom prst="line"><a:avLst/></a:prstGeom><a:ln w="25400"><a:solidFill><a:srgbClr val="000000"/></a:solidFill><a:tailEnd type="triangle" w="lg"/></a:ln></p:spPr></p:cxnSp></p:grpSp></p:grpSp>"#
    );
    let cell = |text: &str, attrs: &str, pr: &str| format!(r#"<a:tc {attrs}><a:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></a:txBody><a:tcPr {pr}/></a:tc>"#);
    let table = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="20" name="Table"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="3810000"/><a:ext cx="3810000" cy="1143000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}}</a:tableStyleId></a:tblPr><a:tblGrid><a:gridCol w="1270000"/><a:gridCol w="1270000"/><a:gridCol w="1270000"/></a:tblGrid><a:tr h="381000">{}{}{}</a:tr><a:tr h="381000">{}{}{}</a:tr><a:tr h="381000">{}{}{}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        cell("Head", r#"gridSpan="2""#, ""),
        cell("", r#"hMerge="1""#, ""),
        cell("C", "", ""),
        cell("Tall", r#"rowSpan="2""#, r#"marL="0" anchor="ctr""#),
        cell("x", "", ""),
        r#"<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>y</a:t></a:r></a:p></a:txBody><a:tcPr><a:lnR w="38100"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:lnR><a:solidFill><a:srgbClr val="123456"/></a:solidFill></a:tcPr></a:tc>"#,
        cell("", r#"vMerge="1""#, ""),
        cell("z", "", ""),
        cell("w", "", ""),
    );
    let frame = |id: u32, name: &str, uri: &str, data: &str| {
        format!(r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="{id}" name="{name}"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="5080000" y="1270000"/><a:ext cx="2540000" cy="2540000"/></p:xfrm><a:graphic><a:graphicData uri="{uri}">{data}</a:graphicData></a:graphic></p:graphicFrame>"#)
    };
    let chart = frame(30, "Chart", "http://schemas.openxmlformats.org/drawingml/2006/chart", r#"<c:chart xmlns:c="c" r:id="rId2"/>"#);
    let smart = frame(40, "Diagram", "http://schemas.openxmlformats.org/drawingml/2006/diagram", r#"<dgm:relIds xmlns:dgm="d" r:dm="rId3" r:lo="rId9" r:qs="rId9" r:cs="rId9"/>"#);
    let video = r#"<p:pic><p:nvPicPr><p:cNvPr id="50" name="Clip"/><p:cNvPicPr/><p:nvPr><a:videoFile r:link="rId5"/><p:extLst><p:ext uri="{X}"><p14:media xmlns:p14="p14" r:embed="rId5"/></p:ext></p:extLst></p:nvPr></p:nvPicPr><p:blipFill><a:blip r:embed="rId6"><a:alphaModFix amt="50000"/></a:blip><a:srcRect l="10000" r="20000"/><a:stretch/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="1270000"/></a:xfrm></p:spPr></p:pic>"#;
    let slide = tree("sld", &[group, &table, &chart, &smart, video].concat());
    let chart_xml = concat!(
        r#"<c:chartSpace xmlns:c="c" xmlns:a="a"><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>Sales</a:t></a:r></a:p></c:rich></c:tx></c:title><c:autoTitleDeleted val="0"/><c:plotArea><c:barChart><c:barDir val="col"/><c:grouping val="stacked"/><c:varyColors val="0"/>"#,
        r#"<c:ser><c:idx val="0"/><c:order val="0"/><c:tx><c:strRef><c:f>S!B1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>North</c:v></c:pt></c:strCache></c:strRef></c:tx>"#,
        r#"<c:cat><c:strRef><c:strCache><c:ptCount val="3"/><c:pt idx="0"><c:v>Q1</c:v></c:pt><c:pt idx="1"><c:v>Q2</c:v></c:pt><c:pt idx="2"><c:v>Q3</c:v></c:pt></c:strCache></c:strRef></c:cat>"#,
        r#"<c:val><c:numRef><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="3"/><c:pt idx="0"><c:v>1.5</c:v></c:pt><c:pt idx="2"><c:v>4</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser>"#,
        r#"<c:ser><c:idx val="1"/><c:tx><c:v>South</c:v></c:tx><c:spPr><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></c:spPr><c:dPt><c:idx val="1"/><c:spPr><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></c:spPr></c:dPt><c:val><c:numLit><c:ptCount val="2"/><c:pt idx="0"><c:v>2</c:v></c:pt><c:pt idx="1"><c:v>3</c:v></c:pt></c:numLit></c:val></c:ser>"#,
        r#"</c:barChart><c:catAx><c:axId val="1"/><c:delete val="0"/><c:axPos val="b"/></c:catAx><c:valAx><c:axId val="2"/><c:delete val="1"/><c:axPos val="l"/></c:valAx></c:plotArea><c:legend><c:legendPos val="b"/></c:legend></c:chart></c:chartSpace>"#
    );
    let data = r#"<dgm:dataModel xmlns:dgm="d" xmlns:dsp="s"><dgm:extLst><a:ext xmlns:a="a" uri="x"><dsp:dataModelExt relId="rId4" minVer="x"/></a:ext></dgm:extLst></dgm:dataModel>"#;
    let drawing = format!(
        r#"<dsp:drawing xmlns:dsp="s" {NS}><dsp:spTree><dsp:nvGrpSpPr><dsp:cNvPr id="0" name=""/><dsp:cNvGrpSpPr/></dsp:nvGrpSpPr><dsp:grpSpPr/><dsp:sp modelId="{{M}}"><dsp:nvSpPr><dsp:cNvPr id="0" name=""/><dsp:cNvSpPr/></dsp:nvSpPr><dsp:spPr><a:xfrm><a:off x="127000" y="254000"/><a:ext cx="1270000" cy="635000"/></a:xfrm><a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></dsp:spPr><dsp:txBody><a:bodyPr/><a:p><a:r><a:t>Node</a:t></a:r></a:p></dsp:txBody><dsp:txXfrm><a:off x="127000" y="254000"/><a:ext cx="1270000" cy="317500"/></dsp:txXfrm></dsp:sp></dsp:spTree></dsp:drawing>"#
    );
    let bytes = zip_parts(&[
        ("ppt/presentation.xml", presentation(1, "")),
        ("ppt/_rels/presentation.xml.rels", presentation_rels(1)),
        ("ppt/slides/slide1.xml", slide),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            rels(&[
                ("rId2", "chart", "../charts/chart1.xml"),
                ("rId3", "diagramData", "../diagrams/data1.xml"),
                ("rId4", "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing", "../diagrams/drawing1.xml"),
                ("rId5", "video", "../media/clip.mp4"),
                ("rId6", "image", "../media/poster.png"),
            ]),
        ),
        ("ppt/charts/chart1.xml", chart_xml.as_bytes().to_vec()),
        ("ppt/diagrams/data1.xml", data.as_bytes().to_vec()),
        ("ppt/diagrams/drawing1.xml", drawing.into_bytes()),
        ("ppt/media/poster.png", png()),
    ]);
    let doc = PptxDoc::parse(&bytes).unwrap();
    let rgb = |c: u32| Color([(c >> 16) as u8, (c >> 8) as u8, c as u8, 255]);
    let elements = &doc.model.slides[0].elements;

    // Group: the group keeps its rotation/flip; children are mapped through chOff/chExt.
    let outer = &elements[0];
    assert_eq!(outer.xfrm, Xfrm { x: 100.0, y: 100.0, width: 200.0, height: 100.0, rotation: 90.0, flip_h: true, flip_v: false });
    let ElementKind::Group(children) = &outer.kind else { panic!("group") };
    assert_eq!(children[0].xfrm, Xfrm { x: 200.0, y: 100.0, width: 100.0, height: 50.0, rotation: 0.0, flip_h: false, flip_v: true });
    let ElementKind::Shape(child) = &children[0].kind else { panic!() };
    assert_eq!(child.fill, Fill::Solid(rgb(0x336699)));
    let Geometry::Custom(paths) = &child.geometry else { panic!("custom geometry") };
    assert_eq!(
        paths[0].commands,
        [
            PathCommand::MoveTo(0.0, 0.0),
            PathCommand::LineTo(317500.0, 100.0),
            PathCommand::ArcTo { wr: 10.0, hr: 10.0, start: 0.0, sweep: 90.0 },
            PathCommand::CubicTo((1.0, 2.0), (3.0, 4.0), (5.0, 6.0)),
            PathCommand::Close
        ]
    );
    let ElementKind::Group(inner) = &children[1].kind else { panic!("inner group") };
    assert_eq!((children[1].xfrm.x, children[1].xfrm.y, children[1].xfrm.width), (100.0, 150.0, 100.0));
    assert_eq!((inner[0].xfrm.x, inner[0].xfrm.y, inner[0].xfrm.width, inner[0].xfrm.height), (200.0, 150.0, 100.0, 0.0));
    let ElementKind::Shape(connector) = &inner[0].kind else { panic!() };
    let line = connector.line.as_ref().unwrap();
    assert!(connector.connector);
    assert_eq!((line.width, line.tail.as_ref().map(|t| (t.kind.as_str(), t.width.as_str()))), (2.0, Some(("triangle", "lg"))));

    // Table: merges, Medium Style 2 - Accent 1 header/banding, explicit overrides.
    let ElementKind::Table(table) = &elements[1].kind else { panic!("table") };
    assert_eq!((table.columns.as_slice(), table.rows[0].height), (&[100.0, 100.0, 100.0][..], 30.0));
    let spans: Vec<Vec<_>> =
        table.rows.iter().map(|r| r.cells.iter().map(|c| (c.grid_span, c.row_span, c.h_merge, c.v_merge)).collect()).collect();
    assert_eq!(spans[0][..2], [(2, 1, false, false), (1, 1, true, false)]);
    assert_eq!((spans[1][0], spans[2][0]), ((1, 2, false, false), (1, 1, false, true)));
    let fills: Vec<Vec<_>> = table.rows.iter().map(|r| r.cells.iter().map(|c| c.fill.clone()).collect()).collect();
    assert_eq!((&fills[0][0], &fills[1][1], &fills[1][2], &fills[2][1]), (&Fill::Solid(rgb(0x4472C4)), &Fill::Solid(rgb(0xCFD5EA)), &Fill::Solid(rgb(0x123456)), &Fill::Solid(rgb(0xE9EBF5))));
    let head = &table.rows[0].cells[0];
    let head_run = &head.text.paragraphs[0].runs[0].props;
    assert_eq!((head_run.bold, head_run.color), (true, rgb(0xFFFFFF)));
    assert_eq!(table.rows[1].cells[1].text.paragraphs[0].runs[0].props.color, rgb(0x000000));
    let border = |r: usize, c: usize, side: usize| table.rows[r].cells[c].borders[side].as_ref().map(|l| (l.width, l.fill.clone()));
    assert_eq!(border(0, 0, 3), Some((3.0, Fill::Solid(rgb(0xFFFFFF)))));
    assert_eq!(border(1, 1, 0), Some((1.0, Fill::Solid(rgb(0xFFFFFF)))));
    assert_eq!(border(1, 2, 1), Some((3.0, Fill::Solid(rgb(0xFF0000)))));
    let tall = &table.rows[1].cells[0];
    assert_eq!((tall.margins.0, tall.text.body.anchor, tall.text.body.insets.0), (0.0, Anchor::Middle, 0.0));

    // Chart cache.
    let ElementKind::Chart(chart) = &elements[2].kind else { panic!("chart") };
    assert_eq!((chart.title.as_deref(), chart.legend), (Some("Sales"), Some(LegendPosition::Bottom)));
    let plot = &chart.plots[0];
    assert_eq!((&plot.kind, plot.grouping.as_str()), (&ChartKind::Bar { horizontal: false }, "stacked"));
    let north = &plot.series[0];
    assert_eq!((north.name.as_deref(), north.categories.as_slice(), north.values.as_slice()), (Some("North"), &["Q1".to_owned(), "Q2".into(), "Q3".into()][..], &[Some(1.5), None, Some(4.0)][..]));
    assert_eq!((north.color, north.point_colors.len()), (rgb(0x4472C4), 0));
    let south = &plot.series[1];
    assert_eq!((south.name.as_deref(), south.color, south.point_colors.clone()), (Some("South"), rgb(0xFF0000), vec![rgb(0xFF0000), rgb(0x00FF00)]));
    assert_eq!(chart.axes.iter().map(|a| (a.kind.as_str(), a.deleted)).collect::<Vec<_>>(), [("catAx", false), ("valAx", true)]);
    assert_eq!(doc.slides[0].shapes.iter().find(|s| s.kind == ShapeKind::Chart).map(|s| s.paragraphs.clone()), Some(vec!["Sales".to_owned()]));

    // SmartArt: the drawing part's shapes, offset into the frame.
    let ElementKind::Group(nodes) = &elements[3].kind else { panic!("smartart") };
    assert_eq!((nodes[0].xfrm.x, nodes[0].xfrm.y, nodes[0].xfrm.width), (410.0, 120.0, 100.0));
    let ElementKind::Shape(node) = &nodes[0].kind else { panic!() };
    assert_eq!((node.fill.clone(), node.text.as_ref().unwrap().rect.map(|r| r.height)), (Fill::Solid(rgb(0x4472C4)), Some(25.0)));

    // Media: poster picture with crop/alpha and the video it starts.
    let ElementKind::Picture(clip) = &elements[4].kind else { panic!("picture") };
    assert_eq!((clip.fill.image.as_deref(), clip.fill.crop, clip.fill.alpha), (Some("ppt/media/poster.png"), (0.1, 0.0, 0.2, 0.0), 0.5));
    assert_eq!(clip.media, Some(Media { kind: MediaKind::Video, target: Some("ppt/media/clip.mp4".into()) }));
    assert!(doc.model.media.contains_key("ppt/media/poster.png"));
    assert_eq!(doc.notices(0), Vec::<String>::new());
}

#[test]
fn a_broken_slide_becomes_an_error_page_and_unsupported_content_is_listed() {
    let good = |text: &str| tree("sld", &sp(2, "Title", r#"<p:ph type="title"/>"#, &xfrm(0, 0, 9144000, 1270000), &format!(r#"<p:txBody><a:bodyPr/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody>"#)));
    let mut broken = good("Two");
    broken.truncate(broken.len() / 2);
    let extras = concat!(
        r#"<mc:AlternateContent xmlns:mc="mc"><mc:Choice Requires="am3d"><p:graphicFrame/></mc:Choice><mc:Fallback><p:pic><p:nvPicPr><p:cNvPr id="7" name="Model"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/></p:blipFill><p:spPr/></p:pic></mc:Fallback></mc:AlternateContent>"#,
        r#"<p:contentPart r:id="rId3"/>"#,
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="8" name="Sheet"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="1" cy="1"/></p:xfrm><a:graphic><a:graphicData uri="ole"><p:oleObj progId="Excel.Sheet.12" r:id="rId4"><p:embed/></p:oleObj></a:graphicData></a:graphic></p:graphicFrame>"#
    );
    let third = tree("sld", &(String::from_utf8(good("Three")).unwrap().split("</p:spTree>").next().unwrap().split("<p:spTree>").nth(1).unwrap().to_owned() + extras));
    let bytes = zip_parts(&[
        ("ppt/presentation.xml", presentation(3, "")),
        ("ppt/_rels/presentation.xml.rels", presentation_rels(3)),
        ("ppt/slides/slide1.xml", good("One")),
        ("ppt/slides/slide2.xml", broken),
        ("ppt/slides/slide3.xml", third),
        ("ppt/slides/_rels/slide3.xml.rels", rels(&[("rId2", "image", "../media/model.png")])),
        ("ppt/media/model.png", png()),
    ]);
    let doc = PptxDoc::parse(&bytes).unwrap();
    assert_eq!(doc.page_count(), 3);
    assert_eq!(doc.text(), "Slide 1\nOne\n\nSlide 2\n\nSlide 3\nThree\n");
    assert!(doc.notices(0).is_empty());
    let broken_notices = doc.notices(1);
    assert!(broken_notices.len() == 1 && broken_notices[0].starts_with("slide could not be read: invalid PPTX file: ppt/slides/slide2.xml"), "{broken_notices:?}");
    assert!(doc.slides[1].error.is_some() && doc.model.slides[1].elements.is_empty());
    assert_eq!(
        doc.notices(2),
        [
            "3D model requiring \"am3d\" is shown as its fallback",
            "ink (p:contentPart) is not drawn",
            "OLE object Sheet (Excel.Sheet.12) has no preview picture and is not drawn",
        ]
    );
    assert_eq!(doc.model.slides[2].elements.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Title", "Model"]);
    for index in 0..3 {
        let page = doc.render_page(index, 0.25, &Fonts::none()).unwrap();
        assert_eq!((page.width, page.height), (180, 135));
    }
}

#[test]
fn deeply_nested_groups_are_capped_with_a_notice() {
    let nest = |levels: usize| {
        let open = r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="9" name="G"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>"#.repeat(levels);
        let inner = sp(2, "Inner", "", &xfrm(0, 0, 9144000, 6858000), "");
        let inner = inner.replace("</p:spPr>", r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></p:spPr>"#);
        let deck = zip_parts(&[
            ("ppt/presentation.xml", presentation(1, "")),
            ("ppt/_rels/presentation.xml.rels", presentation_rels(1)),
            ("ppt/slides/slide1.xml", tree("sld", &format!("{open}{inner}{}", "</p:grpSp>".repeat(levels)))),
        ]);
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let doc = PptxDoc::parse(&deck).unwrap();
                let page = doc.render_page(0, 0.1, &Fonts::none()).unwrap();
                (doc.notices(0), page.pixel(page.width / 2, page.height / 2))
            })
            .unwrap()
            .join()
            .unwrap()
    };
    let (notices, _) = nest(300);
    assert_eq!(notices, [format!("groups nested deeper than {} levels are not shown", parse::MAX_GROUP_DEPTH)]);
    let (notices, pixel) = nest(10);
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(pixel, Some([255, 0, 0, 255]));
}
