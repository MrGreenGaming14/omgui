#[test]
fn backoff_doubles_up_to_the_cap() {
    let backoff = super::Backoff { initial: std::time::Duration::from_millis(100), max: std::time::Duration::from_secs(1) };
    let delays: Vec<_> = [0, 1, 2, 3, 4, 5, u32::MAX].map(|attempt| backoff.delay(attempt).as_millis()).to_vec();
    assert_eq!(delays, [100, 200, 400, 800, 1000, 1000, 1000]);
}
