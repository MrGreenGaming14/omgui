use super::*;
use crate::docs::PageSize;

const BLACK: Color = Color([0, 0, 0, 255]);
const RED: Color = Color([255, 0, 0, 255]);
const WHITE: Color = Color([255, 255, 255, 255]);

fn xf(x: f32, y: f32, w: f32, h: f32) -> Xfrm {
    Xfrm { x, y, width: w, height: h, ..Xfrm::default() }
}

fn shape(id: u32, xfrm: Xfrm, fill: Fill, text: Option<TextBody>) -> Element {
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
            fill,
            line: None,
            shadow: None,
            text,
            connector: false,
        }),
    }
}

fn group(id: u32, xfrm: Xfrm, children: Vec<Element>) -> Element {
    Element { kind: ElementKind::Group(children), ..shape(id, xfrm, Fill::None, None) }
}

fn render(elements: Vec<Element>, state: &dyn Fn(u32) -> ShapeState) -> Rgba {
    let slide = SlideModel { elements, ..SlideModel::default() };
    let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
    render_slide(&pres, &slide, 1.0, &Fonts::none(), &RenderOpts::default(), state, &|_, _| None).unwrap()
}

/// Mean x of pixels matching `want` in rows `y0..y1`.
fn ink_x(page: &Rgba, y0: u32, y1: u32, want: impl Fn([u8; 4]) -> bool) -> f32 {
    let want = &want;
    let pts: Vec<u32> = (y0..y1).flat_map(|y| (0..200).filter(move |&x| page.pixel(x, y).is_some_and(want))).collect();
    assert!(!pts.is_empty());
    pts.iter().sum::<u32>() as f32 / pts.len() as f32
}

/// "aa" in black followed by "bb" in red: reading order is visible as black-then-red ink.
fn two_tone() -> TextBody {
    let mut body = text_layout::tests_support::body(&["aa"]);
    let mut red = text_layout::tests_support::props(20.0);
    red.color = RED;
    body.paragraphs[0].runs.push(Run { text: "bb".into(), kind: RunKind::Text, props: red });
    body
}

#[test]
fn text_in_flipped_groups_is_not_mirrored() {
    let black = |p: [u8; 4]| p[0] < 80 && p[1] < 80;
    let red = |p: [u8; 4]| p[0] > 200 && p[1] < 80;
    let identity = |_: u32| ShapeState::default();
    // Horizontally flipped group: the text box moves to the mirrored position but still reads
    // left to right.
    let flipped = group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))]);
    let page = render(vec![flipped], &identity);
    let (b, r) = (ink_x(&page, 0, 40, black), ink_x(&page, 0, 40, red));
    assert!(b > 100.0 && b < r, "black {b} red {r}");
    // A vertical group flip turns the text upside down (180°), so the order reverses on screen.
    let upside = group(1, Xfrm { flip_v: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))]);
    let page = render(vec![upside], &identity);
    let (b, r) = (ink_x(&page, 60, 100, black), ink_x(&page, 60, 100, red));
    assert!(b > r, "black {b} red {r}");
    // A flip in the group cancelled by the shape's own flip leaves the text as authored.
    let double = group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, Xfrm { flip_h: true, ..xf(0.0, 0.0, 100.0, 40.0) }, Fill::None, Some(two_tone()))]);
    let page = render(vec![double], &identity);
    assert!(ink_x(&page, 0, 40, black) < ink_x(&page, 0, 40, red));
    // Text boxes report the same (unmirrored) placement as the drawing.
    let slide = SlideModel { elements: vec![group(1, Xfrm { flip_h: true, ..xf(0.0, 0.0, 200.0, 100.0) }, vec![shape(2, xf(0.0, 0.0, 100.0, 40.0), Fill::None, Some(two_tone()))])], ..SlideModel::default() };
    let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
    let boxes = text_boxes(&pres, &slide, &Fonts::none());
    assert_eq!(boxes.len(), 1);
    assert!((boxes[0].x - 100.0).abs() < 0.01 && (boxes[0].width - 48.0).abs() < 0.01, "{:?}", (boxes[0].x, boxes[0].width));
}

