use super::*;
use moq_mux::catalog::{CatalogFormat, Consumer, Stream};
use moq_net as net;

const PATH: &str = "moqcast.screen/fixture";

struct Watch {
    origin: net::origin::Producer,
    directory: crate::remote::Directory,
    snapshot: AppSnapshot,
    player: playback::Owner,
    events: mpsc::Sender<PlaybackEvent>,
    inbox: mpsc::Receiver<PlaybackEvent>,
    frames: watch::Sender<Option<Arc<PlaybackFrame>>>,
}

impl Watch {
    fn new() -> Self {
        let origin = moq_tokio::origin::spawn();
        let directory = crate::remote::Directory::start(origin.clone(), "local".into());
        let (events, inbox) = mpsc::channel(16);
        let (frames, _) = watch::channel(None);
        let mut snapshot = AppSnapshot::default();
        snapshot.session.begin(SessionPhase::Listening);
        Self {
            origin,
            directory,
            snapshot,
            player: Default::default(),
            events,
            inbox,
            frames,
        }
    }

    async fn announcement(&mut self, availability: ScreenAvailability) {
        let update = self.directory.recv().await.unwrap();
        assert_eq!(update.view.availability, availability);
        let generations = NetworkGenerations {
            discovery: self.snapshot.discovery.generation(),
            session: self.snapshot.session.generation(),
        };
        handle_nearby_event(
            &mut self.snapshot,
            generations,
            NetworkEvent::Screen(update),
            &mut self.player,
            &self.frames,
        )
        .await;
    }

    async fn start(&mut self, route: &net::origin::Route) -> anyhow::Result<Generation> {
        route.announce()?;
        self.announcement(ScreenAvailability::Available).await;
        assert!(self.snapshot.can_watch("fixture", PATH));
        let generation = self.snapshot.begin_watch("fixture", PATH).unwrap();
        self.player.start(
            generation.value(),
            playback::WatchBroadcast {
                nearby: None,
                source: WatchSource::Nearby,
                path: PATH.into(),
                consumer: self.directory.broadcast(PATH).unwrap(),
                monitor: None,
            },
            self.events.clone(),
            self.frames.clone(),
            Arc::new(|| {}),
        );
        Ok(generation)
    }

    fn start_relay(&mut self, broadcast: &net::broadcast::Producer) -> Generation {
        let generation = self.snapshot.begin_watch("", PATH).unwrap();
        self.player.start(
            generation.value(),
            playback::WatchBroadcast {
                nearby: None,
                source: WatchSource::Relay,
                path: PATH.into(),
                consumer: broadcast.consume(),
                monitor: None,
            },
            self.events.clone(),
            self.frames.clone(),
            Arc::new(|| {}),
        );
        generation
    }

    async fn until(&mut self, expected: impl Fn(&PlaybackEvent) -> bool) {
        loop {
            let event = self.inbox.recv().await.unwrap();
            let done = expected(&event);
            if !done && let PlaybackEvent::Ended { result, .. } = &event {
                panic!("unexpected terminal event: {result:?}");
            }
            apply_playback_event(&mut self.snapshot, &self.frames, event);
            if done {
                return;
            }
        }
    }
}

async fn video_track(
    broadcast: &net::broadcast::Producer,
    catalog: &moq_mux::catalog::Producer,
    name: &str,
    width: u32,
) -> anyhow::Result<moq_video::encode::Producer> {
    let mut options = moq_video::encode::Options::new(video_config(width)?);
    options.track = Some(name.to_owned());
    Ok(moq_video::encode::Producer::new(broadcast, catalog.clone(), options).await?)
}

fn incomplete_h264() -> anyhow::Result<hang::catalog::VideoConfig> {
    // CMAF requires avcC. Legacy without a description is valid Annex B in SDK 0.22.
    let mut config =
        hang::catalog::VideoConfig::new("avc1.42C01F".parse::<hang::catalog::VideoCodec>()?);
    config.container = hang::catalog::Container::Cmaf {
        init: Default::default(),
    };
    Ok(config)
}

fn video_config(width: u32) -> anyhow::Result<moq_video::encode::Config> {
    let mut config = moq_video::encode::Config::new(width, 96, moq_video::FrameRate::new(30, 1)?);
    config.backend = moq_video::encode::Backend::Software;
    Ok(config)
}

