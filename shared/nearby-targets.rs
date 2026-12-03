//! Pin every usable direct LAN socket to the same authenticated request.

use std::net::{SocketAddr, SocketAddrV6};

use moq_tokio::{Addrs, connect::Addr};
use url::Url;

use super::DialError;

pub(super) fn pinned(
    url: Option<&Url>,
    addrs: &[SocketAddr],
    path: &str,
) -> Result<Addrs, DialError> {
    let mut candidates = addrs.to_vec();
    candidates.retain(|addr| link_local(addr).is_none_or(|v6| v6.scope_id() != 0));
    candidates.sort_by_key(|addr| (addr.ip().is_loopback(), addr.is_ipv6()));

    let mut url = match url {
        Some(url) => url.clone(),
        None => {
            // The SDK omits link-local IPs from its URLs. Use the numeric IP for
            // the request authority; the pinned socket retains the interface index.
            let scoped = candidates
                .iter()
                .find_map(link_local)
                .ok_or(DialError::NoAddresses)?;
            format!("moqt://[{}]:{}", scoped.ip(), scoped.port())
                .parse()
                .expect("numeric IPv6 address and port form a valid URL")
        }
    };
    url.set_path(path);
    Ok(Addrs::new(Addr::pinned(url, candidates)?))
}

fn link_local(addr: &SocketAddr) -> Option<&SocketAddrV6> {
    match addr {
        SocketAddr::V6(v6) if v6.ip().is_unicast_link_local() => Some(v6),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_scoped_link_local_addresses_are_usable() {
        let unscoped = "[fe80::1]:4443".parse().unwrap();
        let first = "[fe80::1%7]:4443".parse().unwrap();
        let second = "[fe80::1%9]:4443".parse().unwrap();
        let targets = pinned(None, &[unscoped, first, second], "/.cluster/test").unwrap();
        let [target] = targets.as_slice() else {
            panic!("expected one target")
        };
        assert_eq!(target.addresses().unwrap(), [first, second]);
        assert_eq!(target.url().as_str(), "moqt://[fe80::1]:4443/.cluster/test");
        assert!(matches!(
            pinned(None, &[unscoped], "/.cluster/test"),
            Err(DialError::NoAddresses)
        ));
    }

    #[test]
    fn mixed_candidates_keep_the_advertised_authority() {
        let ipv4 = "192.0.2.1:4443".parse().unwrap();
        let unscoped = "[fe80::1]:4443".parse().unwrap();
        let scoped = "[fe80::1%4]:4443".parse().unwrap();
        let url = "moqt://192.0.2.1:4443".parse().unwrap();
        let targets = pinned(Some(&url), &[scoped, unscoped, ipv4], "/.cluster/test").unwrap();
        let target = &targets.as_slice()[0];
        assert_eq!(target.addresses().unwrap(), [ipv4, scoped]);
        assert_eq!(target.url().as_str(), "moqt://192.0.2.1:4443/.cluster/test");
    }
}
