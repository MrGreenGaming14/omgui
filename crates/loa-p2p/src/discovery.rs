//! Finding nodes on the LAN (mDNS) and the tailnet. A discovery is a hint; the transport proves the key.

use crate::{NodeId, net};
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use mdns_sd::{Receiver, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde_json::Value;
use std::net::SocketAddr;
use std::path::Path;
use tokio::process::Command;

/// Whether an optional discovery source works here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    /// Turned off, or its tool isn't installed.
    Off(String),
    Active(String),
    Failed(String),
}

/// How an unsaved node became known; `Incoming` means it connected to this node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NearbySource {
    Mdns,
    Tailscale,
    Incoming,
}

/// A node seen but not saved as a peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearbyPeer {
    pub key: NodeId,
    pub name: Option<String>,
    pub addresses: Vec<SocketAddr>,
    pub source: NearbySource,
    pub seen_ms: i64,
    pub app_version: Option<String>,
    /// The protocol labels it announced, when it connected or answered a probe.
    pub protocols: Vec<String>,
}

impl NearbyPeer {
    pub fn new(key: NodeId, source: NearbySource, name: Option<String>, addresses: Vec<SocketAddr>) -> Self {
        Self { key, name, addresses, source, seen_ms: loa_util::time::now_ms(), app_version: None, protocols: Vec::new() }
    }

    /// Folds a later sighting in: mDNS replaces addresses, the others add to them.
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

/// `found` first, then the `old` ones it lacks unless `replace`; `old` when `found` is empty.
pub(crate) fn merge_addresses(old: &[SocketAddr], mut found: Vec<SocketAddr>, replace: bool) -> Vec<SocketAddr> {
    if found.is_empty() {
        return old.to_vec();
    }
    if !replace {
        found.extend(old.iter().filter(|a| !found.contains(a)).copied().collect::<Vec<_>>());
    }
    found
}

const SERVICE_TYPE: &str = "_loa._udp.local.";
const KEY: &str = "node";
const TCP: &str = "tcp";
const NAME: &str = "name";
/// DNS labels hold 63 bytes: labels carry a key prefix, TXT the whole key.
const LABEL_KEY_CHARS: usize = 16;

/// The mDNS record of a node: its key, UDP and TCP ports and name.
fn announcement(node: NodeId, udp_port: u16, tcp_port: u16, name: &str) -> Result<ServiceInfo> {
    if udp_port == 0 || tcp_port == 0 {
        return fail(Errc::InvalidArgument, "mDNS ports must not be zero");
    }
    let key = node.to_string();
    let label = format!("loa-{}", &key[..LABEL_KEY_CHARS]);
    let tcp = tcp_port.to_string();
    let mut properties = vec![(KEY, key.as_str()), (TCP, tcp.as_str())];
    if !name.is_empty() {
        properties.push((NAME, name));
    }
    ServiceInfo::new(SERVICE_TYPE, &label, &format!("{label}.local."), "", udp_port, properties.as_slice()).map(ServiceInfo::enable_addr_auto).map_err(net)
}

/// A resolved announcement as a nearby node; `None` when incomplete.
fn parse(service: &ResolvedService) -> Option<NearbyPeer> {
    let port = service.get_port();
    if service.ty_domain != SERVICE_TYPE || port == 0 {
        return None;
    }
    let node = service.get_property_val_str(KEY)?.parse().ok()?;
    let tcp = match service.get_property_val_str(TCP) {
        Some(text) => text.parse().ok().filter(|p| *p != 0)?,
        None => port,
    };
    let mut ips: Vec<_> = service.get_addresses().iter().map(|ip| ip.to_ip_addr()).collect();
    ips.sort();
    let mut addresses: Vec<SocketAddr> = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    if tcp != port {
        addresses.extend(ips.iter().map(|ip| SocketAddr::new(*ip, tcp)));
    }
    let name = service.get_property_val_str(NAME).filter(|n| !n.is_empty()).map(str::to_owned);
    Some(NearbyPeer::new(node, NearbySource::Mdns, name, addresses))
}

/// This node's mDNS registration and browse subscription; dropping it unregisters.
pub(crate) struct Mdns {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
    fullname: String,
    own: NodeId,
}

impl Mdns {
    pub fn start(node: NodeId, udp_port: u16, tcp_port: u16, name: &str) -> Result<Self> {
        let info = announcement(node, udp_port, tcp_port, name)?;
        let daemon = ServiceDaemon::new().map_err(net)?;
        match daemon.browse(SERVICE_TYPE).and_then(|events| daemon.register(info.clone()).map(|()| events)) {
            Ok(events) => Ok(Self { daemon, events, fullname: info.get_fullname().to_owned(), own: node }),
            Err(error) => {
                let _ = daemon.shutdown();
                Err(net(error))
            }
        }
    }

