use super::super::{PublicationInfo, VideoEncodingPolicy, screen_frame_rate};
use super::*;
use crate::video_format::{ResolutionLimit, ShareVideo, VideoFormat};
use moq_net::{Timestamp, origin};
use moq_video::{I420, Surface};
use std::time::Duration;

#[test]
fn windows_options_preserve_main_policy_and_limit() {
    let source = Source::Window("test".into());
    for policy in [
        VideoEncodingPolicy::Compatible,
        VideoEncodingPolicy::NativeQhdHardware,
    ] {
        let plan = policy
            .resolve(PublicationInfo {
                width: 2560,
                height: 1440,
            })
            .unwrap();
        for limit in [ResolutionLimit::P720, ResolutionLimit::P1080] {
            let options = plan.capture_options(
                source.clone(),
                ShareVideo {
                    format: VideoFormat::H264,
                    limit,
                },
            );
            assert!(options.on_demand);
            assert!(options.renditions.is_empty());
            assert_eq!(options.capture.source, source);
            assert_eq!(options.capture.framerate.unwrap().as_f64(), 30.0);
            assert_eq!(options.codec, encode::Codec::H264);
            match policy {
                VideoEncodingPolicy::Compatible => {
                    assert_eq!(options.backend, encode::Backend::Auto);
                    assert_eq!(options.max_size, limit.bounds().map(Into::into));
                }
                VideoEncodingPolicy::NativeQhdHardware => {
                    assert_eq!(options.backend, encode::Backend::Hardware);
                    assert_eq!(options.max_size, None);
                }
            }
        }
    }
}

const MAIN: &str = "main.avc3";
const FHD: (u32, u32) = (1920, 1080);
const HD: (u32, u32) = (1280, 720);

struct Share {
    publication: Publication,
    main: container::Producer<Wire, VideoConfig>,
    options: encode::Capture,
    lane: LowerLane,
    _driver: origin::Driver,
}

impl Share {
    fn new((width, height): (u32, u32)) -> Self {
        let (origin, driver) = origin::Producer::new(Default::default());
        let publication = Publication::prepare(&origin, "moqcast.screen/test").unwrap();
        let track = publication
            .route
            .broadcast()
            .create_track(
                MAIN,
                publication
                    .catalog
                    .track_info(hang::catalog::PRIORITY.video),
            )
            .unwrap();
        let mut config = VideoConfig::new("avc3.64001f".parse::<VideoCodec>().unwrap());
        config.coded_width = Some(width);
        config.coded_height = Some(height);
        let main = publication
            .catalog
            .video(track, Wire(Kind::Video), config)
            .unwrap();
        let options = VideoEncodingPolicy::Compatible
            .resolve(PublicationInfo { width, height })
            .unwrap()
            .capture_options(Source::Window("test".into()), ShareVideo::default());
        let lane = LowerLane::new(&publication, &origin);
        Self {
            publication,
            main,
            options,
            lane,
            _driver: driver,
        }
    }

    fn candidate(&mut self) -> Candidate<'_> {
        self.lane
            .begin(&self.options, self.main.demand(), FHD.into())
            .unwrap()
    }

    fn bind(&mut self) -> (Input, Driver, Owner) {
        bind(self.candidate())
    }
}

struct Owner {
    revoke: oneshot::Sender<()>,
    viewers: watch::Sender<PayloadReaders>,
    offer: Offer,
}

impl Owner {
    fn confirm_reader(&self) {
        self.viewers
            .send_if_modified(|readers| readers.set(Some(self.offer.clone())));
    }

    fn subscribe(&self, driver: &Driver) -> track::Subscriber {
        let reader = driver.track.subscribe(None);
        self.confirm_reader();
        reader
    }
}

fn bind(candidate: Candidate<'_>) -> (Input, Driver, Owner) {
    let (grant, revoke) = grant(&candidate);
    let offer = candidate.offer();
    let (viewers, demand) = watch::channel(PayloadReaders::default());
    let (input, driver) = candidate.bind(grant, demand).unwrap();
    (
        input,
        driver,
        Owner {
            revoke,
            viewers,
            offer,
        },
    )
}

