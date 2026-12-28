use super::*;
use crate::publication::screen_options;
use crate::video_format::{ResolutionLimit, ShareVideo, VideoFormat};
use anyhow::Context;
use hang::catalog::{AudioCodec, AudioConfig, PRIORITY, VideoCodec, VideoConfig};
use moq_net::Timestamp;
use moq_video::{I420, Surface};

const MAIN: &str = "main.avc3";
const AUDIO: &str = "sound.opus";

struct Screen {
    origin: moq_net::origin::Producer,
    _driver: moq_net::origin::Driver,
    broadcast: broadcast::Producer,
    catalog: catalog::Producer,
    main: track::Producer,
    audio: track::Producer,
}

impl Screen {
    fn new(width: u32, height: u32) -> Self {
        let (origin, driver) = moq_net::origin::Producer::new(Default::default());
        let mut info = broadcast::Info::new();
        info.path = moq_net::Path::from_static("moqcast.screen/test");
        let mut broadcast = info.produce();
        let mut root = hang::Catalog::default();
        let mut config = VideoConfig::new("avc3.640028".parse::<VideoCodec>().unwrap());
        config.coded_width = Some(width);
        config.coded_height = Some(height);
        config.framerate = Some(30.0);
        config.reorder = Some(0);
        root.video.insert(MAIN, config).unwrap();
        root.audio
            .insert(AUDIO, AudioConfig::new(AudioCodec::Opus, 48_000, 2))
            .unwrap();
        let catalog = catalog::Producer::new(
            &mut broadcast,
            catalog::Config::default().with_catalog(root),
        )
        .unwrap();
        let main = broadcast
            .create_track(MAIN, catalog.track_info(PRIORITY.video))
            .unwrap();
        let audio = broadcast
            .create_track(AUDIO, catalog.track_info(PRIORITY.audio))
            .unwrap();
        Self {
            origin,
            _driver: driver,
            broadcast,
            catalog,
            main,
            audio,
        }
    }

    fn candidate(&self) -> Candidate<'_> {
        Candidate::new(
            &options(),
            Size::new(1920, 1080),
            &self.broadcast,
            &self.catalog,
        )
        .unwrap()
    }

    fn grant(&self, candidate: &Candidate<'_>) -> (Owner, ReadGrant, ContentReaders) {
        let (permit, revoked) = oneshot::channel();
        let (readers, evidence) = watch::channel(PayloadReaders::default());
        let owner = Owner {
            permit,
            readers,
            offer: candidate.offer(),
        };
        let grant = ReadGrant {
            origin: self.origin.clone(),
            broadcast: self.broadcast.consume(),
            offer: candidate.offer(),
            revoked,
        };
        (owner, grant, evidence)
    }
}

struct Owner {
    permit: oneshot::Sender<()>,
    readers: watch::Sender<PayloadReaders>,
    offer: Offer,
}

impl Owner {
    fn set_readers(&self, offer: Option<Offer>) {
        self.readers.send_if_modified(|readers| readers.set(offer));
    }

    async fn subscribe(&self, low: &LowerVideo) -> track::Subscriber {
        let video = low
            .lower
            .broadcast
            .track(low.name())
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        self.set_readers(Some(self.offer.clone()));
        video
    }
}

fn options() -> encode::Capture {
    screen_options(
        &capture::Source::Window("1".into()),
        (3840, 2160),
        ShareVideo {
            limit: ResolutionLimit::P1080,
            ..Default::default()
        },
    )
}

fn mapped(size: Size, micros: u64) -> Arc<Frame> {
    let pixels = I420::new(size, vec![128; I420::len(size).unwrap()]).unwrap();
    Arc::new(Frame::new(
        Timestamp::from_micros(micros).unwrap(),
        Surface::I420(pixels),
    ))
}

