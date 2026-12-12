use super::*;
use crate::error::Error;
use std::{future::{pending, ready}, pin::pin, sync::atomic::{AtomicBool, Ordering}};
use tokio::{sync::{OwnedSemaphorePermit, Semaphore, oneshot}, time::timeout};

const IDLE: Duration = Duration::from_secs(60);

// Poll exactly once, so races don't depend on task scheduling or sleeps.
async fn assert_pending(future: impl Future) {
    tokio::select! {
        biased;
        _ = future => panic!("acquisition completed early"),
        _ = ready(()) => (),
    }
}

#[tokio::test]
async fn verilator_build_inputs_coalesce_but_source_changes_invalidate() {
    #[derive(Clone, Copy, Hash, PartialEq, Eq)]
    struct Inputs { project: &'static str, toolchain: &'static str, flags: &'static str, digest: u64 }
    let inputs = Inputs { project: "private", toolchain: "v1", flags: "--trace", digest: 1 };
    let pool = Arc::new(Pool::<Inputs, String>::new(2, IDLE));
    let (begun, started) = oneshot::channel();
    let (finish, ready) = oneshot::channel();
    let builder = Arc::clone(&pool);
    let first = tokio::spawn(async move {
        builder.acquire(inputs, || async {
            begun.send(()).unwrap();
            ready.await.unwrap();
            Ok("first artifact".into())
        }, |_| true).await
    });
    started.await.unwrap();
    let mut joined = pin!(pool.acquire(inputs, || async { Ok("duplicate".into()) }, |_| true));
    assert_pending(joined.as_mut()).await;
    assert_eq!(pool.usage(|_| true), (0, 0));

    // An unrelated build can finish while the first key is still starting.
    let changed = Inputs { digest: 2, ..inputs };
    let other = pool.acquire(changed, || async { Ok("second artifact".into()) }, |_| true).await.unwrap();
    let full = pool.acquire(Inputs { digest: 3, ..inputs }, pending, |_| true).await;
    assert_eq!(full.err().unwrap().code, Errc::Busy);
    finish.send(()).unwrap();
    let first = first.await.unwrap().unwrap();
    let joined = joined.await.unwrap();
    assert!(std::ptr::eq(&*first, &*joined));
    assert_eq!(&*joined, "first artifact");
    assert_eq!(&*other, "second artifact");
    assert_eq!(pool.status(), serde_json::json!({"capacity": 2, "allocated": 2, "consumers": 3}));
    assert_eq!(pool.usage(|_| true), (2, 3));
    pool.retire_where(|key| key == &inputs);
    assert_eq!(pool.usage(|_| true), (1, 1));
    assert_eq!(pool.acquire(inputs, pending, |_| true).await.err().unwrap().code, Errc::Busy);
    drop((first, joined));
    assert_eq!(pool.status()["allocated"], 1);
    drop(other);
    pool.retire_where(|key| key == &changed);
    assert_eq!(pool.status()["allocated"], 0);
}

#[tokio::test]
async fn failed_generation_wakes_waiters_without_unpinning_its_replacement() {
    let pool = Pool::<u8, u8>::new(1, Duration::ZERO);
    let (fail_now, gate) = oneshot::channel();
    let mut starter = pin!(pool.acquire(1, || async {
        gate.await.unwrap();
        fail(Errc::Io, "start failed")
    }, |_| true));
    assert_pending(starter.as_mut()).await;
    let mut waiter = pin!(pool.acquire(1, || async { Ok(2) }, |_| true));
    assert_pending(waiter.as_mut()).await;
    fail_now.send(()).unwrap();
    let error = starter.await.err().unwrap();
    assert_eq!(error.code, Errc::Io);
    let replacement = pool.acquire(1, || async { Ok(3) }, |_| true).await.unwrap();
    assert_eq!(waiter.await.err().unwrap(), error);
    assert_eq!(pool.status()["consumers"], 1);
    assert_eq!(*replacement, 3);
    drop(replacement);
    assert_eq!(pool.status()["allocated"], 0);
}

#[tokio::test]
async fn cancelled_starter_releases_capacity_or_hands_over_to_a_waiter() {
    let pool = Pool::<u8, u8>::new(1, IDLE);
    let mut only = Box::pin(pool.acquire(1, pending, |_| true));
    assert_pending(only.as_mut()).await;
    drop(only);
    assert_eq!(pool.status()["allocated"], 0);

    let mut starter = Box::pin(pool.acquire(2, pending, |_| true));
    assert_pending(starter.as_mut()).await;
    let mut waiter = pin!(pool.acquire(2, || async { Ok(4) }, |_| true));
    assert_pending(waiter.as_mut()).await;
    drop(starter);
    let lease = waiter.await.unwrap();
    assert_eq!(*lease, 4);
    assert_eq!(pool.status()["consumers"], 1);
}

#[tokio::test]
async fn unhealthy_idle_is_replaced_but_active_users_drain_first() {
    let pool = Pool::new(1, IDLE);
    let start = || async { Ok(Arc::new(AtomicBool::new(true))) };
    let healthy = |flag: &Arc<AtomicBool>| flag.load(Ordering::Relaxed);
    let first = pool.acquire(1, start, healthy).await.unwrap();
    let old = Arc::downgrade(&first);
    first.store(false, Ordering::Relaxed);
    drop(first);
    let active = pool.acquire(1, start, healthy).await.unwrap();
    assert!(old.upgrade().is_none());
    active.store(false, Ordering::Relaxed);
    assert_eq!(pool.acquire(1, start, healthy).await.err().unwrap().code, Errc::Busy);
    active.store(true, Ordering::Relaxed);
    assert_eq!(pool.acquire(1, start, healthy).await.err().unwrap().code, Errc::Busy);
    drop(active);
    assert_eq!(pool.status()["allocated"], 0);
    let broken = pool.acquire(1, || async { Ok(Arc::new(AtomicBool::new(false))) }, healthy).await;
    assert_eq!(broken.err().unwrap().code, Errc::Closed);
    assert_eq!(pool.status()["allocated"], 0);
}

#[tokio::test]
async fn capacity_evicts_idle_and_shutdown_cancels_starts_but_preserves_leases() {
    let pool = Pool::new(3, IDLE);
    let start = || async { Ok(Arc::new(42)) };
    let active = pool.acquire(1, start, |_| true).await.unwrap();
    let idle = pool.acquire(2, start, |_| true).await.unwrap();
    let evicted = Arc::downgrade(&idle);
    drop(idle);
    let mut starting = pin!(pool.acquire(3, pending, |_| true));
    assert_pending(starting.as_mut()).await;
    let mut waiting = pin!(pool.acquire(3, start, |_| true));
    assert_pending(waiting.as_mut()).await;
    let extra = pool.acquire(4, start, |_| true).await.unwrap();
    assert!(evicted.upgrade().is_none());
    let released = Arc::downgrade(&extra);
    drop(extra);
    pool.shutdown();
    assert!(released.upgrade().is_none());
    assert_eq!(waiting.await.err().unwrap().code, Errc::Closed);
    assert_eq!(starting.await.err().unwrap().code, Errc::Closed);
    assert_eq!(pool.acquire(1, start, |_| true).await.err().unwrap().code, Errc::Closed);
    assert_eq!(**active, 42);
    assert_eq!(pool.status()["allocated"], 1);
    drop(active);
    assert_eq!(pool.status()["allocated"], 0);
}

#[tokio::test]
async fn pressure_eviction_preserves_active_leases_and_their_waiters() {
    let pool = Pool::new(2, IDLE);
    let first = pool.acquire(1, || async { Ok(12) }, |_| true).await.unwrap();
    drop(pool.acquire(2, || async { Ok(15) }, |_| true).await.unwrap());
    assert_eq!(pool.evict_idle(), 1);
    let other = pool.acquire(1, pending, |_| true).await.unwrap();
    assert_eq!((*first, *other), (12, 12));
    assert_eq!(pool.evict_idle(), 0);
}

#[tokio::test]
async fn idle_expiry_releases_the_value_without_more_requests() {
    let pool = Pool::new(1, Duration::from_millis(1));
    let (value, released) = oneshot::channel::<()>();
    let lease = pool.acquire(1, || async { Ok(value) }, |_| true).await.unwrap();
    drop(lease);
    // Sender drop, not elapsed wall time, signals that teardown happened.
    assert!(timeout(Duration::from_secs(2), released).await.unwrap().is_err());
    assert_eq!(pool.status()["allocated"], 0);
}

#[tokio::test]
async fn vivado_project_writer_is_exclusive_and_live_projects_share_a_seat_budget() {
    // Model project access and license ownership, without invoking vendor tools.
    struct Project { writer: Semaphore, _seat: OwnedSemaphorePermit }
    let seats = Arc::new(Semaphore::new(2));
    let pool = Pool::new(3, Duration::ZERO);
    let open = || async {
        let seat = Arc::clone(&seats).try_acquire_owned().map_err(|_| Error::new(Errc::Busy, "No seat"))?;
        Ok(Project { writer: Semaphore::new(1), _seat: seat })
    };
    let a = pool.acquire("a", open, |_| true).await.unwrap();
    let peer = pool.acquire("a", open, |_| true).await.unwrap();
    let writer = a.writer.try_acquire().unwrap();
    assert!(peer.writer.try_acquire().is_err());
    let b = pool.acquire("b", open, |_| true).await.unwrap();
    assert_eq!(pool.acquire("c", open, |_| true).await.err().unwrap().code, Errc::Busy);
    drop(writer);
    drop(a);
    assert_eq!(seats.available_permits(), 0);
    drop(peer.writer.try_acquire().unwrap());
    drop(peer);
    let c = pool.acquire("c", open, |_| true).await.unwrap();
    drop((b, c));
    assert_eq!(seats.available_permits(), 2);
}
