//! `a:tbl`: grid, merges, cell fills/borders/margins and table styles (`tableStyles.xml` or the
//! built-in Medium Style 2 and Medium Style 3 families).

use super::model::*;
use super::parse::{Loader, Scope, emu_attr, pt};
use super::text::TextLayer;
use super::xml::{self, Node};

/// Built-in "Medium Style 2" ids and the scheme colour each is drawn in.
const MEDIUM_STYLE_2: [(&str, &str); 7] = [
    ("{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}", "dk1"),
    ("{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}", "accent1"),
    ("{21E4AEA4-8DFA-4A89-87EB-49C32662AFE8}", "accent2"),
    ("{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}", "accent3"),
    ("{00A15C55-8517-42AA-B614-E9B94910E393}", "accent4"),
    ("{7DF18680-E054-41AD-8BC1-D1AEF772440D}", "accent5"),
    ("{93296810-A885-4BE3-A3E7-6D5BEEA58F35}", "accent6"),
];

/// Office's Medium Style 2 definition with `ACC` for the style's colour.
fn medium_style_2(accent: &str) -> Node {
    let ln = |w: u32| format!(r#"<a:ln w="{w}" cmpd="sng"><a:solidFill><a:schemeClr val="lt1"/></a:solidFill></a:ln>"#);
    let fill = |tint: &str| format!(r#"<a:fill><a:solidFill><a:schemeClr val="ACC">{tint}</a:schemeClr></a:solidFill></a:fill>"#);
    let inner = ln(12700);
    let all_borders: String =
        ["left", "right", "top", "bottom", "insideH", "insideV"].iter().map(|s| format!("<a:{s}>{inner}</a:{s}>")).collect();
    let strong = r#"<a:tcTxStyle b="on"><a:fontRef idx="minor"><a:prstClr val="black"/></a:fontRef><a:schemeClr val="lt1"/></a:tcTxStyle>"#;
    let band = format!(r#"<a:tcStyle><a:tcBdr/>{}</a:tcStyle>"#, fill(r#"<a:tint val="40000"/>"#));
    let xml = format!(
        concat!(
            r#"<a:tblStyle xmlns:a="a"><a:wholeTbl><a:tcTxStyle><a:fontRef idx="minor"><a:prstClr val="black"/></a:fontRef><a:schemeClr val="dk1"/></a:tcTxStyle>"#,
            r#"<a:tcStyle><a:tcBdr>{borders}</a:tcBdr>{whole}</a:tcStyle></a:wholeTbl>"#,
            r#"<a:band1H>{band}</a:band1H><a:band2H><a:tcStyle><a:tcBdr/></a:tcStyle></a:band2H>"#,
            r#"<a:band1V>{band}</a:band1V><a:band2V><a:tcStyle><a:tcBdr/></a:tcStyle></a:band2V>"#,
            r#"<a:lastCol>{strong}<a:tcStyle><a:tcBdr/>{solid}</a:tcStyle></a:lastCol>"#,
            r#"<a:firstCol>{strong}<a:tcStyle><a:tcBdr/>{solid}</a:tcStyle></a:firstCol>"#,
            r#"<a:lastRow>{strong}<a:tcStyle><a:tcBdr><a:top>{thick}</a:top></a:tcBdr>{solid}</a:tcStyle></a:lastRow>"#,
            r#"<a:firstRow>{strong}<a:tcStyle><a:tcBdr><a:bottom>{thick}</a:bottom></a:tcBdr>{solid}</a:tcStyle></a:firstRow></a:tblStyle>"#
        ),
        borders = all_borders,
        whole = fill(r#"<a:tint val="20000"/>"#),
        band = band,
        strong = strong,
        solid = fill(""),
        thick = ln(38100),
    )
    .replace("ACC", accent);
    xml::parse(&xml).expect("the built-in table style is well-formed")
}

/// Built-in "Medium Style 3" ids and the scheme colour each is drawn in.
const MEDIUM_STYLE_3: [(&str, &str); 7] = [
    ("{8EC20E35-A176-4012-BC5E-935CFFF8708E}", "dk1"),
    ("{6E25E649-3F16-4E02-A733-19D2CDBF48F0}", "accent1"),
    ("{85BE263C-DBD7-4A20-BB59-AAB30ACAA65A}", "accent2"),
    ("{EB344D84-9AFB-497E-A393-DC336BA19D2E}", "accent3"),
    ("{EB9631B5-78F2-41C9-869B-9F39066F8104}", "accent4"),
    ("{74C1A8A3-306A-4EB7-A6B1-4F7E0EB9C5D6}", "accent5"),
    ("{2A488322-F2BA-4B5B-9748-0D474271808F}", "accent6"),
];

/// Office's Medium Style 3 definition: white body with dk1 table rules, grey bands, `ACC` header
/// and first/last columns.
fn medium_style_3(accent: &str) -> Node {
    let ln = |w: u32| format!(r#"<a:ln w="{w}" cmpd="sng"><a:solidFill><a:schemeClr val="dk1"/></a:solidFill></a:ln>"#);
    let fill = |color: &str| format!(r#"<a:fill><a:solidFill>{color}</a:solidFill></a:fill>"#);
    let strong = r#"<a:tcTxStyle b="on"><a:fontRef idx="minor"><a:prstClr val="black"/></a:fontRef><a:schemeClr val="lt1"/></a:tcTxStyle>"#;
    let band = format!(r#"<a:tcStyle><a:tcBdr/>{}</a:tcStyle>"#, fill(r#"<a:schemeClr val="dk1"><a:tint val="20000"/></a:schemeClr>"#));
    let accent_fill = fill(r#"<a:schemeClr val="ACC"/>"#);
    let xml = format!(
        concat!(
            r#"<a:tblStyle xmlns:a="a"><a:wholeTbl><a:tcTxStyle><a:fontRef idx="minor"><a:prstClr val="black"/></a:fontRef><a:schemeClr val="dk1"/></a:tcTxStyle>"#,
            r#"<a:tcStyle><a:tcBdr><a:top>{rule}</a:top><a:bottom>{rule}</a:bottom></a:tcBdr>{whole}</a:tcStyle></a:wholeTbl>"#,
            r#"<a:band1H>{band}</a:band1H><a:band2H><a:tcStyle><a:tcBdr/></a:tcStyle></a:band2H>"#,
            r#"<a:band1V>{band}</a:band1V><a:band2V><a:tcStyle><a:tcBdr/></a:tcStyle></a:band2V>"#,
            r#"<a:lastCol>{strong}<a:tcStyle><a:tcBdr/>{solid}</a:tcStyle></a:lastCol>"#,
            r#"<a:firstCol>{strong}<a:tcStyle><a:tcBdr/>{solid}</a:tcStyle></a:firstCol>"#,
            r#"<a:lastRow><a:tcTxStyle b="on"/><a:tcStyle><a:tcBdr><a:top>{thick}</a:top></a:tcBdr>{whole}</a:tcStyle></a:lastRow>"#,
            r#"<a:firstRow>{strong}<a:tcStyle><a:tcBdr><a:bottom>{rule}</a:bottom></a:tcBdr>{solid}</a:tcStyle></a:firstRow></a:tblStyle>"#
        ),
        rule = ln(25400),
        thick = ln(50800),
        whole = fill(r#"<a:schemeClr val="lt1"/>"#),
        band = band,
        strong = strong,
        solid = accent_fill,
    )
    .replace("ACC", accent);
    xml::parse(&xml).expect("the built-in table style is well-formed")
}

struct Region<'n> {
    style: &'n Node,
    rows: (usize, usize),
    cols: (usize, usize),
}

impl Loader<'_> {
    fn table_style(&self, tbl_pr: Option<&Node>) -> Option<Node> {
        let pr = tbl_pr?;
        if let Some(inline) = pr.child("tableStyle") {
            return Some(inline.clone());
        }
        let id = pr.child("tableStyleId")?.text.trim().to_owned();
        if let Some(found) = self.table_styles.as_ref().and_then(|t| t.all("tblStyle").find(|s| s.attr("styleId") == Some(&id))) {
            return Some(found.clone());
        }
        MEDIUM_STYLE_2
            .iter()
            .find(|(i, _)| i.eq_ignore_ascii_case(&id))
            .map(|(_, accent)| medium_style_2(accent))
            .or_else(|| MEDIUM_STYLE_3.iter().find(|(i, _)| i.eq_ignore_ascii_case(&id)).map(|(_, accent)| medium_style_3(accent)))
    }

    pub(crate) fn table(&self, s: &Scope<'_>, tbl: &Node) -> Table {
        let columns: Vec<f32> = tbl.child("tblGrid").into_iter().flat_map(|g| g.all("gridCol")).map(|c| emu_attr(c, "w").unwrap_or(0.0)).collect();
        let pr = tbl.child("tblPr");
        let flag = |name| pr.and_then(|p| p.flag(name)).unwrap_or(false);
        let style = self.table_style(pr);
        let rows_xml: Vec<&Node> = tbl.all("tr").collect();
        let (n, m) = (rows_xml.len(), columns.len().max(rows_xml.iter().map(|r| r.all("tc").count()).max().unwrap_or(0)));
        let mut regions = Vec::new();
        if let Some(st) = &style {
            let all = (0, usize::MAX);
            let mut add = |name: &str, rows, cols| {
                if let Some(node) = st.child(name) {
                    regions.push(Region { style: node, rows, cols });
                }
            };
            add("wholeTbl", all, all);
            let (first_row, last_row, first_col, last_col) = (flag("firstRow"), flag("lastRow"), flag("firstCol"), flag("lastCol"));
            if flag("bandRow") {
                let start = usize::from(first_row);
                for r in start..n.saturating_sub(usize::from(last_row)) {
                    add(if (r - start) % 2 == 0 { "band1H" } else { "band2H" }, (r, r), all);
                }
            }
            if flag("bandCol") {
                let start = usize::from(first_col);
                for c in start..m.saturating_sub(usize::from(last_col)) {
                    add(if (c - start) % 2 == 0 { "band1V" } else { "band2V" }, all, (c, c));
                }
            }
            if last_col && m > 0 {
                add("lastCol", all, (m - 1, m - 1));
            }
            if first_col {
                add("firstCol", all, (0, 0));
            }
            if last_row && n > 0 {
                add("lastRow", (n - 1, n - 1), all);
            }
            if first_row {
                add("firstRow", (0, 0), all);
            }
        }
        let rows = rows_xml
            .iter()
            .enumerate()
            .map(|(r, tr)| TableRow {
                height: emu_attr(tr, "h").unwrap_or(0.0),
                cells: tr.all("tc").enumerate().map(|(c, tc)| self.cell(s, tc, &regions, r, c, (n, m))).collect(),
            })
            .collect();
        Table { columns, rows }
    }

    fn cell(&self, s: &Scope<'_>, tc: &Node, regions: &[Region<'_>], r: usize, c: usize, (n, m): (usize, usize)) -> TableCell {
        let applies: Vec<&Region<'_>> = regions
            .iter()
            .filter(|g| (g.rows.0..=g.rows.1).contains(&r) && (g.cols.0..=g.cols.1).contains(&c))
            .collect();
        let pr = tc.child("tcPr");
        let none = Fill::None;
        let style_fill = applies.iter().rev().find_map(|g| {
            let st = g.style.child("tcStyle")?;
            if let Some(f) = st.child("fill") {
                return self.fill_in(s, s.colors, f, &none);
            }
            let r = st.child("fillRef")?;
            let idx = r.int("idx")?;
            let entry = s.theme().fills.get((idx - 1).max(0) as usize).filter(|_| idx > 0)?;
            self.fill_node(s, s.colors.with_placeholder(s.colors.color_in(r)), entry, &none)
        });
        let fill = pr.and_then(|p| self.fill_in(s, s.colors, p, &none)).or(style_fill).unwrap_or_default();

        let mut borders: [Option<Line>; 4] = Default::default();
        for g in &applies {
            let Some(bdr) = g.style.path(&["tcStyle", "tcBdr"]) else { continue };
            let last_r = g.rows.1.min(n.saturating_sub(1));
            let last_c = g.cols.1.min(m.saturating_sub(1));
            let sides = [
                if c == g.cols.0 { "left" } else { "insideV" },
                if c == last_c { "right" } else { "insideV" },
                if r == g.rows.0 { "top" } else { "insideH" },
                if r == last_r { "bottom" } else { "insideH" },
            ];
            for (slot, side) in borders.iter_mut().zip(sides) {
                if let Some(b) = bdr.child(side) {
                    *slot = self.border(s, b);
                }
            }
        }
        if let Some(pr) = pr {
            for (slot, name) in borders.iter_mut().zip(["lnL", "lnR", "lnT", "lnB"]) {
                if let Some(ln) = pr.child(name) {
                    *slot = self.line(s, None, &[&wrap_ln(ln)]);
                }
            }
        }

        let mut layers: Vec<TextLayer<'_>> = self.default_text.iter().map(TextLayer::List).collect();
        for g in &applies {
            if let Some(tx) = g.style.child("tcTxStyle") {
                let font_ref = tx.child("fontRef");
                layers.push(TextLayer::Font {
                    font: font_ref.and_then(|f| f.attr("idx")).and_then(|i| match i {
                        "major" => Some(s.theme().major.clone()),
                        "minor" => Some(s.theme().minor.clone()),
                        _ => None,
                    }),
                    color: s.colors.color_in(tx).or_else(|| font_ref.and_then(|f| s.colors.color_in(f))),
                    bold: tx.attr("b").map(|b| b == "on"),
                    italic: tx.attr("i").map(|i| i == "on"),
                });
            }
        }
        let margin = |name, default: f64| pr.and_then(|p| p.num(name)).map_or(pt(default), pt);
        let margins = (margin("marL", 91_440.0), margin("marR", 91_440.0), margin("marT", 45_720.0), margin("marB", 45_720.0));
        let empty = Node::default();
        let mut text = self.text_body(s, tc.child("txBody").unwrap_or(&empty), &[], layers);
        text.body.insets = (margins.0, margins.2, margins.1, margins.3);
        text.body.anchor = match pr.and_then(|p| p.attr("anchor")) {
            Some("ctr") => Anchor::Middle,
            Some("b") => Anchor::Bottom,
            _ => Anchor::Top,
        };
        if let Some(v) = pr.and_then(|p| p.attr("vert")) {
            text.body.vertical = v.to_owned();
        }
        TableCell {
            grid_span: tc.int("gridSpan").unwrap_or(1).max(1) as u32,
            row_span: tc.int("rowSpan").unwrap_or(1).max(1) as u32,
            h_merge: tc.flag("hMerge").unwrap_or(false),
            v_merge: tc.flag("vMerge").unwrap_or(false),
            fill,
            borders,
            margins,
            text,
        }
    }

    /// A `tcBdr` side: `a:ln` or a theme `lnRef`.
    fn border(&self, s: &Scope<'_>, side: &Node) -> Option<Line> {
        if let Some(ln) = side.child("ln") {
            return self.line(s, None, &[&wrap_ln(ln)]);
        }
        let style = Node { name: "style".into(), children: side.all("lnRef").cloned().collect(), ..Node::default() };
        self.line(s, Some(&style), &[])
    }
}

/// `Loader::line` reads `a:ln` children of property nodes; wrap a bare line in one.
fn wrap_ln(ln: &Node) -> Node {
    Node { name: "spPr".into(), children: vec![Node { name: "ln".into(), ..ln.clone() }], ..Node::default() }
}

#[cfg(test)]
mod tests {
    use super::super::PptxDoc;
    use super::*;

    #[test]
    fn medium_style_3_fills_header_bands_and_rules() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pptx/tables.pptx");
        let doc = PptxDoc::parse(&std::fs::read(path).unwrap()).unwrap();
        let table = doc.model().slides[0]
            .elements
            .iter()
            .find_map(|e| if let ElementKind::Table(t) = &e.kind { Some(t) } else { None })
            .expect("slide 1 has a table");
        let solid = |r: usize, c: usize| match &table.rows[r].cells[c].fill {
            Fill::Solid(Color(rgba)) => Some(*rgba),
            _ => None,
        };
        // dk1 header with white bold text, grey first band, white second band, the explicit fill kept.
        let header = &table.rows[0].cells[0];
        assert_eq!(solid(0, 0), Some([0, 0, 0, 255]));
        assert!(header.text.paragraphs[0].runs[0].props.bold && header.text.paragraphs[0].runs[0].props.color == Color([255, 255, 255, 255]));
        let band = solid(1, 3).unwrap();
        assert!(band[0] > 180 && band[0] < 255 && band[0] == band[1], "{band:?}");
        assert_eq!(solid(2, 3), Some([255, 255, 255, 255]));
        assert_eq!(solid(4, 3), Some([0xFF, 0xE0, 0x80, 255]));
        // Table rules: under the header and along the bottom edge.
        assert!(header.borders[3].is_some() && table.rows[4].cells[0].borders[3].is_some() && table.rows[2].cells[3].borders[0].is_none());
    }
}