#[test]
fn offer_checks_the_real_screen_options_and_capped_main_output() {
    let mut settings = options();
    assert!(settings.on_demand && settings.renditions.is_empty());
    assert_eq!(settings.max_size, Some(Size::new(1920, 1080)));
    assert_eq!(settings.backend, encode::Backend::Auto);
    let lower_size = |settings: &encode::Capture, source: Size, (width, height)| {
        let screen = Screen::new(width, height);
        Candidate::new(settings, source, &screen.broadcast, &screen.catalog).map(|c| c.gate.size())
    };
    let source = Size::new(3840, 2160);
    assert_eq!(
        lower_size(&settings, source, (1920, 1080)),
        Some((1280, 720))
    );
    assert_eq!(
        lower_size(&settings, Size::new(2560, 1600), (1728, 1080)),
        Some((1152, 720))
    );
    assert_eq!(
        lower_size(&settings, Size::new(2160, 3840), (1080, 1920)),
        Some((720, 1280))
    );
    assert_eq!(lower_size(&settings, source, (3840, 2160)), None);
    // The same main name can retain its old coded ceiling after a reopen.
    assert_eq!(
        lower_size(&settings, Size::new(1600, 1000), (1920, 1080)),
        Some((1152, 720))
    );
    assert_eq!(
        lower_size(&settings, Size::new(1280, 720), (1920, 1080)),
        None
    );
    assert_eq!(lower_size(&settings, source, (1280, 720)), None);
    assert_eq!(
        lower_size(&settings, Size::new(1024, 576), (1024, 576)),
        None
    );
    settings = screen_options(
        &settings.capture.source,
        (3840, 2160),
        ShareVideo {
            limit: ResolutionLimit::P720,
            ..Default::default()
        },
    );
    assert_eq!(lower_size(&settings, source, (1280, 720)), None);
    assert_eq!(lower_size(&settings, source, (1920, 1080)), None);
    settings = screen_options(
        &settings.capture.source,
        (3840, 2160),
        ShareVideo {
            format: VideoFormat::H265,
            limit: ResolutionLimit::P1080,
        },
    );
    assert_eq!(lower_size(&settings, source, (1920, 1080)), None);
}

#[tokio::test]
async fn withdrawing_the_direct_output_does_not_require_capture() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (_owner, grant, _) = screen.grant(&candidate);
    let (mut low, output) = candidate.bind_direct(grant).unwrap();
    assert!(!low.needs_capture(false));
    drop(output);
    assert_eq!(low.changed().await, None);
    low.finish().await.unwrap();
    assert!(!screen.broadcast.consume().is_closed());
}

#[tokio::test]
async fn access_is_explicit_and_scoped_to_one_offer() {
    let screen = Screen::new(1920, 1080);
    let (_owner, old, evidence) = screen.grant(&screen.candidate());
    assert!(screen.candidate().bind(old, evidence).is_err());
    let candidate = screen.candidate();
    let other = Screen::new(1920, 1080);
    let (_owner, wrong_screen, evidence) = other.grant(&candidate);
    assert!(candidate.bind(wrong_screen, evidence).is_err());
    let candidate = screen.candidate();
    let (owner, current, evidence) = screen.grant(&candidate);
    drop(owner.permit);
    assert!(candidate.bind(current, evidence).is_err());
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    owner.set_readers(Some(owner.offer.clone()));
    drop(owner.readers);
    assert!(candidate.bind(grant, evidence).is_err());
    assert_eq!(screen.catalog.snapshot().video.renditions.len(), 1);
}

#[tokio::test]
async fn replacing_the_main_track_invalidates_pending_and_active_grants_without_frames() {
    let screen = Screen::new(1920, 1080);
    let pending = screen.candidate();
    let (_owner, delayed, delayed_readers) = screen.grant(&pending);
    let active = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&active);
    let mut low = active.bind(grant, evidence).unwrap();
    let _viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    screen
        .catalog
        .clone()
        .mutate(
            |root| {
                let main = root.video.remove(MAIN).unwrap();
                root.video.insert("replacement.avc3", main).unwrap();
            },
            None,
        )
        .unwrap();
    assert!(pending.bind(delayed, delayed_readers).is_err());
    assert_eq!(low.changed().await, Some(false));
    low.finish().await.unwrap();
    assert!(!screen.audio.is_closed());
}