#[test]
fn unrotated_gradients_stay_upright_under_flips_and_group_rotation() {
    let grad = Fill::Gradient(Gradient { stops: vec![(0.0, BLACK), (1.0, WHITE)], kind: GradientKind::Linear { angle: 0.0, scaled: false }, rotate_with_shape: false });
    let identity = |_: u32| ShapeState::default();
    let dark_left = |page: &Rgba| {
        let (l, r) = (page.pixel(55, 50).unwrap()[0], page.pixel(145, 50).unwrap()[0]);
        assert!(l < 40 && r > 215, "left {l} right {r}");
    };
    // Rotated 90° and flipped: the black → white run still goes left → right on the slide.
    dark_left(&render(vec![shape(1, Xfrm { rotation: 90.0, flip_h: true, ..xf(50.0, 0.0, 100.0, 100.0) }, grad.clone(), None)], &identity));
    dark_left(&render(vec![shape(1, Xfrm { rotation: 45.0, flip_v: true, ..xf(50.0, 0.0, 100.0, 100.0) }, grad.clone(), None)], &identity));
    // Rotation from an enclosing group is undone too.
    let g = group(2, Xfrm { rotation: 90.0, ..xf(50.0, 0.0, 100.0, 100.0) }, vec![shape(1, xf(50.0, 0.0, 100.0, 100.0), grad.clone(), None)]);
    dark_left(&render(vec![g], &identity));
    // With rotWithShape the gradient turns with the shape: 90° makes it run top → bottom.
    let Fill::Gradient(mut turning) = grad else { unreachable!() };
    turning.rotate_with_shape = true;
    let page = render(vec![shape(1, Xfrm { rotation: 90.0, ..xf(50.0, 0.0, 100.0, 100.0) }, Fill::Gradient(turning), None)], &identity);
    let (top, bottom) = (page.pixel(100, 5).unwrap()[0], page.pixel(100, 95).unwrap()[0]);
    assert!(top < 40 && bottom > 215, "top {top} bottom {bottom}");
}

#[test]
fn translucency_and_reveal_layers_cover_only_the_element() {
    let pres = Presentation { size: PageSize { width: 200.0, height: 100.0 }, slides: Vec::new(), sections: Vec::new(), media: HashMap::new() };
    let fonts = Fonts::none();
    let ctx = Ctx { pres: &pres, fonts: &fonts, scale: 2.0, state: &|_| ShapeState::default(), para_state: &|_, _| None };
    let small = shape(1, xf(10.0, 10.0, 20.0, 20.0), Fill::Solid(RED), None);
    let b = element_bounds(&ctx, &small, &small.xfrm, Transform::from_scale(2.0, 2.0)).unwrap();
    assert!(b.left() >= 15.0 && b.right() <= 65.0 && b.width() < 50.0 && b.height() < 50.0, "{b:?}");
    // A translucent group fades as a whole: overlapping children don't double up.
    let children = vec![shape(2, xf(10.0, 10.0, 40.0, 40.0), Fill::Solid(RED), None), shape(3, xf(30.0, 10.0, 40.0, 40.0), Fill::Solid(RED), None)];
    let faded = |id: u32| if id == 1 { ShapeState { opacity: 0.5, ..ShapeState::default() } } else { ShapeState::default() };
    let page = render(vec![group(1, xf(10.0, 10.0, 60.0, 40.0), children)], &faded);
    let single = page.pixel(20, 30).unwrap();
    let overlap = page.pixel(40, 30).unwrap();
    let assert_half_red = |[r, g, b, a]: [u8; 4]| {
        assert!(r == 255 && (120..=135).contains(&g) && g == b && a == 255, "{:?}", [r, g, b, a]);
    };
    assert_half_red(single);
    assert_eq!(overlap, single);
    assert_eq!(page.pixel(5, 30), Some(WHITE.0));
    // A reveal on an offset, translucent shape clips in the layer's own coordinates.
    let wipe = |_: u32| ShapeState { opacity: 0.5, reveal: Some(Reveal { progress: 0.5, from: (-1.0, 0.0) }), ..ShapeState::default() };
    let page = render(vec![shape(1, xf(120.0, 50.0, 40.0, 40.0), Fill::Solid(RED), None)], &wipe);
    let (shown, hidden) = (page.pixel(125, 70).unwrap(), page.pixel(155, 70).unwrap());
    assert_half_red(shown);
    assert_eq!(hidden, WHITE.0);
}
