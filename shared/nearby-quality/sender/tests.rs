use super::*;
use hang::catalog::{AudioCodec, AudioConfig, VideoConfig};
use moq_net::broadcast;
use moq_video::{I420, Surface, decode};
use std::time::Duration;
use tokio::sync::mpsc;

const SOURCE: Size = Size {
    width: 2560,
    height: 1440,
};
pub(super) const MAIN: Size = Size {
    width: 1920,
    height: 1080,
};
const LOW: Size = Size {
    width: 1280,
    height: 720,
};

#[test]
fn unconfirmed_low_latency_requires_a_known_output_check() {
    assert!(OutputOrder::new("other", None).is_err());
    assert!(OutputOrder::new("mediafoundation", Some(encode::Preset::Balanced)).is_err());
    assert_eq!(
        OutputOrder::new("mediafoundation", None).is_ok(),
        cfg!(target_os = "windows")
    );
}

#[cfg(target_os = "windows")]
#[tokio::test]
#[ignore = "requires two simultaneous Media Foundation H.264 hardware encoders"]
async fn media_foundation_dual_quality_output() {
    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let screen = route.broadcast().consume();
    let (mut source, frames, mut opened) = synthetic(MAIN);
    let (control, mut access) = Control::new(&origin);
    let (stop, cancelled) = watch::channel(false);
    let video = Video {
        route: &route,
        catalog: &catalog,
        limit: (1920, 1080),
        main_backend: encode::Backend::Hardware,
        lower_backend: encode::Backend::Hardware,
    };
    let viewer = async {
        let (_, mut low) = subscribe(&mut access, &screen).await;
        let name = access.current.borrow().as_ref().unwrap().main.clone();
        let mut primary = decoder(&catalog.snapshot().video.renditions[&name], MAIN);
        assert_eq!(opened.recv().await, Some(true));
        assert_eq!(opened.recv().await, Some(false));
        assert_eq!(opened.recv().await, Some(true));

        let mut high = screen.track(&name).unwrap().subscribe(None).await.unwrap();
        // Keep feeding a pipelined MFT, but allow for cold hardware startup.
        // Queue overflow is tested separately. Source PTS still model 30 fps.
        let feed = async {
            for i in 0..30 {
                frames
                    .send(picture(MAIN, 8_000 + i * 33_333, 96))
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            panic!("hardware streams did not deliver three pictures");
        };
        let read = async {
            let mut secondary = lower_decoder(&mut access).await;
            let mut original = high.recv_group().await.unwrap().unwrap();
            let mut smaller = low.recv_group().await.unwrap().unwrap();
            let mut previous = None;
            for i in 0..3 {
                let main = decoded(&mut original, &mut primary, MAIN, i == 0, 96).await;
                let lower = decoded(&mut smaller, &mut secondary, LOW, i == 0, 96).await;
                assert_eq!(main, lower);
                assert!(previous.is_none_or(|pts| main > pts));
                previous = Some(main);
                eprintln!("Media Foundation H.264 1080p and 720p decoded at {main} us");
            }
        };
        tokio::select! { () = feed => unreachable!(), () = read => {} }
        stop.send(true).unwrap();
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(video.run(&mut source, control, cancelled), viewer)
    })
    .await
    .expect("Media Foundation dual output stalled")
    .unwrap();
    assert!(!source.active);
}

#[test]
fn cleanup_classifies_a_late_source_fault_without_masking_the_primary_error() {
    let cleanup = || Err("stream failed".to_owned());
    let fault = released(Ok(Some(())), cleanup()).unwrap_err();
    assert!(matches!(
        fault.downcast_ref::<moq_video::Error>(),
        Some(moq_video::Error::SourceUnavailable(message)) if message == "stream failed"
    ));

    let stopped = released(Ok(None::<()>), cleanup()).unwrap_err();
    assert!(stopped.downcast_ref::<moq_video::Error>().is_none());
    assert_eq!(stopped.to_string(), "stream failed");

    let busy = moq_video::Error::EncoderBusy("in use".into());
    let primary = released::<()>(Err(busy.into()), cleanup()).unwrap_err();
    assert!(matches!(
        primary.downcast_ref::<moq_video::Error>(),
        Some(moq_video::Error::EncoderBusy(_))
    ));
    assert!(primary.to_string().contains("stream failed"));
}

fn publication(origin: &origin::Producer) -> (origin::Route, catalog::Producer) {
    let route = origin
        .route("moqcast.screen/test", origin::RouteOptions::hidden())
        .unwrap();
    let mut broadcast = route.broadcast().clone();
    let catalog = catalog::Producer::new(
        &mut broadcast,
        catalog::Config::default().with_clock(moq_mux::Clock::new()),
    )
    .unwrap();
    (route, catalog)
}

fn picture(size: Size, micros: u64, luma: u8) -> Frame {
    let mut pixels = vec![128; I420::len(size).unwrap()];
    pixels[..size.pixels() as usize].fill(luma);
    Frame::new(
        Timestamp::from_micros(micros).unwrap(),
        Surface::I420(I420::new(size, pixels).unwrap()),
    )
}

