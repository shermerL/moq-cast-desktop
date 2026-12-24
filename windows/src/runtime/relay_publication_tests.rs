use super::*;
use crate::media::{MediaPhase, PublicationInfo, shutdown_tests::synthetic_relay_publication};
use moqcast_diagnostics::media::{Session, Source};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Stop,
    Disconnect,
    FailedDrain,
    Loss,
}

#[tokio::test]
async fn relay_stop_finishes_the_existing_subscriptions() {
    exercise(End::Stop).await;
}

#[tokio::test]
async fn confirmed_relay_disconnect_drains_while_the_connection_is_open() {
    exercise(End::Disconnect).await;
}

#[tokio::test]
async fn lost_relay_connection_cancels_instead_of_draining() {
    exercise(End::Loss).await;
}

async fn exercise(end: End) {
    for audio in [false, true] {
        tokio::time::timeout(Duration::from_secs(15), publication(end, audio, |_| {}))
            .await
            .unwrap_or_else(|_| panic!("{end:?} audio={audio} stalled"));
    }
}

async fn publication(end: End, audio: bool, check_receipt_count: impl Fn(usize)) -> (u64, u64) {
    const PATH: &str = "fixture/publication";
    let (addr, pin, server) = relay::test_server::listen().await;
    let config = relay::Config::parse(&format!("https://{addr}/"), &pin).unwrap();
    let mut snapshot = RuntimeSnapshot::default();
    // Keep the media and Relay counters distinguishable in the receipt.
    snapshot.media.generation = 40;
    let mut link = relay::Link::default();
    let stale_connection = snapshot.relay.lifecycle.generation();
    link.connect(&mut snapshot.relay, config.clone());
    while snapshot.relay.lifecycle.phase() != relay::Phase::Connected {
        assert!(matches!(
            link.next(&mut snapshot.relay).await,
            relay::Update::Directory
        ));
    }
    let connection = snapshot.relay.lifecycle.generation();
    let route = MediaRoute::Publishing {
        connection,
        path: PATH.into(),
    };
    snapshot.route = route.clone();
    let generation = snapshot.media.begin_path(PATH.into(), audio).unwrap();
    let mut owner = PublicationOwner::default();
    let (events, _incoming) = mpsc::channel(1);
    let (permit, release) = oneshot::channel();
    let (drained, finished) = oneshot::channel();
    let origin = link
        .publish_target(&mut snapshot.relay, connection, PATH)
        .unwrap()
        .origin;
    owner.start(
        Session::publish(generation, Source::Window, false),
        move |stop| async move {
            let result = synthetic_relay_publication(origin, PATH, audio, stop, release).await;
            drained.send(()).unwrap();
            if end == End::FailedDrain {
                return Err(PublicationFailure::Unexpected);
            }
            result
        },
        events.clone(),
    );

    let mut observer = relay::Owner::start(config).unwrap();
    assert!(matches!(observer.recv().await, relay::Event::Connected));
    let mut directory = relay::Snapshot::default();
    while !directory.entries.contains_key(PATH) {
        let relay::Event::Announcement(event) = observer.recv().await else {
            panic!("lost observer")
        };
        observer.apply(&mut directory, event);
    }
    let selection = relay::Selection {
        path: PATH.into(),
        generation: directory.lifecycle.generation(),
        revision: directory.entries[PATH],
    };
    let broadcast = observer.request(&selection).unwrap().await.unwrap();
    let mut tracks = Vec::new();
    for name in ["0.avc3", "catalog.json", "0.opus"] {
        if name == "0.opus" && !audio {
            continue;
        }
        // This observer checks every group through EOF. The default live join
        // expires the group in hand as soon as a newer group arrives.
        let mut sub = broadcast
            .track(name)
            .unwrap()
            .subscribe(moq_net::track::Subscription::from(
                moq_net::track::Range::ALL,
            ))
            .await
            .unwrap();
        let mut group = sub.recv_group().await.unwrap().unwrap();
        loop {
            if let Some(first) = group.read_frame().await.unwrap() {
                assert!(!first.payload.is_empty(), "{name} never became active");
                if name != "catalog.json" {
                    break;
                }
                let json: serde_json::Value = serde_json::from_slice(&first.payload).unwrap();
                if !json["video"]["renditions"]["0.avc3"].is_object() {
                    continue;
                }
                let renditions = &json["audio"]["renditions"];
                if !audio {
                    assert!(
                        renditions
                            .as_object()
                            .is_none_or(|tracks| tracks.is_empty())
                    );
                    break;
                }
                if renditions["0.opus"].is_object() {
                    break;
                }
            } else {
                group = sub.recv_group().await.unwrap().unwrap();
            }
        }
        tracks.push((sub, group));
    }
    assert!(snapshot.media.started(
        generation,
        PublicationInfo {
            width: 160,
            height: 96
        }
    ));
    let (snapshots, _) = watch::channel(snapshot.clone());
    let playback = watch::channel(None).0;
    let view_events = mpsc::channel(1).0;
    let mut view = ViewOwner::default();
    let runtime = RuntimeConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        node: None,
        secret_file: None,
    };
    let mut services = ServiceOwner::default();
    let audio_updates = watch::channel(None).0;
    macro_rules! command {
        ($cmd:expr) => {
            handle_command(
                RuntimeCommand::Relay($cmd),
                RuntimeContext {
                    config: &runtime,
                    snapshots: &snapshots,
                    snapshot: &mut snapshot,
                    relay: &mut link,
                    services: &mut services,
                    publication: &mut owner,
                    view: &mut view,
                    media_events: &events,
                    view_events: &view_events,
                    playback: &playback,
                    audio_updates: &audio_updates,
                },
            )
        };
    }
    assert!(
        !command!(relay::Command::Stop(MediaRoute::Publishing {
            connection,
            path: "fixture/previous".into(),
        }))
        .await
    );
    assert!(!command!(relay::Command::Disconnect(stale_connection)).await);
    assert_eq!(snapshot.media.phase, MediaPhase::Sharing);
    assert!(owner.task.is_some());
    assert_eq!(snapshot.relay.lifecycle.phase(), relay::Phase::Connected);

    check_receipt_count(0); // stale commands must not report a cleanup
    if end == End::Loss {
        server.close_connections();
        loop {
            let update = link.next(&mut snapshot.relay).await;
            if matches!(update, relay::Update::Closed(_)) {
                handle_relay_update(
                    update,
                    &mut snapshot,
                    &mut link,
                    &mut owner,
                    &mut view,
                    &playback,
                    &view_events,
                )
                .await;
                break;
            }
        }
        assert!(
            finished.await.is_err(),
            "lost connection reached graceful completion"
        );
        assert!(permit.send(()).is_err());
        assert_eq!(snapshot.relay.lifecycle.phase(), relay::Phase::Failed);
        assert!(snapshot.relay.error.is_some());
    } else {
        let cmd = if end == End::Stop {
            relay::Command::Stop(route)
        } else {
            relay::Command::Disconnect(connection)
        };
        // Only the fixture waits here. Seeing this newly produced frame on the
        // separate client proves the source transport is still live during drain.
        let observe_drain = async {
            let tail = tracks[0].1.read_frame().await.unwrap().unwrap();
            assert!(tail.payload.ends_with(b"draining"));
            check_receipt_count(0); // the running publisher is still draining
            permit.send(()).unwrap();
        };
        let (quit, ()) = tokio::join!(command!(cmd), observe_drain);
        assert!(!quit);
        finished.await.unwrap();
        if end == End::Stop {
            assert_eq!(snapshot.relay.lifecycle.phase(), relay::Phase::Connected);
            for (mut sub, mut group) in tracks.drain(..) {
                loop {
                    while group.read_frame().await.unwrap().is_some() {}
                    let Some(next) = sub.recv_group().await.unwrap() else {
                        break;
                    };
                    group = next;
                }
            }
            while directory.entries.contains_key(PATH) {
                let relay::Event::Announcement(event) = observer.recv().await else {
                    panic!("Relay disconnected before the publication was withdrawn");
                };
                observer.apply(&mut directory, event);
            }
            check_receipt_count(1); // standalone stop completed; there is now no publisher
            assert!(!command!(relay::Command::Disconnect(connection)).await);
        }
        assert_eq!(snapshot.relay.lifecycle.phase(), relay::Phase::Disconnected);
    }
    assert!(owner.task.is_none() && owner.stop_request.is_none());
    assert_eq!(snapshot.media.phase, MediaPhase::Idle);
    drop(tracks);
    drop(broadcast);
    let observer_cleanup = observer.close().await;
    if end != End::Loss {
        observer_cleanup.unwrap();
    }
    server.abort();
    (generation, connection.value())
}