#[tokio::test]
async fn broadcast_close_and_owner_cancellation_do_not_need_a_frame() {
    let screen = Screen::new(1920, 1080);
    let waiting = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&waiting);
    let mut low = waiting.bind(grant, evidence).unwrap();
    drop(owner.permit);
    assert_eq!(low.changed().await, None);
    low.finish().await.unwrap();

    let active = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&active);
    let mut low = active.bind(grant, evidence).unwrap();
    let _viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    screen.broadcast.close();
    assert_eq!(low.changed().await, Some(false));
    low.finish().await.unwrap();
}

#[tokio::test]
async fn explicit_open_ended_live_subscriptions_own_capture_even_without_main_or_frames() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate.bind(grant, evidence).unwrap();
    assert!(low.needs_capture(true));
    assert!(!low.needs_capture(false));

    let track = low.lower.broadcast.track(low.name()).unwrap();
    let _info = track.info().await.unwrap();
    let mut viewer = track
        .subscribe(track::Subscription::from(track::Start::Oldest))
        .await
        .unwrap();
    // There is a content reader, but it has not requested an open live range.
    owner.set_readers(Some(owner.offer.clone()));
    tokio::task::yield_now().await;
    assert!(!low.needs_capture(false));
    viewer
        .update(track::Range::default().with_end(100).into())
        .unwrap();
    tokio::task::yield_now().await;
    assert!(!low.needs_capture(false));

    viewer.update(Default::default()).unwrap();
    assert_eq!(low.changed().await, Some(true));
    assert!(low.needs_capture(false));
    let another = owner.subscribe(&low).await;
    drop(viewer);
    tokio::task::yield_now().await;
    assert!(low.needs_capture(false));
    // Even a late owner update cannot keep a vanished SDK subscription alive.
    drop(another);
    assert_eq!(low.changed().await, Some(false));
    assert!(!low.needs_capture(false));
    assert!(low.needs_capture(true));
    low.finish().await.unwrap();
}

#[tokio::test]
async fn a_header_only_subscription_never_requests_capture() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate.bind(grant, evidence).unwrap();
    let reader = &low.lower.broadcast;
    let _headers = reader
        .meta(low.name())
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(!low.needs_capture(false));
    owner.permit.send(()).unwrap();
    assert_eq!(low.changed().await, None);
    low.finish().await.unwrap();
}

#[tokio::test]
async fn headers_cannot_keep_the_encoder_alive_after_the_last_content_reader_leaves() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let (started, mut writing) = mpsc::channel(1);
    let mut low = candidate
        .bind_with(grant, evidence, move |_| {
            Ok(move |_: &Frame| {
                started.try_send(()).unwrap();
                Ok(None)
            })
        })
        .unwrap();
    let headers = low
        .lower
        .broadcast
        .meta(low.name())
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    low.submit_mapped(&mapped(Size::new(1920, 1080), 901_233));
    assert_eq!(writing.recv().await, Some(()));
    drop(viewer);
    owner.set_readers(None);
    assert_eq!(low.changed().await, Some(false));
    assert!(!low.needs_capture(false));
    low.finish().await.unwrap();
    assert_eq!(writing.recv().await, None);
    drop(headers);
}

#[tokio::test]
async fn rapid_rejoin_cannot_keep_the_old_capture_alive() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate.bind(grant, evidence).unwrap();
    let _headers = low
        .lower
        .broadcast
        .meta(low.name())
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));

    // The owner sees both changes before the driver wakes. No new frame arrives.
    drop(viewer);
    owner.set_readers(None);
    owner.set_readers(Some(owner.offer.clone()));
    let ended = tokio::time::timeout(std::time::Duration::from_secs(2), low.changed()).await;
    assert_eq!(ended.unwrap(), Some(false));
    assert!(low.needs_capture(true));
    low.finish().await.unwrap();
}

