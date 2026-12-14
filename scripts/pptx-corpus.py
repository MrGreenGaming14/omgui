#!/usr/bin/env python3
"""Generate the redistributable PPTX reference corpus for omgui-surfaces.

Setup:  python3 -m venv /tmp/pptx-venv && /tmp/pptx-venv/bin/pip install python-pptx pillow
Usage:  /tmp/pptx-venv/bin/python scripts/pptx-corpus.py [OUT_DIR]
            writes the committed fixtures (default crates/omgui-surfaces/tests/fixtures/pptx)
        /tmp/pptx-venv/bin/python scripts/pptx-corpus.py --large [PATH]
            writes a 200-slide ~100 MB deck (default /tmp/pptx-large.pptx); never commit it,
            run with PPTX_LARGE=PATH cargo test -p omgui-surfaces --test pptx_reference large_deck_first_slide_is_fast -- --ignored --nocapture

Every deck is built from python-pptx's default template plus content drawn here, so the corpus
is free to redistribute. Output is deterministic (fixed seeds, fixed zip timestamps).
"""

import io
import os
import random
import re
import sys
import zipfile

from lxml import etree
from PIL import Image, ImageDraw
from pptx import Presentation
from pptx.chart.data import CategoryChartData, XyChartData
from pptx.dml.color import RGBColor
from pptx.enum.chart import XL_CHART_TYPE, XL_LEGEND_POSITION
from pptx.enum.dml import MSO_PATTERN_TYPE, MSO_THEME_COLOR
from pptx.enum.shapes import MSO_CONNECTOR, MSO_SHAPE
from pptx.enum.text import MSO_ANCHOR, MSO_AUTO_SIZE, PP_ALIGN
from pptx.oxml.ns import qn
from pptx.util import Emu, Inches, Pt

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_OUT = os.path.join(ROOT, "crates", "omgui-surfaces", "tests", "fixtures", "pptx")
P_NS = "http://schemas.openxmlformats.org/presentationml/2006/main"
A_NS = "http://schemas.openxmlformats.org/drawingml/2006/main"
P14_NS = "http://schemas.microsoft.com/office/powerpoint/2010/main"
NSDECL = f'xmlns:p="{P_NS}" xmlns:a="{A_NS}"'
BLANK = 6
TITLE_ONLY = 5


