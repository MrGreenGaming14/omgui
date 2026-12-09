use super::*;

#[test]
fn single_cut_scales_with_the_control_without_bending_other_corners() {
    let cut = Corners { bottom_right: 12.0, ..Default::default() };
    let wide = chamfer(Size::new(160.0, 38.0), cut, 0.0);
    assert_eq!([wide[0], wide[1], wide[5]], [Point::ORIGIN, Point::new(160.0, 0.0), Point::new(0.0, 38.0)]);
    assert_eq!([wide[3], wide[4]], [Point::new(160.0, 26.0), Point::new(148.0, 38.0)]);
    let tiny = chamfer(Size::new(9.0, 8.0), cut, 0.0);
    assert_eq!([tiny[3], tiny[4]], [Point::new(9.0, 4.0), Point::new(5.0, 8.0)]);
}

#[test]
fn hook_cannot_cross_into_list_or_past_a_short_viewport() {
    let (width, [start, bend, end]) = rail_points(Size::new(14.0, 5.0), 3.0, 2.0).unwrap();
    assert_eq!(start, bend);
    assert_eq!(end, Point::new(3.5, 3.5));
    assert!(end.x + width / 2.0 <= 12.0);
    assert_eq!(end.y + width / 2.0, 5.0);
    assert!(rail_points(Size::new(1.0, 80.0), 3.0, 2.0).is_none());
}
