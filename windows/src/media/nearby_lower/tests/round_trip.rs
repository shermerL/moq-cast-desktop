use super::*;

async fn subscribe(
    reader: &broadcast::Consumer,
    name: &str,
    kind: Kind,
) -> container::Consumer<Wire> {
    let track = reader.track(name).unwrap().subscribe(None).await.unwrap();
    container::Consumer::new(track, Wire(kind))
}

fn software_decoder(config: &VideoConfig) -> moq_video::decode::Decoder {
    let mut options = moq_video::decode::Config::new();
    options.backend = moq_video::decode::Backend::Software;
    moq_video::decode::Decoder::new(config, &options).unwrap()
}

async fn check_frame(
    reader: &mut container::Consumer<Wire>,
    decoder: &mut moq_video::decode::Decoder,
    size: Size,
    pts: u64,
    luma: u8,
    first: bool,
) {
    let container::Read::Frame { frame, .. } = complete(reader.read()).await.unwrap().unwrap()
    else {
        panic!("unexpected discontinuity");
    };
    let timestamp = Timestamp::from_micros(pts).unwrap();
    assert_eq!(frame.timestamp, timestamp);
    assert!(!first || frame.keyframe);
    decoder
        .decode(&frame.payload, frame.timestamp, frame.keyframe)
        .unwrap();
    let decoded = decoder
        .receive()
        .unwrap()
        .expect("expected low latency H.264");
    assert_eq!(decoded.timestamp, timestamp);
    assert_eq!(decoded.size(), size);
    let i420 = decoded.surface.into_i420().unwrap();
    let actual = i420.y()[i420.y().len() / 2];
    assert!(actual.abs_diff(luma) < 5);
    eprintln!(
        "H.264 decoded {size} pts_us={pts} key={} luma={actual}",
        frame.keyframe
    );
}

fn software_worker(size: Size, worker: &mut Worker) -> Result<()> {
    let result = encode_frames(size, worker, |hardware| {
        // Only this controlled fixture substitutes a software codec.
        assert_eq!(hardware.backend, encode::Backend::Hardware);
        let mut software = hardware.clone();
        software.backend = encode::Backend::Software;
        software.frame_drops = encode::FrameDrops::Never;
        let encoder = encode::Encoder::new(&software)?;
        eprintln!("lower {} opened {size}", encoder.name());
        Ok(encoder)
    });
    eprintln!("lower software worker returned {result:?}");
    result
}

async fn check_audio(
    audio: &mut moq_audio::encode::Producer,
    reader: &mut container::Consumer<Wire>,
    decoder: &mut moq_audio::decode::Decoder,
    pts: u64,
) {
    let pcm = 0.25f32.to_le_bytes().repeat(2 * 960);
    audio
        .write(&moq_audio::Frame::new(
            Timestamp::from_micros(pts).unwrap(),
            pcm.into(),
        ))
        .unwrap();
    let container::Read::Frame { frame, .. } = complete(reader.read()).await.unwrap().unwrap()
    else {
        panic!("unexpected audio discontinuity");
    };
    decoder.decode(&frame.payload).unwrap();
    let samples = decoder.receive().unwrap().unwrap().samples;
    assert!(!samples.is_empty());
    eprintln!("Opus input_us={pts} decoded_samples={}", samples.len());
}