/// Advance the driver through ready events, stopping at its next real wait.
pub(super) async fn poll_pending<F: Future>(mut job: std::pin::Pin<&mut F>) {
    tokio::select! {
        biased;
        _ = &mut job => panic!("driver finished before its owner"),
        _ = std::future::ready(()) => {}
    }
}

/// No capture device. A blocked read models a screen with no damage or repeats.
struct Synthetic {
    frames: mpsc::Receiver<Frame>,
    events: mpsc::UnboundedSender<bool>,
    format: Format,
    active: bool,
}

fn synthetic(
    size: Size,
) -> (
    Synthetic,
    mpsc::Sender<Frame>,
    mpsc::UnboundedReceiver<bool>,
) {
    let (frames, input) = mpsc::channel(1);
    let (events, opened) = mpsc::unbounded_channel();
    let source = Synthetic {
        frames: input,
        events,
        format: Format::new(size, None),
        active: false,
    };
    (source, frames, opened)
}

impl Source for Synthetic {
    async fn open(&mut self) -> Result<Format> {
        assert!(!self.active, "opened a second source");
        self.active = true;
        self.events.send(true).unwrap();
        Ok(self.format)
    }

    async fn read(&mut self) -> Result<Option<Frame>> {
        assert!(self.active);
        let frame = self.frames.recv().await.unwrap();
        self.format = Format::new(frame.size(), frame.surface.color());
        Ok(Some(frame))
    }

    async fn release(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.active) {
            self.events.send(false).unwrap();
        }
        Ok(())
    }
}

fn decoder(video: &VideoConfig, size: Size) -> decode::Decoder {
    assert!(matches!(video.codec, hang::catalog::VideoCodec::H264(_)));
    assert_eq!(video.coded_width, Some(size.width));
    assert_eq!(video.coded_height, Some(size.height));
    assert_eq!(video.reorder, Some(0));
    assert_eq!(video.framerate, Some(30.0));
    let mut config = decode::Config::new();
    config.backend = decode::Backend::Software;
    decode::Decoder::new(video, &config).unwrap()
}

async fn decoded(
    group: &mut moq_net::group::Consumer,
    decoder: &mut decode::Decoder,
    size: Size,
    first: bool,
    luma: u8,
) -> u128 {
    let frame = group.read_frame().await.unwrap().unwrap();
    let packet = hang::container::Frame::decode(frame.payload).unwrap();
    assert_eq!(packet.timestamp, frame.timestamp);
    decoder
        .decode(&packet.payload, packet.timestamp, first)
        .unwrap();
    let picture = decoder.receive().unwrap().expect("a decodable picture");
    assert_eq!(picture.size(), size);
    assert_eq!(picture.timestamp, packet.timestamp);
    let y = picture.surface.into_i420().unwrap().data()[0];
    assert!(y.abs_diff(luma) <= 4, "wrong source picture: {y} vs {luma}");
    picture.timestamp.as_micros().unwrap()
}

async fn subscribe(
    access: &mut Access,
    screen: &broadcast::Consumer,
) -> (String, track::Subscriber) {
    let current = access
        .current
        .wait_for(Option::is_some)
        .await
        .unwrap()
        .clone()
        .unwrap();
    assert!(current.track.is_none());
    assert_eq!(current.size, (1280, 720));
    access
        .confirmed
        .send(Some((current.share, current.offer.clone())))
        .unwrap();
    let lower = access
        .current
        .wait_for(|c| c.as_ref().is_some_and(|c| c.track.is_some()))
        .await
        .unwrap()
        .as_ref()
        .unwrap()
        .track
        .clone()
        .unwrap();
    assert!(!lower.broadcast.is_clone(screen));
    let name = lower.name;
    let subscriber = lower
        .broadcast
        .track(&name)
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    assert!(access.set_readers(Some(current.offer)));
    (name, subscriber)
}

async fn lower_decoder(access: &mut Access) -> decode::Decoder {
    let candidate = access
        .current
        .wait_for(|c| c.as_ref().is_some_and(|c| c.config.is_some()))
        .await
        .unwrap();
    decoder(candidate.as_ref().unwrap().config.as_ref().unwrap(), LOW)
}

#[tokio::test]
async fn metadata_cannot_keep_the_lower_encoder_after_payload_readers_leave() {
    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let screen = route.broadcast().consume();
    let (mut control, mut access) = Control::new(&origin);
    let (feed, mut input) = watch::channel(None);
    let mut workers = Workers::new();
    let mut config = Format::new(MAIN, None).main((1920, 1080)).unwrap();
    config.backend = encode::Backend::Software;
    let mut lower = Lower {
        broadcast: route.broadcast(),
        share: route.identity(),
        main: "original",
        clock: catalog.clock(),
        config,
        feed: &feed,
        workers: &mut workers,
    };
    let viewer = async {
        let (name, payload) = subscribe(&mut access, &screen).await;
        let lower = access
            .current
            .borrow()
            .as_ref()
            .unwrap()
            .track
            .clone()
            .unwrap();
        let headers = lower
            .broadcast
            .meta(&name)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        input.wait_for(Option::is_some).await.unwrap();
        let old = access.current.borrow().as_ref().unwrap().offer.clone();
        assert!(!access.set_readers(Some(old.clone())));
        drop(payload);
        // Both changes reach the owner before the lower driver gets a turn.
        assert!(access.set_readers(None));
        assert!(access.set_readers(Some(old.clone())));
        // Keep the metadata subscription alive, without sending any frames.
        input.wait_for(Option::is_none).await.unwrap();
        let (next, second) = subscribe(&mut access, &screen).await;
        assert_ne!(name, next);
        drop(headers);

        // Even real SDK subscriptions cannot keep a stale or closed signal alive.
        input.wait_for(Option::is_some).await.unwrap();
        assert!(access.set_readers(Some(old)));
        input.wait_for(Option::is_none).await.unwrap();
        let (_, third) = subscribe(&mut access, &screen).await;
        input.wait_for(Option::is_some).await.unwrap();
        drop(access.payload_readers);
        input.wait_for(Option::is_none).await.unwrap();
        assert!(access.current.borrow().is_none());
        drop((second, third));
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(lower.run(&mut control), viewer);
    })
    .await
    .unwrap();
    assert!(workers.is_empty());
}