async fn publish_frames(track: &mut moq_video::encode::Producer, width: u32) -> anyhow::Result<()> {
    let mut demand = track.demand();
    while !demand.wanted_changed().await? {}
    let size = moq_video::Size::new(width, 96);
    let pixels = [36_u8, 120, 210, 255].repeat(size.pixels() as usize);
    for index in 0..6 {
        let frame = moq_video::Frame::new(
            net::Timestamp::from_micros(index * 33_333)?,
            moq_video::Surface::rgba(&pixels, size)?,
        );
        track.write(frame).await?;
    }
    Ok(())
}

#[tokio::test]
async fn live_catalog_eof_and_withdrawal_keep_one_recovery_in_either_order() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        for withdraw_first in [false, true] {
            let mut watch = Watch::new();
            let route = watch
                .origin
                .route(PATH, net::origin::RouteOptions::hidden())?;
            let mut broadcast = route.broadcast().clone();
            let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
            let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
            let generation = watch.start(&route).await?;
            publish_frames(&mut video, 160).await?;
            watch
                .until(|e| matches!(e, PlaybackEvent::Started { .. }))
                .await;
            assert_eq!(watch.snapshot.media.phase(), MediaPhase::Watching);
            assert_eq!(watch.frames.borrow().as_ref().unwrap().display_width, 160);
            let remote = watch.directory.broadcast(PATH).unwrap();
            let mut observer = Consumer::<()>::new(&remote, CatalogFormat::Hang).await?;
            assert!(observer.next().await?.is_some());

            if withdraw_first {
                broadcast.close();
                watch.announcement(ScreenAvailability::Withdrawn).await;
                assert!(watch.frames.borrow().is_none());
            }
            let _video = video.finish().await?;
            catalog.finish()?;
            while observer.next().await?.is_some() {}
            if !withdraw_first {
                watch
                    .until(|e| matches!(e, PlaybackEvent::Ended { .. }))
                    .await;
                broadcast.close();
                watch.announcement(ScreenAvailability::Withdrawn).await;
            }
            let reason = if withdraw_first {
                WatchEnd::Withdrawn
            } else {
                WatchEnd::CatalogEnded
            };
            assert_eq!(watch.snapshot.media.phase(), MediaPhase::WatchEnded(reason));
            assert!(watch.snapshot.media_error.is_none() && watch.frames.borrow().is_none());
            assert_eq!(watch.snapshot.media_owner, Some(MediaOwner::Watch));
            assert_eq!(watch.snapshot.media.generation(), generation);
            assert!(watch.snapshot.begin_watch("fixture", PATH).is_none());
            stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
            assert!(!watch.snapshot.can_watch("fixture", PATH));
            assert_eq!(watch.snapshot.media.phase(), MediaPhase::Idle);

            let _next = watch.origin.route(PATH, Default::default())?;
            watch.announcement(ScreenAvailability::Available).await;
            assert!(watch.snapshot.media_owner.is_none());
            assert!(watch.snapshot.can_watch("fixture", PATH));
            let fresh = watch.snapshot.begin_watch("fixture", PATH).unwrap();
            apply_playback_event(
                &mut watch.snapshot,
                &watch.frames,
                PlaybackEvent::Ended {
                    generation: generation.value(),
                    result: Ok(()),
                },
            );
            assert_ne!(fresh, generation);
            assert_eq!(watch.snapshot.media.phase(), MediaPhase::PreparingWatch);
            watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn rejected_only_track_recovers_in_the_same_watch_generation() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch.origin.route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "screen", 160).await?;
        let valid = catalog.snapshot().video.renditions["screen"].clone();
        let incomplete = incomplete_h264()?;
        catalog.mutate(|c| { c.video.renditions.insert("screen".into(), incomplete); }, None)?;
        let generation = watch.start_relay(&broadcast);
        // Audio state gives each update a deterministic acknowledgement on the real owner.
        watch.until(|e| matches!(e, PlaybackEvent::Audio { snapshot, .. } if snapshot.phase == playback::AudioPhase::NoAudio)).await;
        catalog.mutate(|c| {
            c.video.renditions.get_mut("screen").unwrap().bitrate = Some(1_000_000);
            c.audio.renditions.insert("pcm".into(), hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Pcm, 48_000, 2));
        }, None)?;
        watch.until(|e| matches!(e, PlaybackEvent::Audio { snapshot, .. } if snapshot.phase == playback::AudioPhase::Failed)).await;
        assert!(watch.frames.borrow().is_none());
        catalog.mutate(|c| { c.video.renditions.insert("screen".into(), valid); }, None)?;
        publish_frames(&mut video, 160).await?;
        watch.until(|e| matches!(e, PlaybackEvent::Started { .. })).await;
        let frame = watch.frames.borrow().clone().unwrap();
        assert_eq!(frame.identity.view_generation, generation.value());
        assert_eq!(frame.identity.decoder_generation, 2);
        assert_eq!((frame.display_width, frame.display_height), (160, 96));
        let _video = video.finish().await?;
        watch.until(|e| matches!(e, PlaybackEvent::VideoCleared { .. })).await;
        // Changing the advertised dimensions must not bring a finished track back.
        catalog.mutate(|c| { c.video.renditions.get_mut("screen").unwrap().coded_width = Some(192); }, None)?;
        let mut other = video_track(&broadcast, &catalog, "z-other", 192).await?;
        publish_frames(&mut other, 192).await?;
        watch.until(|e| matches!(e, PlaybackEvent::VideoChanged { width: 192, .. })).await;
        assert_eq!(watch.frames.borrow().as_ref().unwrap().identity.decoder_generation, 3);
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    }).await?
}