def picture(width, height, seed, kind="gradient"):
    """A procedurally drawn PNG (no third-party artwork)."""
    rng = random.Random(seed)
    img = Image.new("RGB", (width, height))
    draw = ImageDraw.Draw(img)
    if kind == "gradient":
        a, b = [tuple(rng.randrange(256) for _ in range(3)) for _ in range(2)]
        for y in range(height):
            t = y / max(1, height - 1)
            draw.line([(0, y), (width, y)], fill=tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3)))
        for _ in range(8):
            x, y, r = rng.randrange(width), rng.randrange(height), rng.randrange(4, max(5, width // 6))
            draw.ellipse([x - r, y - r, x + r, y + r], fill=tuple(rng.randrange(256) for _ in range(3)))
    else:  # noise: incompressible, for the large deck
        img = Image.frombytes("RGB", (width, height), rng.randbytes(width * height * 3))
    buf = io.BytesIO()
    img.save(buf, "PNG")
    buf.seek(0)
    return buf


def blank(prs, layout=BLANK):
    return prs.slides.add_slide(prs.slide_layouts[layout])


def title(slide, text):
    if slide.shapes.title is not None:
        slide.shapes.title.text = text
    else:
        box = slide.shapes.add_textbox(Inches(0.4), Inches(0.2), Inches(9), Inches(0.6))
        box.text_frame.text = text
        box.text_frame.paragraphs[0].runs[0].font.size = Pt(24)


def xml(fragment):
    return etree.fromstring(fragment)


def save(prs, out, name):
    path = os.path.join(out, name)
    buf = io.BytesIO()
    prs.save(buf)
    normalize(buf.getvalue(), path)
    return path


def normalize(data, path, mutate=None):
    """Rewrite the zip with fixed timestamps so regeneration is byte-stable; `mutate(name, bytes)` may edit parts."""
    with open(path, "wb") as f:
        f.write(stable_zip(data, mutate))


def stable_zip(data, mutate=None):
    """Fixed zip timestamps and document dates, recursing into embedded workbooks (chart data)."""
    src = zipfile.ZipFile(io.BytesIO(data))
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as dst:
        for info in src.infolist():
            body = src.read(info.filename)
            if info.filename.endswith(".xlsx"):
                body = stable_zip(body)
            elif info.filename == "docProps/core.xml":
                body = re.sub(rb"(<dcterms:(?:created|modified)[^>]*>)[^<]*", rb"\g<1>2024-01-01T00:00:00Z", body)
            if mutate:
                body = mutate(info.filename, body)
            dst.writestr(zipfile.ZipInfo(info.filename, (2024, 1, 1, 0, 0, 0)), body, zipfile.ZIP_DEFLATED)
    return out.getvalue()


# ---------------------------------------------------------------- decks

def theme_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Theme colours and fonts")
    themes = [MSO_THEME_COLOR.ACCENT_1, MSO_THEME_COLOR.ACCENT_2, MSO_THEME_COLOR.ACCENT_3,
              MSO_THEME_COLOR.ACCENT_4, MSO_THEME_COLOR.ACCENT_5, MSO_THEME_COLOR.ACCENT_6,
              MSO_THEME_COLOR.DARK_2, MSO_THEME_COLOR.LIGHT_2]
    for i, colour in enumerate(themes):
        shp = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.4 + (i % 4) * 2.3), Inches(1.6 + (i // 4) * 1.6), Inches(2), Inches(1.3))
        shp.fill.solid()
        shp.fill.fore_color.theme_color = colour
        shp.fill.fore_color.brightness = [0, 0.4, -0.25, 0.6][i % 4]
        shp.line.color.theme_color = MSO_THEME_COLOR.TEXT_1
        shp.text_frame.text = str(colour).split(".")[-1].split(" ")[0]
    s = blank(prs)
    title(s, "Theme fonts: +mj-lt / +mn-lt")
    box = s.shapes.add_textbox(Inches(0.5), Inches(1.5), Inches(9), Inches(3))
    tf = box.text_frame
    tf.text = "Major (heading) font"
    tf.paragraphs[0].runs[0].font.name = "+mj-lt"
    tf.paragraphs[0].runs[0].font.size = Pt(40)
    p = tf.add_paragraph()
    p.text = "Minor (body) font"
    p.runs[0].font.name = "+mn-lt"
    p.runs[0].font.size = Pt(28)
    p.runs[0].font.color.theme_color = MSO_THEME_COLOR.ACCENT_2
    return save(prs, out, "theme.pptx")


def fills_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Gradient, pattern and picture fills")
    g = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.4), Inches(1.6), Inches(2.8), Inches(2.5))
    g.fill.gradient()
    g.fill.gradient_angle = 45
    stops = g.fill.gradient_stops
    stops[0].color.rgb = RGBColor(0xFF, 0x60, 0x20)
    stops[1].color.rgb = RGBColor(0x20, 0x40, 0xC0)
    r = s.shapes.add_shape(MSO_SHAPE.OVAL, Inches(3.5), Inches(1.6), Inches(2.8), Inches(2.5))
    r.fill.gradient()
    path = r.fill._fill._gradFill if hasattr(r.fill._fill, "_gradFill") else r._element.spPr.find(qn("a:gradFill"))
    lin = path.find(qn("a:lin"))
    if lin is not None:
        path.remove(lin)
    path.append(xml(f'<a:path {NSDECL} path="circle"><a:fillToRect l="50000" t="50000" r="50000" b="50000"/></a:path>'))
    pt = s.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(6.6), Inches(1.6), Inches(2.8), Inches(2.5))
    pt.fill.patterned()
    pt.fill.pattern = MSO_PATTERN_TYPE.WIDE_UPWARD_DIAGONAL
    pt.fill.fore_color.rgb = RGBColor(0x10, 0x80, 0x40)
    pt.fill.back_color.rgb = RGBColor(0xF0, 0xF0, 0xE0)
    # picture fill (blipFill on a shape) via a picture's relationship
    pic = s.shapes.add_picture(picture(160, 120, 1), Inches(0.4), Inches(4.4), Inches(2.8), Inches(2.2))
    rid = pic._element.blipFill.find(qn("a:blip")).get(qn("r:embed"))
    star = s.shapes.add_shape(MSO_SHAPE.STAR_5_POINT, Inches(3.5), Inches(4.3), Inches(2.6), Inches(2.4))
    sppr = star._element.spPr
    for f in sppr.findall(qn("a:solidFill")):
        sppr.remove(f)
    blip = xml(f'<a:blipFill {NSDECL} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
               f'<a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>')
    sppr.insert(list(sppr).index(sppr.find(qn("a:prstGeom"))) + 1, blip)
    # slide background gradient
    bg = blank(prs)
    title(bg, "Background gradient")
    fill = bg.background.fill
    fill.gradient()
    fill.gradient_angle = 90
    fill.gradient_stops[0].color.rgb = RGBColor(0xE0, 0xF0, 0xFF)
    fill.gradient_stops[1].color.rgb = RGBColor(0x30, 0x50, 0x90)
    return save(prs, out, "fills.pptx")


