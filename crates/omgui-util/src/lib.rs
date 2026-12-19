pub mod error;
pub mod exec;
pub mod fs;
mod platform;
pub mod ssh;
mod str_enum;
pub mod text;
pub mod time;
#[cfg(feature = "tls")]
pub mod tls;
pub mod workload;

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

#[doc(hidden)]
pub use serde as __serde;

pub trait LockExt<T: ?Sized> {
    fn locked(&self) -> MutexGuard<'_, T>;
}

pub trait RwLockExt<T: ?Sized> {
    fn read_ok(&self) -> RwLockReadGuard<'_, T>;
    fn write_ok(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> LockExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> { self.lock().unwrap_or_else(PoisonError::into_inner) }
}

impl<T: ?Sized> RwLockExt<T> for RwLock<T> {
    fn read_ok(&self) -> RwLockReadGuard<'_, T> { self.read().unwrap_or_else(PoisonError::into_inner) }
    fn write_ok(&self) -> RwLockWriteGuard<'_, T> { self.write().unwrap_or_else(PoisonError::into_inner) }
}

#[cfg(test)]
mod tests;
