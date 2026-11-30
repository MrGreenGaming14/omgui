//! Remote viewing (`remote-video`): `omp/surface/1` ([`serve`], [`open`]) and live video for network viewers.

pub mod fragment;
mod server;
pub mod transport;
pub mod video;
mod viewer;
pub mod wire;

pub use server::serve;
pub use transport::{Datagrams, Transport, memory_pair};
pub use viewer::{DocumentViewer, InputSender, Opened, PixelViewer, ViewerEvent, ViewerOptions, open};
pub use wire::{RejectCode, VERSION};

use loa_util::error::{Errc, Error};

fn protocol(message: impl Into<String>) -> Error {
    Error::new(Errc::Protocol, message)
}

fn closed(message: impl Into<String>) -> Error {
    Error::new(Errc::Closed, message)
}