#[tokio::test]
async fn content_evidence_must_stay_current_and_connected() {
    let screen = Screen::new(1920, 1080);
    let old = screen.candidate().offer();
    for disconnect in [false, true] {
        let candidate = screen.candidate();
        let (owner, grant, evidence) = screen.grant(&candidate);
        let mut low = candidate.bind(grant, evidence).unwrap();
        let _reader = low
            .lower
            .broadcast
            .track(low.name())
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        owner.set_readers(Some(old.clone()));
        tokio::task::yield_now().await;
        assert!(!low.needs_capture(false));
        owner.set_readers(Some(owner.offer.clone()));
        assert_eq!(low.changed().await, Some(true));
        if disconnect {
            drop(owner.readers);
        } else {
            owner.set_readers(Some(old.clone()));
        }
        assert_eq!(low.changed().await, Some(false));
        low.finish().await.unwrap();
    }
}

#[tokio::test]
async fn a_retained_group_is_not_a_live_subscription() {
    let screen = Screen::new(1920, 1080);
    let mut viewer = screen.main.subscribe(None);
    let group = screen
        .main
        .append_group(moq_net::frame::Frame::new(Timestamp::ZERO, vec![1]))
        .unwrap();
    let retained = viewer.recv_group().await.unwrap().unwrap();
    drop(viewer);
    assert!(screen.main.demand().wanted());
    assert!(!live(screen.main.subscription()));
    drop(retained);
    drop(group);
}

#[tokio::test]
async fn withdrawing_permission_wins_even_when_the_same_live_request_reappears() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate.bind(grant, evidence).unwrap();
    let viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    drop(viewer);
    // The aggregate can coalesce the two changes. Revocation must not coalesce.
    let _rejoined = owner.subscribe(&low).await;
    owner.permit.send(()).unwrap();
    assert_eq!(low.changed().await, Some(false));
    assert!(!low.needs_capture(false));
    low.finish().await.unwrap();
}

#[tokio::test]
async fn revoke_while_opening_discards_the_encoder_before_the_first_write() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let (opening, started) = oneshot::channel();
    let (resume, hold) = oneshot::channel();
    let mut low = candidate
        .bind_with(grant, evidence, move |cfg| {
            assert_eq!(cfg.backend, encode::Backend::Hardware);
            assert_eq!(cfg.codec, encode::Codec::H264);
            assert_eq!(cfg.size(), Size::new(1280, 720));
            assert_eq!(cfg.framerate, FrameRate::new(30, 1).unwrap());
            assert!(cfg.resize.is_some());
            opening.send(()).unwrap();
            hold.blocking_recv().unwrap();
            Ok(|_: &Frame| -> Packet { panic!("revoked before open completed") })
        })
        .unwrap();
    let _viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    low.submit_mapped(&mapped(Size::new(1920, 1080), 902_335));
    started.await.unwrap();
    owner.permit.send(()).unwrap();
    assert_eq!(low.changed().await, Some(false));
    resume.send(()).unwrap();
    low.finish().await.unwrap();
}

#[tokio::test]
async fn dropping_the_owner_closes_the_track_before_a_late_encoder_reply() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let (begun, started) = oneshot::channel();
    let (resume, hold) = oneshot::channel();
    let (guard, released) = oneshot::channel::<()>();
    let mut low = candidate
        .bind_with(grant, evidence, move |_| {
            let mut barrier = Some((begun, hold));
            Ok(move |frame: &Frame| {
                let _guard = &guard;
                let (begun, hold) = barrier.take().unwrap();
                begun.send(()).unwrap();
                hold.blocking_recv().unwrap();
                Ok(Some(encode::Encoded::new(
                    frame.timestamp,
                    vec![1].into(),
                    true,
                )))
            })
        })
        .unwrap();
    let mut viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    low.submit_mapped(&mapped(Size::new(1920, 1080), 900_000));
    started.await.unwrap();
    drop(low);
    assert!(!matches!(viewer.recv_group().await, Ok(Some(_))));
    resume.send(()).unwrap();
    assert!(released.await.is_err());
    assert!(!screen.main.is_closed() && !screen.audio.is_closed());
}

