//! The feature areas, and [`Areas`]: every area's state, driven in this order.

use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Prompt, SessionConfig};
use loa_contracts::tools::ToolSpec;
use std::path::Path;

use crate::app::Message;
use crate::area::{Area, Ctx, PanelTab, Target, find_command, find_slash, slash_rows};
use crate::runtime::session::SessionEvent;
use crate::session::composer;
use crate::shell::palette;

pub mod agents;
pub mod decisions;
pub mod harness;
pub mod models;
pub mod peers;
pub mod projects;
pub mod sandbox;
pub mod sessions;
pub mod surfaces;
pub mod tools;
pub mod updater;
pub mod workflows;

/// The area of type `Self` inside [`Areas`].
pub trait Member: Area {
    fn of(areas: &Areas) -> &Self;
    fn of_mut(areas: &mut Areas) -> &mut Self;
}

macro_rules! areas {
    ($($field:ident: $variant:ident),+ $(,)?) => {
        /// One area's message, behind [`Message::Area`].
        #[derive(Clone, Debug)]
        pub enum Msg { $($variant($field::Message)),+ }

        $(
            impl From<$field::Message> for Msg {
                fn from(message: $field::Message) -> Self { Msg::$variant(message) }
            }

            impl Member for $field::State {
                fn of(areas: &Areas) -> &Self { &areas.$field }
                fn of_mut(areas: &mut Areas) -> &mut Self { &mut areas.$field }
            }
        )+

        /// Every area's state.
        pub struct Areas { $($field: $field::State),+ }

        impl Areas {
            pub fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
                let mut tasks = Vec::new();
                $(
                    let ($field, task) = $field::State::new(ctx);
                    tasks.push(task.map(Message::area));
                )+
                (Self { $($field),+ }, Task::batch(tasks))
            }

            pub fn update(&mut self, message: Msg, ctx: &mut Ctx) -> Task<Message> {
                match message { $(Msg::$variant(message) => self.$field.update(message, ctx).map(Message::area)),+ }
            }

            /// Every area's palette rows.
            pub fn commands(&self, ctx: &Ctx) -> Vec<palette::Command> {
                let mut rows = Vec::new();
                $(rows.extend(<$field::State as Area>::COMMANDS.iter().flat_map(|spec| spec.palette(&self.$field, ctx)));)+
                rows
            }

            /// Runs command `id` of the area its prefix names; `None` when no area has it.
            pub fn run(&mut self, id: &str, ctx: &mut Ctx) -> Option<Task<Message>> {
                let area = id.split_once('.')?.0;
                $(
                    if area == <$field::State as Area>::ID {
                        let (spec, arg) = find_command(<$field::State as Area>::COMMANDS, id)?;
                        return Some((spec.run)(&mut self.$field, arg, ctx).map(Message::area));
                    }
                )+
                None
            }

            /// Runs the `/` command `text` types; `None` when it is no area's.
            pub fn slash(&mut self, text: &str, ctx: &mut Ctx) -> Option<Task<Message>> {
                $(
                    if let Some((spec, args)) = find_slash(<$field::State as Area>::COMMANDS, text) {
                        return Some((spec.run)(&mut self.$field, args, ctx).map(Message::area));
                    }
                )+
                None
            }

            pub fn slash_rows(&self) -> Vec<composer::Command> {
                let mut rows = Vec::new();
                $(rows.extend(slash_rows(<$field::State as Area>::COMMANDS));)+
                rows
            }

            pub fn panel_tabs(&self) -> Vec<PanelTab> {
                let mut tabs = Vec::new();
                $(tabs.extend(self.$field.panel_tabs());)+
                tabs
            }

            pub fn view_tab<'a>(&'a self, id: &str, ctx: &'a Ctx) -> Option<Element<'a, Message>> {
                $(if let Some(view) = self.$field.view_tab(id, ctx) { return Some(view.map(Message::area)) })+
                None
            }

            /// The screen of the area with id `area`.
            pub fn view_screen<'a>(&'a self, area: &str, ctx: &'a Ctx) -> Option<Element<'a, Message>> {
                $(if area == <$field::State as Area>::ID { return self.$field.view_screen(ctx).map(|view| view.map(Message::area)) })+
                None
            }

            pub fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, ctx: &Ctx) {
                $(self.$field.contribute(config, target, ctx);)+
            }

            pub fn host_tools(&self, config: &SessionConfig, target: &Target<'_>, ctx: &Ctx) -> Vec<ToolSpec> {
                let mut tools = Vec::new();
                $(tools.extend(self.$field.host_tools(config, target, ctx));)+
                tools
            }

            pub fn before_send(&mut self, session: &SessionId, prompt: &mut Prompt, ctx: &mut Ctx) {
                $(self.$field.before_send(session, prompt, ctx);)+
            }

            pub fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
                Task::batch([$(self.$field.on_session_event(event, ctx).map(Message::area)),+])
            }

            pub fn project_activated(&mut self, project: &str, cwd: &Path, ctx: &mut Ctx) -> Task<Message> {
                Task::batch([$(self.$field.project_activated(project, cwd, ctx).map(Message::area)),+])
            }

            pub fn subscription(&self) -> Subscription<Message> {
                Subscription::batch([$(self.$field.subscription().map(Message::area)),+])
            }
        }
    };
}

areas! {
    harness: Harness,
    sessions: Sessions,
    decisions: Decisions,
    tools: Tools,
    surfaces: Surfaces,
    models: Models,
    projects: Projects,
    peers: Peers,
    updater: Updater,
    sandbox: Sandbox,
    agents: Agents,
    workflows: Workflows,
}

impl Areas {
    /// The area `A`.
    pub fn get<A: Member>(&self) -> &A { A::of(self) }

    pub fn get_mut<A: Member>(&mut self) -> &mut A { A::of_mut(self) }
}
