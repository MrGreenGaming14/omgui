//! Full-app tests of the feature crates: they need the whole app [`crate::app::tests::TestApp`] builds.

mod chat;
mod composer;
mod decisions;
mod desktop_ground;
mod desktop_shell;
mod editor;
mod harness;
mod profiles;
mod script;
mod sessions;
mod settings;
mod subagents;
mod surfaces;
mod tiles;
mod tools;
mod tools_interop;
mod transcript;
mod usage;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod visual;