def shapes_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Preset shapes with adjustments")
    presets = [
        (MSO_SHAPE.ROUNDED_RECTANGLE, [0.35]), (MSO_SHAPE.OVAL, []), (MSO_SHAPE.ISOSCELES_TRIANGLE, [0.2]),
        (MSO_SHAPE.RIGHT_ARROW, [0.7, 0.3]), (MSO_SHAPE.CHEVRON, [0.6]), (MSO_SHAPE.STAR_5_POINT, [0.3]),
        (MSO_SHAPE.DONUT, [0.15]), (MSO_SHAPE.HEXAGON, [0.4]), (MSO_SHAPE.PENTAGON, []),
        (MSO_SHAPE.TRAPEZOID, [0.35]), (MSO_SHAPE.PARALLELOGRAM, [0.4]), (MSO_SHAPE.DIAMOND, []),
        (MSO_SHAPE.CAN, [0.3]), (MSO_SHAPE.CLOUD, []), (MSO_SHAPE.HEART, []), (MSO_SHAPE.LIGHTNING_BOLT, []),
        (MSO_SHAPE.BLOCK_ARC, [180, 0, 0.2]), (MSO_SHAPE.ROUNDED_RECTANGULAR_CALLOUT, [-0.3, 0.9, 0.16667]),
        (MSO_SHAPE.CROSS, [0.3]), (MSO_SHAPE.LEFT_RIGHT_ARROW, [0.5, 0.4]),
    ]
    for i, (kind, adj) in enumerate(presets):
        shp = s.shapes.add_shape(kind, Inches(0.3 + (i % 5) * 1.9), Inches(1.4 + (i // 5) * 1.5), Inches(1.6), Inches(1.2))
        for j, v in enumerate(adj):
            if j < len(shp.adjustments):
                shp.adjustments[j] = v
        shp.fill.solid()
        shp.fill.fore_color.rgb = RGBColor(40 + i * 10, 120, 220 - i * 8)
        shp.line.width = Pt(1.5)
        shp.line.color.rgb = RGBColor(0x20, 0x20, 0x20)
    # dashed / thick lines and shadows are part of the line model
    s2 = blank(prs, TITLE_ONLY)
    title(s2, "Lines and dashes")
    from pptx.enum.dml import MSO_LINE_DASH_STYLE as D
    for i, dash in enumerate([D.SOLID, D.DASH, D.ROUND_DOT, D.DASH_DOT, D.LONG_DASH]):
        shp = s2.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.5 + i * 1.9), Inches(2), Inches(1.6), Inches(2))
        shp.fill.background()
        shp.line.dash_style = dash
        shp.line.width = Pt(1 + i * 1.5)
        shp.line.color.rgb = RGBColor(0xC0, 0x30, 0x30)
    return save(prs, out, "shapes.pptx")


def groups_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Rotated and flipped groups")
    for gi, (rot, flip_h, flip_v) in enumerate([(0, False, False), (30, False, False), (0, True, False), (-20, False, True)]):
        grp = s.shapes.add_group_shape()
        x0, y0 = Inches(0.4 + gi * 2.4), Inches(2.0)
        a = grp.shapes.add_shape(MSO_SHAPE.RIGHT_TRIANGLE, x0, y0, Inches(1.4), Inches(1.4))
        b = grp.shapes.add_shape(MSO_SHAPE.RECTANGLE, x0 + Inches(0.6), y0 + Inches(1.0), Inches(1.4), Inches(0.8))
        b.rotation = 15
        b.text_frame.text = f"g{gi}"
        a.fill.solid(); a.fill.fore_color.rgb = RGBColor(0xE0, 0x80, 0x20)
        b.fill.solid(); b.fill.fore_color.rgb = RGBColor(0x30, 0x70, 0xB0)
        grp.rotation = rot
        xfrm = grp._element.grpSpPr.find(qn("a:xfrm"))
        if flip_h:
            xfrm.set("flipH", "1")
        if flip_v:
            xfrm.set("flipV", "1")
    # nested group with a scaled child coordinate space
    outer = s.shapes.add_group_shape()
    inner = outer.shapes.add_group_shape()
    inner.shapes.add_shape(MSO_SHAPE.OVAL, Inches(1), Inches(4.8), Inches(1), Inches(1))
    inner.shapes.add_shape(MSO_SHAPE.OVAL, Inches(2.2), Inches(4.8), Inches(1), Inches(1))
    outer.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(3.5), Inches(4.8), Inches(2), Inches(1))
    ext = outer._element.grpSpPr.find(qn("a:xfrm")).find(qn("a:ext"))
    ext.set("cx", str(int(int(ext.get("cx")) * 1.5)))  # stretch: child space now scales by 1.5 horizontally
    return save(prs, out, "groups.pptx")


