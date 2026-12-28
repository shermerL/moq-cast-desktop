//! Fingerprint-pinned outbound peer sessions.

use std::time::Duration;

use thiserror::Error;

use super::discovery::PeerRecord;
use super::security::peer_path;

#[path = "../../../shared/nearby-targets.rs"]
mod nearby_targets;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const RECONNECT_BUDGET: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub(crate) enum DialError {
    #[error("peer did not advertise a certificate fingerprint")]
    MissingFingerprint,
    #[error("peer did not advertise a reachable address")]
    NoAddresses,
    #[error(transparent)]
    Native(#[from] moq_tokio::Error),
    #[error(transparent)]
    Target(#[from] moq_tokio::connect::Error),
}

#[cfg(test)]
pub(crate) fn dial(
    peer: &PeerRecord,
    publish_origin: &moq_net::origin::Producer,
    receive_origin: moq_net::origin::Producer,
) -> Result<moq_tokio::Connecting, DialError> {
    dial_with_sharing(peer, publish_origin, receive_origin, None)
}

pub(crate) fn dial_with_sharing(
    peer: &PeerRecord,
    publish_origin: &moq_net::origin::Producer,
    receive_origin: moq_net::origin::Producer,
    sharing: Option<&crate::nearby_quality::link::sharing::Sharing>,
) -> Result<moq_tokio::Connecting, DialError> {
    let fingerprint = peer
        .fingerprint
        .as_ref()
        .ok_or(DialError::MissingFingerprint)?;
    let addrs = targets(peer)?;

    let mut config = moq_tokio::connect::Config::default();
    config.bind = Some("[::]:0".parse().expect("valid ephemeral bind"));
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
    config.tls.fingerprint = vec![fingerprint.clone()];

    // The Linux supervisor already owns bounded retries after a close.
    let (connection, _) = super::transport::Screens::new(publish_origin, &receive_origin)?.dial(
        config,
        addrs,
        &peer_path(&peer.credential),
        sharing,
    )?;
    Ok(connection)
}

fn targets(peer: &PeerRecord) -> Result<moq_tokio::Addrs, DialError> {
    if peer.has_node {
        return moq_tokio::Addrs::collect(peer.urls.iter().cloned()).ok_or(DialError::NoAddresses);
    }
    nearby_targets::pinned(peer.urls.first(), &peer.addrs, &peer_path(&peer.credential))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use url::Url;

    use super::dial;
    use crate::network::discovery::PeerRecord;
    use crate::network::server;

    fn peer(addr: SocketAddr, fingerprint: String, credential: &str) -> PeerRecord {
        PeerRecord {
            id: "android-test".into(),
            addrs: vec![addr],
            urls: vec![format!("moqt://{addr}").parse::<Url>().unwrap()],
            fingerprint: Some(fingerprint),
            has_node: false,
            credential: credential.into(),
        }
    }

    async fn listener() -> (moq_tokio::Server, SocketAddr, String) {
        let server = server::build().unwrap();
        let port = server.local_addr().unwrap().port();
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let fingerprint = server
            .certificates()
            .fingerprints()
            .into_iter()
            .next()
            .unwrap();
        (server, addr, fingerprint)
    }

    fn origin_pair() -> (moq_net::origin::Producer, moq_net::origin::Producer) {
        (moq_tokio::origin::spawn(), moq_tokio::origin::spawn())
    }

    fn publish_test_screen(
        origin: &moq_net::origin::Producer,
        path: &str,
        payload: &'static [u8],
    ) -> (moq_net::origin::Route, moq_net::track::Producer) {
        let route = origin
            .route(path, moq_net::origin::RouteOptions::hidden())
            .unwrap();
        let track = route.broadcast().create_track("video", None).unwrap();
        let group = track
            .append_group(moq_net::frame::Frame::new(
                moq_net::Timestamp::unscaled(0),
                payload,
            ))
            .unwrap();
        group.finish().unwrap();
        route.announce().unwrap();
        (route, track)
    }

    async fn find_available(
        announcements: &mut moq_net::announce::Consumer,
        origin: &moq_net::origin::Producer,
        path: &str,
    ) -> Option<moq_net::broadcast::Consumer> {
        while let Some(update) = announcements.next().await {
            let moq_net::announce::Event::Present(update) = update else {
                continue;
            };
            if update.prefix.as_str() == path {
                return origin
                    .consume()
                    .request(path, update.route.identity().clone())
                    .await
                    .ok();
            }
        }
        None
    }

    async fn expect_available(
        announcements: &mut moq_net::announce::Consumer,
        origin: &moq_net::origin::Producer,
        path: &str,
    ) -> moq_net::broadcast::Consumer {
        tokio::time::timeout(
            Duration::from_secs(3),
            find_available(announcements, origin, path),
        )
        .await
        .expect("announcement stayed bounded")
        .expect("origin closed before the expected announcement")
    }

    async fn read_test_frame(broadcast: &moq_net::broadcast::Consumer) -> Vec<u8> {
        let mut track = broadcast
            .track("video")
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        let mut group = tokio::time::timeout(Duration::from_secs(3), track.recv_group())
            .await
            .expect("group read stayed bounded")
            .unwrap()
            .expect("track ended before the test group");
        let frame = tokio::time::timeout(Duration::from_secs(3), group.read_frame())
            .await
            .expect("frame read stayed bounded")
            .unwrap()
            .expect("group ended before the test frame");
        frame.payload.to_vec()
    }

    #[tokio::test]
    async fn routes_only_local_publications_across_a_three_peer_mesh() {
        moq_tokio::crypto::install_default();
        let (server, addr, fingerprint) = listener().await;
        let mut listener = server.listen().await.unwrap();

        let a_publish = moq_tokio::origin::spawn();
        let a_receive = moq_tokio::origin::spawn();
        let b_publish = moq_tokio::origin::spawn();
        let b_receive = moq_tokio::origin::spawn();
        let c_publish = moq_tokio::origin::spawn();
        let c_receive = moq_tokio::origin::spawn();

        let mut a_announcements = a_receive.consume().announced();
        let mut b_announcements = b_receive.consume().announced();
        let mut c_b_announcements = c_receive.consume().announced();
        let mut c_no_relay_announcements = c_receive.consume().announced();
        let (_a_screen, _a_track) = publish_test_screen(&a_publish, "moqcast.screen/a", b"from-a");
        let (_b_screen, _b_track) = publish_test_screen(&b_publish, "moqcast.screen/b", b"from-b");

        let a_pending = dial(
            &peer(addr, fingerprint.clone(), "proof"),
            &a_publish,
            a_receive.clone(),
        )
        .unwrap();
        let request = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .expect("A to B accept stayed bounded")
            .unwrap();
        let (a_connection, b_a_session) = tokio::join!(
            a_pending,
            server::accept(request, "proof", &b_publish, b_receive.clone())
        );
        let a_connection = a_connection.unwrap();
        let b_a_session = b_a_session.unwrap();

        let a_on_b = expect_available(&mut b_announcements, &b_receive, "moqcast.screen/a").await;
        assert_eq!(read_test_frame(&a_on_b).await, b"from-a");
        let b_on_a = expect_available(&mut a_announcements, &a_receive, "moqcast.screen/b").await;
        assert_eq!(read_test_frame(&b_on_a).await, b"from-b");

        let c_pending = dial(
            &peer(addr, fingerprint, "proof"),
            &c_publish,
            c_receive.clone(),
        )
        .unwrap();
        let request = tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .expect("C to B accept stayed bounded")
            .unwrap();
        let (c_connection, b_c_session) = tokio::join!(
            c_pending,
            server::accept(request, "proof", &b_publish, b_receive.clone())
        );
        let c_connection = c_connection.unwrap();
        let b_c_session = b_c_session.unwrap();

        let b_on_c = expect_available(&mut c_b_announcements, &c_receive, "moqcast.screen/b").await;
        assert_eq!(read_test_frame(&b_on_c).await, b"from-b");

        let relayed_to_c = tokio::time::timeout(
            Duration::from_secs(1),
            find_available(
                &mut c_no_relay_announcements,
                &c_receive,
                "moqcast.screen/a",
            ),
        )
        .await
        .ok()
        .flatten();
        assert!(
            relayed_to_c.is_none(),
            "B must not republish A's remote screen to C"
        );

        a_connection.abort(moq_net::SessionError::Cancel.into());
        c_connection.abort(moq_net::SessionError::Cancel.into());
        b_a_session.abort(moq_net::SessionError::Cancel.into());
        b_c_session.abort(moq_net::SessionError::Cancel.into());
    }

    #[tokio::test]
    async fn connects_only_with_the_pinned_fingerprint_and_credential() {
        moq_tokio::crypto::install_default();
        let (server, addr, fingerprint) = listener().await;
        let (server_publish_origin, server_receive_origin) = origin_pair();
        let accept = tokio::spawn(async move {
            let mut listener = server.listen().await.unwrap();
            let request = listener.accept().await.unwrap();
            let session = server::accept(
                request,
                "proof",
                &server_publish_origin,
                server_receive_origin,
            )
            .await;
            (listener, session)
        });

        let (client_publish_origin, client_receive_origin) = origin_pair();
        let connection = dial(
            &peer(addr, fingerprint, "proof"),
            &client_publish_origin,
            client_receive_origin,
        )
        .unwrap()
        .await
        .unwrap();
        let (_listener, session) = accept.await.unwrap();
        let session = session.unwrap();

        assert!(connection.connected());
        connection.abort(moq_net::SessionError::Cancel.into());
        session.abort(moq_net::SessionError::Cancel.into());
    }

    #[tokio::test]
    async fn rejects_a_wrong_credential() {
        moq_tokio::crypto::install_default();
        let (server, addr, fingerprint) = listener().await;
        let (server_publish_origin, server_receive_origin) = origin_pair();
        let accept = tokio::spawn(async move {
            let mut listener = server.listen().await.unwrap();
            let request = listener.accept().await.unwrap();
            let session = server::accept(
                request,
                "expected",
                &server_publish_origin,
                server_receive_origin,
            )
            .await;
            (listener, session)
        });

        let (client_publish_origin, client_receive_origin) = origin_pair();
        let connection = dial(
            &peer(addr, fingerprint, "wrong"),
            &client_publish_origin,
            client_receive_origin,
        )
        .unwrap();
        let established = tokio::time::timeout(Duration::from_secs(4), connection)
            .await
            .expect("credential rejection stays bounded");
        let (_listener, accepted) = accept.await.unwrap();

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
        moq_tokio::crypto::install_default();
        let (server, addr, _) = listener().await;
        let accept = tokio::spawn(async move {
            let mut listener = server.listen().await.unwrap();
            listener.accept().await
        });

        let (client_publish_origin, client_receive_origin) = origin_pair();
        let fingerprint = "00".repeat(32);
        let connection = dial(
            &peer(addr, fingerprint, "proof"),
            &client_publish_origin,
            client_receive_origin,
        )
        .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(3), connection)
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
    async fn falls_back_to_a_later_candidate_address() {
        moq_tokio::crypto::install_default();
        let (server, addr, fingerprint) = listener().await;
        let (server_publish_origin, server_receive_origin) = origin_pair();
        let accept = tokio::spawn(async move {
            let mut listener = server.listen().await.unwrap();
            let request = listener.accept().await.unwrap();
            let session = server::accept(
                request,
                "proof",
                &server_publish_origin,
                server_receive_origin,
            )
            .await;
            (listener, session)
        });

        let mut record = peer(addr, fingerprint, "proof");
        record.addrs.insert(0, "127.0.0.1:9".parse().unwrap());
        record.urls.insert(0, "moqt://127.0.0.1:9".parse().unwrap());
        let (client_publish_origin, client_receive_origin) = origin_pair();
        let connection = dial(&record, &client_publish_origin, client_receive_origin)
            .unwrap()
            .await
            .unwrap();
        let (_listener, session) = accept.await.unwrap();
        let session = session.unwrap();

        assert!(connection.connected());
        connection.abort(moq_net::SessionError::Cancel.into());
        session.abort(moq_net::SessionError::Cancel.into());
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
        moq_tokio::crypto::install_default();
        let (server, addr, fingerprint) = listener().await;
        let (server_publish, server_receive) = origin_pair();
        let accept = tokio::spawn(async move {
            let mut listener = server.listen().await.unwrap();
            let request = listener.accept().await.unwrap();
            let session = server::accept(request, "proof", &server_publish, server_receive).await;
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
        let (publish, receive) = origin_pair();
        let connecting = dial(&record, &publish, receive).unwrap();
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
