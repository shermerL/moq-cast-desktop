use super::*;
use std::time::Duration;
use tokio::sync::oneshot;

fn publication(origin: &moq_net::origin::Producer) -> Publication {
    Publication::prepare(origin, "screen").unwrap()
}

#[tokio::test]
async fn active_media_and_catalog_end_before_the_broadcast_is_withdrawn() {
    for retry_backoff in [false, true] {
        tokio::time::timeout(
            Duration::from_secs(5),
            exercise_active_publication(retry_backoff),
        )
        .await
        .expect("in-process track shutdown stalled");
    }
}

async fn exercise_active_publication(retry_backoff: bool) {
    let (origin, driver) = moq_net::origin::Producer::new(Default::default());
    let _driver = tokio::spawn(moq_net::clock::run(driver));
    let mut announcements = origin.consume().announced();
    let publication = publication(&origin);
    assert!(matches!(
        announcements.next().await,
        Some(moq_net::announce::Event::Present(_))
    ));
    let consumer = publication.route.broadcast().consume();
    let video_track = publication
        .route
        .broadcast()
        .create_track("0.avc3", None)
        .unwrap();
    let mut options = moq_audio::encode::Options::default();
    options.track = Some("0.opus".to_owned());
    let mut audio = moq_audio::encode::Producer::new(
        &mut publication.route.broadcast().clone(),
        publication.catalog.clone(),
        moq_audio::encode::Input::new(48_000, moq_audio::Layout::Stereo),
        &options,
    )
    .unwrap();

    let mut readers = Vec::new();
    for name in ["0.avc3", "0.opus", "catalog.json"] {
        readers.push((
            name,
            consumer.track(name).unwrap().subscribe(None).await.unwrap(),
        ));
    }
    let video_group = video_track
        .append_group(moq_net::frame::Frame::new(
            moq_net::Timestamp::unscaled(0),
            b"video".as_ref(),
        ))
        .unwrap();
    // One full packet and a partial tail for the real Opus producer to drain.
    let pcm = 0.25f32.to_le_bytes().repeat(2 * (960 + 120));
    audio
        .write(&moq_audio::Frame::new(moq_net::Timestamp::ZERO, pcm.into()))
        .unwrap();
    let mut active = Vec::new();
    for (name, mut track) in readers {
        let mut group = track.recv_group().await.unwrap().unwrap();
        assert!(
            group.read_frame().await.unwrap().is_some(),
            "{name} never became active"
        );
        active.push((name, group, track));
    }

    let (control, released) = oneshot::channel::<()>();
    let (stop, requested) = oneshot::channel();
    let still_announced = consumer.clone();
    let driver = async move {
        // Stand in for WGC and finish the track on the local stop signal.
        released.await.unwrap_err();
        assert!(still_announced.track("catalog.json").is_ok());
        video_group.finish().unwrap();
        let _finished = video_track.finish().unwrap();
        Ok(())
    };
    let (entered, waiting) = oneshot::channel();
    let (packet, mut packets) = tokio::sync::mpsc::channel::<()>(1);
    let run = publication.run_tracks(
        requested,
        move || drop(control),
        driver,
        true,
        async move |stop| {
            crate::audio::finish_on_stop(audio, stop, async move |_| {
                entered.send(()).unwrap();
                if retry_backoff {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                } else {
                    packets.recv().await;
                }
                panic!("capture outlived the stop request");
            })
            .await
            .unwrap();
            Ok(())
        },
    );
    let request_stop = async {
        waiting.await.unwrap();
        stop.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(run, request_stop);
    result.unwrap();
    drop(packet);
    assert!(matches!(
        announcements.next().await,
        Some(moq_net::announce::Event::Absent(_))
    ));
    assert!(consumer.track("catalog.json").is_err());

    for (name, mut group, mut track) in active {
        let mut tail_frames = 0;
        loop {
            while group.read_frame().await.unwrap().is_some() {
                tail_frames += 1;
            }
            let Some(next) = track.recv_group().await.unwrap() else {
                break;
            };
            group = next;
        }
        if name == "0.opus" {
            assert!(tail_frames > 0, "the encoder tail was lost");
        }
    }
}

#[tokio::test]
async fn optional_audio_can_fail_while_video_waits_for_a_viewer() {
    let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
    let publication = publication(&origin);
    let (stop, requested) = oneshot::channel();
    let (control, released) = oneshot::channel::<()>();
    let (audio_done, failed) = oneshot::channel();
    let run = publication.run_tracks(
        requested,
        move || drop(control),
        async move {
            released.await.unwrap_err();
            Ok(())
        },
        true,
        async move |_| {
            // An unavailable WASAPI backend reports its own status and exits the audio task.
            audio_done.send(()).unwrap();
            Ok(())
        },
    );
    tokio::pin!(run);
    tokio::select! {
        result = &mut run => panic!("video stopped with optional audio: {result:?}"),
        result = failed => result.unwrap(),
    }
    stop.send(()).unwrap();
    run.await.unwrap();
}

#[tokio::test]
async fn ready_video_error_wins_over_queued_stop_without_finishing_audio_as_success() {
    let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
    let (stop, requested) = oneshot::channel();
    stop.send(()).unwrap();
    let result = publication(&origin)
        .run_tracks(
            requested,
            || panic!("video error already available"),
            async { Err(PublicationFailure::CaptureSourceUnavailable) },
            true,
            async |stop| {
                assert!(
                    stop.await.is_err(),
                    "failed video triggered a graceful audio finish"
                );
                Ok(())
            },
        )
        .await;
    assert_eq!(result, Err(PublicationFailure::CaptureSourceUnavailable));
}

#[tokio::test]
async fn stopping_before_the_sdk_driver_opens_ends_its_registered_track() {
    let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
    let publication = publication(&origin);
    let consumer = publication.route.broadcast().consume();
    let (observer, driver) = moq_video::encode::publish_capture(
        publication.route.broadcast().clone(),
        publication.catalog.clone(),
        moq_video::encode::Capture::default(),
    )
    .unwrap();
    let mut video = consumer
        .track("0.avc3")
        .unwrap()
        .subscribe(None)
        .await
        .unwrap();
    let (stop, request) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    let (stop_video, stopped) = oneshot::channel();
    stop.send(()).unwrap();
    publication
        .run_tracks(
            request,
            move || {
                stop_video.send(()).unwrap();
                resume.send(()).unwrap();
            },
            async move {
                // A pre-stopped driver must finish its registered track without opening a source.
                paused.await.unwrap();
                driver
                    .run_until(async { stopped.await.unwrap() })
                    .await
                    .unwrap();
                Ok(())
            },
            true,
            async |stop| {
                stop.await.unwrap();
                Ok(())
            },
        )
        .await
        .unwrap();
    assert!(observer.is_finished());
    assert!(video.recv_group().await.unwrap().is_none());
    assert!(consumer.is_closed());
}

#[tokio::test]
async fn a_full_relay_ready_queue_cannot_hold_open_a_stopping_publication() {
    use moq_mux::container::{Kind, legacy::Wire};

    let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
    let publication = publication(&origin);
    let catalog = publication.catalog.clone();
    let track = publication
        .route
        .broadcast()
        .create_track("0.avc3", None)
        .unwrap();
    let video = catalog
        .video(
            track,
            Wire(Kind::Video),
            hang::catalog::VideoConfig::new(
                "avc3.64001f".parse::<hang::catalog::VideoCodec>().unwrap(),
            ),
        )
        .unwrap();
    let (events, mut receiver) = tokio::sync::mpsc::channel(1);
    events.try_send("existing event").unwrap();
    let (attempting, attempted) = oneshot::channel();
    let ready = async {
        attempting.send(()).unwrap();
        events.send("ready").await.unwrap();
    };
    let (control, released) = oneshot::channel::<()>();
    let driver = async move {
        released.await.unwrap_err();
        let _finished = video.finish().unwrap();
        Ok(())
    };
    let (stop, request) = oneshot::channel();
    let run = publication.run_tracks(
        request,
        move || drop(control),
        local_video::run(driver, &catalog, Some(ready)),
        false,
        async |_| panic!("system audio was disabled"),
    );
    let stop_after_ready = async {
        attempted.await.unwrap();
        stop.send(()).unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, stop_after_ready)
    })
    .await
    .expect("stopping waited for capacity in the runtime event queue");
    result.unwrap();
    assert_eq!(receiver.try_recv().unwrap(), "existing event");
    assert!(receiver.try_recv().is_err());
}