def connectors_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Connectors with arrowheads")
    a = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.7), Inches(2), Inches(1.8), Inches(1))
    b = s.shapes.add_shape(MSO_SHAPE.OVAL, Inches(6.5), Inches(1.5), Inches(1.8), Inches(1.2))
    c = s.shapes.add_shape(MSO_SHAPE.DIAMOND, Inches(4), Inches(4.6), Inches(1.8), Inches(1.4))
    heads = [("triangle", "none"), ("stealth", "oval"), ("arrow", "diamond")]
    for kind, (start, end), (head, tail) in zip(
        [MSO_CONNECTOR.STRAIGHT, MSO_CONNECTOR.ELBOW, MSO_CONNECTOR.CURVE], [(a, b), (a, c), (b, c)], heads
    ):
        con = s.shapes.add_connector(kind, 0, 0, 0, 0)
        con.begin_connect(start, 3 if start is a else 2)
        con.end_connect(end, 1 if end is b else 0)
        con.line.width = Pt(2.25)
        con.line.color.rgb = RGBColor(0x30, 0x30, 0x30)
        ln = con._element.spPr.find(qn("a:ln"))
        ln.append(xml(f'<a:headEnd {NSDECL} type="{tail}" w="med" len="med"/>'))
        ln.append(xml(f'<a:tailEnd {NSDECL} type="{head}" w="lg" len="lg"/>'))
    free = s.shapes.add_connector(MSO_CONNECTOR.STRAIGHT, Inches(0.5), Inches(6.8), Inches(9.5), Inches(5.6))
    free.line.width = Pt(1)
    free._element.spPr.find(qn("a:ln")).append(xml(f'<a:tailEnd {NSDECL} type="triangle"/>'))
    return save(prs, out, "connectors.pptx")


def text_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Run formatting")
    tf = s.shapes.add_textbox(Inches(0.5), Inches(1.4), Inches(9), Inches(2)).text_frame
    tf.word_wrap = True
    p = tf.paragraphs[0]
    for text, opts in [("Bold ", dict(bold=True)), ("italic ", dict(italic=True)), ("underline ", dict(underline=True)),
                       ("red 28pt ", dict(size=Pt(28), color=RGBColor(0xC0, 0, 0))), ("serif", dict(name="Liberation Serif"))]:
        r = p.add_run()
        r.text = text
        for k, v in opts.items():
            if k == "color":
                r.font.color.rgb = v
            else:
                setattr(r.font, k, v)
    r = p.add_run(); r.text = " strike"
    r._r.get_or_add_rPr().set("strike", "sngStrike")
    r = p.add_run(); r.text = " super"
    r._r.get_or_add_rPr().set("baseline", "30000")
    q = tf.add_paragraph(); q.text = "Centred second paragraph"; q.alignment = PP_ALIGN.CENTER
    # bullets and numbering
    s = blank(prs, 1)
    s.shapes.title.text = "Bullets and numbering"
    body = s.placeholders[1].text_frame
    body.text = "Level one bullet"
    for lvl, text in [(1, "Level two"), (2, "Level three"), (0, "Back to level one")]:
        p = body.add_paragraph(); p.text = text; p.level = lvl
    box = s.shapes.add_textbox(Inches(5.2), Inches(4.5), Inches(4), Inches(2)).text_frame
    for i, text in enumerate(["First", "Second", "Third"]):
        p = box.paragraphs[0] if i == 0 else box.add_paragraph()
        p.text = text
        p._p.get_or_add_pPr().append(xml(f'<a:buAutoNum {NSDECL} type="arabicPeriod"/>'))
    p = box.add_paragraph(); p.text = "custom char"
    pPr = p._p.get_or_add_pPr()
    pPr.append(xml(f'<a:buFont {NSDECL} typeface="Arial"/>')); pPr.append(xml(f'<a:buChar {NSDECL} char="→"/>'))
    # autofit and vertical text
    s = blank(prs, TITLE_ONLY)
    title(s, "Autofit and vertical text")
    shp = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.5), Inches(1.5), Inches(3), Inches(1.5))
    shp.text_frame.text = "Shrink on overflow: " + "lorem ipsum dolor sit amet " * 8
    shp.text_frame.word_wrap = True
    bp = shp.text_frame._txBody.bodyPr
    bp.append(xml(f'<a:normAutofit {NSDECL} fontScale="55000" lnSpcReduction="20000"/>'))
    grow = s.shapes.add_textbox(Inches(4), Inches(1.5), Inches(2.5), Inches(0.5)).text_frame
    grow.text = "Resize shape to fit text, which grows downwards"
    grow.word_wrap = True
    grow.auto_size = MSO_AUTO_SIZE.SHAPE_TO_FIT_TEXT
    for i, vert in enumerate(["vert", "vert270", "eaVert", "wordArtVert"]):
        v = s.shapes.add_shape(MSO_SHAPE.RECTANGLE, Inches(0.5 + i * 2.3), Inches(3.6), Inches(1.2), Inches(3.2))
        v.text_frame.text = f"Vertical {vert}"
        v.text_frame.vertical_anchor = MSO_ANCHOR.MIDDLE
        v.text_frame._txBody.bodyPr.set("vert", vert)
    return save(prs, out, "text.pptx")


