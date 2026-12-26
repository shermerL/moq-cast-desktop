use moq_net::origin::{RouteKind, RouteOptions};
use std::io::{Error, ErrorKind};
use std::time::Duration;
use tokio::net::TcpListener;

async fn announcement(viewer: &mut Owner) -> moq_net::origin::RouteEvent {
    match viewer.recv().await {
        Event::Announcement(event) => event,
        Event::Closed(error) => panic!("relay closed: {error}"),
        Event::Connected => panic!("duplicate establishment"),
    }
}

pub(super) async fn probe_roundtrip(
    publish: &moq_net::origin::Producer,
    viewer: &mut Owner,
    snapshot: &mut Snapshot,
    name: &str,
    payload: &'static [u8],
) -> Selection {
    let route = publish.route(name, RouteOptions::hidden()).unwrap();
    let track = route.broadcast().create_track("probe", None).unwrap();
    route.announce().unwrap();
    while !snapshot.entries.contains_key(name) {
        let event = announcement(viewer).await;
        viewer.apply(snapshot, event);
    }
    let selection = Selection {
        generation: snapshot.lifecycle.generation(),
        path: name.to_owned(),
        revision: snapshot.entries[name],
    };
    let received = viewer.request(&selection).unwrap().await.unwrap();
    assert_eq!(
        received.info().identity.as_ref(),
        Some(&viewer.routes[name].1)
    );
    let mut subscription = received
        .track("probe")
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let mut demand = track.demand();
    while !demand.wanted_changed().await.unwrap() {}
    let frame = moq_net::frame::Frame::new(moq_net::Timestamp::unscaled(0), payload);
    track.append_group(frame).unwrap().finish().unwrap();
    let mut group = subscription.recv_group().await.unwrap().unwrap();
    let frame = group.read_frame().await.unwrap().unwrap();
    assert_eq!(frame.payload.as_ref(), payload);
    route.withdraw();
    while snapshot.entries.contains_key(name) {
        let event = announcement(viewer).await;
        viewer.apply(snapshot, event);
    }
    assert!(!snapshot.contains(&selection));
    assert!(viewer.request(&selection).is_none());
    drop((group, subscription, received));
    route.broadcast().close();
    selection
}

#[tokio::test]
async fn relay_protocols_reopen_the_same_path_with_a_fresh_selection() {
    for versions in [Vec::new(), vec!["moq-lite-06".parse().unwrap()]] {
        let (addr, pin, server) = test_server::listen_with_versions(versions.clone()).await;
        for (scheme, expected) in [
            ("moqt", moq_tokio::Transport::Quic),
            ("https", moq_tokio::Transport::WebTransport),
            ("http", moq_tokio::Transport::WebTransport),
        ] {
            tokio::time::timeout(Duration::from_secs(15), async {
                let config = Config::parse(&format!("{scheme}://{addr}/"), &pin).unwrap();
                let mut publisher = Owner::start(config.clone()).unwrap();
                let mut viewer = Owner::start(config).unwrap();
                for owner in [&mut publisher, &mut viewer] {
                    assert!(matches!(owner.recv().await, Event::Connected));
                    assert_ne!(owner.origin.node(), owner.publish.node());
                    let RelayConnection::Connected(connection) = &owner.connection else {
                        panic!("expected a live connection");
                    };
                    assert_eq!(connection.transport(), Some(expected));
                    let expected_version = versions
                        .first()
                        .map_or("moq-lite-07", moq_net::Version::as_str);
                    assert_eq!(connection.version().unwrap().as_str(), expected_version);
                }
                let mut snapshot = Snapshot::default();
                snapshot.lifecycle.begin(Phase::Connected);
                let path = "test/desktop";
                let publish = publisher.publish_target(path).unwrap().origin;
                let first =
                    probe_roundtrip(&publish, &mut viewer, &mut snapshot, path, b"first").await;
                let next =
                    probe_roundtrip(&publish, &mut viewer, &mut snapshot, path, b"second").await;
                assert_ne!(first.revision, next.revision);
                eprintln!(
                    "{scheme} {expected} {} revisions {} -> {}, both payloads verified",
                    viewer.version().unwrap(),
                    first.revision,
                    next.revision
                );
                drop(publish);
                publisher.close().await.unwrap();
                // A manual connection must surface peer shutdown and wait
                // for an explicit new Connect, even after a successful watch.
                server.close_connections();
                assert!(matches!(viewer.recv().await, Event::Closed(_)));
                viewer.close().await.unwrap();
            })
            .await
            .expect("bounded roundtrip");
        }
        server.abort();
    }
}

