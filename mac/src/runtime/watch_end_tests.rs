use super::*;
use moq_mux::catalog::{CatalogFormat, Consumer, Stream};
use moq_tokio::moq_net as net;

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

    async fn start(
        &mut self,
        broadcast: &mut net::broadcast::Producer,
    ) -> anyhow::Result<Generation> {
        broadcast.announce(Default::default())?;
        self.announcement(ScreenAvailability::Available).await;
        assert!(self.snapshot.can_watch("fixture", PATH));
        let generation = self.snapshot.begin_watch("fixture", PATH).unwrap();
        self.player.start(
            generation.value(),
            playback::WatchBroadcast {
                source: WatchSource::Nearby,
                path: PATH.into(),
                consumer: self.directory.broadcast(PATH).unwrap(),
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
                source: WatchSource::Relay,
                path: PATH.into(),
                consumer: broadcast.consume(),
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
    let config = video_config(width)?;
    Ok(moq_video::encode::Producer::with_track(
        broadcast.create_track(name, catalog.track_info(hang::catalog::PRIORITY.video))?,
        catalog.clone(),
        config.probe().await?,
    )?)
}

fn video_config(width: u32) -> anyhow::Result<moq_video::encode::Config> {
    let mut config = moq_video::encode::Config::new(width, 96, moq_video::Rate::new(30, 1)?);
    config.kind = moq_video::encode::Kind::Software;
    Ok(config)
}

async fn publish_frames(track: &mut moq_video::encode::Producer, width: u32) -> anyhow::Result<()> {
    track.demand().used().await?;
    let size = moq_video::Size::new(width, 96);
    let pixels = [36_u8, 120, 210, 255].repeat(size.pixels() as usize);
    let mut encoder = moq_video::encode::Encoder::new(&video_config(width)?)?;
    for index in 0..6 {
        let frame = moq_video::Frame::new(
            moq_video::Surface::rgba(&pixels, size)?,
            net::Timestamp::from_micros(index * 33_333)?,
        );
        track.publish(&encoder.encode(&frame)?)?;
    }
    track.publish(&encoder.finish()?)?;
    Ok(())
}

#[tokio::test]
async fn live_catalog_eof_and_withdrawal_keep_one_recovery_in_either_order() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), async {
        for withdraw_first in [false, true] {
            let mut watch = Watch::new();
            let mut broadcast = watch.origin.create_broadcast(PATH)?;
            let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
            let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
            let generation = watch.start(&mut broadcast).await?;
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
            video.finish()?;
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

            let next = watch.origin.create_broadcast(PATH)?;
            next.announce(Default::default())?;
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
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "screen", 160).await?;
        let valid = catalog.snapshot().video.renditions["screen"].clone();
        let incomplete = hang::catalog::VideoConfig::new("hvc1.1.6.L30.B0".parse::<hang::catalog::VideoCodec>()?);
        catalog.mutate(|c| { c.video.renditions.insert("screen".into(), incomplete); })?;
        let generation = watch.start_relay(&broadcast);
        // Audio state gives each update a deterministic acknowledgement on the real owner.
        watch.until(|e| matches!(e, PlaybackEvent::Audio { snapshot, .. } if snapshot.phase == playback::AudioPhase::NoAudio)).await;
        catalog.mutate(|c| {
            c.video.renditions.get_mut("screen").unwrap().bitrate = Some(1_000_000);
            c.audio.renditions.insert("pcm".into(), hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Pcm, 48_000, 2));
        })?;
        watch.until(|e| matches!(e, PlaybackEvent::Audio { snapshot, .. } if snapshot.phase == playback::AudioPhase::Failed)).await;
        assert!(watch.frames.borrow().is_none());
        catalog.mutate(|c| { c.video.renditions.insert("screen".into(), valid); })?;
        publish_frames(&mut video, 160).await?;
        watch.until(|e| matches!(e, PlaybackEvent::Started { .. })).await;
        let frame = watch.frames.borrow().clone().unwrap();
        assert_eq!(frame.identity.view_generation, generation.value());
        assert_eq!(frame.identity.decoder_generation, 2);
        assert_eq!((frame.display_width, frame.display_height), (160, 96));
        video.finish()?;
        watch.until(|e| matches!(e, PlaybackEvent::VideoCleared { .. })).await;
        // Changing the advertised dimensions must not bring a finished track back.
        catalog.mutate(|c| { c.video.renditions.get_mut("screen").unwrap().coded_width = Some(192); })?;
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
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut playing = video_track(&broadcast, &catalog, "playing", 160).await?;
        watch.start_relay(&broadcast);
        publish_frames(&mut playing, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        let pending = hang::catalog::VideoConfig::new(
            "hvc1.1.6.L30.B0".parse::<hang::catalog::VideoCodec>()?,
        );
        // An unrecognized codec is a definitively unsupported offer on every CI host.
        let unsupported = hang::catalog::VideoConfig::new("fixture-codec".to_owned());
        catalog.mutate(|c| {
            c.video.renditions.remove("playing");
            c.video.renditions.insert("pending".into(), pending);
            c.video.renditions.insert("unsupported".into(), unsupported);
        })?;
        watch
            .until(|e| matches!(e, PlaybackEvent::VideoCleared { .. }))
            .await;
        catalog.mutate(|c| {
            c.video.renditions.remove("pending");
        })?;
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
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut first = video_track(&broadcast, &catalog, "first", 160).await?;
        let mut other = video_track(&broadcast, &catalog, "other", 192).await?;
        let mut disabled = video_config(128)?.probe().await?;
        disabled.enabled = false;
        catalog.mutate(|catalog| {
            catalog
                .video
                .renditions
                .insert("middle-disabled".into(), disabled);
        })?;
        let generation = watch.start_relay(&broadcast);
        publish_frames(&mut first, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        first.finish()?;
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
        other.finish()?;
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
async fn catalog_eof_before_playable_video_and_observed_presentation_error_stay_failed()
-> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        for start_video in [false, true] {
            let mut watch = Watch::new();
            let mut broadcast = watch.origin.create_broadcast(PATH)?;
            let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
            let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
            watch.start(&mut broadcast).await?;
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
                video.demand().used().await?;
            }
            video.finish()?;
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
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
        let generation = watch.start(&mut broadcast).await?;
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
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let track =
            broadcast.create_track("screen", catalog.track_info(hang::catalog::PRIORITY.video))?;
        let mut video = moq_video::encode::Producer::with_track(
            track.clone(),
            catalog.clone(),
            video_config(160)?.probe().await?,
        )?;
        watch.start(&mut broadcast).await?;
        publish_frames(&mut video, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        track.abort(net::Error::Dropped)?;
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
async fn sdk_video_abort_withdraws_rendition_and_preserves_its_read_error() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut watch = Watch::new();
        let mut broadcast = watch.origin.create_broadcast(PATH)?;
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        let mut video = video_track(&broadcast, &catalog, "video", 160).await?;
        watch.start(&mut broadcast).await?;
        publish_frames(&mut video, 160).await?;
        watch
            .until(|e| matches!(e, PlaybackEvent::Started { .. }))
            .await;
        video.abort(net::Error::Dropped);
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
