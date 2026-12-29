use super::*;
use moq_video::encode::{Backend, Config as EncoderConfig, Options, Producer};
use std::{fs::File, path::PathBuf, time::Duration};

const SCREEN: &str = "moqcast.screen/test-peer";

async fn set_announced(
    owner: &mut Supervisor,
    source: &moq_net::broadcast::Producer,
    available: bool,
) {
    // A late withdrawal still names the source even after discovery removed it.
    let identity = source.info().identity.clone().expect("screen identity");
    owner
        .handle_operation_event(OperationEvent::ScreenAnnouncement {
            path: SCREEN.into(),
            identity,
            restart: false,
            broadcast: available.then(|| source.consume()),
        })
        .await;
}

async fn track(
    name: &str,
    broadcast: &moq_net::broadcast::Producer,
    catalog: &moq_mux::catalog::Producer<()>,
    config: &EncoderConfig,
) -> Producer {
    let mut options = Options::new(config.clone());
    options.track = Some(name.to_owned());
    Producer::new(broadcast, catalog.clone(), options)
        .await
        .unwrap()
}

async fn present(owner: &mut Supervisor, video: &mut Producer, previous_decoder: u64) -> u64 {
    let mut demand = video.demand();
    while !demand.wanted_changed().await.unwrap() {}
    for index in 0..4 {
        let rgba = vec![128; 160 * 96 * 4];
        let frame = moq_video::Frame::new(
            moq_net::Timestamp::from_micros(index * 100_000).unwrap(),
            moq_video::Surface::rgba(&rgba, moq_video::Size::new(160, 96)).unwrap(),
        );
        video.write(frame).await.unwrap();
    }
    loop {
        let event = owner.operation_rx.recv().await.unwrap();
        owner.handle_operation_event(event).await;
        if let Some(frame) = &*owner.playback_tx.frames.borrow()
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
            let mut owner = Supervisor::new(Default::default(), Default::default());

            let mut broadcast = moq_net::broadcast::Info::new().produce();
            let mut catalog =
                moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
            let mut config = EncoderConfig::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
            config.backend = Backend::Software;
            let mut a = track("a", &broadcast, &catalog, &config).await;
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
            let first = present(&mut owner, &mut a, 0).await;
            // The disabled track sorts before b and must never be opened.
            let mut disabled = config.probe().await.unwrap();
            disabled.enabled = false;
            catalog
                .mutate(
                    |next| {
                        next.video.renditions.insert("0-disabled".into(), disabled);
                    },
                    None,
                )
                .unwrap();
            let b = if already_announced {
                Some(track("b", &broadcast, &catalog, &config).await)
            } else {
                None
            };
            let _finished_a = a.finish().await.unwrap();
            if !already_announced {
                // Wait for the active reader to consume track EOF and clear its frame.
                while owner.playback_tx.frames.borrow().is_some()
                    || matches!(owner.state.media, MediaState::Viewing { .. })
                {
                    let event = owner.operation_rx.recv().await.unwrap();
                    owner.handle_operation_event(event).await;
                }
            }
            let mut b = match b {
                Some(b) => b,
                None => track("b", &broadcast, &catalog, &config).await,
            };
            assert!(present(&mut owner, &mut b, first).await > first);
            assert_eq!(owner.state.view_generation, generation);
            let _finished_b = b.finish().await.unwrap();
            catalog.finish().unwrap();
            while !matches!(owner.state.media, MediaState::EndedView { .. }) {
                let event = owner.operation_rx.recv().await.unwrap();
                owner.handle_operation_event(event).await;
            }
            assert!(owner.playback_tx.frames.borrow().is_none());
            owner.relay_command(relay::Command::Stop(route)).await;
            assert_eq!(owner.state.media, MediaState::Idle);
        })
        .await
        .expect("two renditions decoded in one accepted watch");
    }
}