#[tokio::test]
async fn relay_removing_incomplete_track_reports_remaining_unsupported_offer() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut playing = video_track(&broadcast, &catalog, "playing", 160).await?;
        watch.start_relay(&broadcast);
        publish_frames(&mut playing, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        let pending = incomplete_h264()?;
        // An unrecognized codec is a definitively unsupported offer on every CI host.
        let unsupported = hang::catalog::VideoConfig::new("fixture-codec".to_owned());
        catalog.mutate(
            |c| {
                c.video.renditions.remove("playing");
                c.video.renditions.insert("pending".into(), pending);
                c.video.renditions.insert("unsupported".into(), unsupported);
            },
            None,
        )?;
        watch
            .until(|e| matches!(e, PlaybackEvent::VideoCleared { .. }))
            .await;
        catalog.mutate(
            |c| {
                c.video.renditions.remove("pending");
            },
            None,
        )?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Ended { .. }))
            .await;
        assert!(
            watch
                .snapshot
                .media_error
                .as_deref()
                .unwrap()
                .contains("fixture-codec")
        );
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn relay_video_eof_selects_the_alternative_without_a_new_catalog_update() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut first = video_track(&broadcast, &catalog, "first", 160).await?;
        let mut other = video_track(&broadcast, &catalog, "other", 192).await?;
        let mut disabled = video_config(128)?.probe().await?;
        disabled.enabled = false;
        catalog.mutate(
            |catalog| {
                catalog
                    .video
                    .renditions
                    .insert("middle-disabled".into(), disabled);
            },
            None,
        )?;
        let generation = watch.start_relay(&broadcast);
        publish_frames(&mut first, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        let _first = first.finish().await?;
        let announced = catalog.snapshot();
        assert!(announced.video.renditions.contains_key("first"));
        assert!(announced.video.renditions.contains_key("other"));
        publish_frames(&mut other, 192).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::VideoChanged { width: 192, .. }))
            .await;
        assert_eq!(watch.snapshot.media.phase(), MediaPhase::Watching);
        let replacement = watch.frames.borrow().as_ref().unwrap().identity;
        assert_eq!(replacement.view_generation, generation.value());
        assert!(replacement.decoder_generation > 1);
        let _other = other.finish().await?;
        catalog.finish()?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Ended { .. }))
            .await;
        assert_eq!(
            watch.snapshot.media.phase(),
            MediaPhase::WatchEnded(WatchEnd::CatalogEnded)
        );
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn relay_can_replace_an_empty_track_before_and_after_playback_starts() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let empty = video_track(&broadcast, &catalog, "empty", 128).await?;
        let generation = watch.start_relay(&broadcast);
        let mut demand = empty.demand();
        while !demand.wanted_changed().await? {}

        // Keep both empty producers alive. Only the catalog can unblock these joins.
        let mut first = video_track(&broadcast, &catalog, "first", 160).await?;
        catalog.mutate(
            |c| {
                c.video.renditions.remove("empty");
            },
            None,
        )?;
        publish_frames(&mut first, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        let first_id = watch.frames.borrow().as_ref().unwrap().identity;

        let pending = video_track(&broadcast, &catalog, "pending", 128).await?;
        catalog.mutate(
            |c| {
                c.video.renditions.remove("first");
            },
            None,
        )?;
        let mut demand = pending.demand();
        while !demand.wanted_changed().await? {}
        let mut next = video_track(&broadcast, &catalog, "next", 192).await?;
        catalog.mutate(
            |c| {
                c.video.renditions.remove("pending");
            },
            None,
        )?;
        publish_frames(&mut next, 192).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::VideoChanged { width: 192, .. }))
            .await;
        let replacement = watch.frames.borrow().as_ref().unwrap().identity;
        assert_eq!(replacement.view_generation, generation.value());
        assert!(replacement.decoder_generation > first_id.decoder_generation);
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn catalog_eof_before_playable_video_and_observed_presentation_error_stay_failed()
-> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        for start_video in [false, true] {
            let mut watch = Watch::new();
            let route = watch
                .origin
                .route(PATH, net::origin::RouteOptions::hidden())?;
            let mut broadcast = route.broadcast().clone();
            let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
            let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
            watch.start(&route).await?;
            if start_video {
                publish_frames(&mut video, 160).await?;
                watch
                    .until(|e| matches!(e, PlaybackEvent::Started { .. }))
                    .await;
                watch
                    .frames
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .presentation_error
                    .as_ref()
                    .unwrap()
                    .send_replace(Some("injected render failure".into()));
            } else {
                let mut demand = video.demand();
                while !demand.wanted_changed().await? {}
            }
            let _video = video.finish().await?;
            catalog.finish()?;
            watch
                .until(|e| matches!(e, PlaybackEvent::Ended { .. }))
                .await;
            broadcast.close();
            watch.announcement(ScreenAvailability::Withdrawn).await;
            assert_eq!(watch.snapshot.media.phase(), MediaPhase::Failed);
            let error = watch.snapshot.media_error.as_deref().unwrap();
            assert!(
                error.contains(if start_video {
                    "injected render failure"
                } else {
                    "before the first playable video frame"
                }),
                "{error}"
            );
            assert_eq!(watch.snapshot.media_owner, Some(MediaOwner::Watch));
            assert!(watch.frames.borrow().is_none());
            watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        }
        Ok(())
    })
    .await?
}

