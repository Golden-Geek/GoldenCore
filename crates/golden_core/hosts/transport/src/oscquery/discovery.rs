use super::SERVICE_TYPE;
use mdns_sd::{Receiver, ResolvedService, ServiceDaemon, ServiceEvent};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    net::{IpAddr, SocketAddr},
};

const MAX_SERVICES: usize = 256;

/// An advertised OSCQuery service, identified independently of its current addresses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Service {
    /// The complete DNS-SD service instance name.
    pub id: String,
    /// The advertised instance label, suitable for a picker.
    pub label: String,
    /// The resolved HTTP addresses, with local and IPv4 addresses first.
    pub addresses: Vec<SocketAddr>,
    /// Whether at least one advertised address belongs to this machine.
    pub local: bool,
}

/// A single DNS-SD browser. Poll it on the worker that owns its service cache.
pub struct ServiceBrowser {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
    services: BTreeMap<String, Service>,
}

impl ServiceBrowser {
    /// Begin browsing for advertised OSCQuery services.
    pub fn start() -> io::Result<Self> {
        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        let events = match daemon.browse(SERVICE_TYPE) {
            Ok(events) => events,
            Err(error) => {
                let _ = daemon.shutdown();
                return Err(io::Error::other(error));
            }
        };
        Ok(Self {
            daemon,
            events,
            services: BTreeMap::new(),
        })
    }

    /// Apply available discovery events and iterate over the current service list.
    pub fn refresh(&mut self) -> impl Iterator<Item = &Service> {
        // Limit work per refresh even if the local network is continuously advertising.
        let mut local = None;
        for event in self.events.try_iter().take(MAX_SERVICES * 2) {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let addresses = local.get_or_insert_with(local_addresses);
                    let service = resolve(&info, addresses);
                    if service.addresses.is_empty() {
                        self.services.remove(&service.id);
                    } else if self.services.len() < MAX_SERVICES || self.services.contains_key(&service.id) {
                        self.services.insert(service.id.clone(), service);
                    }
                }
                ServiceEvent::ServiceRemoved(_, id) => {
                    self.services.remove(&id);
                }
                ServiceEvent::SearchStopped(_) => self.services.clear(),
                _ => {}
            }
        }
        self.services.values()
    }
}

impl Drop for ServiceBrowser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

fn local_addresses() -> HashSet<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .map(|interface| interface.ip().to_canonical())
        .collect()
}

fn resolve(info: &ResolvedService, local: &HashSet<IpAddr>) -> Service {
    let id = info.get_fullname();
    let suffix_len = SERVICE_TYPE.len() + 1;
    let label = if id.len() > suffix_len
        && id.as_bytes()[id.len() - SERVICE_TYPE.len()..].eq_ignore_ascii_case(SERVICE_TYPE.as_bytes())
        && id.as_bytes()[id.len() - suffix_len] == b'.'
    {
        &id[..id.len() - suffix_len]
    } else {
        id
    };
    let is_local = |ip: IpAddr| ip.is_loopback() || local.contains(&ip);
    let mut addresses = info
        .get_addresses()
        .iter()
        .map(|address| address.to_ip_addr().to_canonical())
        .filter(|address| {
            info.get_port() != 0
                && !address.is_unspecified()
                && !address.is_multicast()
                && !matches!(address, IpAddr::V6(ip) if ip.is_unicast_link_local())
        })
        .map(|address| SocketAddr::new(address, info.get_port()))
        .collect::<Vec<_>>();
    addresses.sort_unstable_by_key(|address| (!is_local(address.ip()), address.is_ipv6(), *address));
    addresses.dedup();
    Service {
        id: id.to_owned(),
        label: label.to_owned(),
        local: addresses.iter().any(|address| is_local(address.ip())),
        addresses,
    }
}
