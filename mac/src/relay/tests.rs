use super::*;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

async fn roundtrip(config: Config) {
    let mut publisher = Owner::start(config.clone()).unwrap();
    assert!(matches!(publisher.recv().await, Event::Connected));
    let mut viewer = Owner::start(config).unwrap();
    assert!(matches!(viewer.recv().await, Event::Connected));
    eprintln!(
        "publisher version={} viewer version={}",
        publisher.version().unwrap(),
        viewer.version().unwrap()
    );
    assert_ne!(publisher.origin.node(), publisher.publish.node());
    assert_ne!(viewer.origin.node(), viewer.publish.node());
    let name = format!(
        "probe-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let publish = publisher.publish_target(&name).unwrap().origin;
    let mut snapshot = Snapshot::default();
    snapshot.lifecycle.begin(Phase::Connected);
    network_tests::probe_roundtrip(
        &publish,
        &mut viewer,
        &mut snapshot,
        &name,
        b"relay-byte-roundtrip",
    )
    .await;
    let stats = moqcast_playback_stats::PlaybackStats::default();
    let mut playback = crate::playback::Owner::with_stats(stats.clone());
    for generation in [1, 2] {
        verify_video(
            &publish,
            &mut viewer,
            &mut snapshot,
            &mut playback,
            &stats,
            generation,
        )
        .await;
        assert!(stats.snapshot(generation).is_none());
    }
    viewer.close().await.unwrap();
    drop(publish);
    publisher.close().await.unwrap();
    eprintln!("announcement, exact request, payload, withdrawal and close passed");
}

#[tokio::test]
async fn pinned_loopback_relay_roundtrip_and_cancel() {
    let (address, pin, server) = test_server::listen().await;
    for scheme in ["moqt", "https"] {
        let config = Config::parse(&format!("{scheme}://{address}/"), &pin).unwrap();
        tokio::time::timeout(Duration::from_secs(15), roundtrip(config.clone()))
            .await
            .unwrap();
        let cancelled = Owner::start(config).unwrap();
        // Close before observing established, including the race where TLS has already won.
        tokio::time::timeout(Duration::from_secs(5), cancelled.close())
            .await
            .unwrap()
            .unwrap();
        let mut rejected = Owner::start(
            Config::parse(&format!("{scheme}://{address}/"), &"00".repeat(32)).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), rejected.recv())
                .await
                .unwrap(),
            Event::Closed(_)
        ));
        let _ = rejected.close().await;
    }
    server.abort();
}

#[tokio::test]
#[ignore = "requires the explicitly configured local Docker relay"]
async fn docker_relay_roundtrip() {
    let url = std::env::var("MOQCAST_TEST_RELAY_URL").expect("set MOQCAST_TEST_RELAY_URL");
    let pin = std::env::var("MOQCAST_TEST_RELAY_PIN").expect("set MOQCAST_TEST_RELAY_PIN");
    let config = Config::parse(&url, &pin).unwrap();
    tokio::time::timeout(Duration::from_secs(20), roundtrip(config))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires a local Docker relay allowing only the test/ anonymous scope"]
async fn docker_relay_rejects_wrong_pin_and_unauthorized_scope() {
    let url = std::env::var("MOQCAST_TEST_RELAY_URL").expect("set MOQCAST_TEST_RELAY_URL");
    let pin = std::env::var("MOQCAST_TEST_RELAY_PIN").expect("set MOQCAST_TEST_RELAY_PIN");
    let mut wrong_pin = Owner::start(Config::parse(&url, &"00".repeat(32)).unwrap()).unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), wrong_pin.recv())
            .await
            .unwrap(),
        Event::Closed(_)
    ));
    let _ = wrong_pin.close().await;
    eprintln!("wrong certificate pin rejected");

    let mut config = Config::parse(&url, &pin).unwrap();
    config.url.set_path("/private-probe/");
    config.url.set_query(None);
    let client = config.client(moq_tokio::origin::spawn()).unwrap();
    let connection = client.connect(config.url);
    let result = tokio::time::timeout(Duration::from_secs(5), connection.clone())
        .await
        .unwrap();
    // QUIC can expose the negotiated session before the server's admission closes it.
    let error = match result {
        Ok(connection) => tokio::time::timeout(Duration::from_secs(5), connection.closed())
            .await
            .expect("unauthorized session remained open")
            .expect_err("unauthorized session ended without a refusal"),
        Err(error) => error,
    };
    assert!(
        error.is_auth(),
        "expected authorization rejection: {error:?}"
    );
    eprintln!("anonymous scope outside test/ rejected: {error:?}");
    let _ = connection.close().await;
    client.close().await;
}