fn grant(candidate: &Candidate<'_>) -> (ReadGrant, oneshot::Sender<()>) {
    let (revoke, revoked) = oneshot::channel();
    let grant = ReadGrant {
        share: candidate.lane.share.clone(),
        main: candidate.main.name().to_owned(),
        offer: candidate.offer(),
        revoked,
    };
    (grant, revoke)
}

fn frame(size: Size, micros: u64, luma: u8) -> Frame {
    let mut pixels = vec![128; I420::len(size).unwrap()];
    pixels[..size.pixels() as usize].fill(luma);
    Frame::new(
        Timestamp::from_micros(micros).unwrap(),
        Surface::I420(I420::new(size, pixels).unwrap()),
    )
}

async fn complete<T>(test: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), test)
        .await
        .expect("lower video lifecycle stalled")
}

#[tokio::test]
async fn withdrawing_the_direct_output_does_not_require_capture() {
    let mut share = Share::new(FHD);
    let candidate = share.candidate();
    let (grant, _revoke) = grant(&candidate);
    let (input, driver, output) = candidate.bind_direct(grant).unwrap();
    assert!(!input.wanted());
    drop(output);
    driver.run().await.unwrap();
    assert!(input.lower.broadcast.is_closed());
    input.finish();
}

#[tokio::test]
async fn actual_main_must_match_current_limit_source_and_codec() {
    let mut share = Share::new(FHD);
    let source = Size::new(3840, 2160);
    let candidate = |share: &mut Share| {
        share
            .lane
            .begin(&share.options, share.main.demand(), source)
            .map(|candidate| candidate.gate.size())
    };
    assert_eq!(candidate(&mut share), Some(HD));
    share.options.max_size = None;
    assert_eq!(candidate(&mut share), None);
    share.options.max_size = Some(HD.into());
    assert_eq!(candidate(&mut share), None);
    share.options.max_size = Some(FHD.into());
    share.options.codec = encode::Codec::H265;
    assert_eq!(candidate(&mut share), None);
    let mut limited = Share::new(HD);
    limited.options.max_size = Some(HD.into());
    assert_eq!(candidate(&mut limited), None);

    let mut native = Share::new((2560, 1440));
    native.options = VideoEncodingPolicy::NativeQhdHardware
        .resolve(PublicationInfo {
            width: 2560,
            height: 1440,
        })
        .unwrap()
        .capture_options(native.options.capture.source.clone(), ShareVideo::default());
    let candidate = native
        .lane
        .begin(&native.options, native.main.demand(), (2560, 1440).into())
        .unwrap();
    let first = frame(candidate.source, 61_233, 80);
    let config = lower_config(candidate.gate.size().into(), &first);
    assert_eq!(config.size(), HD.into());
    assert_eq!(config.backend, encode::Backend::Hardware);
    assert_eq!(config.preset, encode::Preset::LowLatency);
    assert_eq!(config.codec, encode::Codec::H264);
    assert_eq!(config.framerate.as_f64(), 30.0);
    assert!(config.resize.is_some());
    assert_eq!(native.options.backend, encode::Backend::Hardware);
}

#[tokio::test]
async fn wrong_share_track_offer_or_expired_grant_cannot_bind() {
    let mut share = Share::new(FHD);
    let stale = share.candidate().offer();
    for case in 0..4 {
        let candidate = share.candidate();
        let (mut approved, revoke) = grant(&candidate);
        match case {
            0 => approved.share = Share::new(FHD).publication.route.identity(),
            1 => approved.main = "previous.avc3".into(),
            2 => approved.offer = stale.clone(),
            _ => drop(revoke),
        }
        let (_owner, viewers) = watch::channel(PayloadReaders::default());
        assert!(candidate.bind(approved, viewers).is_err());
    }
    assert_eq!(
        share.publication.catalog.snapshot().video.renditions.len(),
        1
    );
}