def tables_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Table with merged cells and style")
    rows, cols = 5, 4
    gf = s.shapes.add_table(rows, cols, Inches(0.5), Inches(1.5), Inches(9), Inches(3.5))
    tbl = gf.table
    for r in range(rows):
        for c in range(cols):
            tbl.cell(r, c).text = f"R{r}C{c}" if r else f"Head {c}"
    tbl.cell(1, 0).merge(tbl.cell(2, 1))
    tbl.cell(1, 0).text = "Merged 2x2"
    tbl.cell(3, 2).merge(tbl.cell(3, 3))
    tbl.cell(3, 2).text = "Merged across"
    tbl.cell(4, 3).fill.solid(); tbl.cell(4, 3).fill.fore_color.rgb = RGBColor(0xFF, 0xE0, 0x80)
    tbl.first_row = True; tbl.horz_banding = True
    # Medium Style 2 - Accent 1 is the default; switch to Medium Style 4 - Accent 2
    tbl._tbl.tblPr.find(qn("a:tableStyleId")).text = "{8EC20E35-A176-4012-BC5E-935CFFF8708E}"
    s2 = blank(prs, TITLE_ONLY)
    title(s2, "Plain table with borders")
    t2 = s2.shapes.add_table(3, 3, Inches(1), Inches(2), Inches(6), Inches(2)).table
    t2._tbl.tblPr.find(qn("a:tableStyleId")).text = "{5940675A-B579-460E-94D1-54222C63F5DA}"  # No Style, Table Grid
    for r in range(3):
        for c in range(3):
            t2.cell(r, c).text = str(r * 3 + c)
    return save(prs, out, "tables.pptx")


def charts_deck(out):
    prs = Presentation()
    cat = CategoryChartData()
    cat.categories = ["Q1", "Q2", "Q3", "Q4"]
    cat.add_series("North", (12.5, 18.0, 9.3, 21.4))
    cat.add_series("South", (8.0, 11.2, 14.7, 16.1))
    for kind, name in [(XL_CHART_TYPE.COLUMN_CLUSTERED, "Bar (clustered column)"), (XL_CHART_TYPE.BAR_STACKED, "Stacked bar"),
                       (XL_CHART_TYPE.LINE_MARKERS, "Line")]:
        s = blank(prs, TITLE_ONLY)
        title(s, name)
        ch = s.shapes.add_chart(kind, Inches(0.5), Inches(1.4), Inches(9), Inches(5.5), cat).chart
        ch.has_legend = True; ch.legend.position = XL_LEGEND_POSITION.BOTTOM; ch.legend.include_in_layout = False
    s = blank(prs, TITLE_ONLY)
    title(s, "Pie")
    pie = CategoryChartData(); pie.categories = ["A", "B", "C", "D"]; pie.add_series("Share", (0.4, 0.3, 0.2, 0.1))
    ch = s.shapes.add_chart(XL_CHART_TYPE.PIE, Inches(2), Inches(1.4), Inches(6), Inches(5.5), pie).chart
    ch.plots[0].has_data_labels = True
    s = blank(prs, TITLE_ONLY)
    title(s, "Scatter")
    xy = XyChartData()
    ser = xy.add_series("Samples")
    rng = random.Random(7)
    for i in range(20):
        ser.add_data_point(i, i * 0.8 + rng.uniform(-2, 2))
    s.shapes.add_chart(XL_CHART_TYPE.XY_SCATTER, Inches(0.5), Inches(1.4), Inches(9), Inches(5.5), xy)
    return save(prs, out, "charts.pptx")


