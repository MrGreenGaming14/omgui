use super::tests_support::body;
use super::*;

fn point(ts: &Transform, x: f32, y: f32) -> (f32, f32) {
    let mut p = [tiny_skia::Point::from_xy(x, y)];
    ts.map_points(&mut p);
    (p[0].x, p[0].y)
}

#[test]
fn autofit_wrapping_alignment_anchoring_and_vertical_text_place_lines() {
    let fonts = Fonts::none();
    // Box glyphs advance 0.6 × size: "aaaa bbbb" at 20 pt = 108 pt; a 70 pt box wraps it.
    let plain = layout(&body(&["aaaa bbbb"]), (0.0, 0.0, 70.0, 200.0), &fonts);
    assert_eq!(plain.lines.len(), 2);
    assert!((plain.lines[0].width - 48.0).abs() < 0.01 && (plain.lines[1].top - 20.0).abs() < 0.01, "{}", plain.lines[1].top);
    // normAutofit: fontScale 50% fits it on one line, lnSpcReduction 20% shrinks the line.
    let mut fit = body(&["aaaa bbbb"]);
    fit.body.autofit = Autofit::Normal { font_scale: 0.5, line_reduction: 0.2 };
    let small = layout(&fit, (0.0, 0.0, 70.0, 200.0), &fonts);
    assert_eq!((small.lines.len(), small.lines[0].segs[0].size), (1, 10.0));
    assert!((small.lines[0].height - 10.0 * 0.8).abs() < 0.01);
    let mut anchored = body(&["x"]);
    anchored.body.anchor = Anchor::Bottom;
    assert!((layout(&anchored, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].top - 80.0).abs() < 0.01);
    anchored.body.anchor = Anchor::Middle;
    assert!((layout(&anchored, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].top - 40.0).abs() < 0.01);
    // Centre and justify: "aa b" (48 pt) centred in 70 pt starts at 11; the justified first line of
    // "aaa bb cccc" stretches its space to fill the box, the last line stays ragged.
    let mut centred = body(&["aa b"]);
    centred.paragraphs[0].props.align = Align::Center;
    assert!((layout(&centred, (0.0, 0.0, 70.0, 100.0), &fonts).lines[0].x - 11.0).abs() < 0.01);
    let mut justified = body(&["aaa bb cccc"]);
    justified.paragraphs[0].props.align = Align::Justify;
    let j = layout(&justified, (0.0, 0.0, 90.0, 100.0), &fonts);
    assert!((j.lines[0].width - 90.0).abs() < 0.01 && j.lines[1].width < 60.0, "{}", j.lines[0].width);
    // Vertical text runs down the box from its right edge; vert270 runs up from the bottom-left.
    let mut vert = body(&["x"]);
    vert.body.vertical = "vert".into();
    let p = point(&layout(&vert, (0.0, 0.0, 50.0, 100.0), &fonts).to_local, 10.0, 0.0);
    assert!((p.0 - 50.0).abs() < 0.01 && (p.1 - 10.0).abs() < 0.01, "{p:?}");
    vert.body.vertical = "vert270".into();
    let p = point(&layout(&vert, (0.0, 0.0, 50.0, 100.0), &fonts).to_local, 10.0, 0.0);
    assert!(p.0.abs() < 0.01 && (p.1 - 90.0).abs() < 0.01, "{p:?}");
}

#[test]
fn superscript_and_small_caps_shrink_only_their_glyphs() {
    let fonts = Fonts::none();
    // "x" + superscript "2": the raised run is drawn at 58 %, rises from the full size and keeps
    // the line height of the full-size run.
    let mut sup = body(&["x"]);
    let mut raised = super::tests_support::props(20.0);
    raised.baseline = 0.3;
    sup.paragraphs[0].runs.push(Run { text: "2".into(), kind: RunKind::Text, props: raised });
    let l = layout(&sup, (0.0, 0.0, 200.0, 100.0), &fonts);
    let segs = &l.lines[0].segs;
    assert_eq!(segs.len(), 2);
    assert!((segs[1].size - 20.0 * ESCAPEMENT_SCALE).abs() < 1e-4 && (segs[1].rise - 6.0).abs() < 1e-4);
    assert!((segs[1].width - BOX_ADVANCE * 20.0 * ESCAPEMENT_SCALE).abs() < 1e-3);
    assert!((l.lines[0].height - 20.0).abs() < 0.01);
    // Small caps: "Ab" keeps the capital at full size and shrinks the lowercase letter; runs of
    // equal effective size share one segment.
    let mut caps = body(&["Abc"]);
    caps.paragraphs[0].runs[0].props.caps = Some("small".into());
    let l = layout(&caps, (0.0, 0.0, 200.0, 100.0), &fonts);
    let segs: Vec<(String, f32)> = l.lines[0].segs.iter().map(|s| (s.text(), s.size)).collect();
    assert_eq!(segs, [("A".to_owned(), 20.0), ("BC".to_owned(), 20.0 * SMALL_CAPS_SCALE)]);
}
