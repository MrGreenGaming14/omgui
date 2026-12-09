use super::*;

#[test]
fn transitions_composite_both_slides() {
    let (red, blue) = (Rgba::filled(8, 4, [255, 0, 0, 255]), Rgba::filled(8, 4, [0, 0, 255, 255]));
    let from = Source { width: red.width, height: red.height, pixels: &red.data };
    let run = |kind, direction, p| composite(from, blue.clone(), &Transition { kind, duration_ms: 500, direction }, p);
    let fade = run(TransitionKind::Fade, (0.0, 0.0), 0.5);
    assert_eq!(fade.pixel(3, 2), Some([128, 0, 128, 255]), "the fade midpoint mixes both slides");
    assert_ne!(fade.data, red.data);
    assert_ne!(fade.data, blue.data);
    assert_eq!(run(TransitionKind::Fade, (0.0, 0.0), 0.0).data, red.data);
    assert_eq!(run(TransitionKind::Fade, (0.0, 0.0), 1.0).data, blue.data);
    // Pushing left: the new slide enters from the right while the old one leaves to the left.
    let push = run(TransitionKind::Push, (-1.0, 0.0), 0.5);
    assert_eq!((push.pixel(1, 1), push.pixel(6, 1)), (Some([255, 0, 0, 255]), Some([0, 0, 255, 255])));
    let wipe = run(TransitionKind::Wipe, (1.0, 0.0), 0.25);
    assert_eq!((wipe.pixel(0, 0), wipe.pixel(7, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "a rightward wipe reveals from the left");
    let split = run(TransitionKind::Split, (1.0, 0.0), 0.5);
    assert_eq!((split.pixel(4, 0), split.pixel(0, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "a split opens from the centre");
    let zoom = run(TransitionKind::Zoom, (0.0, 0.0), 0.5);
    assert_eq!((zoom.pixel(4, 2), zoom.pixel(0, 0)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "zoom grows the new slide from the centre");
    let uncover = run(TransitionKind::Uncover, (0.0, 1.0), 0.5);
    assert_eq!((uncover.pixel(0, 0), uncover.pixel(0, 3)), (Some([0, 0, 255, 255]), Some([255, 0, 0, 255])), "uncover slides the old slide down off the new one");
    assert_eq!(run(TransitionKind::Cut, (0.0, 0.0), 0.1).data, blue.data);
}