#[tokio::test]
async fn a_repeated_input_timestamp_retires_the_offer_without_retiming() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let (submit, mut submitted) = mpsc::channel(1);
    let mut low = candidate
        .bind_with(grant, evidence, move |_| {
            Ok(move |frame: &Frame| {
                submit.try_send(frame.timestamp).unwrap();
                Ok(None)
            })
        })
        .unwrap();
    let _viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    let input = mapped(Size::new(1920, 1080), 1_000_019);
    low.submit_mapped(&input);
    assert_eq!(submitted.recv().await, Some(input.timestamp));
    low.submit_mapped(&input);
    assert_eq!(low.changed().await, Some(false));
    let error = low.finish().await.unwrap_err();
    assert_eq!(error.to_string(), "non-increasing mapped video timestamp");
    assert_eq!(submitted.recv().await, None);
}

#[tokio::test]
async fn overload_retires_only_the_old_offer_and_drops_its_pending_frame() {
    let screen = Screen::new(1920, 1080);
    let initial = screen.catalog.snapshot();
    let mut main = screen.main.subscribe(None);
    let mut sound = screen.audio.subscribe(None);
    let (begun, mut started) = mpsc::channel(1);
    let (resume, hold) = oneshot::channel();
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let first = mapped(Size::new(1920, 1080), 95_811);
    let same_frame = first.clone();
    let mut old = candidate
        .bind_with(grant, evidence, move |_| {
            let mut hold = Some(hold);
            Ok(move |frame: &Frame| {
                assert!(std::ptr::eq(frame, same_frame.as_ref()));
                begun.try_send(frame.timestamp).unwrap();
                hold.take().unwrap().blocking_recv().unwrap();
                anyhow::bail!("late failure")
            })
        })
        .unwrap();
    let _viewer = owner.subscribe(&old).await;
    assert_eq!(old.changed().await, Some(true));
    old.submit_mapped(&first);
    assert_eq!(started.recv().await.unwrap(), first.timestamp);
    let queued = mapped(first.size(), 136_552);
    old.submit_mapped(&queued);
    assert!(old.needs_capture(false));
    old.submit_mapped(&mapped(first.size(), 144_876));
    assert!(!old.needs_capture(false));
    assert_eq!(old.changed().await, Some(false));
    assert_eq!(Arc::strong_count(&queued), 1);

    // The old worker is deliberately held. Both original subscriptions still work.
    for (track, viewer) in [(&screen.main, &mut main), (&screen.audio, &mut sound)] {
        let group = track
            .append_group(moq_net::frame::Frame::new(first.timestamp, vec![1]))
            .unwrap();
        let mut next = viewer.recv_group().await.unwrap().unwrap();
        assert_eq!(
            next.read_frame().await.unwrap().unwrap().timestamp,
            first.timestamp
        );
        drop(group);
    }
    let next = screen.candidate();
    let (next_owner, grant, evidence) = screen.grant(&next);
    let mut current = next.bind(grant, evidence).unwrap();
    assert_ne!(current.name(), old.name());
    let _viewer = next_owner.subscribe(&current).await;
    assert_eq!(current.changed().await, Some(true));
    resume.send(()).unwrap();
    old.finish().await.unwrap();
    assert!(current.needs_capture(false));
    assert_eq!(screen.catalog.snapshot(), initial);
    current.submit_mapped(&mapped(Size::new(1280, 720), 177_103));
    assert_eq!(current.changed().await, Some(false));
    current.finish().await.unwrap();
}

#[tokio::test]
async fn encoder_failure_is_local_and_reentry_requires_fresh_input() {
    let screen = Screen::new(1920, 1080);
    let candidate = screen.candidate();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate
        .bind_with(grant, evidence, |_| -> Result<fn(&Frame) -> Packet> {
            anyhow::bail!("encoder busy")
        })
        .unwrap();
    let _viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    low.submit_mapped(&mapped(Size::new(1920, 1080), 1_000_007));
    assert_eq!(low.changed().await, Some(false));
    assert_eq!(low.finish().await.unwrap_err().to_string(), "encoder busy");
    assert!(!screen.main.is_closed() && !screen.audio.is_closed());
}

