use super::*;
use moq_video::encode::{Config as EncoderConfig, Encoder, Kind, Producer};
use std::{fs::File, path::PathBuf, time::Duration};

const SCREEN: &str = "moqcast.screen/test-peer";

async fn announced(owner: &mut Supervisor, broadcast: Option<moq_net::broadcast::Consumer>) {
    owner
        .handle_operation_event(OperationEvent::ScreenAnnouncement {
            path: SCREEN.into(),
            epoch: broadcast
                .as_ref()
                .and_then(|current| current.info().epoch.clone()),
            broadcast,
        })
        .await;
}

async fn track(
    name: &str,
    broadcast: &mut moq_net::broadcast::Producer,
    catalog: &moq_mux::catalog::Producer<()>,
    config: &EncoderConfig,
) -> Producer {
    let track = broadcast
        .create_track(name, catalog.track_info(hang::catalog::PRIORITY.video))
        .unwrap();
    Producer::with_track(track, catalog.clone(), config.probe().await.unwrap()).unwrap()
}

async fn present(
    owner: &mut Supervisor,
    video: &mut Producer,
    config: &EncoderConfig,
    previous_decoder: u64,
) -> u64 {
    video.demand().used().await.unwrap();
    let mut encoder = Encoder::new(config).unwrap();
    for index in 0..4 {
        let rgba = vec![128; 160 * 96 * 4];
        let frame = moq_video::Frame::new(
            moq_video::Surface::rgba(&rgba, moq_video::Size::new(160, 96)).unwrap(),
            moq_net::Timestamp::from_micros(index * 100_000).unwrap(),
        );
        video.publish(&encoder.encode(&frame).unwrap()).unwrap();
    }
    video.publish(&encoder.finish().unwrap()).unwrap();
    loop {
        let event = owner.operation_rx.recv().await.unwrap();
        owner.handle_operation_event(event).await;
        if let Some(frame) = &*owner.playback_tx.borrow()
            && frame.identity.decoder_generation > previous_decoder
            && matches!(owner.state.media, MediaState::Viewing { .. })
        {
            assert_eq!(frame.identity.view_generation, owner.state.view_generation);
            assert_eq!((frame.width, frame.height), (160, 96));
            return frame.identity.decoder_generation;
        }
    }
}

#[tokio::test]
async fn relay_video_eof_uses_an_existing_or_later_replacement_within_the_same_watch() {
    for already_announced in [true, false] {
        tokio::time::timeout(Duration::from_secs(12), async {
            let (frames, _receiver) = watch::channel(None);
            let mut owner = Supervisor::new(frames, Default::default());

            let mut broadcast = moq_net::broadcast::Info::new().produce();
            let mut catalog =
                moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
            let mut config = EncoderConfig::new(160, 96, moq_video::Rate::new(10, 1).unwrap());
            config.kind = Kind::Software;
            let mut a = track("a", &mut broadcast, &catalog, &config).await;
            let relay_generation = owner.state.relay.lifecycle.begin(relay::Phase::Connected);
            let selection = relay::Selection {
                generation: relay_generation,
                path: SCREEN.into(),
                revision: 1,
            };
            owner
                .state
                .relay
                .entries
                .insert(SCREEN.into(), selection.revision);
            let generation = owner.view.advance();
            owner.state.view_generation = generation;
            owner.state.prepare_view(SCREEN);
            let route = MediaRoute::Watching(selection, generation);
            owner.state.route = route.clone();
            owner
                .relay_event(relay::Update::Broadcast(Ok(broadcast.consume())))
                .await;
            let first = present(&mut owner, &mut a, &config, 0).await;
            // The disabled track sorts before b and must never be opened.
            let mut disabled = config.probe().await.unwrap();
            disabled.enabled = false;
            catalog
                .mutate(|next| {
                    next.video.renditions.insert("0-disabled".into(), disabled);
                })
                .unwrap();
            let b = if already_announced {
                Some(track("b", &mut broadcast, &catalog, &config).await)
            } else {
                None
            };
            a.finish().unwrap();
            if !already_announced {
                // Wait for the active reader to consume track EOF and clear its frame.
                while owner.playback_tx.borrow().is_some()
                    || matches!(owner.state.media, MediaState::Viewing { .. })
                {
                    let event = owner.operation_rx.recv().await.unwrap();
                    owner.handle_operation_event(event).await;
                }
            }
            let mut b = match b {
                Some(b) => b,
                None => track("b", &mut broadcast, &catalog, &config).await,
            };
            assert!(present(&mut owner, &mut b, &config, first).await > first);
            assert_eq!(owner.state.view_generation, generation);
            b.finish().unwrap();
            catalog.finish().unwrap();
            while !matches!(owner.state.media, MediaState::EndedView { .. }) {
                let event = owner.operation_rx.recv().await.unwrap();
                owner.handle_operation_event(event).await;
            }
            assert!(owner.playback_tx.borrow().is_none());
            owner.relay_command(relay::Command::Stop(route)).await;
            assert_eq!(owner.state.media, MediaState::Idle);
        })
        .await
        .expect("two renditions decoded in one accepted watch");
    }
}