#[tokio::test]
async fn http_bootstrap_reselects_the_port_after_a_tcp_conflict() {
    let mut attempts = 0;
    let (_http, _, server) = test_server::listen_with_http(async |addr| {
        attempts += 1;
        if attempts == 1 {
            return Err(ErrorKind::AddrInUse.into());
        }
        TcpListener::bind(addr).await
    })
    .await
    .expect("reserve HTTP and QUIC on one port");
    assert!(attempts > 1);
    server.abort();
}

#[tokio::test]
async fn http_bootstrap_bounds_conflicts_and_propagates_other_bind_errors() {
    async fn check(bind_error: impl Fn() -> Error, expected_attempts: usize) {
        let mut attempts = 0;
        let mut last_addr = None;
        let result = test_server::listen_with_http(async |addr| {
            attempts += 1;
            last_addr = Some(addr);
            Err(bind_error())
        })
        .await;
        let Err((addr, error)) = result else {
            panic!("unexpected HTTP listener");
        };
        assert_eq!(attempts, expected_attempts);
        assert_eq!(Some(addr), last_addr);
        assert_eq!(error.kind(), bind_error().kind());
        assert_eq!(error.raw_os_error(), bind_error().raw_os_error());
    }

    check(|| ErrorKind::AddrInUse.into(), 4).await;
    check(|| ErrorKind::InvalidInput.into(), 1).await;
    #[cfg(windows)]
    check(|| Error::from_raw_os_error(10013), 4).await;
}

#[tokio::test]
async fn http_bootstrap_fetches_only_the_fingerprint_then_connects_over_webtransport() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    tokio::time::timeout(Duration::from_secs(5), async {
        let (http, pin, server) = test_server::listen_with_http(TcpListener::bind)
            .await
            .expect("reserve HTTP and QUIC on one port");
        let addr = http.local_addr().unwrap();
        let respond = async {
            let (mut socket, _) = http.accept().await.unwrap();
            let mut lines = BufReader::new(&mut socket).lines();
            assert_eq!(
                lines.next_line().await.unwrap().unwrap(),
                "GET /certificate.sha256 HTTP/1.1"
            );
            while let Some(line) = lines.next_line().await.unwrap() {
                assert!(!line.contains("secret"));
                if line.is_empty() {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pin}",
                pin.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        };
        let config = Config::parse(&format!("http://{addr}/?token=secret"), "").unwrap();
        let mut owner = Owner::start(config).unwrap();
        let (_, event) = tokio::join!(respond, owner.recv());
        assert!(matches!(event, Event::Connected));
        let RelayConnection::Connected(connection) = &owner.connection else {
            panic!("expected a live connection");
        };
        assert_eq!(
            connection.transport(),
            Some(moq_tokio::Transport::WebTransport)
        );
        owner.close().await.unwrap();
        server.abort();
    })
    .await
    .expect("bounded HTTP bootstrap");
}