#[tokio::test]
async fn one_source_drives_two_decodable_outputs_and_releases_without_another_frame() {
    tokio::time::timeout(Duration::from_secs(10), exercise())
        .await
        .unwrap();
}

fn original_audio(
    broadcast: &broadcast::Producer,
    catalog: &catalog::Producer,
) -> moq_mux::container::Producer<moq_mux::container::legacy::Wire, AudioConfig> {
    let sound = broadcast
        .create_track("sound.opus", catalog.track_info(1))
        .unwrap();
    catalog
        .audio(
            sound,
            moq_mux::container::legacy::Wire(moq_mux::container::Kind::Audio),
            AudioConfig::new(AudioCodec::Opus, 48_000, 2),
        )
        .unwrap()
}

fn silence(micros: u64) -> moq_mux::container::Frame {
    moq_mux::container::Frame::new(
        Timestamp::from_micros(micros).unwrap(),
        vec![0xf8, 0xff, 0xfe],
    )
}

async fn exercise() {
    use moq_mux::catalog::Stream;

    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let broadcast = route.broadcast();
    let mut audio = original_audio(broadcast, &catalog);
    let screen = broadcast.consume();
    let mut sound = screen
        .track("sound.opus")
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let (mut source, frames, mut opened) = synthetic(SOURCE);
    let (control, mut access) = Control::new(&origin);
    let (stop, cancelled) = watch::channel(false);
    // Explicit software on both lanes only for this device-free codec test.
    let video = Video {
        route: &route,
        catalog: &catalog,
        limit: (1920, 1080),
        main_backend: encode::Backend::Software,
        lower_backend: encode::Backend::Software,
    };
    let viewer = async {
        let first = access
            .current
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(first.share, route.identity());
        assert_eq!(opened.recv().await, Some(true));
        assert_eq!(opened.recv().await, Some(false));
        assert!(opened.is_empty());
        let root = catalog.snapshot();
        assert_eq!(root.video.renditions.len(), 1);
        let mut primary = decoder(&root.video.renditions[&first.main], MAIN);
        // Silent Opus packets through the same publisher, subscription and
        // group across lower-track activation and retirement.
        audio.write(silence(0).with_keyframe(true)).unwrap();
        let mut audio_group = sound.recv_group().await.unwrap().unwrap();
        let sample = audio_group.read_frame().await.unwrap().unwrap();
        assert_eq!(sample.timestamp, silence(0).timestamp);

        // A lower-only viewer brings the source back. A second low viewer
        // shares the first encoder, and joining the main track keeps it open.
        let (name, mut low) = subscribe(&mut access, &screen).await;
        assert_eq!(opened.recv().await, Some(true));
        let lower = access
            .current
            .borrow()
            .as_ref()
            .unwrap()
            .track
            .clone()
            .unwrap();
        let other = lower
            .broadcast
            .track(&name)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        let mut high = screen
            .track(&first.main)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        frames.send(picture(SOURCE, 8_000, 48)).await.unwrap();
        let mut secondary = lower_decoder(&mut access).await;
        let mut low_group = low.recv_group().await.unwrap().unwrap();
        let mut main_group = high.recv_group().await.unwrap().unwrap();
        let start = decoded(&mut main_group, &mut primary, MAIN, true, 48).await;
        assert_eq!(
            decoded(&mut low_group, &mut secondary, LOW, true, 48).await,
            start
        );
        drop(other);
        frames.send(picture(SOURCE, 54_321, 115)).await.unwrap();
        let second = decoded(&mut main_group, &mut primary, MAIN, false, 115).await;
        assert_eq!(second - start, 46_321);
        assert_eq!(
            decoded(&mut low_group, &mut secondary, LOW, false, 115).await,
            second
        );
        // Read the public Hang catalog from the broadcast as a viewer would,
        // while the optional stream is actively delivering pictures.
        let mut legacy = catalog::Consumer::<()>::new(&screen, catalog::CatalogFormat::Hang)
            .await
            .unwrap();
        let root = legacy.next().await.unwrap().unwrap().value;
        assert_eq!(root.video.renditions.len(), 1);
        assert!(root.video.renditions.contains_key(&first.main));
        assert_eq!(root.audio.renditions.len(), 1);
        assert!(root.audio.renditions.contains_key("sound.opus"));
        assert!(root.include.is_empty());
        assert!(opened.is_empty());

        // Keep an unfinished group and delay the owner's update. Losing the
        // SDK live range alone must still retire the encoder.
        drop(low);
        access
            .current
            .wait_for(|c| c.as_ref().is_some_and(|c| c.offer != first.offer))
            .await
            .unwrap();
        assert!(access.set_readers(None));
        drop(low_group);
        assert!(opened.is_empty());
        frames.send(picture(SOURCE, 91_025, 172)).await.unwrap();
        let third = decoded(&mut main_group, &mut primary, MAIN, false, 172).await;
        assert_eq!(third - second, 36_704);
        audio.write(silence(20_000)).unwrap();
        let sample = audio_group.read_frame().await.unwrap().unwrap();
        let sample = hang::container::Frame::decode(sample.payload).unwrap();
        assert_eq!(sample.timestamp, silence(20_000).timestamp);
        assert_eq!(sample.payload, silence(20_000).payload);
        drop((main_group, high));
        assert_eq!(opened.recv().await, Some(false));

        let (new_name, mut reentry) = subscribe(&mut access, &screen).await;
        assert_ne!(new_name, name);
        assert_eq!(opened.recv().await, Some(true));
        frames.send(picture(SOURCE, 10, 89)).await.unwrap();
        let mut fresh = lower_decoder(&mut access).await;
        let mut group = reentry.recv_group().await.unwrap().unwrap();
        assert!(decoded(&mut group, &mut fresh, LOW, true, 89).await > third);
        let approved = access.confirmed.borrow().clone();
        access.confirmed.send(None).unwrap();
        access.confirmed.send(approved).unwrap();
        assert_eq!(opened.recv().await, Some(false));
        assert!(
            catalog
                .snapshot()
                .video
                .renditions
                .contains_key(&first.main)
        );

        // An old approval cannot start this offer. Dropping the observer must
        // also retire an active input, even while the approval sender lives.
        let (last_name, _live) = subscribe(&mut access, &screen).await;
        assert_ne!(last_name, new_name);
        assert_eq!(opened.recv().await, Some(true));
        drop(access.current);
        assert_eq!(opened.recv().await, Some(false));

        // Neither lower-only capture published another main picture. Reopening
        // must still see one break after the last main frame, then a fresh key.
        let mut resumed = screen
            .track(&first.main)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        assert_eq!(opened.recv().await, Some(true));
        let mut marker_group = resumed.recv_group().await.unwrap().unwrap();
        let sample = marker_group.read_frame().await.unwrap().unwrap();
        let marker = hang::container::Frame::decode(sample.payload).unwrap();
        assert!(marker.payload.is_empty());
        assert_eq!(marker.timestamp.as_micros().unwrap(), third + 1);

        frames.send(picture(SOURCE, 0, 64)).await.unwrap();
        let mut group = resumed.recv_group().await.unwrap().unwrap();
        let mut fresh = decoder(&root.video.renditions[&first.main], MAIN);
        assert!(decoded(&mut group, &mut fresh, MAIN, true, 64).await > third + 1);
        drop((marker_group, group, resumed));
        assert_eq!(opened.recv().await, Some(false));
        stop.send(true).unwrap();
    };
    let running = video.run(&mut source, control, cancelled);
    fn is_send(_: &impl Send) {}
    is_send(&running);
    let (result, ()) = tokio::join!(running, viewer);
    result.unwrap();
    assert!(!source.active);
}