#[tokio::test]
#[cfg_attr(
    not(target_os = "windows"),
    ignore = "requires the Windows build's OpenH264 feature"
)]
async fn one_mapped_picture_reaches_two_decoders_with_the_original_audio_and_catalog() {
    // Debug builds resize and code several QHD pictures on the CPU. Bound
    // individual reads and lifecycle transitions separately from the whole run.
    tokio::time::timeout(Duration::from_secs(60), async {
        let (origin, _driver) = origin::Producer::new(Default::default());
        let publication = Publication::prepare(&origin, "moqcast.screen/test").unwrap();
        let broadcast = publication.route.broadcast();
        let reader = broadcast.consume();
        let mut main_config = encode::Config::new(FHD.0, FHD.1, screen_frame_rate());
        main_config.backend = encode::Backend::Software;
        // Both software encoders must emit every picture the test waits for.
        main_config.frame_drops = encode::FrameDrops::Never;
        main_config.resize = Some(Default::default());
        let mut main = encode::Producer::new(
            broadcast,
            publication.catalog.clone(),
            encode::Options::new(main_config),
        )
        .await
        .unwrap();
        let mut audio = moq_audio::encode::Producer::new(
            broadcast,
            publication.catalog.clone(),
            moq_audio::encode::Input::new(48_000, moq_audio::Layout::Stereo),
            &moq_audio::encode::Options::default(),
        )
        .unwrap();
        let name = main.demand().name().to_owned();
        let mut high = subscribe(&reader, &name, Kind::Video).await;
        let audio_name = audio.demand().name().to_owned();
        let mut sound = subscribe(&reader, &audio_name, Kind::Audio).await;
        let catalog = publication.catalog.snapshot();
        let mut primary = software_decoder(&catalog.video.renditions[&name]);
        let mut opus = moq_audio::decode::Decoder::new(
            &catalog.audio.renditions[&audio_name],
            &moq_audio::decode::Config::new(),
        )
        .unwrap();
        let source = Size::new(2560, 1440);
        let options = VideoEncodingPolicy::Compatible
            .resolve(PublicationInfo {
                width: source.width,
                height: source.height,
            })
            .unwrap()
            .capture_options(Source::Window("test".into()), ShareVideo::default());
        let mut lane = LowerLane::new(&publication, &origin);
        let open = |lane: &mut LowerLane, main: &encode::Producer| {
            bind(lane.begin(&options, main.demand(), source).unwrap())
        };
        let (mut input, driver, owner) = open(&mut lane, &main);
        let task = tokio::spawn(driver.run_with(software_worker));
        input
            .write_mapped(&lane, &mut main, frame(source, 5_117, 32))
            .await
            .unwrap();
        check_frame(&mut high, &mut primary, FHD.into(), 5_117, 32, true).await;
        check_audio(&mut audio, &mut sound, &mut opus, 0).await;
        assert!(!input.wanted());
        assert!(lane.hardware.try_lock().is_ok());

        let mut low = subscribe(&input.lower.broadcast, &input.lower.name, Kind::Video).await;
        owner.confirm_reader();
        assert!(complete(input.changed()).await);
        let first = (39_415, 48);
        input
            .write_mapped(&lane, &mut main, frame(source, first.0, first.1))
            .await
            .unwrap();
        let config = complete(&mut input.config).await.unwrap();
        assert_eq!(config.framerate, Some(30.0));
        let catalog = publication.catalog.snapshot();
        assert_eq!(catalog.video.renditions.len(), 1);
        assert_eq!(catalog.audio.renditions.len(), 1);
        assert!(catalog.audio.renditions.contains_key(audio.demand().name()));
        let mut secondary = software_decoder(&config);
        for (pts, luma) in [first, (72_151, 96), (119_250, 160)] {
            let initial = pts == first.0;
            if !initial {
                input
                    .write_mapped(&lane, &mut main, frame(source, pts, luma))
                    .await
                    .unwrap();
            }
            check_frame(&mut high, &mut primary, FHD.into(), pts, luma, false).await;
            check_frame(&mut low, &mut secondary, HD.into(), pts, luma, initial).await;
        }
        check_audio(&mut audio, &mut sound, &mut opus, 20_000).await;
        drop(low);
        assert_eq!(complete(task).await.unwrap().unwrap(), End::Retired);
        assert!(lane.hardware.try_lock().is_ok());

        // A busy second session must leave the original decoders running.
        let (mut busy, driver, busy_owner) = open(&mut lane, &main);
        let _busy_reader = busy_owner.subscribe(&driver);
        let failure = tokio::spawn(driver.run_with(|_, worker| {
            // Media Foundation can refuse start() on the first write.
            let Some(Work::Encode(first)) = worker.next() else {
                panic!("missing first write")
            };
            assert_eq!(first.timestamp.as_micros().unwrap(), 155_271);
            Err(moq_video::Error::EncoderBusy("first write".into()).into())
        }));
        assert!(complete(busy.changed()).await);
        busy.write_mapped(&lane, &mut main, frame(source, 155_271, 196))
            .await
            .unwrap();
        let error = complete(failure).await.unwrap().unwrap_err();
        assert!(matches!(
            error.downcast_ref(),
            Some(moq_video::Error::EncoderBusy(_))
        ));
        check_frame(&mut high, &mut primary, FHD.into(), 155_271, 196, false).await;
        check_audio(&mut audio, &mut sound, &mut opus, 40_000).await;

        // Re-entry starts at a fresh IDR, even with no primary reader left.
        drop(high);
        assert!(!main.demand().wanted());
        let (mut again, driver, next_owner) = open(&mut lane, &main);
        assert_ne!(input.lower.name, again.lower.name);
        assert_ne!(busy.lower.name, again.lower.name);
        let mut low = subscribe(&again.lower.broadcast, &again.lower.name, Kind::Video).await;
        let task = tokio::spawn(driver.run_with(software_worker));
        next_owner.confirm_reader();
        assert!(complete(again.changed()).await);
        again
            .write_mapped(&lane, &mut main, frame(source, 198_562, 224))
            .await
            .unwrap();
        let mut fresh = software_decoder(&complete(&mut again.config).await.unwrap());
        check_frame(&mut low, &mut fresh, HD.into(), 198_562, 224, true).await;
        again.finish();
        assert_eq!(complete(task).await.unwrap().unwrap(), End::Finished);
        assert!(complete(low.read()).await.unwrap().is_none());
        let _video = main.finish().await.unwrap();
        let _audio = audio.finish().unwrap();
        publication.finish().unwrap();
    })
    .await
    .expect("software codec round trip timed out");
}

