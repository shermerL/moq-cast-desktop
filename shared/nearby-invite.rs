//! One short-lived invitation per running Nearby listener.
//! The UI owns the display. It cannot keep the listener alive after shutdown.

use std::{
    collections::BTreeMap,
    fmt::Write,
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use crate::nearby_quality::{link::sharing::Sharing, transport::Screens};
use moq_tokio::server::Request;

const WINDOW: Duration = Duration::from_secs(60);
const JOIN: &str = "/.cluster/join/";

// A process can host multiple listeners (including tests). Do not route a UI
// request to whichever listener happened to start most recently.
static LISTENERS: Mutex<BTreeMap<String, Weak<Host>>> = Mutex::new(BTreeMap::new());

pub(crate) struct Listener(Arc<Host>);

struct Host {
    id: String,
    fingerprint: String,
    bind: SocketAddr,
    offer: Mutex<Option<Offer>>,
}

struct Offer {
    lan: Lan,
    expires: Instant,
    key: Arc<String>,
}

pub(crate) struct Display {
    host: Weak<Host>,
    key: Arc<String>,
    code: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Lan {
    index: u32,
    address: Ipv4Addr,
    mask: u32,
}

impl Lan {
    fn new(index: u32, address: Ipv4Addr, prefix: u8) -> Option<Self> {
        if !address.is_private() || !(8..=30).contains(&prefix) {
            return None;
        }
        let mask = u32::MAX << (32 - prefix);
        let network = address.to_bits() & mask;
        let broadcast = network | !mask;
        if address.to_bits() == network
            || address.to_bits() == broadcast
            || !Ipv4Addr::from_bits(network).is_private()
            || !Ipv4Addr::from_bits(broadcast).is_private()
        {
            return None;
        }
        Some(Self {
            index,
            address,
            mask,
        })
    }

    fn admits(&self, port: u16, local: SocketAddr, remote: SocketAddr) -> bool {
        let local_ip = local.ip().to_canonical();
        if local.port() != port || !(local_ip.is_unspecified() || local_ip == self.address) {
            return false;
        }
        let std::net::IpAddr::V4(peer) = remote.ip().to_canonical() else {
            return false;
        };
        let host = peer.to_bits() & !self.mask;
        peer != self.address
            && host != 0
            && host != !self.mask
            && (peer.to_bits() ^ self.address.to_bits()) & self.mask == 0
    }
}

// Re-read on redemption. Never guess which LAN to advertise on a wildcard
// listener, or approve an address just because it is also private.
fn current_lan(bind: SocketAddr) -> Option<Lan> {
    select_lan(bind, if_addrs::get_if_addrs().ok()?)
}

fn select_lan(bind: SocketAddr, interfaces: Vec<if_addrs::Interface>) -> Option<Lan> {
    let bound = bind.ip().to_canonical();
    let mut selected = None;
    for interface in interfaces {
        if !interface.is_oper_up() || interface.is_p2p() || interface.is_loopback() {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = interface.addr else {
            continue;
        };
        if !v4.ip.is_private() || (!bound.is_unspecified() && bound != v4.ip) {
            continue;
        }
        let lan = Lan::new(interface.index.filter(|i| *i != 0)?, v4.ip, v4.prefixlen)?;
        if lan.mask != v4.netmask.to_bits() || selected.is_some_and(|prior| prior != lan) {
            return None;
        }
        selected = Some(lan);
    }
    selected
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

impl Listener {
    pub(crate) fn register(id: &str, fingerprint: &str, bind: SocketAddr) -> Option<Self> {
        if !lower_hex(id, 16) || !lower_hex(fingerprint, 64) || bind.port() == 0 {
            return None;
        }
        let mut listeners = LISTENERS.lock().ok()?;
        if listeners.contains_key(id) {
            return None;
        }
        let host = Arc::new(Host {
            id: id.to_owned(),
            fingerprint: fingerprint.to_owned(),
            bind,
            offer: Mutex::new(None),
        });
        listeners.insert(id.to_owned(), Arc::downgrade(&host));
        Some(Self(host))
    }

    fn redeem(&self, request: &Request) -> Option<moq_net::Prefixes> {
        let token = request.path().strip_prefix(JOIN)?;
        if request.query().is_some() || !lower_hex(token, 64) {
            return None;
        }
        let link = request.link();
        let local = link.local?;
        let remote = link.remote?;
        // A peer presenting an arbitrary token must not trigger interface enumeration.
        let key = {
            let guard = self.0.offer.lock().ok()?;
            let offer = guard.as_ref()?;
            if !offer.lan.admits(self.0.bind.port(), local, remote)
                || Instant::now() >= offer.expires
                || rind::constant_time::verify(token.as_bytes(), offer.key.as_bytes()).is_err()
            {
                return None;
            }
            offer.key.clone()
        };
        let screen = format!("moqcast.screen/{}", self.0.id);
        let prefix = moq_net::Prefix::try_from(screen.as_str()).ok()?;
        self.0
            .consume(&key, current_lan(self.0.bind), Instant::now())?;
        Some([prefix].into_iter().collect())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Ok(mut listeners) = LISTENERS.lock() {
            listeners.remove(&self.0.id);
        }
    }
}

impl Host {
    fn issue(self: &Arc<Self>, lan: Option<Lan>, now: Instant) -> Option<Display> {
        let mut guard = self.offer.lock().ok()?;
        *guard = None;
        let lan = lan?;
        let mut random = [0u8; 32];
        rind::rand::fill(&mut random).ok()?;
        let mut key = String::with_capacity(64);
        for byte in random {
            write!(key, "{byte:02x}").ok()?;
        }
        let key = Arc::new(key);
        let code = format!(
            "MCJ1|{}|{}|{}|{}|{key}",
            self.id,
            lan.address,
            self.bind.port(),
            self.fingerprint
        );
        *guard = Some(Offer {
            lan,
            expires: now.checked_add(WINDOW)?,
            key: key.clone(),
        });
        Some(Display {
            host: Arc::downgrade(self),
            key,
            code,
        })
    }

    fn consume(&self, key: &Arc<String>, lan: Option<Lan>, now: Instant) -> Option<()> {
        let mut guard = self.offer.lock().ok()?;
        let offer = guard.as_ref()?;
        if !Arc::ptr_eq(key, &offer.key) {
            return None;
        }
        let valid = Some(offer.lan) == lan && now < offer.expires;
        *guard = None;
        valid.then_some(())
    }
}

pub(crate) fn open(id: &str) -> Option<Display> {
    let host = LISTENERS.lock().ok()?.get(id)?.upgrade()?;
    host.issue(current_lan(host.bind), Instant::now())
}

impl Display {
    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    // Zero means this code reached its deadline. A replaced or redeemed code is no longer ours.
    pub(crate) fn remaining_at(&self, now: Instant) -> Option<Duration> {
        let host = self.host.upgrade()?;
        let guard = host.offer.lock().ok()?;
        guard
            .as_ref()
            .filter(|o| Arc::ptr_eq(&o.key, &self.key))
            .map(|o| o.expires.saturating_duration_since(now))
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        if let Some(host) = self.host.upgrade()
            && let Ok(mut guard) = host.offer.lock()
            && guard
                .as_ref()
                .is_some_and(|o| Arc::ptr_eq(&o.key, &self.key))
        {
            *guard = None;
        }
    }
}

/// A conventional mesh peer is bidirectional. An invitation only permits
/// receiving this listener's own screen, never publishing into its origin.
pub(crate) struct Admitted {
    request: Request,
    mesh: Option<Box<MeshAccess>>,
}

struct MeshAccess {
    screens: Screens,
    sharing: Option<Sharing>,
}

impl Admitted {
    pub(crate) fn new(
        request: Request,
        mesh_peer: bool,
        listener: Option<&Listener>,
        publish: &moq_net::origin::Producer,
        receive: &moq_net::origin::Producer,
        sharing: Option<&Sharing>,
    ) -> Option<Self> {
        if mesh_peer {
            let Ok(screens) = Screens::new(publish, receive) else {
                request.reject(moq_net::SessionError::Unauthorized);
                return None;
            };
            return Some(Self {
                request,
                mesh: Some(Box::new(MeshAccess {
                    screens,
                    sharing: sharing.cloned(),
                })),
            });
        }
        if let Some(prefixes) = listener.and_then(|l| l.redeem(&request))
            && let Ok(screen) = publish.consume().scope("", &prefixes)
        {
            return Some(Self {
                request: request.with_publisher(screen).without_subscriber(),
                mesh: None,
            });
        }
        request.reject(moq_net::SessionError::Unauthorized);
        None
    }

    pub(crate) async fn accept(self) -> Result<moq_net::Session, moq_tokio::Error> {
        match self.mesh {
            Some(mesh) => {
                mesh.screens
                    .accept(self.request, mesh.sharing.as_ref())
                    .await
            }
            None => self.request.ok().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "1234567890abcdef";
    const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 42, 5);

    #[test]
    fn wildcard_requires_one_distinct_active_address_and_mask() {
        use if_addrs::{IfAddr, IfOperStatus, Ifv4Addr, Interface};
        let wifi = Interface {
            name: "wifi".into(),
            addr: IfAddr::V4(Ifv4Addr {
                ip: IP,
                netmask: Ipv4Addr::new(255, 255, 255, 0),
                prefixlen: 24,
                broadcast: None,
            }),
            index: Some(2),
            oper_status: IfOperStatus::Up,
            is_p2p: false,
            #[cfg(windows)]
            adapter_name: String::new(),
        };
        let any = "[::]:8888".parse().unwrap();
        let exact = "192.168.42.5:8888".parse().unwrap();
        let mut other = wifi.clone();
        other.index = Some(3);
        assert!(select_lan(any, vec![]).is_none());
        assert!(select_lan(any, vec![wifi.clone(), wifi.clone()]) == Lan::new(2, IP, 24));
        assert!(select_lan(any, vec![wifi.clone(), other.clone()]).is_none());
        let IfAddr::V4(ref mut addr) = other.addr else {
            unreachable!()
        };
        addr.ip = Ipv4Addr::new(10, 1, 2, 3);
        assert!(select_lan(any, vec![wifi.clone(), other.clone()]).is_none());
        assert!(select_lan(exact, vec![wifi.clone(), other.clone()]) == Lan::new(2, IP, 24));
        other.is_p2p = true;
        assert!(select_lan(any, vec![wifi.clone(), other.clone()]) == Lan::new(2, IP, 24));
        other.is_p2p = false;
        other.oper_status = IfOperStatus::Down;
        assert!(select_lan(any, vec![other]).is_none());
        let mut bad = wifi;
        let IfAddr::V4(ref mut addr) = bad.addr else {
            unreachable!()
        };
        addr.netmask = Ipv4Addr::new(255, 0, 255, 255);
        assert!(select_lan(any, vec![bad]).is_none());
    }

    #[test]
    fn require_matching_listener_and_unambiguous_peer() {
        let lan = Lan::new(2, IP, 24).unwrap();
        let bound = "[::]:8888".parse().unwrap();
        assert!(lan.admits(8888, bound, "[::ffff:192.168.42.9]:8080".parse().unwrap()));
        for peer in [
            "192.168.42.0:80",
            "192.168.42.255:80",
            "192.168.42.5:80",
            "192.168.43.5:80",
            "127.0.0.1:80",
            "[::1]:80",
        ] {
            assert!(!lan.admits(8888, bound, peer.parse().unwrap()));
        }
        let peer = "192.168.42.9:80".parse().unwrap();
        assert!(!lan.admits(8889, bound, peer));
        assert!(!lan.admits(8888, "192.168.42.6:8888".parse().unwrap(), peer));
        assert!(Lan::new(2, IP, 8).is_none());
        assert!(Lan::new(2, IP, 31).is_none());
    }

    #[test]
    fn display_is_single_use_and_bound_to_one_running_listener() {
        let pin = "a".repeat(64);
        let lan = Lan::new(2, IP, 24);
        let addr = "[::]:8888".parse().unwrap();
        let listener = Listener::register(ID, &pin, addr).unwrap();
        assert!(Listener::register(ID, &pin, addr).is_none());
        let now = Instant::now();
        let host = &listener.0;
        let old = host.issue(lan, now).unwrap();
        let current = host.issue(lan, now).unwrap();
        assert!(old.code() != current.code());
        assert_eq!(old.remaining_at(now), None);
        assert!(host.consume(&old.key, lan, now).is_none());
        drop(old);
        assert_eq!(current.remaining_at(now), Some(WINDOW));
        assert!(host.consume(&current.key, lan, now).is_some());
        assert!(host.consume(&current.key, lan, now).is_none());
        assert_eq!(current.remaining_at(now), None);

        let stale = host.issue(lan, now).unwrap();
        let last_ms = Duration::from_millis(1);
        assert_eq!(stale.remaining_at(now + WINDOW - last_ms), Some(last_ms));
        assert_eq!(stale.remaining_at(now + WINDOW), Some(Duration::ZERO));
        assert!(host.consume(&stale.key, lan, now + WINDOW).is_none());
        let changed = host.issue(lan, now).unwrap();
        assert!(
            host.consume(&changed.key, Lan::new(3, IP, 24), now)
                .is_none()
        );
        assert!(host.consume(&changed.key, lan, now).is_none());

        let cancelled = host.issue(lan, now).unwrap();
        let pending = cancelled.key.clone();
        drop(cancelled);
        assert!(host.consume(&pending, lan, now).is_none());
        let last = host.issue(lan, now).unwrap();
        drop(listener);
        let _successor = Listener::register(ID, &pin, addr).unwrap();
        assert_eq!(last.remaining_at(now), None);
    }
}