#[tokio::test]
async fn failed_lower_open_preserves_main_and_resize_retires_both_old_names() {
    use moq_mux::catalog::Stream;

    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let broadcast = route.broadcast();
    let screen = broadcast.consume();
    let (mut source, frames, mut opened) = synthetic(MAIN);
    let (control, mut access) = Control::new(&origin);
    let (stop, cancelled) = watch::channel(false);
    let video = Video {
        route: &route,
        catalog: &catalog,
        limit: (1920, 1080),
        main_backend: encode::Backend::Software,
        lower_backend: encode::Backend::Named("missing-encoder".to_owned()),
    };
    let viewer = async {
        let first = access
            .current
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(opened.recv().await, Some(true));
        assert_eq!(opened.recv().await, Some(false));
        let mut primary = decoder(&catalog.snapshot().video.renditions[&first.main], MAIN);
        let mut high = screen
            .track(&first.main)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        assert_eq!(opened.recv().await, Some(true));
        frames.send(picture(MAIN, 0, 45)).await.unwrap();
        let mut group = high.recv_group().await.unwrap().unwrap();
        let before = decoded(&mut group, &mut primary, MAIN, true, 45).await;
        let (_, _low) = subscribe(&mut access, &screen).await;
        let after_failure = access
            .current
            .wait_for(|c| c.as_ref().is_some_and(|c| c.offer != first.offer))
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(after_failure.main, first.main);
        assert!(after_failure.track.is_none());
        assert!(opened.is_empty());
        frames.send(picture(MAIN, 34_567, 130)).await.unwrap();
        let after = decoded(&mut group, &mut primary, MAIN, false, 130).await;
        assert_eq!(after - before, 34_567);

        let mut updates = catalog.consume().unwrap();
        frames.send(picture(LOW, 80_000, 60)).await.unwrap();
        assert_eq!(opened.recv().await, Some(false));
        let (name, config) = loop {
            let video = updates.next().await.unwrap().unwrap().value.video;
            assert!(video.renditions.len() <= 1);
            if let Some((name, config)) = video.renditions.into_iter().next()
                && name != first.main
            {
                break (name, config);
            }
        };
        assert!(access.current.borrow().is_none());
        let mut resized = decoder(&config, LOW);
        let mut new = screen.track(&name).unwrap().subscribe(None).await.unwrap();
        assert_eq!(opened.recv().await, Some(true));
        frames.send(picture(LOW, 1, 90)).await.unwrap();
        let mut new_group = new.recv_group().await.unwrap().unwrap();
        assert!(decoded(&mut new_group, &mut resized, LOW, true, 90).await > after);
        frames.send(picture(MAIN, 40_000, 130)).await.unwrap();
        assert_eq!(opened.recv().await, Some(false));
        let restored = access
            .current
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        assert_ne!(restored.main, first.main);
        assert_ne!(restored.main, name);
        assert_ne!(restored.offer, after_failure.offer);
        assert!(restored.track.is_none());
        stop.send(true).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(video.run(&mut source, control, cancelled), viewer);
        result.unwrap();
    })
    .await
    .unwrap();
    assert!(!source.active);
    assert!(access.current.borrow().is_none());
}