#[tokio::test]
#[ignore = "requires one hardware VideoToolbox encoder"]
async fn videotoolbox_preserves_mapped_time_and_starts_a_decodable_lower_track() -> Result<()> {
    use moq_video::decode;

    let screen = Screen::new(1728, 1080);
    let source = Size::new(2560, 1600);
    let initial = screen.catalog.snapshot();
    let candidate = Candidate::new(&options(), source, &screen.broadcast, &screen.catalog).unwrap();
    let (owner, grant, evidence) = screen.grant(&candidate);
    let mut low = candidate.bind(grant, evidence)?;
    let mut viewer = owner.subscribe(&low).await;
    assert_eq!(low.changed().await, Some(true));
    let native = |micros| -> Result<Arc<Frame>> {
        let mut pixels = vec![128; I420::len(source)?];
        for (x, y, value) in [(0, 0, 32), (2496, 0, 80), (0, 1536, 160), (2496, 1536, 220)] {
            for row in y..y + 64 {
                let start = row * 2560 + x;
                pixels[start..start + 64].fill(value);
            }
        }
        let image = I420::new(source, pixels)?;
        let upload = Surface::PixelBuffer(Surface::I420(image).into_pixel_buffer()?);
        // Transfer the planar upload to an NV12 surface as used by ScreenCaptureKit.
        let surface = upload.resize(source, &Default::default())?;
        assert!(matches!(surface, Surface::PixelBuffer(_)));
        assert_eq!(
            surface.color().unwrap().range,
            moq_video::color::Range::Limited
        );
        Ok(Arc::new(Frame::new(
            Timestamp::from_micros(micros)?,
            surface,
        )))
    };
    let first = native(8_413_799)?;
    low.submit_mapped(&first);
    let mut group = tokio::select! {
        read = viewer.recv_group() => read?.context("missing lower group")?,
        _ = low.changed() => {
            low.finish().await?;
            anyhow::bail!("lower video ended before the keyframe");
        }
    };
    let wire = group.read_frame().await?.context("missing keyframe")?;
    let key = hang::container::Frame::decode(wire.payload)?;
    let config = moq_mux::codec::h264::config(&key.payload)?;
    assert_eq!(config.reorder, Some(0));
    assert_eq!(wire.timestamp, first.timestamp);
    assert_eq!(key.timestamp, first.timestamp);
    let mut decode = decode::Config::new();
    decode.backend = decode::Backend::Software;
    let mut decoder = decode::Decoder::new(&config, &decode)?;
    decoder.decode(&key.payload, key.timestamp, true)?;
    let decoded = decoder.receive()?.context("first frame did not decode")?;
    assert_eq!(decoded.timestamp, first.timestamp);
    assert_eq!(decoded.size(), Size::new(1152, 720));
    let image = decoded.surface.into_i420()?;
    for (x, y, value) in [
        (12, 12, 32),
        (1139, 12, 80),
        (12, 707, 160),
        (1139, 707, 220),
    ] {
        assert!(image.y()[y * 1152 + x].abs_diff(value) < 12);
    }

    let second = native(8_468_311)?;
    low.submit_mapped(&second);
    let wire = group.read_frame().await?.context("missing second frame")?;
    assert_eq!(wire.timestamp, second.timestamp);
    let delta = hang::container::Frame::decode(wire.payload)?;
    assert_eq!(delta.timestamp, second.timestamp);
    decoder.decode(&delta.payload, delta.timestamp, false)?;
    assert_eq!(decoder.receive()?.unwrap().timestamp, second.timestamp);
    assert_eq!(screen.catalog.snapshot(), initial);
    drop(viewer);
    assert_eq!(low.changed().await, Some(false));
    low.finish().await?;
    drop(group);
    Ok(())
}
