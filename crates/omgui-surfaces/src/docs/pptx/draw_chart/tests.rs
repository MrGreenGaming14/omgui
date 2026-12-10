use super::*;

#[test]
fn scales_and_labels_are_round() {
    assert_eq!(nice_scale(0.0, 4.3), (0.0, 5.0, 1.0));
    assert_eq!(nice_scale(-3.0, 18.0), (-5.0, 20.0, 5.0));
    assert_eq!((format_value(2.0, false), format_value(0.25, false), format_value(0.4, true)), ("2".into(), "0.25".into(), "40%".into()));
}

#[test]
fn hostile_ranges_give_bounded_finite_ticks() {
    // Values whose span overflows f64, and non-finite input, fall back to a unit scale.
    assert_eq!(nice_scale(-f64::MAX, f64::MAX), (0.0, 1.0, 0.2));
    assert_eq!(nice_scale(f64::NAN, 1.0), (0.0, 1.0, 0.2));
    assert_eq!(nice_scale(0.0, f64::INFINITY), (0.0, 1.0, 0.2));
    // A tiny step over a huge range is thinned to at most MAX_TICKS + 1 values.
    let many = ticks(0.0, 1e12, 1.0);
    assert!(many.len() <= MAX_TICKS + 1 && many.first() == Some(&0.0), "{}", many.len());
    assert!(ticks(0.0, f64::INFINITY, 1.0).is_empty());
    assert!(ticks(0.0, 1.0, 0.0).is_empty());
    assert!(ticks(f64::NAN, 1.0, 0.2).is_empty());
    assert_eq!(ticks(0.0, 1.0, 0.25), [0.0, 0.25, 0.5, 0.75, 1.0]);
}