#[tokio::test]
async fn nearby_slide_watch_can_stop_before_the_first_page_and_end_without_catalog_eof() {
    use crate::slide_reader::{TRACK, encode};
    use hang::catalog::{BinaryConfig, Mode};

    tokio::time::timeout(Duration::from_secs(5), async {
        for stop_early in [true, false] {
            let mut owner = Supervisor::new(Default::default(), Default::default());
            owner.state.start_discovery();
            owner.state.local_peer_id = Some("local".into());
            let mut info = moq_net::broadcast::Info::new();
            info.identity = Some(moq_net::Identity::random());
            let mut broadcast = info.produce();
            let mut catalog =
                moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
            let track = broadcast.create_track(TRACK, None).unwrap();
            let mut demand = track.demand();
            catalog
                .mutate(
                    |entry| {
                        entry
                            .binary
                            .insert(TRACK, BinaryConfig::new(Mode::Snapshot))
                            .unwrap();
                    },
                    None,
                )
                .unwrap();
            set_announced(&mut owner, &broadcast, true).await;
            owner
                .handle_command(UserCommand::StartWatching {
                    revision: owner.state.remote_screens[SCREEN].revision,
                    path: SCREEN.into(),
                })
                .await;
            let generation = owner.state.view_generation;
            while !demand.wanted_changed().await.unwrap() {}
            assert!(matches!(
                owner.state.media,
                MediaState::PreparingView { .. }
            ));
            if !stop_early {
                let page = crate::slide_watch::Page::fixture();
                track
                    .append_group(moq_net::frame::Frame::new(
                        moq_net::Timestamp::unscaled(0),
                        encode(&page).unwrap(),
                    ))
                    .unwrap()
                    .finish()
                    .unwrap();
                while !matches!(owner.state.media, MediaState::Viewing { .. }) {
                    let event = owner.operation_rx.recv().await.unwrap();
                    owner.handle_operation_event(event).await;
                }
                {
                    let latest = owner.playback_tx.slides.borrow();
                    let slide = latest.as_ref().unwrap();
                    assert_eq!(slide.view_generation, generation);
                    assert_eq!(slide.page, page);
                }
                assert!(owner.playback_tx.frames.borrow().is_none());
                assert!(owner.state.remote_video.decoder.is_none());

                let _finished = track.finish().unwrap();
                let ended = owner.operation_rx.recv().await.unwrap();
                owner.handle_operation_event(ended).await;
                assert!(matches!(owner.state.media, MediaState::EndedView { .. }));
                assert!(owner.playback_tx.slides.borrow().is_none());
            }
            owner
                .handle_command(UserCommand::StopWatching { generation })
                .await;
            assert_eq!(owner.state.media, MediaState::Idle);
            assert!(owner.view.task.is_none());
            assert!(owner.playback_tx.slides.borrow().is_none());
        }
    })
    .await
    .expect("slide playback did not terminate");
}

