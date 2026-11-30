//! The one feed reader: every open session with a writer, local or a peer's mirror, delivers its DOM and then
//! one frame of events at a time.

use std::sync::Arc;
use std::time::Duration;

use iced::Subscription;
use loa_bus::{Event, Policy, SessionWriter};
use loa_core::Dom;

use super::Msg;
use crate::app::{App, Message};
use crate::watch::{PtrKey, Source, watch};

/// How long a feed gathers events: one frame.
const FRAME: Duration = Duration::from_millis(16);
/// Undelivered patches a session feed may hold before it resubscribes.
const FEED_CAPACITY: usize = 4096;

/// What a session writer's feed delivers.
#[derive(Clone, Debug)]
pub enum Feed {
    Synced(Arc<Dom>),
    Events(Vec<Event>),
    Ended,
}

/// The writer's DOM, then each frame's events as one batch; resubscribes after falling behind.
struct WriterFeed {
    writer: Arc<SessionWriter>,
    subscription: Option<loa_bus::Subscription>,
    ended: bool,
}

impl Source for WriterFeed {
    type Item = Feed;

    async fn next(&mut self) -> Option<Feed> {
        loop {
            if self.ended { return None }
            let Some(subscription) = &mut self.subscription else {
                let (dom, subscription) = self.writer.subscribe(Policy::coalescing(FEED_CAPACITY));
                self.subscription = Some(subscription);
                return Some(Feed::Synced(Arc::new(dom)));
            };
            let first = match subscription.recv().await {
                None => {
                    self.ended = true;
                    return Some(Feed::Ended);
                }
                Some(Event::Lagged { .. }) => {
                    self.subscription = None;
                    continue;
                }
                Some(event) => event,
            };
            let mut batch = vec![first];
            tokio::time::sleep(FRAME).await;
            loop {
                match subscription.try_recv() {
                    Some(Event::Lagged { .. }) => {
                        self.subscription = None;
                        break;
                    }
                    Some(event) => batch.push(event),
                    None => break,
                }
            }
            return Some(Feed::Events(batch));
        }
    }
}

/// One feed per open session that has a writer.
pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch(app.sessions.open.iter().filter_map(|(id, session)| {
        let writer = Arc::clone(session.writer.as_ref()?);
        let key = PtrKey(session.writer.as_ref()?);
        let open = move || WriterFeed { writer, subscription: None, ended: false };
        Some(watch(key, open, Some).with(id.clone()).map(|(id, feed)| Message::Sessions(Msg::Feed(id, feed))))
    }))
}