    /// The next other node announced on the LAN; `None` once the daemon stops.
    pub async fn next(&mut self) -> Option<NearbyPeer> {
        while let Ok(event) = self.events.recv_async().await {
            if let ServiceEvent::ServiceResolved(service) = event
                && let Some(peer) = parse(&service).filter(|p| p.key != self.own)
            {
                return Some(peer);
            }
        }
        None
    }
}

impl Drop for Mdns {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        let _ = self.daemon.shutdown();
    }
}

/// One tailnet scan: machines `tailscale status --json` names that answer `probe` on `port`.
pub(crate) async fn scan_tailnet<F: Future<Output = Option<NodeId>>>(executable: &Path, port: u16, probe: impl Fn(SocketAddr) -> F) -> Result<Vec<NearbyPeer>> {
    let output = Command::new(loa_util::exec::resolve(executable)).no_window().args(["status", "--json"]).output().await?;
    if !output.status.success() {
        return fail(Errc::Io, format!("tailscale status exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    let mut candidates = Vec::new();
    for name in parse_status(&output.stdout)? {
        let addresses = tokio::net::lookup_host((name.as_str(), port)).await.map(Iterator::collect).unwrap_or_default();
        candidates.push((name, addresses));
    }
    Ok(admit(candidates, probe).await)
}

/// The first address of each candidate that the probe proves, as a nearby node.
async fn admit<F: Future<Output = Option<NodeId>>>(candidates: Vec<(String, Vec<SocketAddr>)>, probe: impl Fn(SocketAddr) -> F) -> Vec<NearbyPeer> {
    let mut found = Vec::new();
    for (name, addresses) in candidates {
        for address in addresses {
            if let Some(key) = probe(address).await {
                let short = name.split('.').next().unwrap_or(&name).to_owned();
                found.push(NearbyPeer::new(key, NearbySource::Tailscale, Some(short), vec![address]));
                break;
            }
        }
    }
    found
}

/// The DNS names of the peers not known to be offline; malformed names are skipped.
fn parse_status(json: &[u8]) -> Result<Vec<String>> {
    let root: Value = serde_json::from_slice(json).map_err(|e| Error::new(Errc::Parse, format!("invalid tailscale status: {e}")))?;
    let peers = root.get("Peer").and_then(Value::as_object).ok_or_else(|| Error::new(Errc::Parse, "tailscale status has no Peer object"))?;
    let mut names: Vec<String> = peers
        .values()
        .filter(|peer| peer.get("Online").and_then(Value::as_bool) != Some(false))
        .filter_map(|peer| peer.get("DNSName").and_then(Value::as_str).and_then(dns_name))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

fn dns_name(raw: &str) -> Option<String> {
    let name = raw.strip_suffix('.').unwrap_or(raw);
    let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    (name.len() <= 253 && name.contains('.') && name.split('.').all(label_ok)).then(|| name.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcement_round_trips_without_multicast() {
        let node = iroh::SecretKey::from_bytes(&[7; 32]).public();
        let info = announcement(node, 31415, 31416, "seven").unwrap();
        assert!(info.get_fullname().split('.').all(|label| label.len() <= 63));
        let mut resolved = info.as_resolved_service();
        let peer = parse(&resolved).unwrap();
        assert_eq!((peer.key, peer.name.as_deref(), peer.source), (node, Some("seven"), NearbySource::Mdns));
        resolved.port = 0;
        assert_eq!(parse(&resolved), None);
        assert!(announcement(node, 0, 1, "").is_err());
    }

    #[test]
    fn status_names_are_parsed_defensively() {
        let json = br#"{"Peer":{"a":{"DNSName":"Host.Example.ts.net.","Online":true},"b":{"DNSName":"bad name.ts.net"},"c":{"HostName":"x"},"d":{"DNSName":"off.ts.net","Online":false}}}"#;
        assert_eq!(parse_status(json).unwrap(), ["host.example.ts.net"]);
        assert!(parse_status(br#"{"Peer":[]}"#).is_err() && parse_status(b"nope").is_err());
    }
}
