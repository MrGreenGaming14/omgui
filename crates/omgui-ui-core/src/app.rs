use iced::{Task, keyboard, window};
use omgui_util::error::Result;

use crate::hooks::Hooks;
use crate::services::Services;
use crate::shell::{self, Shell};

/// A feature's own message: carried by [`Message::Feature`] and routed back to that feature's `update`.
pub trait FeatureMsg: Clone + std::fmt::Debug + Send + Sync + 'static {
    fn update(self, app: &mut App) -> Task<Message>;
}

pub type Payload = std::sync::Arc<dyn std::any::Any + Send + Sync>;

/// A [`FeatureMsg`] with its type erased, so `Message` needs no variant per feature.
#[derive(Clone)]
pub struct Routed {
    pub payload: Payload,
    pub route: fn(Payload, &mut App) -> Task<Message>,
    pub debug: fn(&Payload, &mut std::fmt::Formatter<'_>) -> std::fmt::Result,
}

impl Routed {
    pub fn new<M: FeatureMsg>(msg: M) -> Self {
        fn route<M: FeatureMsg>(payload: Payload, app: &mut App) -> Task<Message> {
            let msg = payload.downcast::<M>().unwrap_or_else(|_| unreachable!("a Routed payload keeps the type it was made with"));
            std::sync::Arc::try_unwrap(msg).unwrap_or_else(|shared| (*shared).clone()).update(app)
        }
        fn debug<M: FeatureMsg>(payload: &Payload, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            payload.downcast_ref::<M>().map_or(Ok(()), |msg| msg.fmt(f))
        }
        Self { payload: std::sync::Arc::new(msg), route: route::<M>, debug: debug::<M> }
    }
}

impl std::fmt::Debug for Routed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { (self.debug)(&self.payload, f) }
}

#[derive(Clone, Debug)]
pub enum Message {
    Shell(shell::Msg),
    Feature(Routed),
    Key(keyboard::Event),
    Window(window::Id, window::Event),
    Tick,
    Run(String),
    Notice(String),
}

/// A value shared into a message: cloning it clones the [`Arc`](std::sync::Arc), and it debugs as its type name.
pub struct Shared<T>(pub std::sync::Arc<T>);
impl<T> Clone for Shared<T> { fn clone(&self) -> Self { Self(std::sync::Arc::clone(&self.0)) } }
impl<T> std::fmt::Debug for Shared<T> { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(std::any::type_name::<T>()) } }

impl<M: FeatureMsg> From<M> for Message {
    fn from(msg: M) -> Self { Self::Feature(Routed::new(msg)) }
}

impl Message {
    /// The feature message inside, when it is an `M`.
    pub fn feature<M: FeatureMsg>(&self) -> Option<&M> {
        match self {
            Self::Feature(routed) => routed.payload.downcast_ref(),
            _ => None,
        }
    }

    /// The feature message inside when it is an `M`; otherwise the message itself.
    pub fn into_feature<M: FeatureMsg>(self) -> Result<M, Self> {
        match self {
            Self::Feature(Routed { payload, route, debug }) => match payload.downcast::<M>() {
                Ok(msg) => Ok(std::sync::Arc::try_unwrap(msg).unwrap_or_else(|shared| (*shared).clone())),
                Err(payload) => Err(Self::Feature(Routed { payload, route, debug })),
            },
            other => Err(other),
        }
    }
}

pub struct App {
    pub services: Services,
    pub shell: Shell,
    pub config_stamp: Option<omgui_settings::app::Stamp>,
    /// Each feature's state, by type; features reach theirs through their `StateAccess` trait.
    states: std::collections::HashMap<std::any::TypeId, Box<dyn std::any::Any>>,
}

impl App {
    /// An app with no feature state yet; the root registers [`Hooks`] and every feature's state next.
    pub fn new(services: Services, shell: Shell, config_stamp: Option<omgui_settings::app::Stamp>) -> Self {
        Self { services, shell, config_stamp, states: Default::default() }
    }

    /// The state a feature registered with [`App::insert_state`].
    pub fn state<T: 'static>(&self) -> &T {
        self.states.get(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_ref()).unwrap_or_else(|| missing::<T>())
    }

    pub fn state_mut<T: 'static>(&mut self) -> &mut T {
        self.states.get_mut(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<T>())
    }

    pub fn insert_state<T: 'static>(&mut self, state: T) { self.states.insert(std::any::TypeId::of::<T>(), Box::new(state)); }

    /// A feature's state together with the services, borrowed at once.
    pub fn state_with_services<T: 'static>(&mut self) -> (&mut T, &Services) {
        let state = self.states.get_mut(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<T>());
        (state, &self.services)
    }

    /// Two different features' states, borrowed mutably at once.
    pub fn states_mut<A: 'static, B: 'static>(&mut self) -> (&mut A, &mut B) {
        let [a, b] = self.states.get_disjoint_mut([&std::any::TypeId::of::<A>(), &std::any::TypeId::of::<B>()]);
        (a.and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<A>()), b.and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<B>()))
    }
}

pub fn missing<T>() -> ! { panic!("{} was never registered with App::insert_state", std::any::type_name::<T>()) }

pub fn task<T: Send + 'static, E: std::fmt::Display + Send + 'static>(fut: impl Future<Output = Result<T, E>> + Send + 'static, ok: impl Fn(T) -> Message + Send + 'static) -> Task<Message> {
    Task::perform(fut, move |r| r.map_or_else(|e| Message::Notice(e.to_string()), &ok))
}

pub fn fallible<E: std::fmt::Display + Send + 'static>(fut: impl Future<Output = Result<(), E>> + Send + 'static) -> Task<Message> {
    Task::perform(fut, Result::err).and_then(|e| Task::done(Message::Notice(e.to_string())))
}

impl App {
    pub fn notify(&mut self, text: impl Into<String>) { self.shell.notice = Some(text.into()) }

    /// Adds `text` to the current notice instead of replacing it; text already shown is not repeated.
    pub fn add_notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.shell.notice = Some(match self.shell.notice.take() {
            Some(previous) if previous.contains(&text) => previous,
            Some(previous) => format!("{previous}; {text}"),
            None => text,
        });
    }

    pub fn ask(&mut self, session: omgui_bus::SessionId, text: impl Into<String>, yes: Message) { self.shell.ask = Some(shell::Ask { session, text: text.into(), yes }) }

    pub fn open_link(&mut self, link: &str) {
        if let Err(error) = self.services.opener.open_url(link) {
            self.notify(format!("Can't open {link}: {error}"));
        }
    }

    pub fn report<T>(&mut self, what: &str, result: Result<T, impl std::fmt::Display>) -> Option<T> {
        result.inspect_err(|error| self.notify(format!("{what}: {error}"))).ok()
    }

    pub fn read_config(&mut self, what: &str) -> Option<omgui_settings::app::Config> {
        let read = self.services.config.load();
        self.report(&format!("Can't read the {what}"), read)
    }

    pub fn edit_config<R>(&mut self, what: &str, change: impl FnOnce(&mut omgui_settings::app::Config) -> R) -> Option<R> {
        let outside = self.services.config.stamp() != self.config_stamp;
        let edited = self.services.config.edit(change);
        if outside { let sync = self.state::<Hooks>().sync_config; sync(self) } else { self.config_stamp = self.services.config.stamp() }
        self.report(&format!("Can't save the {what}"), edited)
    }
}
