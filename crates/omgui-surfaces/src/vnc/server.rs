use crate::not_found;
use crate::vnc::RfbSurface;
use omgui_contracts_base::surface::{Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Result, fail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

pub const SERVER_NAME: &str = "vm";

pub(crate) type Passwords = Arc<Mutex<HashMap<String, String>>>;

#[derive(Default)]
pub struct RfbServer {
    endpoints: Mutex<Vec<String>>,
    passwords: Passwords,
    open: Mutex<HashMap<String, Weak<RfbSurface>>>,
}

impl RfbServer {
    /// The surface a VNC address would open, without changing its stored credentials.
    pub fn uri(&self, address: &str) -> Result<SurfaceUri> {
        let address = address.trim();
        let (host, port) = address.rsplit_once(':').unwrap_or_default();
        if host.is_empty() || host.contains('/') || port.parse::<u16>().is_err() {
            return fail(Errc::InvalidArgument, format!("`{address}` isn't a host:port address"));
        }
        SurfaceUri::new(SERVER_NAME, address)
    }

    pub fn add(&self, address: &str, password: Option<String>) -> Result<SurfaceUri> {
        let address = address.trim();
        let uri = self.uri(address)?;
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
        if let Some(existing) = open.get(address).and_then(Weak::upgrade) {
            return Ok(existing);
        }
        let surface = Arc::new(surface);
        open.insert(address.to_owned(), Arc::downgrade(&surface));
        Ok(surface)
    }
}