#[tokio::test(flavor = "current_thread")]
async fn withdrawal_preserves_a_presentation_error_already_sent_by_the_ui() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
        let generation = watch.start(&route).await?;
        publish_frames(&mut video, 160).await?;
        watch
            .until(|event| matches!(event, PlaybackEvent::Started { .. }))
            .await;

        // On this single-threaded executor, the playback task cannot resume between
        // the renderer reporting its error and the runtime requesting withdrawal.
        let frame = watch.frames.borrow().clone().unwrap();
        frame
            .presentation_error
            .as_ref()
            .unwrap()
            .send_replace(Some("fixture render error".into()));
        broadcast.close();
        end_withdrawn_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;

        assert_eq!(watch.snapshot.media.phase(), MediaPhase::Failed);
        assert_eq!(
            watch.snapshot.media_error.as_deref(),
            Some("video presentation failed: fixture render error")
        );
        assert_eq!(watch.snapshot.media_owner, Some(MediaOwner::Watch));
        assert_eq!(watch.snapshot.media.generation(), generation);
        assert!(watch.frames.borrow().is_none());
        watch.announcement(ScreenAvailability::Withdrawn).await;
        assert_eq!(watch.snapshot.media.phase(), MediaPhase::Failed);
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn withdrawal_preserves_a_track_error_already_found_by_the_playback_task()
-> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "screen", 160).await?;
        watch.start(&route).await?;
        publish_frames(&mut video, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        drop(video);
        let terminal = loop {
            let event = watch.inbox.recv().await.unwrap();
            if let PlaybackEvent::Ended { result, .. } = event {
                break result.unwrap_err();
            }
            apply_playback_event(&mut watch.snapshot, &watch.frames, event);
        };
        // The runtime selects the withdrawal before applying the already-produced error.
        broadcast.close();
        watch.announcement(ScreenAvailability::Withdrawn).await;
        assert_eq!(watch.snapshot.media.phase(), MediaPhase::Failed);
        assert_eq!(
            watch.snapshot.media_error.as_deref(),
            Some(terminal.as_str())
        );
        assert!(watch.frames.borrow().is_none());
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        assert!(watch.snapshot.media_owner.is_none());
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn unfinished_video_drop_withdraws_rendition_and_preserves_its_read_error()
-> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
        watch.start(&route).await?;
        publish_frames(&mut video, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        drop(video);
        assert!(catalog.snapshot().video.renditions.is_empty());
        watch
            .until(|e| matches!(e, PlaybackEvent::Ended { .. }))
            .await;
        assert_eq!(watch.snapshot.media.phase(), MediaPhase::Failed);
        assert!(watch.snapshot.media_error.is_some());
        assert!(watch.frames.borrow().is_none());
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn nearby_follows_a_resized_h264_track_before_and_after_first_frame() -> anyhow::Result<()> {
    use moq_video::encode::{Encoder, Publisher};

    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let route = watch
            .origin
            .route(PATH, net::origin::RouteOptions::hidden())?;
        let mut broadcast = route.broadcast().clone();
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let config = video_config(160)?;
        let mut publisher = Publisher::new(
            broadcast
                .create_track("video", catalog.track_info(hang::catalog::PRIORITY.video))
                .unwrap(),
            catalog.reserve().with_interval(config.effective_join()),
            config.probe().await?,
        )?;
        let generation = watch.start(&route).await?;
        let mut previous = None;
        for (i, (width, height)) in [(640, 360), (320, 240)].into_iter().enumerate() {
            let mut demand = publisher.demand();
            while !demand.wanted() {
                demand.wanted_changed().await?;
            }
            let mut config =
                moq_video::encode::Config::new(width, height, moq_video::FrameRate::new(30, 1)?);
            config.backend = moq_video::encode::Backend::Software;
            let mut encoder = Encoder::new(&config)?;
            encoder.cut()?;
            let size = moq_video::Size::new(width, height);
            let pixels = [36_u8, 120, 210, 255].repeat(size.pixels() as usize);
            for n in 0..6 {
                let frame = moq_video::Frame::new(
                    net::Timestamp::from_micros((i as u64 * 6 + n) * 33_333)?,
                    moq_video::Surface::rgba(&pixels, size)?,
                );
                encoder.encode(&frame)?;
                while let Some(unit) = encoder.receive()? {
                    publisher.publish(&unit)?;
                }
                if n == 0 {
                    let mut successor = publisher.demand();
                    assert_ne!(demand.name(), successor.name());
                    while !successor.wanted() {
                        successor.wanted_changed().await?;
                    }
                    encoder.cut()?;
                }
            }
            // The first picture emits both VideoChanged and Started. Consume Started
            // before resizing so it cannot satisfy the next generation's wait.
            watch
                .until(|event| match event {
                    PlaybackEvent::Started {
                        width: w,
                        height: h,
                        ..
                    } if i == 0 => (*w, *h) == (width, height),
                    PlaybackEvent::VideoChanged {
                        width: w,
                        height: h,
                        ..
                    } if i > 0 => (*w, *h) == (width, height),
                    _ => false,
                })
                .await;
            let frame = watch.frames.borrow().clone().unwrap();
            assert_eq!(frame.display_width, width);
            assert_eq!(frame.identity.view_generation, generation.value());
            if let Some(old) = previous {
                assert!(frame.identity.decoder_generation > old);
            }
            previous = Some(frame.identity.decoder_generation);
        }
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn audio_changes_retune_the_same_live_video_subscription() -> anyhow::Result<()> {
    use moq_video::encode::{Encoder, Publisher};

    async fn expect_budget(video: &mut net::track::Producer, max_ms: u64) -> anyhow::Result<()> {
        let subscription = video.subscription_changed().await?.expect("video stopped");
        assert_eq!(subscription.ranges.len(), 1);
        assert_eq!(
            subscription.ranges[0].start,
            net::track::Start::Live {
                min: Some(Duration::ZERO),
                max: Some(Duration::from_millis(max_ms)),
            }
        );
        Ok(())
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        let mut watch = Watch::new();
        let mut broadcast = net::broadcast::Info::new().produce();
        let mut catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default())?;
        let config = video_config(160)?;
        let mut video = broadcast
            .create_track("video", catalog.track_info(hang::catalog::PRIORITY.video))
            .unwrap();
        let mut publisher =
            Publisher::new(video.clone(), catalog.reserve(), config.probe().await?)?;
        let _audio = broadcast
            .create_track("audio", catalog.track_info(hang::catalog::PRIORITY.audio))
            .unwrap();

        watch.start_relay(&broadcast);
        expect_budget(&mut video, 33).await?;
        let mut encoder = Encoder::new(&config)?;
        let surface = moq_video::Surface::rgba(&vec![128; 160 * 96 * 4], config.size())?;
        encoder.encode(&moq_video::Frame::new(
            net::Timestamp::from_micros(0)?,
            surface,
        ))?;
        encoder.flush()?;
        while let Some(unit) = encoder.receive()? {
            publisher.publish(&unit)?;
        }
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        let identity = watch.frames.borrow().as_ref().unwrap().identity;

        for (enabled, budget) in [(true, 80), (false, 33)] {
            let mut opus =
                hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
            opus.enabled = enabled;
            catalog.mutate(
                |entry| {
                    entry.audio.renditions.insert("audio".into(), opus);
                },
                None,
            )?;
            expect_budget(&mut video, budget).await?;
            assert_eq!(watch.frames.borrow().as_ref().unwrap().identity, identity);
        }

        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        assert!(video.subscription().is_none());
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    })
    .await?
}

#[tokio::test]
#[ignore = "requires a macOS audio output device"]
async fn muted_playback_measures_both_payloads_without_ui_frame_delivery() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let stats = moqcast_playback_stats::PlaybackStats::default();
        let mut watch = Watch::new();
        watch.player = playback::Owner::with_stats(stats.clone());
        let mut broadcast = net::broadcast::Info::new().produce();
        let clock = moq_mux::Clock::new();
        let catalog = moq_mux::catalog::Producer::new(
            &mut broadcast,
            moq_mux::catalog::Config::default().with_clock(clock.clone()),
        )?;
        let mut audio = moq_audio::encode::Producer::new(
            &broadcast, catalog.clone(), Default::default(), &Default::default(),
        )?;
        let mut video = video_track(&broadcast, &catalog, "screen", 160).await?;
        let generation = watch.start_relay(&broadcast).value();
        assert!(watch.player.set_volume(generation, 0));
        stats.set_sampling(generation, true);
        let mut ticks = tokio::time::interval(Duration::from_nanos(1_000_000_000 / 30));
        let size = moq_video::Size::new(160, 96);
        let mut pixels = vec![0; size.pixels() as usize * 4];
        let mut silence = moq_audio::Frame::new(clock.now(), vec![0; 1600 * 2 * 4].into());
        let mut index = 0_u64;
        loop {
            tokio::select! {
                event = watch.inbox.recv() => {
                    let event = event.expect("reader exited before sampling");
                    if let PlaybackEvent::Ended { result, .. } = &event {
                        anyhow::bail!("playback ended unexpectedly: {result:?}");
                    }
                    apply_playback_event(&mut watch.snapshot, &watch.frames, event);
                }
                _ = ticks.tick() => {
                    let now = clock.now();
                    silence.timestamp = now;
                    audio.write(&silence)?;
                    pixels.fill(index as u8);
                    video.write(moq_video::Frame::new(now, moq_video::Surface::rgba(&pixels, size)?)).await?;
                    index += 1;
                    if index.is_multiple_of(10) {
                        let snapshot = stats.snapshot(generation).unwrap();
                        if let Some(s) = snapshot.samples.last()
                            && s.video_mbps.is_some_and(|rate| rate > 0.0)
                            && s.audio_mbps.is_some_and(|rate| rate > 0.0)
                        {
                            eprintln!("muted playback: {s:?}");
                            assert!(s.decoded_fps.is_some_and(|fps| fps > 0.0));
                            assert_eq!(s.ui_fps, Some(0.0));
                            break;
                        }
                    }
                }
            }
        }
        stop_watch(&mut watch.snapshot, &mut watch.player, &watch.frames).await;
        assert!(stats.snapshot(generation).is_none());
        watch.directory.stop().await.map_err(anyhow::Error::msg)?;
        Ok(())
    }).await?
}