def pictures_deck(out):
    prs = Presentation()
    s = blank(prs, TITLE_ONLY)
    title(s, "Picture, cropped picture, hyperlinks")
    s.shapes.add_picture(picture(240, 160, 3), Inches(0.5), Inches(1.5), Inches(3.6), Inches(2.4))
    crop = s.shapes.add_picture(picture(240, 160, 3), Inches(4.5), Inches(1.5), Inches(2.4), Inches(2.4))
    crop.crop_left, crop.crop_right, crop.crop_top, crop.crop_bottom = 0.25, 0.1, 0.05, 0.2
    url = s.shapes.add_textbox(Inches(0.5), Inches(4.5), Inches(5), Inches(0.6)).text_frame
    url.text = "Example link"
    url.paragraphs[0].runs[0].hyperlink.address = "https://example.com/omgui"
    btn = s.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(6), Inches(4.5), Inches(3), Inches(1))
    btn.text_frame.text = "Shape link"
    btn.click_action.hyperlink.address = "https://example.org/"
    jump = s.shapes.add_shape(MSO_SHAPE.ACTION_BUTTON_FORWARD_OR_NEXT, Inches(6), Inches(5.8), Inches(1.2), Inches(1))
    target = blank(prs, TITLE_ONLY)
    title(target, "Jump target (slide 3)")
    hidden = blank(prs, TITLE_ONLY)  # slide 2, hidden
    title(hidden, "Hidden slide")
    hidden._element.set("show", "0")
    # move hidden to index 1 so the jump skips it
    lst = prs.slides._sldIdLst
    ids = list(lst)
    lst.remove(ids[2]); lst.insert(1, ids[2])
    jump.click_action.target_slide = target
    s.notes_slide.notes_text_frame.text = "Speaker notes for the first slide.\nSecond line."
    target.notes_slide.notes_text_frame.text = "Notes on the target."
    # sections: p14:sectionLst in presentation.xml extLst
    pres = prs.part._element
    sld_ids = [e.get("id") for e in prs.slides._sldIdLst]
    sections = (f'<p14:sectionLst xmlns:p14="{P14_NS}">'
                f'<p14:section name="Intro" id="{{11111111-1111-1111-1111-111111111111}}"><p14:sldIdLst><p14:sldId id="{sld_ids[0]}"/></p14:sldIdLst></p14:section>'
                f'<p14:section name="Rest" id="{{22222222-2222-2222-2222-222222222222}}"><p14:sldIdLst>'
                + "".join(f'<p14:sldId id="{i}"/>' for i in sld_ids[1:]) + '</p14:sldIdLst></p14:section></p14:sectionLst>')
    ext_lst = pres.find(qn("p:extLst"))
    if ext_lst is None:
        ext_lst = etree.SubElement(pres, qn("p:extLst"))
    ext = etree.SubElement(ext_lst, qn("p:ext")); ext.set("uri", "{521415D9-36F7-43E2-AB2F-B90AF26B5E84}")
    ext.append(xml(sections))
    return save(prs, out, "pictures-links.pptx")


# ---------------------------------------------------------------- animations

def effect(ctn_id, spid, node_type, preset_class, preset_id, delay, behaviours, extra_ctn=""):
    """One effect par: the outer click/with/after container wraps one cTn with behaviours."""
    return (f'<p:par><p:cTn id="{ctn_id}" presetID="{preset_id}" presetClass="{preset_class}" presetSubtype="0" '
            f'fill="hold" nodeType="{node_type}"{extra_ctn}><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst>'
            f'<p:childTnLst>{behaviours}</p:childTnLst></p:cTn></p:par>')


def set_visible(i, spid, txel=""):
    return (f'<p:set><p:cBhvr><p:cTn id="{i}" dur="1" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst></p:cTn>'
            f'<p:tgtEl><p:spTgt spid="{spid}">{txel}</p:spTgt></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr>'
            f'<p:to><p:strVal val="visible"/></p:to></p:set>')


def set_hidden(i, spid, delay):
    return (f'<p:set><p:cBhvr><p:cTn id="{i}" dur="1" fill="hold"><p:stCondLst><p:cond delay="{delay}"/></p:stCondLst></p:cTn>'
            f'<p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr>'
            f'<p:to><p:strVal val="hidden"/></p:to></p:set>')


def anim_effect(i, spid, transition, filt, dur, txel=""):
    return (f'<p:animEffect transition="{transition}" filter="{filt}"><p:cBhvr><p:cTn id="{i}" dur="{dur}"/>'
            f'<p:tgtEl><p:spTgt spid="{spid}">{txel}</p:spTgt></p:tgtEl></p:cBhvr></p:animEffect>')


def anim_prop(i, spid, attr, frm, to, dur):
    return (f'<p:anim calcmode="lin" valueType="num"><p:cBhvr additive="base"><p:cTn id="{i}" dur="{dur}" fill="hold"/>'
            f'<p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl><p:attrNameLst><p:attrName>{attr}</p:attrName></p:attrNameLst></p:cBhvr>'
            f'<p:tavLst><p:tav tm="0"><p:val><p:strVal val="{frm}"/></p:val></p:tav>'
            f'<p:tav tm="100000"><p:val><p:strVal val="{to}"/></p:val></p:tav></p:tavLst></p:anim>')


def anim_scale(i, spid, dur):
    return (f'<p:animScale><p:cBhvr><p:cTn id="{i}" dur="{dur}" fill="hold"/><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl></p:cBhvr>'
            f'<p:from><p:pt x="0" y="0"/></p:from><p:to><p:pt x="100000" y="100000"/></p:to></p:animScale>')


