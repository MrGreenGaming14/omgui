use super::*;

#[test]
fn prefix_sums_find_and_scroll_targets_stay_exact() {
    let (mut heights, mut model) = (Heights::default(), Vec::new());
    let check = |heights: &Heights, model: &[f32]| (0..=model.len()).for_each(|n| assert_eq!(heights.prefix(n), model[..n].iter().map(|v| f64::from(*v)).sum::<f64>(), "prefix {n}"));
    (0..37).for_each(|i| { heights.push(10.0 + (i % 7) as f32); model.push(10.0 + (i % 7) as f32) });
    heights.set(5, 100.0);
    model[5] = 100.0;
    heights.truncate(30);
    model.truncate(30);
    check(&heights, &model);
    heights.splice(10..12, [1.0, 2.0, 3.0]);
    model.splice(10..12, [1.0, 2.0, 3.0]);
    check(&heights, &model);
    heights.splice(29..31, [7.0]);
    model.splice(29..31, [7.0]);
    check(&heights, &model);
    let mut small = Heights::default();
    [10.0, 20.0, 30.0].into_iter().for_each(|h| small.push(h));
    assert_eq!([0.0, 9.9, 10.0, 30.0, 1e9].map(|y| small.find(y)), [Some(0), Some(0), Some(1), Some(2), Some(2)]);
    assert_eq!((Heights::default().find(0.0), small.window(12.0, 5.0, 0.0), small.window(0.0, 5.0, 40.0)), (None, 1..2, 0..3));
    assert_eq!([(40.0, 60.0), (140.0, 170.0), (60.0, 70.0)].map(|(t, b)| scroll_target(50.0, 100.0, t, b)), [Some(40.0), Some(70.0), None]);
}