#[tokio::test]
async fn cancelling_an_open_waits_for_the_parent_close_and_reports_failure() {
    use tokio::sync::oneshot;

    struct Pending {
        opening: Option<oneshot::Sender<()>>,
        dropped: oneshot::Receiver<()>,
        close: oneshot::Receiver<()>,
    }
    impl Source for Pending {
        async fn open(&mut self) -> Result<Format> {
            let _opening = self.opening.take().unwrap();
            std::future::pending().await
        }

        async fn read(&mut self) -> Result<Option<Frame>> {
            unreachable!("a cancelled open cannot produce frames")
        }

        async fn release(&mut self) -> Result<(), String> {
            assert_eq!(
                self.dropped.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            );
            (&mut self.close).await.unwrap();
            Err("failed to close the selected source".into())
        }
    }

    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let video = Video {
        route: &route,
        catalog: &catalog,
        limit: (1920, 1080),
        main_backend: encode::Backend::Auto,
        lower_backend: encode::Backend::Hardware,
    };
    let (opening, dropped) = oneshot::channel();
    let (complete, close) = oneshot::channel();
    let mut source = Pending {
        opening: Some(opening),
        dropped,
        close,
    };
    let (control, access) = Control::new(&origin);
    let (stop, cancelled) = watch::channel(false);
    let running = video.run(&mut source, control, cancelled);
    tokio::pin!(running);
    poll_pending(running.as_mut()).await;
    stop.send(true).unwrap();
    poll_pending(running.as_mut()).await;
    assert!(access.current.borrow().is_none());
    complete.send(()).unwrap();
    assert_eq!(
        running.await.unwrap_err().to_string(),
        "failed to close the selected source"
    );
}

#[tokio::test]
async fn a_full_lower_queue_never_stalls_the_main_encoder_or_publishes_late_input() {
    let (origin, _driver) = origin::Producer::new(Default::default());
    let (route, catalog) = publication(&origin);
    let broadcast = route.broadcast();
    let format = Format::new(MAIN, None);
    let mut config = format.main((1920, 1080)).unwrap();
    config.backend = encode::Backend::Software;
    let description = config.probe().await.unwrap();
    let track = broadcast.unique_track(".avc3", catalog.track_info(hang::catalog::PRIORITY.video));
    let name = track.name().to_owned();
    let writer = encode::Publisher::new(track, catalog.reserve(), description.clone()).unwrap();
    let (feed, mut input) = watch::channel(None);
    let (mut control, mut access) = Control::new(&origin);
    let mut workers = Workers::new();
    let mut lower = Lower {
        broadcast,
        share: route.identity(),
        main: &name,
        clock: catalog.clock(),
        config: config.clone(),
        feed: &feed,
        workers: &mut workers,
    };
    let mut next_pts = 0;
    let mut primary = Main {
        format,
        config,
        catalog: &catalog,
        writer,
        next_pts: &mut next_pts,
        published: false,
        lower: input.clone(),
    };
    let (mut source, frames, mut opened) = synthetic(MAIN);
    let screen = broadcast.consume();
    let mut high = screen.track(&name).unwrap().subscribe(None).await.unwrap();
    let viewer = async {
        assert_eq!(opened.recv().await, Some(true));
        let (_, mut subscriber) = subscribe(&mut access, &screen).await;
        let old = access.current.borrow().as_ref().unwrap().offer.clone();
        // Hold the only slot instead of relying on a slow encoder. With no
        // input the worker cannot exit until the permit is released.
        let held = input
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .as_ref()
            .unwrap()
            .hold_slot();
        frames.send(picture(MAIN, 500, 32)).await.unwrap();
        input.wait_for(Option::is_none).await.unwrap();
        assert!(access.current.borrow().is_none());
        let mut decoder = decoder(&description, MAIN);
        let mut group = high.recv_group().await.unwrap().unwrap();
        let start = decoded(&mut group, &mut decoder, MAIN, true, 32).await;
        frames.send(picture(MAIN, 40_500, 126)).await.unwrap();
        assert_eq!(
            decoded(&mut group, &mut decoder, MAIN, false, 126).await - start,
            40_000
        );
        assert!(access.current.borrow().is_none());
        assert!(opened.is_empty());
        // A late input cannot be published, even while the viewer stays.
        drop(held.send(Arc::new(picture(MAIN, 500, 32))));
        let new = access.current.wait_for(Option::is_some).await.unwrap();
        assert_ne!(new.as_ref().unwrap().offer, old);
        drop(new);
        assert!(!matches!(subscriber.recv_group().await, Ok(Some(_))));
        drop((group, high, access));
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(
            primary.capture(&mut source, &mut lower, &mut control),
            viewer
        );
        assert!(matches!(
            released(result.map(Some), source.release().await).unwrap(),
            Some(End::Reopen)
        ));
    })
    .await
    .unwrap();
    assert_eq!(opened.try_recv(), Ok(false));
    assert!(workers.is_empty());
}

