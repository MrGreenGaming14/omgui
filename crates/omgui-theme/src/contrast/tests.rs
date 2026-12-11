use super::*;

#[test]
fn translucent_text_is_measured_against_its_backdrop() {
    let black = [0.0; 3];
    let white = [1.0; 3];
    let half_white = [1.0, 1.0, 1.0, 0.5];
    assert!((ratio(luminance(white), luminance(black)) - 21.0).abs() < 1e-5);
    assert!((ratio(luminance(over(half_white, black)), luminance(black)) - 5.28).abs() < 0.01);
    assert_eq!(ratio(luminance(over(half_white, white)), luminance(white)), 1.0);
}
