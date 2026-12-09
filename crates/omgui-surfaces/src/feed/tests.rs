use super::*;

#[test]
fn frames_are_stamped_with_the_last_input_sent_before_capture() {
    let mut log = InputLog::default();
    assert_eq!(log.seq_before(1_000), 0);
    for (seq, sent) in [(1, 100), (3, 200), (2, 300)] {
        log.record(seq, sent);
    }
    assert_eq!([99, 100, 250, 10_000].map(|at| log.seq_before(at)), [0, 1, 3, 3]);
}