struct Picture {
    decoder: u64,
    pts: u128,
    luma: u8,
}

impl crate::nearby_quality::playback::Picture for Picture {
    fn view(&self) -> u64 {
        1
    }
    fn decoder(&self) -> u64 {
        self.decoder
    }
    fn pts_us(&self) -> Option<u128> {
        Some(self.pts)
    }
}

impl Picture {
    fn original(pts: u128, luma: u8) -> Self {
        Self {
            decoder: 1,
            pts,
            luma,
        }
    }
}

impl crate::nearby_decode::LowerPicture for Picture {
    fn from_lower(frame: Frame, view: u64, decoder: u64, sequence: u64) -> Result<Self> {
        assert_eq!(frame.size(), LOW);
        assert_eq!((view, decoder), (1, 2));
        assert!(sequence > 0);
        Ok(Self {
            decoder,
            pts: frame.timestamp.as_micros()?,
            luma: frame.surface.into_i420()?.data()[0],
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_direct_viewers_share_one_capture_until_the_last_lower_reader_leaves() {
    use crate::nearby_quality::link::tests::connect;
    use crate::nearby_quality::playback::Display;

    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(10), async {
        let origin = moq_tokio::origin::spawn();
        let (route, catalog) = publication(&origin);
        let mut audio = original_audio(route.broadcast(), &catalog);
        route.announce().unwrap();
        let path = route.broadcast().info().path.as_str();
        let (mut link, low_peer) = connect(&origin, &route, true).await;
        let (mut other, other_peer) = connect(&origin, &route, false).await;
        let (_original_link, high_peer) = connect(&origin, &route, false).await;
        // The single-source test covers downscaling the original from 1440p.
        // Keep the original at 1080p here and scale only the shared 720p stream.
        let (mut source, frames, mut opened) = synthetic(MAIN);
        let (control, mut access) = Control::new(&origin);
        let (stop, cancelled) = watch::channel(false);
        let video = Video {
            route: &route,
            catalog: &catalog,
            limit: (1920, 1080),
            main_backend: encode::Backend::Software,
            lower_backend: encode::Backend::Software,
        };
        let viewers = async {
            let first = access
                .current
                .wait_for(Option::is_some)
                .await
                .unwrap()
                .clone()
                .unwrap();
            assert_eq!(opened.recv().await, Some(true));
            assert_eq!(opened.recv().await, Some(false));
            assert!(access.direct_output().is_none());
            access
                .confirmed
                .send(Some((first.share.clone(), first.offer.clone())))
                .unwrap();
            let lower = access
                .current
                .wait_for(|c| c.as_ref().is_some_and(|c| c.track.is_some()))
                .await
                .unwrap()
                .as_ref()
                .unwrap()
                .track
                .clone()
                .unwrap();
            let output = access.direct_output().unwrap();
            let left = low_peer.resolve(path, route.identity()).await;
            let right = other_peer.resolve(path, route.identity()).await;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
            let mut high = high_peer.watch(path, route.identity(), &first.main).await;
            let mut primary = decoder(&catalog.snapshot().video.renditions[&first.main], MAIN);
            assert_eq!(opened.recv().await, Some(true));
            let mut sound = other_peer
                .watch(path, route.identity(), "sound.opus")
                .await;
            let mut original = other_peer.watch(path, route.identity(), &first.main).await;
            let mut fallback = decoder(&catalog.snapshot().video.renditions[&first.main], MAIN);
            let mut display = Display::<Picture, (u128, u8)>::default();
            display.sync(Some(1));
            let watch = async {
                let low = low_peer.choose(&left).await;
                let remaining = other_peer.choose(&right).await;
                // Both choices can be acknowledged before the encoder accepts input.
                // The synthetic source sends no second frame until both viewers decode the first.
                let mut lower_input = first.input;
                lower_input.wait_for(Option::is_some).await.unwrap();
                assert!(opened.is_empty());
                frames.send(picture(MAIN, 8_000, 48)).await.unwrap();
                let mut main = high.recv_group().await.unwrap().unwrap();
                let mut same = original.recv_group().await.unwrap().unwrap();
                let start = decoded(&mut main, &mut primary, MAIN, true, 48).await;
                assert_eq!(
                    decoded(&mut same, &mut fallback, MAIN, true, 48).await,
                    start
                );
                display.committed(&Picture::original(start, 48));

                let mut config = decode::Config::new();
                config.backend = decode::Backend::Software;
                let mut first_display = Display::<Picture, ()>::default();
                first_display.sync(Some(1));
                first_display.committed(&Picture::original(start, 48));
                let seen = Arc::new(tokio::sync::Notify::new());
                let first_reader = first_display.prepare(1, 2, {
                    let seen = seen.clone();
                    move || seen.notify_one()
                }).unwrap();
                let mut left_clock = crate::nearby_timing::Timeline::default();
                let first_watch = crate::nearby_decode::Scheduled::new(first_reader, left_clock.clock())
                    .watch(low, MAIN, &config);
                let wake = Arc::new(tokio::sync::Notify::new());
                let reader = display.prepare(1, 2, {
                    let wake = wake.clone();
                    move || wake.notify_one()
                }).unwrap();
                let mut right_clock = crate::nearby_timing::Timeline::default();
                let second_watch = crate::nearby_decode::Scheduled::new(reader, right_clock.clock())
                    .watch(remaining, MAIN, &config);
                async fn present(clock: &mut crate::nearby_timing::Timeline, expected: u128) {
                    clock.changed().await;
                    clock.advance(None, |pts, _| {
                        assert_eq!(pts.as_micros(), expected);
                        crate::nearby_timing::Decision::Present
                    });
                }
                // A join alone would also accept a read pinned to this
                // test thread. The playback owner moves it between workers.
                fn assert_send<T: Send>(_: &T) {}
                assert_send(&second_watch);
                let render = async {
                    // Matching timestamps are not a switch. Both readers get
                    // real decoded pictures from the same lower encoder.
                    present(&mut left_clock, start).await;
                    seen.notified().await;
                    present(&mut right_clock, start).await;
                    wake.notified().await;
                    display.poll(None, |_, _| panic!("duplicate timestamp"));
                    assert!(display.output().is_none());
                    audio.write(silence(0).with_keyframe(true)).unwrap();
                    let mut audio_group = sound.recv_group().await.unwrap().unwrap();
                    let sample = audio_group.read_frame().await.unwrap().unwrap();
                    assert_eq!(sample.timestamp, silence(0).timestamp);
                    first_display.retire();

                    // Original playback can advance before a newer lower frame is due.
                    frames.send(picture(MAIN, 28_000, 86)).await.unwrap();
                    let pts = decoded(&mut same, &mut fallback, MAIN, false, 86).await;
                    let next = Picture::original(pts, 86);
                    assert!(display.accepts(&next));
                    display.committed(&next);
                    present(&mut right_clock, start + 20_000).await;
                    wake.notified().await;
                    display.poll(None, |_, _| panic!("late lower picture"));
                    assert_eq!(pts, start + 20_000);
                    assert_eq!(decoded(&mut main, &mut primary, MAIN, false, 86).await, pts);

                    frames.send(picture(MAIN, 54_321, 115)).await.unwrap();
                    present(&mut right_clock, start + 46_321).await;
                    wake.notified().await;
                    display.poll(None, |frame, output| {
                        assert!(frame.luma.abs_diff(115) <= 4);
                        *output = Some((frame.pts, frame.luma));
                        true
                    });
                    let shown = *display.output().unwrap();
                    assert_eq!(shown.0, start + 46_321);
                    // The handoff wakes the scheduler before the next picture arrives.
                    right_clock.changed().await;
                    assert!(right_clock.lower_visible());
                    let pts = decoded(&mut same, &mut fallback, MAIN, false, 115).await;
                    assert_eq!(pts, shown.0);
                    assert!(!display.accepts(&Picture::original(pts, 115)));
                    assert_eq!(
                        decoded(&mut main, &mut primary, MAIN, false, 115).await,
                        pts
                    );

                    // A renderer failure retires the last lower subscription
                    // even if the capture goes static immediately afterwards.
                    frames.send(picture(MAIN, 84_321, 142)).await.unwrap();
                    present(&mut right_clock, start + 76_321).await;
                    wake.notified().await;
                    display.poll(None, |_, _| false);
                    right_clock.changed().await;
                    assert!(!right_clock.lower_visible());
                    assert_eq!(display.output(), Some(&shown));
                    assert!(!display.accepts(&Picture::original(pts, 115)));
                    audio_group
                };
                let (a, b, sound) = tokio::join!(first_watch, second_watch, render);
                a.unwrap();
                b.unwrap();
                (main, same, sound, start)
            };
            let (first_exit, last_exit, (mut main, mut same, mut sound_group, start)) = tokio::join!(
                link.serve_choice(&output, deadline),
                other.serve_choice(&output, deadline),
                watch
            );
            first_exit.unwrap();
            last_exit.unwrap();
            access
                .current
                .wait_for(|c| c.as_ref().is_some_and(|c| c.offer != first.offer))
                .await
                .unwrap();
            assert!(lower.broadcast.is_closed());
            assert!(opened.is_empty());
            let pts = decoded(&mut same, &mut fallback, MAIN, false, 142).await;
            assert_eq!(pts, start + 76_321);
            let resumed = Picture::original(pts, 142);
            assert!(display.accepts(&resumed));
            display.committed(&resumed);
            assert!(display.output().is_none());
            assert_eq!(
                decoded(&mut main, &mut primary, MAIN, false, 142).await,
                pts
            );
            audio.write(silence(20_000)).unwrap();
            let sample = sound_group.read_frame().await.unwrap().unwrap();
            let sample = hang::container::Frame::decode(sample.payload).unwrap();
            assert_eq!(sample.timestamp, silence(20_000).timestamp);
            assert_eq!(sample.payload, silence(20_000).payload);
            frames.send(picture(MAIN, 110_000, 170)).await.unwrap();
            assert_eq!(
                decoded(&mut main, &mut primary, MAIN, false, 170).await - start,
                102_000
            );
            stop.send(true).unwrap();
        };
        let (result, ()) = tokio::join!(video.run(&mut source, control, cancelled), viewers);
        result.unwrap();
        assert!(!source.active);
    })
    .await
    .expect("direct dual-quality playback stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_preconnected_viewer_wakes_and_releases_capture_without_a_second_audio_track() {
    use crate::nearby_quality::link::tests::{before_share, next_choice};

    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(10), async {
        let origin = moq_tokio::origin::spawn();
        let sharing = Sharing::new(&origin);
        let (_peer, viewer) = before_share(&sharing, false).await;
        let (route, catalog) = publication(&origin);
        let mut audio = original_audio(route.broadcast(), &catalog);
        route.announce().unwrap();
        let path = route.broadcast().info().path.as_str();
        let current = viewer.resolve(path, route.identity()).await;
        let mut sound = viewer.watch(path, route.identity(), "sound.opus").await;
        let media = viewer.media.consume();
        let mut routes = media.routes();
        let (mut source, frames, mut opened) = synthetic(SOURCE);
        let (stop, cancelled) = watch::channel(false);
        let video = Video {
            route: &route,
            catalog: &catalog,
            limit: (1920, 1080),
            main_backend: encode::Backend::Software,
            lower_backend: encode::Backend::Software,
        };
        let viewers = async {
            let choice = next_choice(&mut routes, &current).await;
            assert_eq!(opened.recv().await, Some(true));
            assert_eq!(opened.recv().await, Some(false));
            assert!(opened.is_empty());
            let snapshot = catalog.snapshot();
            assert_eq!(snapshot.video.renditions.len(), 1);
            assert_eq!(snapshot.audio.renditions.len(), 1);
            let (name, config) = snapshot.video.renditions.iter().next().unwrap();
            let mut primary = decoder(config, MAIN);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            let mut viewing = choice.watch(&media, &current, deadline).await.unwrap();
            assert_eq!(opened.recv().await, Some(true));
            let mut high = viewer.watch(path, route.identity(), name).await;
            frames.send(picture(SOURCE, 8_000, 48)).await.unwrap();
            let mut main = high.recv_group().await.unwrap().unwrap();
            let pts = decoded(&mut main, &mut primary, MAIN, true, 48).await;
            let mut low = viewing.video().recv_group().await.unwrap().unwrap();
            let packet = low.read_frame().await.unwrap().unwrap();
            let sample = hang::container::Frame::decode(packet.payload).unwrap();
            assert_eq!(sample.timestamp.as_micros().unwrap(), pts);
            let config = moq_mux::codec::h264::config(&sample.payload).unwrap();
            assert_eq!(
                (config.coded_width, config.coded_height),
                (Some(LOW.width), Some(LOW.height))
            );
            let mut decode = decode::Config::new();
            decode.backend = decode::Backend::Software;
            let mut fallback = decode::Decoder::new(&config, &decode).unwrap();
            fallback
                .decode(&sample.payload, sample.timestamp, true)
                .unwrap();
            let picture = fallback.receive().unwrap().unwrap();
            assert_eq!(picture.size(), LOW);
            assert!(picture.surface.into_i420().unwrap().data()[0].abs_diff(48) <= 4);
            audio.write(silence(0).with_keyframe(true)).unwrap();
            let mut group = sound.recv_group().await.unwrap().unwrap();
            assert_eq!(
                group.read_frame().await.unwrap().unwrap().timestamp,
                silence(0).timestamp
            );
            drop(low);
            drop(viewing);
            let _fresh = next_choice(&mut routes, &current).await;
            assert!(opened.is_empty());
            drop(main);
            drop(high);
            assert_eq!(opened.recv().await, Some(false));
            audio.write(silence(20_000)).unwrap();
            assert_eq!(
                group.read_frame().await.unwrap().unwrap().timestamp,
                silence(20_000).timestamp
            );
            stop.send(true).unwrap();
        };
        let (result, ()) = tokio::join!(video.share(&mut source, sharing, cancelled), viewers);
        result.unwrap();
        assert!(!source.active);
    })
    .await
    .expect("preconnected Nearby playback stalled");
}