async fn verify_video(
    publish: &moq_net::origin::Producer,
    viewer: &mut Owner,
    snapshot: &mut Snapshot,
    playback: &mut crate::playback::Owner,
    stats: &moqcast_playback_stats::PlaybackStats,
    generation: u64,
) {
    let name = format!(
        "video-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let route = publish
        .route(name.as_str(), moq_net::origin::RouteOptions::hidden())
        .unwrap();
    let mut broadcast = route.broadcast().clone();
    let clock = moq_mux::Clock::new();
    let catalog = moq_mux::catalog::Producer::<()>::new(
        &mut broadcast,
        moq_mux::catalog::Config::default().with_clock(clock.clone()),
    )
    .unwrap();
    let size = moq_video::Size::new(160, 96);
    let mut config = moq_video::encode::Config::new(
        size.width,
        size.height,
        moq_video::FrameRate::new(30, 1).unwrap(),
    );
    config.backend = moq_video::encode::Backend::Software;
    let mut video = moq_video::encode::Producer::new(
        &broadcast,
        catalog,
        moq_video::encode::Options::new(config),
    )
    .await
    .unwrap();
    route.announce().unwrap();
    while !snapshot.entries.contains_key(&name) {
        match viewer.recv().await {
            Event::Announcement(event) => viewer.apply(snapshot, event),
            _ => panic!("relay ended before video announcement"),
        }
    }
    let selection = Selection {
        generation: snapshot.lifecycle.generation(),
        path: name.clone(),
        revision: snapshot.entries[&name],
    };
    let received = viewer.request(&selection).unwrap().await.unwrap();
    let (events, mut event_rx) = tokio::sync::mpsc::channel(8);
    let (frames, mut frame_rx) = tokio::sync::watch::channel(None);
    playback.start(
        generation,
        crate::playback::WatchBroadcast {
            nearby: None,
            source: moqcast_diagnostics::media::WatchSource::Relay,
            path: name,
            consumer: received,
            monitor: None,
        },
        events,
        frames,
        std::sync::Arc::new(|| {}),
    );
    let initial = stats.snapshot(generation).unwrap();
    assert!(!initial.enabled && initial.samples.is_empty() && initial.marks.is_empty());
    stats.set_sampling(generation.saturating_sub(1), true);
    assert!(!stats.snapshot(generation).unwrap().enabled);
    stats.set_sampling(generation, true);
    assert!(stats.snapshot(generation).unwrap().enabled);
    let mut demand = video.demand();
    while !demand.wanted_changed().await.unwrap() {}
    for index in 0..8u8 {
        let rgba: Vec<u8> = [40 + index * 8, 120, 200 - index * 8, 255]
            .into_iter()
            .cycle()
            .take(size.pixels() as usize * 4)
            .collect();
        let frame =
            moq_video::Frame::new(clock.now(), moq_video::Surface::rgba(&rgba, size).unwrap());
        video.cut().await.unwrap();
        video.write(frame).await.unwrap();
    }
    loop {
        tokio::select! {
            result = frame_rx.changed() => {
                result.unwrap();
                if let Some(frame) = frame_rx.borrow_and_update().as_ref() {
                    assert_eq!(frame.identity.view_generation, generation);
                    assert_eq!((frame.display_width,frame.display_height),(160,96));
                    eprintln!("H.264 catalog and production playback delivered {}x{} frame; generation={}", frame.display_width,frame.display_height,frame.identity.view_generation);
                    break;
                }
            }
            event = event_rx.recv() => match event.unwrap() {
                crate::playback::Event::Ended { result, .. } => panic!("playback ended before frame: {result:?}"),
                crate::playback::Event::VideoChanged { decoder,codec,.. } => eprintln!("decoder={decoder} codec={codec}"),
                _ => {}
            }
        }
    }
    // Track EOF clears the latest frame, so keep the track live until we observe it.
    let video = video.finish().await.unwrap();
    playback.stop().await.unwrap();
    drop(frame_rx);
    route.withdraw();
    broadcast.close();
    drop(video);
    drop(broadcast);
}

#[tokio::test]
#[ignore = "manual GUI fixture; publishes synthetic H.264 for five minutes"]
async fn manual_gui_video_fixture() {
    let url = std::env::var("MOQCAST_TEST_RELAY_URL").expect("set MOQCAST_TEST_RELAY_URL");
    let pin = std::env::var("MOQCAST_TEST_RELAY_PIN").expect("set MOQCAST_TEST_RELAY_PIN");
    let config = Config::parse(&url, &pin).unwrap();
    let publish = moq_tokio::origin::spawn();
    let client = config
        .client(moq_tokio::origin::spawn())
        .unwrap()
        .with_publisher(publish.consume());
    let connection = client.connect(config.url).await.unwrap();
    let name = format!(
        "desktop-colors-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let route = publish
        .route(name.as_str(), moq_net::origin::RouteOptions::hidden())
        .unwrap();
    let mut broadcast = route.broadcast().clone();
    let clock = moq_mux::Clock::new();
    let catalog = moq_mux::catalog::Producer::<()>::new(
        &mut broadcast,
        moq_mux::catalog::Config::default().with_clock(clock.clone()),
    )
    .unwrap();
    let size = moq_video::Size::new(640, 360);
    let mut config = moq_video::encode::Config::new(
        size.width,
        size.height,
        moq_video::FrameRate::new(30, 1).unwrap(),
    );
    config.backend = moq_video::encode::Backend::Software;
    let mut video = moq_video::encode::Producer::new(
        &broadcast,
        catalog,
        moq_video::encode::Options::new(config),
    )
    .await
    .unwrap();
    route.announce().unwrap();
    eprintln!(
        "GUI fixture relative path={name}; version={}",
        connection.version().unwrap()
    );
    let deadline = tokio::time::sleep(Duration::from_secs(300));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut index = 0u64;
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            result = connection.closed() => panic!("fixture relay closed: {result:?}"),
            _ = tick.tick() => {
                let color = ((index / 30) % 3) as usize;
                let palette = [[220, 60, 60, 255], [60, 220, 60, 255], [60, 60, 220, 255]];
                let rgba: Vec<u8> = palette[color].into_iter().cycle().take(size.pixels() as usize * 4).collect();
                let frame = moq_video::Frame::new(clock.now(), moq_video::Surface::rgba(&rgba, size).unwrap());
                if index.is_multiple_of(30) { video.cut().await.unwrap(); }
                video.write(frame).await.unwrap();
                index += 1;
            }
        }
    }
    let video = video.finish().await.unwrap();
    route.withdraw();
    broadcast.close();
    drop(video);
    drop(broadcast);
    connection.close().await.unwrap();
    client.close().await;
}
