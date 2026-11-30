//! The `vm` surface server: RFB endpoints by `host:port`, listed after closing for reconnects.

use crate::not_found;
use crate::vnc::RfbSurface;
use loa_contracts::surface::{Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use loa_util::LockExt;
use loa_util::error::{Errc, Result, fail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

/// Server part of the uris, `surface://vm/<host:port>`.
pub const SERVER_NAME: &str = "vm";

/// VNC passwords the user typed, by `host:port`, kept in memory for reconnects.
pub(crate) type Passwords = Arc<Mutex<HashMap<String, String>>>;

/// The endpoints added so far; opening one that is already open returns the same connection.
#[derive(Default)]
pub struct RfbServer {
    endpoints: Mutex<Vec<String>>,
    passwords: Passwords,
    open: Mutex<HashMap<String, Weak<RfbSurface>>>,
}

impl RfbServer {
    /// Adds the endpoint at `host:port` (`password` answers VNC Authentication) and returns its uri.
    pub fn add(&self, address: &str, password: Option<String>) -> Result<SurfaceUri> {
        let address = address.trim();
        let (host, port) = address.rsplit_once(':').unwrap_or_default();
        if host.is_empty() || host.contains('/') || port.parse::<u16>().is_err() {
            return fail(Errc::InvalidArgument, format!("`{address}` isn't a host:port address"));
        }
        let uri = SurfaceUri::new(SERVER_NAME, address)?;
        match password.filter(|p| !p.is_empty()) {
            Some(password) => self.passwords.locked().insert(address.to_owned(), password),
            None => self.passwords.locked().remove(address),
        };
        let mut endpoints = self.endpoints.locked();
        if !endpoints.iter().any(|e| e == address) {
            endpoints.push(address.to_owned());
        }
        Ok(uri)
    }

    /// Every endpoint; one that is not open reports a 0x0 size, known only after connecting.
    pub fn list(&self) -> Vec<SurfaceInfo> {
        let endpoints = self.endpoints.locked().clone();
        let info = |address: String| match self.open.locked().get(&address).and_then(Weak::upgrade) {
            Some(surface) => Some(surface.info()),
            None => {
                let uri = SurfaceUri::new(SERVER_NAME, &address).ok()?;
                Some(SurfaceInfo { uri, name: address, width: 0, height: 0, mode: SurfaceMode::Pixel, mime: None })
            }
        };
        endpoints.into_iter().filter_map(info).collect()
    }

    /// Opens `uri`, reusing its live connection.
    pub async fn open(&self, uri: &SurfaceUri) -> Result<Arc<RfbSurface>> {
        let address = uri.name();
        if uri.server() != SERVER_NAME || !self.endpoints.locked().iter().any(|e| e == address) {
            return Err(not_found(uri));
        }
        if let Some(surface) = self.open.locked().get(address).and_then(Weak::upgrade) {
            return Ok(surface);
        }
        let surface = RfbSurface::connect(uri.clone(), self.passwords.clone()).await?;
        let mut open = self.open.locked();
        // A concurrent open may have connected first; keep its connection.
        if let Some(existing) = open.get(address).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let surface = Arc::new(surface);
        open.insert(address.to_owned(), Arc::downgrade(&surface));
        Ok(surface)
    }
}