#[tokio::test]
async fn track_information_and_header_only_reads_do_not_start_encoding() {
    complete(async {
        let mut share = Share::new(FHD);
        let stale = share.candidate().offer();
        let (mut input, mut driver, owner) = share.bind();
        let reader = &input.lower.broadcast;
        let track = reader.track(&input.lower.name).unwrap();
        track.info().await.unwrap();
        assert!(driver.track.subscription().is_none());
        let _headers = reader
            .meta(&input.lower.name)
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        let metadata_only = driver.track.subscription();
        assert!(metadata_only.is_some());
        assert_eq!(driver.update(), LowerAction::Wait);
        let payload = track.subscribe(None).await.unwrap();
        assert_eq!(driver.track.subscription(), metadata_only);
        drop(payload);
        assert_eq!(driver.track.subscription(), metadata_only);
        let payload = track.subscribe(None).await.unwrap();
        owner
            .viewers
            .send_if_modified(|readers| readers.set(Some(stale)));
        assert_eq!(driver.update(), LowerAction::Wait);
        let task = tokio::spawn(driver.run());
        owner.confirm_reader();
        assert!(input.changed().await);
        drop(payload);
        // The SDK aggregate still has a live reader. The independent payload
        // snapshot must wake the driver when only headers remain.
        drop(owner.viewers);
        assert_eq!(task.await.unwrap().unwrap(), End::Retired);
        assert!(!input.wanted());
    })
    .await;
}

#[tokio::test]
async fn rapid_rejoin_retires_the_old_offer_before_the_next_frame() {
    let mut share = Share::new(FHD);
    let (input, mut driver, owner) = share.bind();
    let reader = &input.lower.broadcast;
    let _headers = reader
        .meta(&input.lower.name)
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let viewer = owner.subscribe(&driver);
    assert_eq!(driver.update(), LowerAction::Start);
    owner.confirm_reader();
    assert_eq!(driver.update(), LowerAction::Keep);

    drop(viewer);
    owner.viewers.send_if_modified(|readers| readers.set(None));
    let _next = owner.subscribe(&driver);
    assert_eq!(driver.update(), LowerAction::Retire);
}

