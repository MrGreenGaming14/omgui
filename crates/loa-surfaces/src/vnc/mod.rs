//! RFB (VNC) endpoints as pixel surfaces `surface://vm/<host:port>`: an RFB 3.8 client (RFC 6143) keeps a copy of
//! the remote framebuffer, publishes its updates as RGBA frames, turns input into pointer and key events and
//! reconnects with backoff.

mod decode;
mod input;
mod keysym;
mod proto;
mod server;
mod surface;

pub use server::{RfbServer, SERVER_NAME};
pub use surface::RfbSurface;

use loa_util::error::{Errc, Error};

fn protocol(message: impl Into<String>) -> Error {
    Error::new(Errc::Protocol, message)
}