def anim_rot(i, spid, dur):
    return (f'<p:animRot by="21600000"><p:cBhvr><p:cTn id="{i}" dur="{dur}" fill="hold"/><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl>'
            f'<p:attrNameLst><p:attrName>r</p:attrName></p:attrNameLst></p:cBhvr></p:animRot>')


def anim_motion(i, spid, dur, path):
    return (f'<p:animMotion origin="layout" path="{path}" pathEditMode="relative" ptsTypes="AA"><p:cBhvr>'
            f'<p:cTn id="{i}" dur="{dur}" fill="hold"/><p:tgtEl><p:spTgt spid="{spid}"/></p:tgtEl>'
            f'<p:attrNameLst><p:attrName>ppt_x</p:attrName><p:attrName>ppt_y</p:attrName></p:attrNameLst></p:cBhvr></p:animMotion>')


class Timing:
    """Builds a p:timing main sequence: a list of click groups, each a list of effect pars."""

    def __init__(self):
        self.next = 3  # 1 = tmRoot, 2 = mainSeq
        self.clicks = []
        self.bld = []

    def id(self):
        self.next += 1
        return self.next - 1

    def click(self, *effects):
        self.clicks.append(effects)

    def xml(self):
        groups = []
        for effects in self.clicks:
            # each click: outer par (indefinite) > one par per with/after chain > effect pars
            outer = self.id()
            inner_pars = [build(self) for build in effects]
            mid = self.id()
            groups.append(
                f'<p:par><p:cTn id="{outer}" fill="hold"><p:stCondLst><p:cond delay="indefinite"/></p:stCondLst><p:childTnLst>'
                f'<p:par><p:cTn id="{mid}" fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>'
                + "".join(inner_pars) + "</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>")
        bld = "".join(self.bld)
        return (f'<p:timing {NSDECL}><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst>'
                f'<p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>'
                + "".join(groups) +
                '</p:childTnLst></p:cTn><p:prevCondLst><p:cond evt="onPrev" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:prevCondLst>'
                '<p:nextCondLst><p:cond evt="onNext" delay="0"><p:tgtEl><p:sldTgt/></p:tgtEl></p:cond></p:nextCondLst></p:seq>'
                '</p:childTnLst></p:cTn></p:par></p:tnLst>' + (f"<p:bldLst>{bld}</p:bldLst>" if bld else "") + "</p:timing>")


def fade_in(spid, node="clickEffect", delay=0, dur=500):
    return lambda t: effect(t.id(), spid, node, "entr", 10, delay,
                               set_visible(t.id(), spid) + anim_effect(t.id(), spid, "in", "fade", dur), f' grpId="0"')


def fly_in(spid, node="withEffect", delay=0, dur=500):
    return lambda t: effect(t.id(), spid, node, "entr", 2, delay,
                               set_visible(t.id(), spid) + anim_prop(t.id(), spid, "ppt_x", "0-#ppt_w/2", "#ppt_x", dur)
                               + anim_prop(t.id(), spid, "ppt_y", "#ppt_y", "#ppt_y", dur), ' grpId="0"')


def zoom_in(spid, node="afterEffect", delay=750, dur=500):
    return lambda t: effect(t.id(), spid, node, "entr", 53, delay,
                               set_visible(t.id(), spid) + anim_scale(t.id(), spid, dur)
                               + anim_effect(t.id(), spid, "in", "fade", dur), ' grpId="0"')


def fade_out(spid, node="clickEffect", delay=0, dur=500):
    return lambda t: effect(t.id(), spid, node, "exit", 10, delay,
                               anim_effect(t.id(), spid, "out", "fade", dur) + set_hidden(t.id(), spid, dur - 1), ' grpId="1"')


def spin(spid, node="clickEffect", delay=0, dur=2000):
    return lambda t: effect(t.id(), spid, node, "emph", 8, delay, anim_rot(t.id(), spid, dur), ' grpId="0"')


def motion(spid, node="clickEffect", delay=0, dur=2000):
    return lambda t: effect(t.id(), spid, node, "path", 0, delay,
                               anim_motion(t.id(), spid, dur, "M 0 0 L 0.25 0.1 L 0.4 -0.1 E"), ' grpId="0"')


def para_fade(spid, para, node):
    txel = f'<p:txEl><p:pRg st="{para}" end="{para}"/></p:txEl>'
    return lambda t: effect(t.id(), spid, node, "entr", 10, 0,
                               set_visible(t.id(), spid, txel) + anim_effect(t.id(), spid, "in", "fade", 500, txel),
                               ' grpId="0"')


def transition(kind):
    body = {"fade": "<p:fade/>", "push": '<p:push dir="u"/>', "wipe": '<p:wipe dir="r"/>'}[kind]
    return xml(f'<p:transition {NSDECL} spd="med" advClick="1">{body}</p:transition>')