#[test]
fn watch_end_causes_in_exported_zip() {
    let tmp = super::publication_diagnostics_tests::run_isolated(
        "runtime::supervisor::view_end_tests::exercise_view_endings",
    );
    for (name, status) in [
        ("catalog-eof", "ended"),
        ("track-then-catalog", "ended"),
        ("withdrawn", "ended"),
        ("user", "stopped"),
        ("startup-eof", "failed"),
        ("aborted-reader", "failed"),
        ("known-failure-before-withdrawal", "failed"),
        ("connection-lost", "failed"),
    ] {
        let file = File::open(tmp.path().join(format!("{name}.zip"))).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let summary: serde_json::Value =
            serde_json::from_reader(zip.by_name("media-session.json").unwrap()).unwrap();
        assert!(summary["current"].is_null(), "{name}: {summary}");
        assert_eq!(summary["last_ended"]["role"], "watch", "{name}");
        assert_eq!(summary["last_ended"]["status"], status, "{name}");
        if matches!(name, "catalog-eof" | "track-then-catalog") {
            let record = &summary["last_ended"];
            assert_eq!(record["codec"], "H.264", "{name}");
            assert_eq!(record["backend"], "openh264", "{name}");
            assert_eq!(record["dimensions"], serde_json::json!([160, 96]), "{name}");
        }
    }
}

#[tokio::test]
#[ignore = "uses the isolated logging process in watch_end_causes_in_exported_zip"]
async fn exercise_view_endings() {
    use moqcast_diagnostics::{BuildInfo, Config, Paths, Platform};
    let root = PathBuf::from(std::env::var_os("MOQCAST_TEST_PUBLICATION_DIR").unwrap());
    let diagnostics = moqcast_diagnostics::init(
        Config::new(
            Paths::for_platform(Platform::Linux).unwrap(),
            BuildInfo::new("test"),
        )
        .with_stderr(false),
    );
    let mut owner = Supervisor::new(watch::channel(None).0, Default::default());
    owner.state.start_discovery();
    owner.state.local_peer_id = Some("local".into());
    let mut previous = None;
    let mut config = EncoderConfig::new(160, 96, moq_video::Rate::new(10, 1).unwrap());
    config.kind = Kind::Software;
    for scenario in [
        "catalog-eof",
        "track-then-catalog",
        "withdrawn",
        "user",
        "startup-eof",
        "aborted-reader",
        "known-failure-before-withdrawal",
        "connection-lost",
    ] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut broadcast = moq_net::broadcast::Info::new().produce();
            let mut catalog =
                moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
            let mut video = track("a", &mut broadcast, &catalog, &config).await;
            announced(&mut owner, Some(broadcast.consume())).await;
            owner
                .handle_command(UserCommand::StartWatching {
                    revision: owner.state.remote_screens[SCREEN].revision,
                    path: SCREEN.into(),
                })
                .await;
            let generation = owner.state.view_generation;
            if let Some(old) = previous {
                owner
                    .handle_command(UserCommand::StopWatching { generation: old })
                    .await;
                owner
                    .handle_operation_event(OperationEvent::ViewEnded {
                        generation: old,
                        result: Err("late A".into()),
                    })
                    .await;
            }
            assert!(matches!(
                owner.state.media,
                MediaState::PreparingView { .. }
            ));
            if scenario == "startup-eof" {
                video.demand().used().await.unwrap();
            } else {
                present(&mut owner, &mut video, &config, 0).await;
            }
            if scenario == "user" {
                owner
                    .handle_command(UserCommand::StopWatching { generation })
                    .await;
            } else if scenario == "withdrawn" {
                announced(&mut owner, None).await;
                catalog.finish().unwrap();
            } else if scenario == "connection-lost" {
                // The real Closed handler releases the owner even while the media is healthy.
                owner.state.route = MediaRoute::Watching(
                    relay::Selection {
                        generation: owner.state.relay.lifecycle.generation(),
                        path: SCREEN.into(),
                        revision: 1,
                    },
                    generation,
                );
                owner
                    .relay_event(relay::Update::Closed("test connection lost".into()))
                    .await;
                assert_eq!(
                    owner.state.watch_error.as_deref(),
                    Some("test connection lost")
                );
            } else {
                if matches!(
                    scenario,
                    "aborted-reader" | "known-failure-before-withdrawal"
                ) {
                    // Abort consumes the producer and removes its rendition from the catalog.
                    video.abort(moq_net::Error::Transport("test track failure".into()));
                } else {
                    if scenario == "track-then-catalog" {
                        video.finish().unwrap();
                        while matches!(owner.state.media, MediaState::Viewing { .. }) {
                            let event = owner.operation_rx.recv().await.unwrap();
                            owner.handle_operation_event(event).await;
                        }
                        assert!(owner.playback_tx.borrow().is_none());
                    }
                    catalog.finish().unwrap();
                }
                loop {
                    let event = owner.operation_rx.recv().await.unwrap();
                    let ended = matches!(event, OperationEvent::ViewEnded { .. });
                    if ended && scenario == "known-failure-before-withdrawal" {
                        // The decoder failure was reported, but discovery wins the supervisor dispatch.
                        announced(&mut owner, None).await;
                    }
                    owner.handle_operation_event(event).await;
                    if ended {
                        break;
                    }
                }
                announced(&mut owner, None).await;
            }
            match scenario {
                "user" | "connection-lost" => assert_eq!(owner.state.media, MediaState::Idle),
                "aborted-reader" | "known-failure-before-withdrawal" | "startup-eof" => {
                    assert!(matches!(owner.state.media, MediaState::FailedView { .. }));
                    assert!(owner.state.watch_error.is_some());
                }
                _ => {
                    assert_eq!(
                        owner.state.media,
                        MediaState::EndedView {
                            path: SCREEN.into(),
                            reason: if scenario == "withdrawn" {
                                crate::app::RemoteViewEnd::Withdrawn
                            } else {
                                crate::app::RemoteViewEnd::CatalogEof
                            }
                        }
                    );
                    assert!(owner.state.watch_error.is_none());
                }
            }
            assert_eq!(owner.state.view_generation, generation);
            assert!(owner.playback_tx.borrow().is_none());
            assert!(owner.view.task.is_none() && owner.view.volume.is_none());
            diagnostics
                .handle()
                .prepare_export(root.join(format!("{scenario}.zip")))()
            .unwrap();
            if owner.state.media != MediaState::Idle {
                // Re-announcement is discoverable but never starts the next watch.
                announced(&mut owner, Some(broadcast.consume())).await;
                assert!(owner.view.task.is_none() && !owner.state.access().media_idle);
                owner
                    .handle_command(UserCommand::StopWatching { generation })
                    .await;
            }
            previous = Some(generation);
            assert_eq!(owner.state.media, MediaState::Idle);
        })
        .await
        .unwrap_or_else(|_| panic!("watch did not terminate: {scenario}"));
    }
}