#[tokio::test]
async fn only_live_readers_start_one_worker_and_last_leave_releases_without_a_frame() {
    complete(async {
        let mut share = Share::new(FHD);
        let (mut input, mut driver, owner) = share.bind();
        assert!(driver.track.info().priority < hang::catalog::PRIORITY.video);
        let reader = share.publication.route.broadcast().consume();
        let _catalog = reader
            .track("catalog.json")
            .unwrap()
            .subscribe(None)
            .await
            .unwrap();
        let descriptor = input.lower.broadcast.track(&input.lower.name).unwrap();
        let _history = descriptor
            .subscribe(track::Subscription::from(track::Range::ALL.with_end(100)))
            .await
            .unwrap();
        let _bounded = driver.track.subscribe(track::Subscription::from(
            track::Range::default().with_end(100),
        ));
        assert!(driver.track.demand().wanted());
        assert_eq!(driver.update(), LowerAction::Wait);
        assert!(!input.wanted());
        let first = descriptor.subscribe(None).await.unwrap();
        let second = descriptor.subscribe(None).await.unwrap();
        owner.confirm_reader();
        // An open-ended history read can subsume live ranges in the SDK
        // aggregate. Do not infer live admission from that ambiguity.
        let all = descriptor
            .subscribe(track::Subscription::from(track::Range::ALL))
            .await
            .unwrap();
        assert_eq!(driver.update(), LowerAction::Wait);
        drop(all);
        assert_eq!(driver.update(), LowerAction::Start);
        let task = tokio::spawn(driver.run());
        assert!(input.changed().await);
        assert!(share.lane.hardware.try_lock().is_err());
        drop(first);
        assert!(input.wanted());
        assert!(!share.main.demand().wanted());
        drop(second);
        assert_eq!(task.await.unwrap().unwrap(), End::Retired);
        assert!(!input.wanted());
        assert!(input.config.await.is_err());
        assert!(share.lane.hardware.try_lock().is_ok());
        assert_eq!(
            share.publication.catalog.snapshot().video.renditions.len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn revocation_source_replacement_and_cancellation_wake_an_idle_encoder() {
    complete(async {
        let mut share = Share::new(FHD);
        let mut names = std::collections::HashSet::new();
        for reason in [End::Retired, End::Replaced, End::Stopped, End::Finished] {
            let (mut input, driver, owner) = share.bind();
            assert!(names.insert(input.lower.name.clone()));
            let _live = owner.subscribe(&driver);
            let task = tokio::spawn(driver.run());
            assert!(input.changed().await);
            match reason {
                End::Retired => drop(owner.revoke),
                End::Replaced => {
                    input.submit(&share.lane, MAIN, &Arc::new(frame(HD.into(), 90_221, 64)))
                }
                End::Stopped => drop(input),
                End::Finished => input.finish(),
                _ => unreachable!(),
            }
            assert_eq!(task.await.unwrap().unwrap(), reason);
            assert!(share.lane.hardware.try_lock().is_ok());
        }
    })
    .await;
}

#[tokio::test]
async fn replacement_main_close_and_driver_cancellation_release_the_old_track() {
    complete(async {
        let mut share = Share::new(FHD);
        let next = Share::new(FHD);
        let frame = Arc::new(frame(FHD.into(), 49_334, 128));
        for name in [MAIN, "other.avc3"] {
            let (mut input, driver, owner) = share.bind();
            let _live = owner.subscribe(&driver);
            let task = tokio::spawn(driver.run());
            assert!(input.changed().await);
            input.submit(
                if name == MAIN {
                    &next.lane
                } else {
                    &share.lane
                },
                name,
                &frame,
            );
            assert_eq!(task.await.unwrap().unwrap(), End::Replaced);
            assert!(input.config.await.is_err());
        }

        let (mut input, driver, owner) = share.bind();
        let _live = owner.subscribe(&driver);
        let task = tokio::spawn(driver.run());
        assert!(input.changed().await);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!input.changed().await);
        assert!(input.config.await.is_err());
        drop(share.lane.hardware.lock().await);

        let (mut input, driver, owner) = share.bind();
        let _live = owner.subscribe(&driver);
        let task = tokio::spawn(driver.run());
        assert!(input.changed().await);
        drop(share.main);
        assert_eq!(task.await.unwrap().unwrap(), End::Replaced);
        assert!(input.config.await.is_err());
        assert!(share.lane.hardware.try_lock().is_ok());
    })
    .await;
}

#[tokio::test]
async fn source_reopens_and_publication_stop_retire_even_without_new_pictures() {
    complete(async {
        let Share {
            publication,
            main,
            options,
            mut lane,
            _driver,
        } = Share::new(FHD);
        let (stop, requested) = oneshot::channel();
        let (release, stopped) = oneshot::channel();
        let video = async move {
            let start = |lane: &mut LowerLane| {
                let candidate = lane.begin(&options, main.demand(), FHD.into()).unwrap();
                let (input, driver, owner) = bind(candidate);
                let reader = owner.subscribe(&driver);
                (input, tokio::spawn(driver.run()), reader, owner)
            };
            let (mut old, first, _reader1, _grant1) = start(&mut lane);
            assert!(old.changed().await);
            let (mut next, second, _reader2, _grant2) = start(&mut lane);
            assert_ne!(old.lower.name, next.lower.name);
            assert_eq!(first.await.unwrap().unwrap(), End::Replaced);
            assert!(next.changed().await);
            assert!(!old.wanted());

            assert!(lane.begin(&options, main.demand(), HD.into()).is_none());
            assert_eq!(second.await.unwrap().unwrap(), End::Replaced);
            let (mut last, third, _reader3, _grant3) = start(&mut lane);
            assert!(last.changed().await);
            stop.send(()).unwrap();
            stopped.await.unwrap();
            drop(lane);
            assert_eq!(third.await.unwrap().unwrap(), End::Replaced);
            assert!(!last.wanted());
            let _finished = main.finish().unwrap();
            Ok(())
        };
        publication
            .run_tracks(
                requested,
                move || release.send(()).unwrap(),
                video,
                false,
                async |_| panic!("audio was disabled"),
            )
            .await
            .unwrap();
    })
    .await;
}

#[tokio::test]
async fn shutdown_does_not_need_to_receive_the_workers_ready_message() {
    complete(async {
        let (events, mut output) = mpsc::channel(1);
        let (work, commands) = mpsc::channel(1);
        let mut worker = Worker { events, commands };
        let task = tokio::task::spawn_blocking(move || worker.next().is_none());
        drop(work);
        // Leave the event queued until the worker has already exited.
        assert!(task.await.unwrap());
        assert!(matches!(output.try_recv(), Ok(Event::Ready)));
    })
    .await;
}

#[tokio::test]
async fn an_in_flight_encode_and_one_waiting_frame_cannot_hold_the_main_track() {
    complete(async {
        let mut share = Share::new(FHD);
        let (mut input, driver, owner) = share.bind();
        let _live = owner.subscribe(&driver);
        let demand = driver.track.demand();
        let (entered, blocked) = oneshot::channel();
        let (resume, wait) = oneshot::channel();
        let task = tokio::spawn(driver.run_with(move |_, worker| {
            let Some(Work::Encode(first)) = worker.next() else {
                panic!("missing first frame")
            };
            entered.send(first).unwrap();
            wait.blocking_recv().unwrap();
            assert!(
                worker.events.is_closed(),
                "late output still has a publisher"
            );
            assert!(worker.next().is_none());
            Err(moq_video::Error::EncoderBusy("late MFT error".into()).into())
        }));
        assert!(input.changed().await);
        let first = Arc::new(frame(FHD.into(), 39_415, 64));
        input.submit(&share.lane, MAIN, &first);
        assert!(Arc::ptr_eq(&first, &blocked.await.unwrap()));
        let queued = Arc::new(frame(FHD.into(), 71_224, 96));
        let released = Arc::downgrade(&queued);
        input.submit(&share.lane, MAIN, &queued);
        drop(queued);
        assert!(released.upgrade().is_some());
        assert!(input.wanted());
        input.submit(
            &share.lane,
            MAIN,
            &Arc::new(frame(FHD.into(), 103_052, 128)),
        );
        assert!(!input.changed().await);
        let _ = demand.closed().await;
        assert!(!task.is_finished());
        assert!(
            released.upgrade().is_none(),
            "queued surface retained behind a stalled MFT"
        );
        let mut main = share.main.consume();
        share
            .main
            .write(container::Frame::new(first.timestamp, b"main".as_ref()).with_keyframe(true))
            .unwrap();
        let mut group = main.recv_group().await.unwrap().unwrap();
        assert!(group.read_frame().await.unwrap().is_some());
        let (next, driver, owner) = share.bind();
        assert_ne!(input.lower.name, next.lower.name);
        let _live = owner.subscribe(&driver);
        let replacement =
            tokio::spawn(driver.run_with(|_, _| panic!("opened before prior MFT released")));
        owner.revoke.send(()).unwrap();
        assert_eq!(replacement.await.unwrap().unwrap(), End::Retired);
        resume.send(()).unwrap();
        assert_eq!(task.await.unwrap().unwrap(), End::Overloaded);
        assert!(input.config.await.is_err());
        assert!(share.lane.hardware.try_lock().is_ok());
    })
    .await;
}

#[tokio::test]
async fn a_busy_hardware_encoder_is_not_retried_in_software() {
    complete(async {
        let mut share = Share::new(FHD);
        let (mut input, driver, owner) = share.bind();
        let _live = owner.subscribe(&driver);
        let task = tokio::spawn(driver.run_with(|size, worker| {
            encode_frames(size, worker, |config| {
                assert_eq!(config.backend, encode::Backend::Hardware);
                Err(moq_video::Error::EncoderBusy(
                    "test resource conflict".into(),
                ))
            })
        }));
        assert!(input.changed().await);
        input.submit(&share.lane, MAIN, &Arc::new(frame(FHD.into(), 8_357, 48)));
        let error = task.await.unwrap().unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(moq_video::Error::EncoderBusy(_))
        ));
        assert!(!input.wanted());
        assert!(input.config.await.is_err());
        assert!(share.lane.hardware.try_lock().is_ok());
        assert!(
            share
                .publication
                .catalog
                .snapshot()
                .video
                .renditions
                .contains_key(MAIN)
        );
    })
    .await;
}

#[path = "../../../../shared/codec-probe/vectors.rs"]
mod vectors;

#[test]
fn access_units_require_in_band_idr_then_ordered_i_or_p_slices() {
    let (bytes, spans, _) = vectors::vector(VideoFormat::H264);
    let packet = |i: usize, pts, key| {
        let (start, len) = spans[i];
        encode::Encoded::new(
            Timestamp::from_micros(pts).unwrap(),
            bytes[start..start + len].into(),
            key,
        )
    };
    let key = packet(0, 4_005, true);
    let delta = packet(1, 38_224, false);
    let size = FHD.into();
    let mut avc = avc::AccessUnits::default();
    assert!(avc.check(&key, HD.into()).is_err());
    assert!(avc.check(&delta, size).is_err());
    let mut avc = avc::AccessUnits::default();
    assert_eq!(avc.check(&key, size).unwrap().framerate, Some(30.0));
    assert!(avc.check(&packet(0, 4_006, false), size).is_err());
    assert!(avc.check(&delta, size).is_ok());
    assert!(avc.check(&delta, size).is_err());
    assert!(avc.check(&key, size).is_err());
    // first_mb_in_slice = 0, then slice_type 1 and 6 (both B), or a
    // truncated header. The final sample is an IDR without parameters.
    for (header, bits, keyframe) in [
        (0x41, 0xa0, false),
        (0x41, 0x9c, false),
        (0x41, 0, false),
        (0x65, 0xb8, true),
    ] {
        let unit = encode::Encoded::new(
            Timestamp::from_micros(70_050).unwrap(),
            vec![0, 0, 1, header, bits].into(),
            keyframe,
        );
        assert!(avc.check(&unit, size).is_err());
    }
    // A second slice starting at macroblock 8,159 fits a 1080p picture;
    // 8,160 is just outside it. Both exceed the old 720p-only bound.
    for (last, valid) in [(0x40, true), (0xc0, false)] {
        let unit = encode::Encoded::new(
            Timestamp::from_micros(if valid { 50_000 } else { 60_000 }).unwrap(),
            vec![0, 0, 1, 0x41, 0xc0, 0, 0, 1, 0x41, 0, 0x0f, 0xf0, last].into(),
            false,
        );
        assert_eq!(avc.check(&unit, size).is_ok(), valid);
    }
    let mut changed = packet(0, 70_050, true);
    let mut payload = changed.payload.to_vec();
    // Change only the AVC level in the reference SPS, keeping its dimensions.
    let sps = payload
        .windows(4)
        .position(|bytes| bytes == [0x67, 0x64, 0, 0x28])
        .unwrap();
    payload[sps + 3] = 0x29;
    changed.payload = payload.into();
    assert!(
        avc.check(&changed, size)
            .unwrap_err()
            .to_string()
            .contains("identity changed")
    );
    assert!(avc.check(&packet(0, 70_050, true), size).is_ok());
}

mod round_trip;
