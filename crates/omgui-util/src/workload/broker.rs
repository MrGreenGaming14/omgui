//! One app-owned pool per resource type. Keys must capture every compatibility
//! and isolation boundary; values own their teardown and any scarce permits.

use crate::{LockExt, error::{Errc, Result, fail}};
use std::{
    collections::HashMap,
    hash::Hash,
    ops::Deref,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{Notify, OnceCell},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

pub struct Pool<K, V> {
    capacity: usize,
    state: Arc<Mutex<State<K, V>>>,
    closing: Notify,
}

struct State<K, V> {
    entries: HashMap<K, Slot<V>>,
    idle: Duration,
    reaper: Option<JoinHandle<()>>,
    closed: bool,
}

struct Slot<V> {
    cell: Arc<OnceCell<Result<V>>>,
    consumers: usize,
    draining: bool,
    idle_since: Option<Instant>,
}

impl<V> Slot<V> {
    fn new() -> Self {
        Self { cell: Arc::default(), consumers: 1, draining: false, idle_since: None }
    }

    fn expired(&self, now: Instant, idle: Duration) -> bool {
        self.idle_since.is_some_and(|since| now.duration_since(since) >= idle)
    }
}

/// Pins a single generation, not the pool or unrelated idle resources.
pub struct Lease<K: Eq + Hash + Send + Sync + 'static, V: Send + Sync + 'static> {
    key: K,
    cell: Arc<OnceCell<Result<V>>>,
    pool: Weak<Mutex<State<K, V>>>,
    runtime: Handle,
}

impl<K: Eq + Hash + Send + Sync, V: Send + Sync> Deref for Lease<K, V> {
    type Target = V;
    fn deref(&self) -> &V {
        self.cell.get().and_then(|r| r.as_ref().ok()).expect("only ready resources are leased")
    }
}

fn closed<T>() -> Result<T> { fail(Errc::Closed, "Resource pool is shut down") }
fn draining<T>() -> Result<T> { fail(Errc::Busy, "Unhealthy resource still in use") }

impl<K: Eq + Hash + Clone + Send + Sync + 'static, V: Send + Sync + 'static> Pool<K, V> {
    pub fn new(capacity: usize, idle: Duration) -> Self {
        let state = State { entries: HashMap::new(), idle, reaper: None, closed: false };
        Self { capacity, state: Arc::new(Mutex::new(state)), closing: Notify::new() }
    }

    /// Same-key callers share startup (including its error). If the starter is
    /// cancelled, OnceCell lets a remaining caller take over with its own start.
    pub async fn acquire<F, Fut>(&self, key: K, start: F, healthy: fn(&V) -> bool) -> Result<Lease<K, V>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V>>,
    {
        // Register before checking closed so shutdown cannot miss this caller.
        let closing = self.closing.notified();
        let runtime = Handle::current();
        let cell = self.reserve(&key)?;
        let mut lease = Lease { key, cell, pool: Arc::downgrade(&self.state), runtime };

        // Probe outside the lock. The reservation pins the generation until
        // we either retire it as sole user or let existing users drain it.
        if let Some(Ok(value)) = lease.cell.get() && !healthy(value) {
            let replacement = {
                let mut state = self.state.locked();
                if state.closed { return closed(); }
                let slot = state.entries.get_mut(&lease.key).unwrap();
                if slot.consumers > 1 {
                    slot.draining = true;
                    return draining();
                }
                *slot = Slot::new();
                Arc::clone(&slot.cell)
            };
            lease.cell = replacement;
        }

        tokio::select! {
            biased;
            _ = closing => return closed(),
            result = lease.cell.get_or_init(|| async move {
                let value = start().await?;
                if !healthy(&value) { return fail(Errc::Closed, "Resource failed its startup health check"); }
                Ok(value)
            }) => { result.as_ref().map_err(Clone::clone)?; }
        }
        let state = self.state.locked();
        if state.closed { return closed(); }
        if state.entries[&lease.key].draining { return draining(); }
        Ok(lease)
    }

    fn reserve(&self, key: &K) -> Result<Arc<OnceCell<Result<V>>>> {
        let mut state = self.state.locked();
        if state.closed { return closed(); }
        let idle = state.idle;
        let full = state.entries.len() >= self.capacity;
        let retired = match state.entries.get_mut(key) {
            Some(slot) if slot.draining => return draining(),
            Some(slot) if !slot.expired(Instant::now(), idle) => {
                slot.consumers += 1;
                slot.idle_since = None;
                return Ok(Arc::clone(&slot.cell));
            }
            Some(_) => state.entries.remove(key),
            None if full => {
                let oldest = state.entries.iter().filter_map(|(k, s)| Some((s.idle_since?, k)))
                    .min_by_key(|&(since, _)| since);
                let Some((_, victim)) = oldest else { return fail(Errc::Busy, "Resource pool at capacity"); };
                let victim = victim.clone();
                state.entries.remove(&victim)
            }
            None => None,
        };
        let slot = Slot::new();
        let cell = Arc::clone(&slot.cell);
        state.entries.insert(key.clone(), slot);
        drop(state);
        drop(retired);
        Ok(cell)
    }

    /// Relieve admission pressure without ever preempting an active consumer.
    /// Drop resource handles after releasing the pool lock.
    pub fn evict_idle(&self) -> usize {
        let retired = self.state.locked().entries.extract_if(|_, slot| slot.consumers == 0).collect::<Vec<_>>();
        retired.len()
    }

    /// Stop sharing matching generations. The owner revokes the consumers;
    /// the last lease then releases the server without the usual idle delay.
    pub fn retire_where(&self, matches: impl Fn(&K) -> bool) {
        let retired = self.state.locked().entries.extract_if(|key, slot| {
            if !matches(key) { return false; }
            slot.draining = true;
            slot.consumers == 0
        }).collect::<Vec<_>>();
        drop(retired);
    }

    /// Ready resources and consumers, excluding pending or retired slots.
    /// The health predicate must be a nonblocking observation.
    pub fn usage(&self, healthy: fn(&V) -> bool) -> (usize, usize) {
        self.state.locked().entries.values().filter(|slot|
            !slot.draining && slot.cell.get().is_some_and(|result| result.as_ref().is_ok_and(healthy))
        ).fold((0, 0), |(ready, consumers), slot| (ready + 1, consumers + slot.consumers))
    }

    /// Stop admission, cancel pending acquisitions and release idle resources.
    /// Already issued leases remain usable until their owners drop them.
    pub fn shutdown(&self) {
        let idle = {
            let mut state = self.state.locked();
            state.closed = true;
            if let Some(task) = state.reaper.take() { task.abort(); }
            state.entries.extract_if(|_, slot| slot.consumers == 0).collect::<Vec<_>>()
        };
        self.closing.notify_waiters();
        drop(idle);
    }

    /// Counts include in-flight reservations. Keys and values are never reported.
    pub fn status(&self) -> serde_json::Value {
        let state = self.state.locked();
        let allocated = state.entries.len();
        let consumers: usize = state.entries.values().map(|slot| slot.consumers).sum();
        drop(state);
        serde_json::json!({ "capacity": self.capacity, "allocated": allocated, "consumers": consumers })
    }
}

impl<K: Eq + Hash + Send + Sync, V: Send + Sync> Drop for Lease<K, V> {
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else { return; };
        let mut state = pool.locked();
        let (closed, idle) = (state.closed, state.idle);
        // A failed start releases capacity immediately, even if other callers
        // haven't observed the error yet. They must not unpin a newer slot.
        let Some(slot) = state.entries.get_mut(&self.key) else { return; };
        if !Arc::ptr_eq(&slot.cell, &self.cell) { return; }
        slot.consumers -= 1;
        if slot.consumers != 0 && !matches!(self.cell.get(), Some(Err(_))) { return; }
        if closed || idle.is_zero() || slot.draining || !matches!(self.cell.get(), Some(Ok(_))) {
            state.entries.remove(&self.key);
            return;
        }
        let now = Instant::now();
        slot.idle_since = Some(now);
        if state.reaper.is_none() && let Some(deadline) = now.checked_add(idle) {
            state.reaper = Some(self.runtime.spawn(reap(self.pool.clone(), deadline)));
        }
    }
}

// One timer per pool, not per release. Recheck current idle times after each
// wake: a lease may have been reused, replaced or pinned in the meantime.
async fn reap<K: Eq + Hash, V>(pool: Weak<Mutex<State<K, V>>>, first: Instant) {
    let mut next = Some(first);
    while let Some(deadline) = next {
        sleep_until(deadline).await;
        let Some(pool) = pool.upgrade() else { return; };
        let mut state = pool.locked();
        let (now, idle) = (Instant::now(), state.idle);
        let expired = state.entries.extract_if(|_, slot| slot.expired(now, idle)).collect::<Vec<_>>();
        next = state.entries.values().filter_map(|slot| slot.idle_since).min()
            .and_then(|since| since.checked_add(idle));
        if next.is_none() { state.reaper = None; }
        drop(state);
        drop(expired);
    }
}

impl<K, V> Drop for State<K, V> {
    fn drop(&mut self) {
        if let Some(task) = self.reaper.take() { task.abort(); }
    }
}

#[cfg(test)]
mod tests;
