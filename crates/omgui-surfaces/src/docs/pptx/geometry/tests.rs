use super::*;

fn bounds(o: &Outline) -> (f32, f32, f32, f32) {
    o.paths.iter().filter_map(|p| p.path.compute_tight_bounds()).fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |a, b| {
        (a.0.min(b.left()), a.1.min(b.top()), a.2.max(b.right()), a.3.max(b.bottom()))
    })
}

fn near(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5 && (a.2 - b.2).abs() < 0.5 && (a.3 - b.3).abs() < 0.5
}

#[test]
fn presets_fill_their_box_and_follow_adjust_values() {
    for name in ["rect", "roundRect", "ellipse", "triangle", "diamond", "pentagon", "hexagon", "octagon", "plus", "star5", "star12",
        "rightArrow", "upArrow", "leftRightArrow", "chevron", "heart", "can", "cube", "frame", "donut", "cloud", "actionButtonHome"]
    {
        let o = preset(name, &[], 200.0, 100.0);
        assert!(o.known, "{name}");
        let b = bounds(&o);
        assert!(near((b.0, b.1, b.2, b.3.min(100.0)), (0.0, 0.0, 200.0, 100.0)) || name == "cloud" || name == "heart", "{name}: {b:?}");
        let (l, t, r, bt) = o.text;
        assert!(l >= -0.01 && t >= -0.01 && r <= 200.01 && bt <= 100.01 && l < r && t < bt, "{name} text {:?}", o.text);
    }
    // Rounded corner radius follows `adj` (fraction of the short side): 0 → square corners.
    let square = preset("roundRect", &[("adj".into(), 0.0)], 100.0, 50.0);
    assert_eq!(square.text, (0.0, 0.0, 100.0, 50.0));
    let round = preset("roundRect", &[("adj".into(), 50000.0)], 100.0, 50.0);
    assert!((round.text.0 - 25.0 * 0.29289).abs() < 1e-3);
    // Arrow head length is ss * adj2, shaft thickness h * adj1.
    let arrow = preset("rightArrow", &[("adj1".into(), 20000.0), ("adj2".into(), 100000.0)], 300.0, 100.0);
    assert!(arrow.paths[0].path.points().iter().any(|p| (p.x - 200.0).abs() < 1e-3 && (p.y - 40.0).abs() < 1e-3));
    // Pie from 0° to 90° covers the bottom-right quadrant only.
    let pie = bounds(&preset("pie", &[("adj1".into(), 0.0), ("adj2".into(), 90.0 * 60000.0)], 100.0, 100.0));
    assert!(near(pie, (50.0, 50.0, 100.0, 100.0)), "{pie:?}");
    // Connectors are stroke-only; unknown presets fall back to a rectangle.
    let bent = preset("bentConnector3", &[("adj1".into(), 25000.0)], 100.0, 40.0);
    assert!(!bent.paths[0].fill && bent.paths[0].path.points().iter().any(|p| p.x == 25.0));
    assert!(!preset("noSuchShape", &[], 10.0, 10.0).known && is_known("star8") && !is_known("ribbon2"));
}

#[test]
fn custom_paths_scale_and_arc() {
    let gp = GeomPath {
        width: 10.0,
        height: 10.0,
        fill: true,
        stroke: true,
        commands: vec![PathCommand::MoveTo(0.0, 5.0), PathCommand::ArcTo { wr: 5.0, hr: 5.0, start: 180.0, sweep: 180.0 }, PathCommand::Close],
    };
    let b = bounds(&custom(&[gp], 100.0, 40.0));
    assert!(near(b, (0.0, 0.0, 100.0, 20.0)), "{b:?}");
}