#[tokio::test]
async fn nearby_follows_the_same_catalog_id_while_an_h264_live_join_is_pending() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut owner = Supervisor::new(Default::default(), Default::default());
        owner.state.start_discovery();
        owner.state.local_peer_id = Some("local".into());
        let mut info = moq_net::broadcast::Info::new();
        info.identity = Some(moq_net::Identity::random());
        let mut broadcast = info.produce();
        let mut catalog =
            moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
        let mut config = EncoderConfig::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
        config.backend = Backend::Software;
        let empty = track("a", &broadcast, &catalog, &config).await;
        let mut first = track("b", &broadcast, &catalog, &config).await;
        let mut next = track("c", &broadcast, &catalog, &config).await;
        let mut remap = |name: &str| {
            catalog
                .mutate(
                    |entry| {
                        entry.video.renditions.get_mut("a").unwrap().track = Some(name.to_owned());
                    },
                    None,
                )
                .unwrap();
        };
        set_announced(&mut owner, &broadcast, true).await;
        owner
            .handle_command(UserCommand::StartWatching {
                revision: owner.state.remote_screens[SCREEN].revision,
                path: SCREEN.into(),
            })
            .await;
        let generation = owner.state.view_generation;

        // Keep a alive and empty. Both the initial join and a replacement must
        // follow another update without waiting for a's first group or EOF.
        let mut idle = empty.demand();
        while !idle.wanted_changed().await.unwrap() {}
        remap("b");
        let decoder = present(&mut owner, &mut first, 0).await;
        assert!(!idle.wanted_changed().await.unwrap());
        remap("a");
        while !idle.wanted_changed().await.unwrap() {}
        assert!(owner.playback_tx.frames.borrow().is_none());
        remap("c");
        assert!(present(&mut owner, &mut next, decoder).await > decoder);
        assert!(!idle.wanted_changed().await.unwrap());
        assert!(!first.demand().wanted());
        assert_eq!(owner.state.view_generation, generation);

        remap("a");
        while !idle.wanted_changed().await.unwrap() {}
        owner
            .handle_command(UserCommand::StopWatching { generation })
            .await;
        assert!(!idle.wanted());
        assert_eq!(owner.state.media, MediaState::Idle);
        assert!(owner.view.task.is_none() && owner.view.volume.is_none());
    })
    .await
    .expect("pending live join followed the catalog and released its subscription");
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
    let mut owner = Supervisor::new(Default::default(), Default::default());
    owner.state.start_discovery();
    owner.state.local_peer_id = Some("local".into());
    let mut previous = None;
    let mut config = EncoderConfig::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
    config.backend = Backend::Software;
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
            let mut info = moq_net::broadcast::Info::new();
            info.identity = Some(moq_net::Identity::random());
            let mut broadcast = info.produce();
            let mut catalog =
                moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
            let mut video = track("a", &broadcast, &catalog, &config).await;
            set_announced(&mut owner, &broadcast, true).await;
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
                let mut demand = video.demand();
                while !demand.wanted_changed().await.unwrap() {}
            } else {
                present(&mut owner, &mut video, 0).await;
            }
            if scenario == "user" {
                owner
                    .handle_command(UserCommand::StopWatching { generation })
                    .await;
            } else if scenario == "withdrawn" {
                set_announced(&mut owner, &broadcast, false).await;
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
                    // Dropping an unfinished producer removes its rendition and faults the reader.
                    drop(video);
                } else {
                    if scenario == "track-then-catalog" {
                        let _finished = video.finish().await.unwrap();
                        while matches!(owner.state.media, MediaState::Viewing { .. }) {
                            let event = owner.operation_rx.recv().await.unwrap();
                            owner.handle_operation_event(event).await;
                        }
                        assert!(owner.playback_tx.frames.borrow().is_none());
                    }
                    catalog.finish().unwrap();
                }
                loop {
                    let event = owner.operation_rx.recv().await.unwrap();
                    let ended = matches!(event, OperationEvent::ViewEnded { .. });
                    if ended && scenario == "known-failure-before-withdrawal" {
                        // The decoder failure was reported, but discovery wins the supervisor dispatch.
                        set_announced(&mut owner, &broadcast, false).await;
                    }
                    owner.handle_operation_event(event).await;
                    if ended {
                        break;
                    }
                }
                set_announced(&mut owner, &broadcast, false).await;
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
            assert!(owner.playback_tx.frames.borrow().is_none());
            assert!(owner.view.task.is_none() && owner.view.volume.is_none());
            diagnostics
                .handle()
                .prepare_export(root.join(format!("{scenario}.zip")))()
            .unwrap();
            if owner.state.media != MediaState::Idle {
                // Re-announcement is discoverable but never starts the next watch.
                set_announced(&mut owner, &broadcast, true).await;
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
    let mut owner = Supervisor::new(Default::default(), Default::default());
    owner.state.start_discovery();
    owner.state.local_peer_id = Some("local".into());
    let source = || {
        let mut info = moq_net::broadcast::Info::new();
        info.identity = Some(moq_net::Identity::random());
        info.produce()
    };
    let a = source();
    set_announced(&mut owner, &a, true).await;
    owner
        .handle_command(UserCommand::StartWatching {
            revision: owner.state.remote_screens[SCREEN].revision,
            path: SCREEN.into(),
        })
        .await;
    let old = owner.state.view_generation;
    let old_revision = owner.state.remote_screens[SCREEN].revision;
    let b = source();
    set_announced(&mut owner, &b, true).await;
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
            identity: a.info().identity.clone().unwrap(),
            restart: false,
            broadcast: None,
        })
        .await;
    assert_ne!(current, old);
    assert_eq!(
        owner.remote_screens[SCREEN].info().identity,
        b.info().identity
    );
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
    let mut owner = Supervisor::new(Default::default(), Default::default());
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
