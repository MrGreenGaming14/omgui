//! Subscriptions over async feeds: a feed read item by item, keyed so it runs once per source.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use iced::Subscription;
use iced::futures::{Stream, stream};
use loa_util::LockExt;

/// A feed read item by item until it ends.
pub trait Source: Send + 'static {
    type Item: Send + 'static;
    fn next(&mut self) -> impl Future<Output = Option<Self::Item>> + Send;
}

impl<T: Clone + Send + 'static> Source for tokio::sync::broadcast::Receiver<T> {
    /// `Err(skipped)` after the receiver fell behind.
    type Item = Result<T, u64>;
    async fn next(&mut self) -> Option<Result<T, u64>> {
        match self.recv().await {
            Ok(item) => Some(Ok(item)),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => Some(Err(skipped)),
            Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
        }
    }
}

impl<T: Send + Sync + 'static> Source for tokio::sync::watch::Receiver<T> {
    type Item = ();
    async fn next(&mut self) -> Option<()> { self.changed().await.ok() }
}

impl<T: Send + 'static> Source for tokio::sync::mpsc::UnboundedReceiver<T> {
    type Item = T;
    async fn next(&mut self) -> Option<T> { self.recv().await }
}

/// A subscription key naming a shared value by its address.
pub struct PtrKey<'a, T: ?Sized>(pub &'a Arc<T>);

impl<T: ?Sized> Hash for PtrKey<'_, T> {
    fn hash<H: Hasher>(&self, state: &mut H) { std::ptr::hash(Arc::as_ptr(self.0).cast::<()>(), state) }
}

/// The items of the feed `open` returns, mapped to messages (`None` skips one).
pub fn watch<S: Source, M: Send + 'static>(key: impl Hash, open: impl FnOnce() -> S + Send + 'static, map: fn(S::Item) -> Option<M>) -> Subscription<M> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    (map as usize).hash(&mut hasher);
    Subscription::run_with(Watch { key: hasher.finish(), open: Mutex::new(Some(Box::new(open))), map }, items::<S, M>)
}

struct Watch<S: Source, M> {
    key: u64,
    open: Mutex<Option<Box<dyn FnOnce() -> S + Send>>>,
    map: fn(S::Item) -> Option<M>,
}

impl<S: Source, M> Hash for Watch<S, M> {
    fn hash<H: Hasher>(&self, state: &mut H) { self.key.hash(state) }
}

fn items<S: Source, M: Send + 'static>(watch: &Watch<S, M>) -> impl Stream<Item = M> + use<S, M> {
    let source = watch.open.locked().take().map(|open| open());
    let map = watch.map;
    stream::unfold(source, move |source| async move {
        let mut source = source?;
        loop {
            if let Some(message) = map(source.next().await?) {
                return Some((message, Some(source)));
            }
        }
    })
}
