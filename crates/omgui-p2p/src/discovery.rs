use crate::NodeId;
use std::net::SocketAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Off(String),
    Active(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NearbySource {
    Mdns,
    Tailscale,
    Incoming,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyPeer {
    pub key: NodeId,
    pub name: Option<String>,
    pub addresses: Vec<SocketAddr>,
    pub source: NearbySource,
    pub seen_ms: i64,
    pub app_version: Option<String>,
    pub protocols: Vec<String>,
}

impl NearbyPeer {
    pub fn new(key: NodeId, source: NearbySource, name: Option<String>, addresses: Vec<SocketAddr>) -> Self {
        Self { key, name, addresses, source, seen_ms: omgui_util_api::time::now_ms(), app_version: None, protocols: Vec::new() }
    }

    pub fn merge(&mut self, seen: NearbyPeer) {
        if seen.source != NearbySource::Incoming {
            self.source = seen.source;
        }
        self.seen_ms = seen.seen_ms;
        self.name = seen.name.or(self.name.take());
        self.app_version = seen.app_version.or(self.app_version.take());
        if !seen.protocols.is_empty() {
            self.protocols = seen.protocols;
        }
        self.addresses = merge_addresses(&self.addresses, seen.addresses, seen.source == NearbySource::Mdns);
    }
}

pub(crate) fn merge_addresses(old: &[SocketAddr], mut found: Vec<SocketAddr>, replace: bool) -> Vec<SocketAddr> {
    if found.is_empty() {
        return old.to_vec();
    }
    if !replace {
        found.extend(old.iter().filter(|a| !found.contains(a)).copied().collect::<Vec<_>>());
    }
    found
}

