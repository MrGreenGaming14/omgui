use crate::sessions::StateAccess as _;
use std::sync::Arc;
use std::time::Duration;

use iced::Subscription;
use omgui_bus::{Event, Policy, SessionWriter};
use omgui_contracts::harness::SessionEvent;
use omgui_core::Dom;

use super::Msg;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::watch::{PtrKey, Source, watch};

const FRAME: Duration = Duration::from_millis(16);
const FEED_CAPACITY: usize = 4096;

#[derive(Clone, Debug)]
pub enum Feed {
    Synced(Arc<Dom>),
    Events(Vec<Event>),
    Ended,
}

struct WriterFeed {
    writer: Arc<SessionWriter>,
    subscription: Option<omgui_bus::Subscription>,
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

pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch(app.sessions().open.iter().filter_map(|(id, session)| {
        let writer = Arc::clone(session.writer.as_ref()?);
        // The subscription tracker can retain a finished recipe after the writer is
        // freed. A reopened journal may receive the same allocation address.
        let generation = session.feed_generation;
        let open = move || WriterFeed { writer, subscription: None, ended: false };
        Some(watch(generation, open, Some).with((id.clone(), generation)).map(|((id, generation), feed)| Message::from(Msg::Feed(id, generation, feed))))
    }))
}

struct Events {
    rx: Arc<tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>>,
    ended: bool,
}

#[derive(Clone, Debug)]
pub enum QueueEvent {
    Event(SessionEvent),
    Ended,
}

impl Source for Events {
    type Item = QueueEvent;

    async fn next(&mut self) -> Option<QueueEvent> {
        if self.ended {
            return None;
        }
        match self.rx.lock().await.recv().await {
            Some(event) => Some(QueueEvent::Event(event)),
            None => {
                self.ended = true;
                Some(QueueEvent::Ended)
            }
        }
    }
}

pub fn events(app: &App) -> Subscription<Message> {
    Subscription::batch(app.sessions().open.iter().filter_map(|(id, session)| {
        let events = session.events.as_ref()?;
        let token = Arc::as_ptr(events) as usize;
        let rx = Arc::clone(events);
        let key = PtrKey(events);
        let open = move || Events { rx, ended: false };
        Some(watch(key, open, Some).with((id.clone(), token)).map(|((id, token), event)| Message::from(match event {
            QueueEvent::Event(event) => Msg::Event(token, id, event),
            QueueEvent::Ended => Msg::QueueEnded(token, id),
        })))
    }))
}