#[tokio::test]
async fn nearby_replacement_and_late_withdrawal_respect_the_selected_epoch() {
    let mut owner = Supervisor::new(watch::channel(None).0, Default::default());
    owner.state.start_discovery();
    owner.state.local_peer_id = Some("local".into());
    let source = || {
        let mut info = moq_net::broadcast::Info::new();
        info.epoch = Some(moq_net::Epoch::mint());
        info.produce()
    };
    let a = source();
    announced(&mut owner, Some(a.consume())).await;
    owner
        .handle_command(UserCommand::StartWatching {
            revision: owner.state.remote_screens[SCREEN].revision,
            path: SCREEN.into(),
        })
        .await;
    let old = owner.state.view_generation;
    let old_revision = owner.state.remote_screens[SCREEN].revision;
    let b = source();
    announced(&mut owner, Some(b.consume())).await;
    assert_eq!(
        owner.state.media,
        MediaState::EndedView {
            path: SCREEN.into(),
            reason: crate::app::RemoteViewEnd::Withdrawn
        }
    );
    owner
        .handle_command(UserCommand::StopWatching { generation: old })
        .await;
    owner
        .handle_command(UserCommand::StartWatching {
            path: SCREEN.into(),
            revision: old_revision,
        })
        .await;
    assert_eq!(owner.state.view_generation, old);
    owner
        .handle_command(UserCommand::StartWatching {
            revision: owner.state.remote_screens[SCREEN].revision,
            path: SCREEN.into(),
        })
        .await;
    let current = owner.state.view_generation;
    assert_ne!(old_revision, owner.state.remote_screens[SCREEN].revision);
    owner
        .handle_operation_event(OperationEvent::ScreenAnnouncement {
            path: SCREEN.into(),
            epoch: a.info().epoch.clone(),
            broadcast: None,
        })
        .await;
    assert_ne!(current, old);
    assert_eq!(owner.remote_screens[SCREEN].info().epoch, b.info().epoch);
    assert!(matches!(
        owner.state.media,
        MediaState::PreparingView { .. }
    ));
    owner
        .handle_command(UserCommand::StopWatching {
            generation: current,
        })
        .await;
}

#[tokio::test]
async fn withdrawal_during_teardown_preserves_the_already_selected_catalog_eof() {
    let mut owner = Supervisor::new(watch::channel(None).0, Default::default());
    owner.state.prepare_view(SCREEN);
    owner.state.finish_view().unwrap();
    let (cancel, mut late) = watch::channel(None);
    owner.view.cancel = Some(cancel);
    owner.view.task = Some(tokio::spawn(async move {
        // The reader chose natural EOF; the supervisor asks to stop during cleanup.
        let completion = Ok(None);
        late.wait_for(Option::is_some).await.unwrap();
        completion
    }));
    owner.withdrawn_view().await;
    assert!(matches!(
        owner.state.media,
        MediaState::EndedView {
            reason: crate::app::RemoteViewEnd::CatalogEof,
            ..
        }
    ));
}