#[tokio::test]
async fn continuous_prefix_restarts_invalidate_only_the_replaced_selection() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (addr, pin, server) = test_server::listen().await;
        let mut owner =
            Owner::start(Config::parse(&format!("moqt://{addr}/"), &pin).unwrap()).unwrap();
        assert!(matches!(owner.recv().await, Event::Connected));
        let mut snapshot = Snapshot::default();
        let generation = snapshot.lifecycle.begin(Phase::Connected);
        let path = "test/one";
        let first = owner.origin.route(path, Default::default()).unwrap();
        let initial = announcement(&mut owner).await;
        assert_eq!(initial.kind, RouteKind::Start);
        owner.apply(&mut snapshot, initial.clone());
        let old = Selection {
            generation,
            path: path.into(),
            revision: snapshot.entries[path],
        };

        first.set_cost(1u64).unwrap();
        let updated = announcement(&mut owner).await;
        assert_eq!(updated.kind, RouteKind::Update);
        owner.apply(&mut snapshot, updated);
        assert!(snapshot.contains(&old));

        let replacement = owner.origin.route(path, Default::default()).unwrap();
        let restart = announcement(&mut owner).await;
        assert_eq!(restart.kind, RouteKind::Restart);
        assert_eq!(restart.announce.route.identity(), &replacement.identity());
        owner.apply(&mut snapshot, restart);
        let current = Selection {
            revision: snapshot.entries[path],
            ..old.clone()
        };
        assert!(!snapshot.contains(&old));
        assert!(owner.request(&old).is_none());
        for kind in [RouteKind::End, RouteKind::Offline] {
            let mut late = initial.clone();
            late.kind = kind;
            owner.apply(&mut snapshot, late);
            assert!(snapshot.contains(&current));
        }
        let received = owner.request(&current).unwrap().await.unwrap();
        assert_eq!(received.info().identity, Some(replacement.identity()));
        first.withdraw();
        replacement.withdraw();
        let ended = announcement(&mut owner).await;
        assert_eq!(ended.kind, RouteKind::End);
        owner.apply(&mut snapshot, ended);
        assert!(snapshot.entries.is_empty());
        drop((received, first, replacement));
        owner.close().await.unwrap();
        server.abort();
    })
    .await
    .expect("route changes bounded");
}

#[tokio::test]
async fn relay_closes_unobserved_dials_and_rejects_untrusted_or_mismatched_certificates() {
    let (addr, pin, server) = test_server::listen().await;
    for scheme in ["moqt", "https", "http"] {
        let address = format!("{scheme}://{addr}/");
        let pending = Owner::start(Config::parse(&address, &pin).unwrap()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), pending.close())
            .await
            .unwrap()
            .unwrap();
        for fingerprint in ["", &"00".repeat(32)] {
            let mut rejected = Owner::start(Config::parse(&address, fingerprint).unwrap()).unwrap();
            let event = tokio::time::timeout(Duration::from_secs(5), rejected.recv())
                .await
                .unwrap();
            let Event::Closed(message) = event else {
                panic!("untrusted certificate accepted");
            };
            assert!(!message.contains(&addr.to_string()));
            assert!(!message.contains(&pin));
            tokio::time::timeout(Duration::from_secs(5), rejected.close())
                .await
                .unwrap()
                .unwrap();
        }
    }
    server.abort();
}

#[tokio::test]
async fn rejected_relay_scope_preserves_the_wire_request_and_redacts_the_error() {
    for scheme in ["moqt", "https"] {
        let (addr, pin, mut listener) = test_server::bind(Vec::new()).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            let config = Config::parse(
                &format!("{scheme}://{addr}/private-probe?jwt=fixture"),
                &pin,
            )
            .unwrap();
            assert_eq!(config.summary(), format!("{scheme}://{addr}"));
            let mut owner = Owner::start(config).unwrap();
            let request = listener.accept().await.unwrap();
            assert_eq!(request.path(), "/private-probe");
            assert_eq!(request.query(), Some("jwt=fixture"));
            request.reject(moq_net::SessionError::Unauthorized);
            // SETUP may complete before the application rejection arrives.
            let event = match owner.recv().await {
                Event::Connected => owner.recv().await,
                event => event,
            };
            let Event::Closed(message) = event else {
                panic!("unauthorized session remained open");
            };
            assert_eq!(message, "Relay rejected the connection authorization");
            owner.close().await.unwrap();
            listener.close().await;
        })
        .await
        .expect("bounded authorization rejection");
    }
}

