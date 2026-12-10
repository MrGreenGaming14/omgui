use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;
use std::time::Duration;

use iced::Subscription;
use omgui_app::{AppEvent, Application};
use omgui_bus::{Event, Policy, SessionWriter};
use omgui_contracts_harness::SessionEvent;
use omgui_ui_session::sessions::{Feed, Msg};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::watch::{Source, watch};

const FRAME: Duration = Duration::from_millis(16);
const FEED_CAPACITY: usize = 4096;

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
        let (token, rx) = (events.id, Arc::clone(&events.rx));
        let open = move || Events { rx, ended: false };
        Some(watch(("session events", token), open, Some).with((id.clone(), token)).map(|((id, token), event)| Message::from(match event {
            QueueEvent::Event(event) => Msg::Event(token, id, event),
            QueueEvent::Ended => Msg::QueueEnded(token, id),
        })))
    }))
}

struct ApplicationEvents(Arc<tokio::sync::Mutex<tokio::sync::broadcast::Receiver<AppEvent>>>);

pub(super) fn boot(app: &mut App) {
    // Startup tasks can publish problems before Iced polls the subscription.
    let events = app.services.application.subscribe();
    app.insert_state(ApplicationEvents(Arc::new(tokio::sync::Mutex::new(events))));
}

struct ApplicationFeed {
    app: Application,
    events: Arc<tokio::sync::Mutex<tokio::sync::broadcast::Receiver<AppEvent>>>,
    bound: std::vec::IntoIter<String>,
}

impl Source for ApplicationFeed {
    type Item = AppEvent;

    async fn next(&mut self) -> Option<AppEvent> {
        let mut events = self.events.lock().await;
        loop {
            if let Some(session) = self.bound.next() { return Some(AppEvent::Bound { session }); }
            match events.recv().await {
                Ok(AppEvent::Journal { .. }) => continue,
                Ok(event) => return Some(event),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => self.bound = self.app.bindings().into_iter(),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

pub fn application(app: &App) -> Subscription<Message> {
    let events = Arc::clone(&app.state::<ApplicationEvents>().0);
    let app = app.services.application.clone();
    watch("application sessions", move || {
        let bound = app.bindings().into_iter();
        ApplicationFeed { app, events, bound }
    }, |event| Some(Message::from(Msg::Application(event))))
}
