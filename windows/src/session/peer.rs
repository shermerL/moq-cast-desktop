//! Fingerprint-pinned, bounded outbound peer connections.

use std::time::Duration;

use moq_tokio::{Addrs, mdns};
use thiserror::Error;
use url::Url;

use super::{SessionOrigins, security::peer_path};

#[path = "../../../shared/nearby-targets.rs"]
mod nearby_targets;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const RECONNECT_BUDGET: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub(crate) enum DialError {
    #[error("peer did not advertise a certificate fingerprint")]
    MissingFingerprint,
    #[error("peer connection budget exhausted during address refresh")]
    BudgetExhausted,
    #[error("peer did not advertise a reachable address")]
    NoAddresses,
    #[error(transparent)]
    Native(#[from] moq_tokio::Error),
    #[error(transparent)]
    Target(#[from] moq_tokio::connect::Error),
}

#[derive(Clone)]
pub(crate) struct PeerRecord {
    pub(super) urls: Vec<Url>,
    pub(super) addrs: Vec<std::net::SocketAddr>,
    pub(super) has_node: bool,
    pub(super) fingerprint: Option<String>,
    pub(super) credential: String,
}

impl PeerRecord {
    pub(super) fn same_advertisement(&self, other: &Self) -> bool {
        self.has_node == other.has_node
            && self.fingerprint == other.fingerprint
            && self.credential == other.credential
    }
}

impl From<&mdns::Peer> for PeerRecord {
    fn from(peer: &mdns::Peer) -> Self {
        Self {
            urls: peer.urls(),
            addrs: peer.addrs.clone(),
            has_node: peer.node.is_some(),
            fingerprint: peer.fingerprint.clone(),
            credential: peer.credential.clone(),
        }
    }
}

pub(super) fn dial(
    peer: &PeerRecord,
    origins: SessionOrigins,
    deadline: tokio::time::Instant,
) -> Result<(moq_tokio::Connecting, super::transport::Reconnect), DialError> {
    let fingerprint = peer
        .fingerprint
        .as_ref()
        .ok_or(DialError::MissingFingerprint)?;
    let addrs = targets(peer)?;

    Ok(
        super::transport::Screens::new(&origins.publish, &origins.receive)?.dial(
            config(fingerprint, deadline)?,
            addrs,
            &peer_path(&peer.credential),
            origins.sharing.as_ref(),
        )?,
    )
}

fn config(
    fingerprint: &str,
    deadline: tokio::time::Instant,
) -> Result<moq_tokio::connect::Config, DialError> {
    if deadline <= tokio::time::Instant::now() {
        return Err(DialError::BudgetExhausted);
    }
    let mut config = moq_tokio::connect::Config::default();
    config.bind = Some("[::]:0".parse().expect("valid ephemeral bind"));
    // This config survives establishment. The owner bounds initial setup separately;
    // later reconnects must retain the full budget rather than setup's remainder.
    config.backoff.timeout = Some(RECONNECT_BUDGET.into());
    config.timeout = Some(CONNECT_TIMEOUT.into());
    config.goaway.redirect = moq_tokio::Redirect::Ignore;
    config.version = config
        .versions()
        .iter()
        .filter(|version| version.has_request_path())
        .copied()
        .collect();
    config.tls = moq_tokio::tls::Connect::default();
    config.tls.fingerprint = vec![fingerprint.to_owned()];

    Ok(config)
}

fn targets(peer: &PeerRecord) -> Result<Addrs, DialError> {
    if peer.has_node {
        return Addrs::collect(peer.urls.iter().cloned()).ok_or(DialError::NoAddresses);
    }
    nearby_targets::pinned(peer.urls.first(), &peer.addrs, &peer_path(&peer.credential))
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, time::Duration};

    use super::PeerRecord;

    fn dial(
        peer: &PeerRecord,
        origins: SessionOrigins,
    ) -> Result<moq_tokio::Connecting, super::DialError> {
        super::dial(
            peer,
            origins,
            tokio::time::Instant::now() + super::RECONNECT_BUDGET,
        )
        .map(|(connection, _)| connection)
    }
    use crate::session::{SessionOrigins, server};

    fn peer(addr: SocketAddr, fingerprint: String, credential: &str) -> PeerRecord {
        PeerRecord {
            urls: vec![format!("moqt://{addr}").parse().expect("candidate")],
            addrs: vec![addr],
            has_node: false,
            fingerprint: Some(fingerprint),
            credential: credential.to_owned(),
        }
    }

    async fn listener() -> (moq_tokio::Listener, SocketAddr, String) {
        moq_tokio::crypto::install_default();
        let server = server::bind("127.0.0.1:0".parse().expect("bind")).expect("server");
        let advertised = server.advertisement().clone();
        let listener = server.listen().await.expect("listen");
        (listener, advertised.addr, advertised.fingerprint)
    }

    fn origins() -> SessionOrigins {
        SessionOrigins {
            sharing: None,
            publish: moq_tokio::origin::spawn(),
            receive: moq_tokio::origin::spawn(),
        }
    }

    #[tokio::test]
    async fn short_setup_deadline_preserves_established_reconnect_budget() {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        let config = super::config("00", deadline).unwrap();
        assert_eq!(config.goaway.redirect, moq_tokio::Redirect::Ignore);
        assert_eq!(
            config.backoff.timeout,
            Some(super::RECONNECT_BUDGET.into()),
            "setup time remaining must not shorten later reconnections"
        );
    }

    #[tokio::test]
    async fn expired_deadline_is_not_an_unlimited_retry_budget() {
        let record = peer("127.0.0.1:9".parse().unwrap(), "00".repeat(32), "proof");
        let result = super::dial(&record, origins(), tokio::time::Instant::now());
        assert!(matches!(result, Err(super::DialError::BudgetExhausted)));
    }

    #[tokio::test]
    async fn connects_with_the_pinned_fingerprint_and_credential() {
        let (mut listener, addr, fingerprint) = listener().await;
        let accept = tokio::spawn(async move {
            let request = listener.accept().await.expect("request");
            let session = server::accept(request, "proof", origins()).await;
            (listener, session)
        });

        let connection = dial(&peer(addr, fingerprint, "proof"), origins())
            .expect("dial")
            .await
            .expect("established");
        let (_listener, session) = accept.await.expect("accept task");
        let session = session.expect("accepted");

        assert!(connection.connected());
        connection.abort(moq_net::SessionError::Cancel.into());
        session.abort(moq_net::SessionError::Cancel.into());
    }

    #[tokio::test]
    async fn rejects_a_wrong_credential() {
        let (mut listener, addr, fingerprint) = listener().await;
        let accept = tokio::spawn(async move {
            let request = listener.accept().await.expect("request");
            let session = server::accept(request, "expected", origins()).await;
            (listener, session)
        });

        let connection = dial(&peer(addr, fingerprint, "wrong"), origins()).expect("dial");
        let established = tokio::time::timeout(Duration::from_secs(4), connection)
            .await
            .expect("credential rejection stays bounded");
        let (_listener, accepted) = accept.await.expect("accept task");

        assert!(accepted.is_err());
        let error = match established {
            Err(error) => error,
            Ok(connection) => tokio::time::timeout(Duration::from_secs(3), connection.closed())
                .await
                .expect("rejection must close the client")
                .expect_err("wrong credential"),
        };
        assert!(error.is_auth(), "{error:?}");
    }

    #[tokio::test]
    async fn rejects_a_mismatched_fingerprint() {
        let (mut listener, addr, _) = listener().await;
        let accept = tokio::spawn(async move { listener.accept().await });

        let connection = dial(&peer(addr, "00".repeat(32), "proof"), origins()).expect("dial");
        let result = tokio::time::timeout(Duration::from_secs(4), connection)
            .await
            .expect("fingerprint rejection stays bounded");
        let error = result.expect_err("wrong pin must not establish a session");
        assert!(matches!(error, moq_tokio::Error::Quic(_)), "{error:?}");
        assert!(
            error.to_string().contains("fingerprint mismatch"),
            "{error:?}"
        );
        accept.abort();
    }

    #[tokio::test]
    async fn falls_back_to_a_later_candidate() {
        let (mut listener, addr, fingerprint) = listener().await;
        let accept = tokio::spawn(async move {
            let request = listener.accept().await.expect("request");
            let session = server::accept(request, "proof", origins()).await;
            (listener, session)
        });

        let mut record = peer(addr, fingerprint, "proof");
        record.addrs.insert(0, "127.0.0.1:9".parse().unwrap());
        record
            .urls
            .insert(0, "moqt://127.0.0.1:9".parse().expect("candidate"));
        let connection = dial(&record, origins())
            .expect("dial")
            .await
            .expect("fallback established");
        let (_listener, session) = accept.await.expect("accept task");
        let session = session.expect("accepted");

        assert!(connection.connected());
        connection.abort(moq_net::SessionError::Cancel.into());
        session.abort(moq_net::SessionError::Cancel.into());
    }

    #[tokio::test]
    async fn three_peer_mesh_does_not_forward_remote_broadcasts() {
        let (mut listener, addr, fingerprint) = listener().await;
        let a = origins();
        let b = origins();
        let c = origins();
        let a_publish = a.publish.clone();
        let b_publish = b.publish.clone();
        let mut a_announcements = a.receive.consume().announced();
        let mut b_announcements = b.receive.consume().announced();
        let mut c_announcements = c.receive.consume().announced();
        let accepted_origins = b.clone();
        let accept = tokio::spawn(async move {
            let request = listener.accept().await.expect("A request");
            let a_session = server::accept(request, "proof", accepted_origins.clone())
                .await
                .expect("A accepted");
            let request = listener.accept().await.expect("C request");
            let c_session = server::accept(request, "proof", accepted_origins)
                .await
                .expect("C accepted");
            (listener, a_session, c_session)
        });

        let a_connection = dial(&peer(addr, fingerprint.clone(), "proof"), a)
            .expect("A dial")
            .await
            .expect("A established");
        let c_connection = dial(&peer(addr, fingerprint, "proof"), c)
            .expect("C dial")
            .await
            .expect("C established");
        let (_listener, a_session, c_session) =
            tokio::time::timeout(Duration::from_secs(5), accept)
                .await
                .expect("both sessions accepted")
                .expect("accept task");

        let _from_a = a_publish
            .route("moqcast.screen/a", Default::default())
            .expect("A broadcast");
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = async {
                    loop {
                        let update = b_announcements.next().await.expect("B receive origin");
                        let moq_net::announce::Event::Present(update) = update else { continue };
                        if update.prefix.as_str() == "moqcast.screen/a" {
                            break;
                        }
                    }
                } => result,
                closed = a_connection.closed() => panic!("A connection closed before B announcement: {closed:?}"),
                closed = a_session.closed() => panic!("A session closed before B announcement: {closed:?}"),
            }
        })
        .await
        .expect("A broadcast reached B locally");

        let _from_b = b_publish
            .route("moqcast.screen/b", Default::default())
            .expect("B broadcast");

        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = async {
                    loop {
                        let update = a_announcements.next().await.expect("A receive origin");
                        let moq_net::announce::Event::Present(update) = update else { continue };
                        if update.prefix.as_str() == "moqcast.screen/b" {
                            break;
                        }
                    }
                } => result,
                closed = a_connection.closed() => panic!("A connection closed before B announcement: {closed:?}"),
                closed = a_session.closed() => panic!("A session closed before B announcement: {closed:?}"),
            }
        })
        .await
        .expect("B broadcast reached A");

        let c_saw_a_before_b = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let update = c_announcements.next().await.expect("C receive origin");
                let moq_net::announce::Event::Present(update) = update else {
                    continue;
                };
                match update.prefix.as_str() {
                    "moqcast.screen/a" => break true,
                    "moqcast.screen/b" => break false,
                    _ => {}
                }
            }
        })
        .await
        .expect("B broadcast reached C");
        assert!(!c_saw_a_before_b, "C received A through B");

        let forwarded = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let update = c_announcements.next().await.expect("C receive origin");
                let moq_net::announce::Event::Present(update) = update else {
                    continue;
                };
                if update.prefix.as_str() == "moqcast.screen/a" {
                    break;
                }
            }
        })
        .await;
        assert!(forwarded.is_err(), "C received A through B");

        a_connection.abort(moq_net::SessionError::Cancel.into());
        c_connection.abort(moq_net::SessionError::Cancel.into());
        a_session.abort(moq_net::SessionError::Cancel.into());
        c_session.abort(moq_net::SessionError::Cancel.into());
    }

    #[test]
    fn lan_addresses_share_one_target_and_keep_ipv6_scope() {
        let mut record = peer("192.0.2.1:4443".parse().unwrap(), "00".repeat(32), "proof");
        let scoped = std::net::SocketAddr::V6(std::net::SocketAddrV6::new(
            "fe80::1".parse().unwrap(),
            4443,
            0,
            7,
        ));
        record.addrs.push(scoped);
        let targets = super::targets(&record).unwrap();
        assert_eq!(targets.as_slice().len(), 1);
        let target = &targets.as_slice()[0];
        assert_eq!(target.addresses().unwrap(), record.addrs);
        assert_eq!(target.url().path(), super::peer_path("proof"));
    }

    #[test]
    fn node_target_retains_authority_and_does_not_pin_lan_addresses() {
        let mut record = peer("192.0.2.1:4443".parse().unwrap(), "00".repeat(32), "proof");
        record.has_node = true;
        record.urls = vec!["https://relay.example/custom-path".parse().unwrap()];
        let targets = super::targets(&record).unwrap();
        assert_eq!(targets.as_slice()[0].url(), &record.urls[0]);
        assert!(targets.as_slice()[0].addresses().is_none());
    }

    #[test]
    fn lan_without_socket_addresses_is_rejected() {
        let mut record = peer("192.0.2.1:4443".parse().unwrap(), "00".repeat(32), "proof");
        record.addrs.clear();
        assert!(matches!(
            super::targets(&record),
            Err(super::DialError::Target(
                moq_tokio::connect::Error::EmptyAddresses
            ))
        ));
    }

    #[tokio::test]
    async fn connects_while_first_candidate_is_unresponsive() {
        let (mut listener, addr, fingerprint) = listener().await;
        let accept = tokio::spawn(async move {
            let request = listener.accept().await.expect("request");
            let session = server::accept(request, "proof", origins()).await;
            (listener, session)
        });
        // A bound socket absorbs datagrams without sending an ICMP refusal.
        let blackhole = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let blocked = blackhole.local_addr().unwrap();
        let mut record = peer(addr, fingerprint, "proof");
        record.addrs.insert(0, blocked);
        record
            .urls
            .insert(0, format!("moqt://{blocked}").parse().unwrap());
        let connecting = dial(&record, origins()).expect("dial");
        let started = std::time::Instant::now();
        let connection = tokio::time::timeout(Duration::from_secs(5), connecting)
            .await
            .expect("bounded connection")
            .expect("second candidate established");
        eprintln!("blackhole first candidate: {:?}", started.elapsed());
        let (_listener, session) = accept.await.expect("accept task");
        let session = session.expect("accepted");
        assert!(connection.connected());
        connection.abort(moq_net::SessionError::Cancel.into());
        session.abort(moq_net::SessionError::Cancel.into());
        drop(blackhole);
    }
}