// This uses generated I420 surfaces only. A real WGC texture and adapter
// selection still need separate Windows capture validation.
#[cfg(target_os = "windows")]
#[tokio::test]
#[ignore = "requires a Windows GPU supporting two concurrent H.264 Media Foundation sessions"]
async fn native_qhd_and_lower_media_foundation_round_trip() {
    let (origin, _driver) = origin::Producer::new(Default::default());
    let publication = Publication::prepare(&origin, "moqcast.screen/test").unwrap();
    let broadcast = publication.route.broadcast();
    let reader = broadcast.consume();
    let source = Size::new(2560, 1440);
    let options = VideoEncodingPolicy::NativeQhdHardware
        .resolve(PublicationInfo {
            width: source.width,
            height: source.height,
        })
        .unwrap()
        .capture_options(Source::Window("test".into()), ShareVideo::default());
    let mut config = encode::Config::new(source.width, source.height, screen_frame_rate());
    config.backend = options.backend.clone();
    config.codec = options.codec;
    assert_eq!(config.backend, encode::Backend::Hardware);
    let mut main = encode::Producer::new(
        broadcast,
        publication.catalog.clone(),
        encode::Options::new(config),
    )
    .await
    .unwrap();
    let name = main.demand().name().to_owned();
    let mut high = subscribe(&reader, &name, Kind::Video).await;
    let mut lane = LowerLane::new(&publication, &origin);
    let candidate = lane.begin(&options, main.demand(), source).unwrap();
    let (mut input, driver, owner) = bind(candidate);
    let mut low = subscribe(&input.lower.broadcast, &input.lower.name, Kind::Video).await;
    let task = tokio::spawn(driver.run());
    owner.confirm_reader();
    assert!(input.changed().await);

    // Pace the synthetic input by the available slot. The MFT may pipeline,
    // so read both outputs after draining instead of assuming one-call latency.
    let slots = input.frames.borrow().clone().unwrap();
    let pictures = [(5_117, 48), (39_415, 96), (72_151, 160)];
    for (pts, luma) in pictures {
        drop(slots.reserve().await.unwrap());
        input
            .write_mapped(&lane, &mut main, frame(source, pts, luma))
            .await
            .unwrap();
    }
    drop(slots);
    input.retire(End::Finished);
    assert_eq!(task.await.unwrap().unwrap(), End::Finished);
    assert!(lane.hardware.try_lock().is_ok());
    let catalog = publication.catalog.snapshot();
    let mut primary = software_decoder(&catalog.video.renditions[&name]);
    let mut secondary = software_decoder(&input.config.await.unwrap());
    let _video = main.finish().await.unwrap();
    for (pts, luma) in pictures {
        let first = pts == pictures[0].0;
        check_frame(&mut high, &mut primary, source, pts, luma, first).await;
        check_frame(&mut low, &mut secondary, HD.into(), pts, luma, first).await;
    }
    publication.finish().unwrap();
}
