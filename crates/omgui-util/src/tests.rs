use super::*;

#[test]
fn poisoned_locks_still_hand_out_guards() {
    let (m, rw) = (Mutex::new(1), RwLock::new(1));
    std::thread::scope(|s| s.spawn(|| { let _held = (m.lock().unwrap(), rw.write().unwrap()); panic!("poison") }).join().unwrap_err());
    assert!(m.is_poisoned() && rw.is_poisoned());
    *m.locked() += 1;
    *rw.write_ok() += 1;
    assert_eq!((*m.locked(), *rw.read_ok()), (2, 2));
}