// Use synthetic media in the real Relay publication and shutdown path.
pub(crate) async fn synthetic_relay_publication(
    origin: moq_net::origin::Producer,
    path: &str,
    system_audio: bool,
    stop: oneshot::Receiver<()>,
    release_video: oneshot::Receiver<()>,
) -> Result<(), PublicationFailure> {
    use moq_mux::container::{Frame, Kind, legacy::Wire};

    let publication = Publication::prepare(&origin, path).unwrap();
    drop(origin);
    let catalog = publication.catalog.clone();
    let track = publication
        .route
        .broadcast()
        .create_track("0.avc3", catalog.track_info(60))
        .unwrap();
    let mut video = catalog
        .video(
            track,
            Wire(Kind::Video),
            hang::catalog::VideoConfig::new(
                "avc3.64001f".parse::<hang::catalog::VideoCodec>().unwrap(),
            ),
        )
        .unwrap();
    let frame = |bytes: &'static [u8], keyframe| {
        Frame::new(moq_net::Timestamp::ZERO, bytes).with_keyframe(keyframe)
    };
    video.write(frame(b"first", true)).unwrap();
    let mut audio_broadcast = publication.route.broadcast().clone();
    let (control, released) = oneshot::channel::<()>();
    publication
        .run_tracks(
            stop,
            move || drop(control),
            async move {
                released.await.unwrap_err();
                // A frame created after graceful stop starts keeps the ordering test
                // independent of buffered video from before the user's command.
                video.write(frame(b"draining", false)).unwrap();
                release_video.await.unwrap();
                let _finished = video.finish().unwrap();
                Ok(())
            },
            system_audio,
            async move |stop| {
                assert!(system_audio, "opened a disabled audio producer");
                let mut options = moq_audio::encode::Options::default();
                options.track = Some("0.opus".into());
                let mut audio = moq_audio::encode::Producer::new(
                    &mut audio_broadcast,
                    catalog,
                    moq_audio::encode::Input::new(48_000, moq_audio::Layout::Stereo),
                    &options,
                )
                .unwrap();
                let pcm = 0.25f32.to_le_bytes().repeat(2 * (960 + 120));
                audio
                    .write(&moq_audio::Frame::new(moq_net::Timestamp::ZERO, pcm.into()))
                    .unwrap();
                crate::audio::finish_on_stop(audio, stop, async |_| std::future::pending().await)
                    .await
                    .unwrap();
                Ok(())
            },
        )
        .await
}