#[tokio::test]
async fn confirmed_disconnect_reports_local_cleanup_in_order() {
    // The production diagnostic subscriber is process-wide.
    const CHILD: &str = "MOQCAST_TEST_RELAY_CLEANUP_LOG";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "runtime::relay_publication_tests::confirmed_disconnect_reports_local_cleanup_in_order", "--nocapture"])
            .env(CHILD, "1").status().unwrap();
        assert!(status.success());
        return;
    }
    use moqcast_diagnostics::{BuildInfo, Config, LogLevel};
    let diagnostics = moqcast_diagnostics::init(
        Config::without_file(BuildInfo::new("test"), "isolated test").with_stderr(false),
    );
    let receipts = || {
        diagnostics
            .handle()
            .snapshot()
            .entries()
            .iter()
            .filter(|entry| {
                entry
                    .event()
                    .starts_with("Relay publication cleanup finished")
                    || entry
                        .event()
                        .starts_with("Relay connection cleanup finished")
            })
            .map(|entry| {
                assert_eq!(entry.level(), LogLevel::Info);
                entry.event().to_owned()
            })
            .collect::<Vec<_>>()
    };
    let mut expected = Vec::new();
    for end in [End::Stop, End::Loss, End::Disconnect, End::FailedDrain] {
        let (media, relay) = tokio::time::timeout(
            Duration::from_secs(15),
            publication(end, false, |n| {
                assert_eq!(receipts().len(), expected.len() + n)
            }),
        )
        .await
        .unwrap();
        let stages: &[(&str, &str)] = match end {
            End::Stop => &[("publication", "ok")],
            End::Loss => &[],
            End::Disconnect => &[("publication", "ok"), ("connection", "ok")],
            End::FailedDrain => &[("publication", "failed"), ("connection", "ok")],
        };
        for (subject, result) in stages {
            expected.push(format!("Relay {subject} cleanup finished media_generation={media} relay_generation={relay} result={result}"));
        }
        // Exact rendering checks order, original generations and the field allowlist.
        let actual = receipts();
        assert_eq!(actual, expected, "{end:?}");
        for entry in &actual[actual.len() - stages.len()..] {
            println!("{end:?}: {entry}");
        }
    }
}