def attach(slide, timing=None, trans=None):
    sld = slide._element
    # schema order: cSld, clrMapOvr, transition, timing, extLst
    anchor = sld.find(qn("p:clrMapOvr"))
    pos = list(sld).index(anchor) + 1 if anchor is not None else 1
    if trans is not None:
        sld.insert(pos, trans)
        pos += 1
    if timing is not None:
        sld.insert(pos, xml(timing.xml()))


def animations_deck(out):
    prs = Presentation()

    def boxes(slide, n, label):
        out = []
        for i in range(n):
            shp = slide.shapes.add_shape(MSO_SHAPE.ROUNDED_RECTANGLE, Inches(0.5 + i * 2.3), Inches(2.5), Inches(2), Inches(1.4))
            shp.text_frame.text = f"{label} {i + 1}"
            out.append(shp.shape_id)
        return out

    s = blank(prs, TITLE_ONLY)
    title(s, "Entrances: click fade, with fly, after zoom")
    a, b, c = boxes(s, 3, "Box")
    t = Timing()
    t.click(fade_in(a), fly_in(b), zoom_in(c, delay=750))
    t.bld = [f'<p:bldP spid="{x}" grpId="0" animBg="1"/>' for x in (a, b, c)]
    attach(s, t, transition("fade"))

    s = blank(prs, TITLE_ONLY)
    title(s, "Exit, spin, motion path")
    a, b, c = boxes(s, 3, "Shape")
    t = Timing()
    t.click(fade_out(a))
    t.click(spin(b))
    t.click(motion(c))
    t.bld = [f'<p:bldP spid="{a}" grpId="1" animBg="1"/>']
    attach(s, t, transition("push"))

    s = blank(prs, 1)
    s.shapes.title.text = "Build by paragraph"
    body = s.placeholders[1]
    body.text_frame.text = "First point"
    for text in ["Second point", "Third point"]:
        body.text_frame.add_paragraph().text = text
    t = Timing()
    for i in range(3):
        t.click(para_fade(body.shape_id, i, "clickEffect"))
    t.bld = [f'<p:bldP spid="{body.shape_id}" grpId="0" build="p"/>']
    attach(s, t, transition("wipe"))

    s = blank(prs, TITLE_ONLY)
    title(s, "Transition only (wipe), no builds")
    attach(s, None, transition("wipe"))
    return save(prs, out, "animations.pptx")


def corrupt_deck(out):
    """Three good slides; slide 2's XML is cut off mid-element."""
    prs = Presentation()
    for i in range(3):
        s = blank(prs, TITLE_ONLY)
        title(s, f"Slide {i + 1}")
        s.shapes.add_shape(MSO_SHAPE.OVAL, Inches(3), Inches(2.5), Inches(3), Inches(2))
    buf = io.BytesIO()
    prs.save(buf)
    path = os.path.join(out, "corrupt-slide2.pptx")

    def cut(name, body):
        return body[: len(body) * 2 // 3] if name == "ppt/slides/slide2.xml" else body

    normalize(buf.getvalue(), path, cut)
    return path


def large_deck(path, slides=200, target_mb=100):
    """200 slides with large incompressible pictures (~0.5 MB each) for the first-slide timing test."""
    prs = Presentation()
    per = target_mb * 1024 * 1024 // slides
    side = int((per / 3) ** 0.5)
    for i in range(slides):
        s = blank(prs, TITLE_ONLY)
        title(s, f"Large deck slide {i + 1}")
        s.shapes.add_picture(picture(side, side, 1000 + i, "noise"), Inches(1), Inches(1.5), Inches(5), Inches(5))
        tf = s.shapes.add_textbox(Inches(6.3), Inches(1.5), Inches(3.5), Inches(5)).text_frame
        tf.word_wrap = True
        tf.text = f"Body text for slide {i + 1}. " * 6
    prs.save(path)
    return path


def main(argv):
    if argv and argv[0] == "--large":
        path = argv[1] if len(argv) > 1 else "/tmp/pptx-large.pptx"
        large_deck(path)
        print(f"{path}: {os.path.getsize(path) / 1e6:.1f} MB")
        return
    out = argv[0] if argv else DEFAULT_OUT
    os.makedirs(out, exist_ok=True)
    for build in [theme_deck, fills_deck, shapes_deck, groups_deck, connectors_deck, text_deck, tables_deck,
                  charts_deck, pictures_deck, animations_deck, corrupt_deck]:
        path = build(out)
        size = os.path.getsize(path)
        assert size < 200 * 1024, f"{path} is {size} bytes, over the 200 KB fixture limit"
        print(f"{os.path.relpath(path, ROOT)}: {size // 1024} KB")


if __name__ == "__main__":
    main(sys.argv[1:])