#[tokio::test]
async fn filtered_publish_prefix_keeps_connection_and_only_accepted_routes_are_visible() {
    for version in ["moq-lite-07", "moq-lite-06"] {
        tokio::time::timeout(Duration::from_secs(10), check_publish_grant(version))
            .await
            .expect("bounded scoped relay check");
    }
}

async fn check_publish_grant(version: &str) {
    let (addr, pin, mut listener) = test_server::bind(vec![version.parse().unwrap()]).await;
    let config = Config::parse(&format!("moqt://{addr}/"), &pin).unwrap();
    let mut routes = moq_net::origin::Config::default();
    routes.proxy = true;
    let origin = moq_tokio::origin::spawn_config(routes);
    let mut grant = moq_net::auth::Grant::all();
    grant.publish = moq_net::Prefixes::from("test/allowed".parse::<moq_net::Prefix>().unwrap());
    let mut visible = origin.consume().routes();
    let sessions = tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        while let Ok(request) = listener.accept().await {
            request.auth().authorize(&grant);
            let request = request
                .with_publisher(&origin)
                .with_subscriber(origin.clone());
            tasks.spawn(async move {
                let session = request.ok().await.unwrap();
                let _ = session.closed().await;
            });
        }
    });
    let mut publisher = Owner::start(config.clone()).unwrap();
    assert!(matches!(publisher.recv().await, Event::Connected));
    assert_eq!(publisher.version().as_deref(), Some(version));

    let mut state = Snapshot::default();
    let denied = "test/denied/card";
    let allowed = "test/allowed/card";
    let excluded = if version == "moq-lite-07" {
        // AUTH tells the client which prefixes would terminate this session.
        assert!(publisher.start_publish(&mut state, denied).is_none());
        assert_eq!(
            state.error.as_deref(),
            Some("Relay does not allow publishing to this prefix.")
        );
        None
    } else {
        // Without AUTH the relay itself must filter unauthorized announcements.
        let publish = publisher.start_publish(&mut state, denied).unwrap().origin;
        Some(publish.route(denied, Default::default()).unwrap())
    };
    let target = publisher.start_publish(&mut state, allowed).unwrap();
    assert!(matches!(target.bandwidth, PublishBandwidthSource::Relay(_)));
    let publish = target.origin;
    assert!(state.error.is_none());
    let accepted = publish.route(allowed, Default::default()).unwrap();
    let mut viewer = Owner::start(config).unwrap();
    assert!(matches!(viewer.recv().await, Event::Connected));
    let mut directory = Snapshot::default();
    while !directory.entries.contains_key(allowed) {
        tokio::select! {
            event = viewer.recv() => match event {
                Event::Announcement(event) => viewer.apply(&mut directory, event),
                Event::Closed(error) => panic!("viewer closed: {error}"),
                Event::Connected => panic!("duplicate viewer connection"),
            },
            event = publisher.recv() => match event {
                Event::Announcement(_) => {}
                Event::Closed(error) => panic!("publisher closed: {error}"),
                Event::Connected => panic!("duplicate publisher connection"),
            },
        }
        assert!(!directory.entries.contains_key(denied));
    }
    let route = visible.next().await.unwrap();
    assert_eq!(route.announce.prefix.as_str(), allowed);
    assert!(
        matches!(&publisher.connection, RelayConnection::Connected(connection) if connection.connected())
    );
    drop((excluded, accepted, publish));
    viewer.close().await.unwrap();
    publisher.close().await.unwrap();
    sessions.abort();
    assert!(sessions.await.unwrap_err().is_cancelled());
}
