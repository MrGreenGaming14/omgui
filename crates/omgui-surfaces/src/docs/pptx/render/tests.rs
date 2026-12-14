use super::*;
use crate::docs::PageSize;

fn rect_shape(id: u32, xfrm: Xfrm, fill: Color, text: Option<TextBody>) -> Element {
    Element {
        id,
        name: format!("Shape {id}"),
        origin: Origin::Slide,
        hidden: false,
        xfrm,
        placeholder: None,
        link: None,
        kind: ElementKind::Shape(ShapeElement {
            geometry: Geometry::Preset { name: "rect".into(), adjust: Vec::new() },
            fill: Fill::Solid(fill),
            line: None,
            shadow: None,
            text,
            connector: false,
        }),
    }
}

fn deck(elements: Vec<Element>) -> (Presentation, SlideModel) {
    let slide = SlideModel { elements, ..SlideModel::default() };
    (Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() }, slide)
}

fn xf(x: f32, y: f32, w: f32, h: f32) -> Xfrm {
    Xfrm { x, y, width: w, height: h, ..Xfrm::default() }
}

const RED: Color = Color([255, 0, 0, 255]);

#[test]
fn shape_states_groups_and_gradients_apply() {
    let fonts = Fonts::none();
    let opts = RenderOpts::default();
    let none = |_: u32, _: usize| None;
    let (pres, slide) = deck(vec![
        rect_shape(1, xf(10.0, 10.0, 20.0, 20.0), RED, None),
        rect_shape(2, xf(10.0, 45.0, 20.0, 20.0), RED, None),
        rect_shape(3, xf(140.0, 10.0, 20.0, 20.0), RED, None),
    ]);
    let states = |id| match id {
        1 => ShapeState { offset: (60.0, 0.0), ..ShapeState::default() },
        2 => ShapeState { scale: (2.0, 2.0), ..ShapeState::default() },
        3 => ShapeState { visible: false, ..ShapeState::default() },
        _ => ShapeState::default(),
    };
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &states, &none).unwrap();
    assert_eq!(page.pixel(80, 20), Some(RED.0));
    assert_eq!(page.pixel(20, 20), Some([255; 4]));
    // Scaling about the centre expands to the left and upward as well.
    assert_eq!(page.pixel(2, 37), Some(RED.0));
    assert_eq!(page.pixel(150, 20), Some([255; 4]));
    // A group flipped horizontally mirrors its child about the group centre and passes its state down.
    let child = rect_shape(2, xf(0.0, 0.0, 20.0, 20.0), RED, None);
    let group = Element { id: 3, kind: ElementKind::Group(vec![child]), xfrm: Xfrm { flip_h: true, ..xf(0.0, 0.0, 100.0, 20.0) }, ..rect_shape(3, xf(0.0, 0.0, 0.0, 0.0), RED, None) };
    let (pres, slide) = deck(vec![group]);
    let state = |id: u32| if id == 3 { ShapeState { offset: (0.0, 50.0), ..ShapeState::default() } } else { ShapeState::default() };
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &state, &none).unwrap();
    assert_eq!((page.pixel(90, 60), page.pixel(10, 60), page.pixel(90, 10)), (Some([255, 0, 0, 255]), Some([255; 4]), Some([255; 4])));
    // Composition: group rotation 180° maps the child's top-left corner to the bottom-right.
    let g = group_transform(&Xfrm { rotation: 180.0, ..xf(0.0, 0.0, 100.0, 20.0) });
    let (x, y) = map(&g, 0.0, 0.0);
    assert!((x - 100.0).abs() < 1e-3 && (y - 20.0).abs() < 1e-3);
    // Linear gradient at 90° runs top → bottom.
    let grad = Gradient { stops: vec![(0.0, Color([0, 0, 0, 255])), (1.0, Color([255, 255, 255, 255]))], kind: GradientKind::Linear { angle: 90.0, scaled: false }, rotate_with_shape: true };
    let mut e = rect_shape(1, xf(0.0, 0.0, 200.0, 100.0), RED, None);
    if let ElementKind::Shape(s) = &mut e.kind {
        s.fill = Fill::Gradient(grad);
    }
    let (pres, slide) = deck(vec![e]);
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState::default(), &none).unwrap();
    let (top, bottom, left, right) = (page.pixel(100, 2).unwrap()[0], page.pixel(100, 97).unwrap()[0], page.pixel(2, 50).unwrap()[0], page.pixel(197, 50).unwrap()[0]);
    assert!(top < 20 && bottom > 235 && left.abs_diff(right) < 3, "{top} {bottom} {left} {right}");
}

#[test]
fn text_boxes_follow_layout_and_paragraph_states() {
    let fonts = Fonts::none();
    let mut body = text_layout::tests_support::body(&["one", "two"]);
    body.body.insets = (10.0, 5.0, 10.0, 5.0);
    let (pres, slide) = deck(vec![rect_shape(7, xf(20.0, 10.0, 160.0, 80.0), Color([255, 255, 255, 255]), Some(body))]);
    let boxes = text_boxes(&pres, &slide, &fonts);
    assert_eq!(boxes.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
    // Box glyphs: 0.6 × 20 pt per char; lines 20 pt tall starting at the inset.
    assert!((boxes[0].x - 30.0).abs() < 0.01 && (boxes[0].y - 15.0).abs() < 0.01 && (boxes[0].width - 36.0).abs() < 0.01);
    assert!((boxes[1].y - 35.0).abs() < 0.01);
    // Paragraph 1 hidden by its own state: its line leaves no ink.
    let opts = RenderOpts::default();
    let para = |_: u32, i: usize| (i == 1).then(|| ShapeState { visible: false, ..ShapeState::default() });
    let page = render_slide(&pres, &slide, 1.0, &fonts, &opts, &|_| ShapeState::default(), &para).unwrap();
    let ink = |y0: u32, y1: u32| (y0..y1).any(|y| (30..70).any(|x| page.pixel(x, y).is_some_and(|p| p[0] < 128)));
    assert!(ink(15, 35) && !ink(36, 55));
}
