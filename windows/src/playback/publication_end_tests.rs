//! Device-free frames through the actual subscriber, decoder and playback loop.
use super::*;
use moq_video::encode;
use moqcast_diagnostics::media::WatchSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sequence {
    CatalogFirst,
    VideoFirst,
    AdvertisedAlternative,
    LaterAlternative,
    DisabledOnlyBetweenTracks,
    DisabledOnlyBeforeFirstFrame,
    RejectedStartupConfig,
    RejectedReplacementConfig,
    NoPlayableFrame,
    UnplayedTrackEnds,
    NearbySuccessor,
    NearbyNoSuccessor,
    MediaFailure,
    RemovedReader,
    RetargetBeforeFirstFrame,
    RetargetAfterFirstFrame,
    ResumeAfterEncoderEnd,
    StopBeforeFirstFrame(WatchStop),
    Stop(WatchStop),
}

async fn publish_frames(video: &mut encode::Producer, first: u64) -> anyhow::Result<()> {
    let size = moq_video::Size::new(160, 96);
    let pixels = [36_u8, 120, 210, 255].repeat(size.pixels() as usize);
    for index in first..first + 6 {
        let frame = moq_video::Frame::new(
            moq_net::Timestamp::from_micros(index * 33_333)?,
            moq_video::Surface::rgba(&pixels, size)?,
        );
        video.write(frame).await?;
    }
    Ok(())
}

async fn presented(
    events: &mut mpsc::Receiver<ViewEvent>,
    frames: &watch::Receiver<Option<Arc<PlaybackFrame>>>,
    decoder: u64,
) {
    loop {
        match events.recv().await.expect("playback still running") {
            ViewEvent::DecoderReady { width, height, .. } => {
                assert_eq!((width, height), (160, 96));
                assert_eq!(
                    frames
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .identity
                        .decoder_generation,
                    decoder
                );
                return;
            }
            ViewEvent::Ended { result, .. } => panic!("ended before a playable frame: {result:?}"),
            _ => {}
        }
    }
}

async fn terminal(events: &mut mpsc::Receiver<ViewEvent>) -> Result<(), String> {
    loop {
        if let ViewEvent::Ended { result, .. } = events.recv().await.expect("terminal update") {
            return result;
        }
    }
}

fn advertise_disabled_vp8(
    catalog: &mut moq_mux::catalog::Producer,
    remove_first: bool,
) -> anyhow::Result<()> {
    let mut config = hang::catalog::VideoConfig::new(hang::catalog::VideoCodec::VP8);
    config.enabled = false;
    catalog.mutate(
        |entry| {
            if remove_first {
                entry.video.renditions.remove("a.avc3");
            }
            entry.video.renditions.insert("disabled-vp8".into(), config);
        },
        None,
    )?;
    Ok(())
}

async fn wait_for_demand(mut demand: moq_net::track::Demand, wanted: bool) -> anyhow::Result<()> {
    while demand.wanted_changed().await? != wanted {}
    Ok(())
}

async fn waiting_for_video(events: &mut mpsc::Receiver<ViewEvent>) {
    loop {
        match events.recv().await.expect("waiting for replacement") {
            ViewEvent::WaitingForVideo { generation } => {
                assert_eq!(generation, 1);
                return;
            }
            ViewEvent::Ended { result, .. } => {
                panic!("watch ended while awaiting video: {result:?}")
            }
            _ => {}
        }
    }
}

fn omit_avcc(
    catalog: &mut moq_mux::catalog::Producer,
) -> anyhow::Result<hang::catalog::VideoConfig> {
    let working = catalog.snapshot().video.renditions["a.avc3"].clone();
    catalog.mutate(
        |entry| {
            let video = entry.video.renditions.get_mut("a.avc3").unwrap();
            // CMAF requires avcC, while a legacy H.264 track may use Annex B.
            video.container = hang::catalog::Container::Cmaf {
                init: vec![1].into(),
            };
            video.description = None;
        },
        None,
    )?;
    Ok(working)
}

async fn exercise(sequence: Sequence) -> anyhow::Result<()> {
    let route =
        moq_tokio::origin::spawn().route("fixture", moq_net::origin::RouteOptions::hidden())?;
    let mut broadcast = route.broadcast().clone();
    let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
    let mut config = encode::Config::new(160, 96, moq_video::FrameRate::new(30, 1)?);
    config.backend = encode::Backend::Software;
    let track = |name: &str, catalog: &moq_mux::catalog::Producer| {
        let mut options = encode::Options::new(config.clone());
        options.track = Some(name.to_owned());
        encode::Producer::new(&broadcast, catalog.clone(), options)
    };
    // Keep the media producer's own registration active in the removal test.
    // The advertised catalog can then change while the old subscription still receives data.
    let mut private_metadata = moq_net::broadcast::Info::new().produce();
    let private_registration = matches!(
        sequence,
        Sequence::RemovedReader
            | Sequence::RetargetBeforeFirstFrame
            | Sequence::RetargetAfterFirstFrame
    );
    let media_catalog = if private_registration {
        moq_mux::catalog::Producer::new(&mut private_metadata, Default::default())?
    } else {
        catalog.clone()
    };
    let mut first = track("a.avc3", &media_catalog).await?;
    let working = if sequence == Sequence::RejectedStartupConfig {
        Some(omit_avcc(&mut catalog)?)
    } else {
        None
    };
    if private_registration {
        catalog.mutate(|entry| entry.video = media_catalog.snapshot().video, None)?;
    }
    let mut alternate = if sequence == Sequence::AdvertisedAlternative {
        let mut disabled = catalog.snapshot().video.renditions["a.avc3"].clone();
        disabled.enabled = false;
        catalog.mutate(
            |entry| {
                entry
                    .video
                    .renditions
                    .insert("aa.disabled".into(), disabled);
            },
            None,
        )?;
        Some(track("b.avc3", &catalog).await?)
    } else {
        None
    };

    let (events, mut inbox) = mpsc::channel(16);
    let (frames, mut received) = watch::channel(None);
    let (stop, cancel) = watch::channel(None);
    let (_volume, volume) = watch::channel(50);
    let source = match sequence {
        Sequence::AdvertisedAlternative
        | Sequence::UnplayedTrackEnds
        | Sequence::LaterAlternative
        | Sequence::DisabledOnlyBetweenTracks
        | Sequence::DisabledOnlyBeforeFirstFrame => WatchSource::Relay,
        _ => WatchSource::Nearby,
    };
    let session = crate::watch_session::WatchSession::new(1, source, &Default::default());
    let subscriber = tokio::spawn(run(
        session,
        "fixture".into(),
        broadcast.consume(),
        events,
        frames,
        cancel,
        volume,
    ));

    if let Some(working) = working {
        waiting_for_video(&mut inbox).await;
        assert!(received.borrow().is_none());
        catalog.mutate(
            |entry| {
                entry.video.renditions.insert("a.avc3".into(), working);
            },
            None,
        )?;
    }
    wait_for_demand(first.demand(), true).await?;
    if !matches!(
        sequence,
        Sequence::NoPlayableFrame
            | Sequence::UnplayedTrackEnds
            | Sequence::NearbySuccessor
            | Sequence::NearbyNoSuccessor
            | Sequence::DisabledOnlyBeforeFirstFrame
            | Sequence::RetargetBeforeFirstFrame
            | Sequence::StopBeforeFirstFrame(_)
    ) {
        publish_frames(&mut first, 0).await?;
        presented(&mut inbox, &received, 1).await;
    }
    match sequence {
        Sequence::NoPlayableFrame | Sequence::CatalogFirst | Sequence::RejectedStartupConfig => {
            catalog.finish()?;
        }
        Sequence::RejectedReplacementConfig => {
            let working = omit_avcc(&mut catalog)?;
            waiting_for_video(&mut inbox).await;
            assert!(received.borrow().is_none());
            wait_for_demand(first.demand(), false).await?;
            // The first notification clears the old frame. Wait for the
            // replacement decoder to reject the incomplete config as well.
            waiting_for_video(&mut inbox).await;
            catalog.mutate(
                |entry| {
                    entry.video.renditions.insert("a.avc3".into(), working);
                },
                None,
            )?;
            wait_for_demand(first.demand(), true).await?;
            publish_frames(&mut first, 30).await?;
            presented(&mut inbox, &received, 2).await;
            catalog.finish()?;
        }
        Sequence::DisabledOnlyBeforeFirstFrame => {
            // Leave the old media track open: a disabled-only snapshot isn't EOF.
            advertise_disabled_vp8(&mut catalog, true)?;
            waiting_for_video(&mut inbox).await;
            assert!(received.borrow().is_none());
            assert!(first.demand().wanted());
            let mut next = track("b.avc3", &catalog).await?;
            wait_for_demand(next.demand(), true).await?;
            publish_frames(&mut next, 0).await?;
            presented(&mut inbox, &received, 2).await;
            assert_eq!(
                received.borrow().as_ref().unwrap().identity.view_generation,
                1
            );
            let _finished = next.finish().await?;
            catalog.finish()?;
        }
        Sequence::UnplayedTrackEnds => {
            let _finished = first.finish().await?;
        }
        Sequence::NearbySuccessor | Sequence::NearbyNoSuccessor => {
            let finished = first.finish().await?;
            waiting_for_video(&mut inbox).await;
            assert!(received.borrow().is_none());
            drop(finished);
            if sequence == Sequence::NearbySuccessor {
                let mut next = track("b.avc3", &catalog).await?;
                tokio::select! {
                    result = wait_for_demand(next.demand(), true) => result?,
                    result = terminal(&mut inbox) => panic!("ended before successor: {result:?}"),
                }
                publish_frames(&mut next, 0).await?;
                presented(&mut inbox, &received, 1).await;
                let _finished = next.finish().await?;
                catalog.finish()?;
            } else {
                catalog.finish()?;
            }
        }
        Sequence::RemovedReader => {
            catalog.mutate(
                |entry| {
                    entry.video.renditions.remove("a.avc3");
                },
                None,
            )?;
            loop {
                if let ViewEvent::WaitingForVideo { .. } =
                    inbox.recv().await.expect("wait for replacement")
                {
                    break;
                }
            }
            assert!(received.borrow_and_update().is_none());
            publish_frames(&mut first, 30).await?;
            let demand = first.demand();
            let _finished = first.finish().await?;
            wait_for_demand(demand, false).await?;
            assert!(
                received.borrow().is_none(),
                "a removed video track presented another frame"
            );
            catalog.finish()?;
        }
        Sequence::RetargetBeforeFirstFrame | Sequence::RetargetAfterFirstFrame => {
            // Nearby keeps the catalog ID. Only the subscribed track moves.
            let mut next = track("b.avc3", &media_catalog).await?;
            let mut config = media_catalog.snapshot().video.renditions["b.avc3"].clone();
            config.track = Some("b.avc3".to_owned());
            catalog.mutate(
                |entry| {
                    entry.video.renditions.insert("a.avc3".to_owned(), config);
                },
                None,
            )?;
            wait_for_demand(next.demand(), true).await?;
            assert!(!first.demand().wanted());
            assert!(received.borrow().is_none());
            publish_frames(&mut next, 0).await?;
            presented(&mut inbox, &received, 2).await;
            catalog.finish()?;
            let _finished = next.finish().await?;
        }
        Sequence::ResumeAfterEncoderEnd => {
            first.discontinuity().await?;
            publish_frames(&mut first, 30).await?;
            let resumed = received
                .wait_for(|frame| {
                    frame
                        .as_ref()
                        .is_some_and(|frame| frame.timestamp_us >= 30 * 33_333)
                })
                .await?;
            assert_eq!(resumed.as_ref().unwrap().identity.decoder_generation, 1);
            catalog.finish()?;
        }
        Sequence::Stop(reason) | Sequence::StopBeforeFirstFrame(reason) => {
            stop.send_replace(Some(reason));
            subscriber.await?.map_err(anyhow::Error::msg)?;
            assert!(!first.demand().wanted());
            return Ok(());
        }
        // An unfinished local producer delivers a read error to its subscriber.
        Sequence::MediaFailure => drop(first),
        Sequence::DisabledOnlyBetweenTracks => {
            use moq_mux::catalog::{CatalogFormat, Consumer, Stream};
            let mut observer =
                Consumer::<()>::new(&broadcast.consume(), CatalogFormat::Hang).await?;
            assert!(
                observer
                    .next()
                    .await?
                    .unwrap()
                    .value
                    .video
                    .renditions
                    .contains_key("a.avc3")
            );
            advertise_disabled_vp8(&mut catalog, false)?;
            drop(first.finish().await?);
            loop {
                let tracks = observer.next().await?.unwrap().value.video.renditions;
                if tracks.len() == 1 && tracks.contains_key("disabled-vp8") {
                    break;
                }
            }
            waiting_for_video(&mut inbox).await;
            assert!(received.borrow().is_none());
            let mut next = track("b.avc3", &catalog).await?;
            let demand = next.demand();
            tokio::select! {
                used = wait_for_demand(demand, true) => used?,
                result = terminal(&mut inbox) => panic!("already playing session rejected the catalog gap: {result:?}"),
            }
            publish_frames(&mut next, 0).await?;
            presented(&mut inbox, &received, 2).await;
            assert_eq!(
                received.borrow().as_ref().unwrap().identity.view_generation,
                1
            );
            let _finished = next.finish().await?;
            catalog.finish()?;
        }
        Sequence::VideoFirst | Sequence::LaterAlternative | Sequence::AdvertisedAlternative => {
            let _finished = first.finish().await?;
            if sequence != Sequence::AdvertisedAlternative {
                // Observe the old decoder releasing its output before allowing
                // either the replacement or the catalog EOF to arrive.
                loop {
                    if received.borrow_and_update().is_none() {
                        break;
                    }
                    tokio::select! {
                        changed = received.changed() => changed.expect("watch must stay open for the catalog"),
                        result = terminal(&mut inbox) => panic!("video EOF ended the watch before the catalog: {result:?}"),
                    }
                }
                if sequence == Sequence::LaterAlternative {
                    alternate = Some(track("b.avc3", &catalog).await?);
                }
            }
            if let Some(ref mut next) = alternate {
                wait_for_demand(next.demand(), true).await?;
                publish_frames(next, 0).await?;
                presented(&mut inbox, &received, 2).await;
            }
            catalog.finish()?;
        }
    }
    let result = terminal(&mut inbox).await;
    if matches!(
        sequence,
        Sequence::NoPlayableFrame
            | Sequence::UnplayedTrackEnds
            | Sequence::NearbyNoSuccessor
            | Sequence::MediaFailure
    ) {
        assert!(
            result.is_err(),
            "{sequence:?} lost its real playback failure"
        );
    } else {
        result.map_err(anyhow::Error::msg)?;
    }
    let joined = subscriber.await?;
    assert_eq!(
        joined.is_err(),
        matches!(
            sequence,
            Sequence::NoPlayableFrame
                | Sequence::UnplayedTrackEnds
                | Sequence::NearbyNoSuccessor
                | Sequence::MediaFailure
        )
    );
    Ok(())
}

async fn verify(sequence: Sequence) {
    tokio::time::timeout(std::time::Duration::from_secs(10), exercise(sequence))
        .await
        .unwrap_or_else(|_| panic!("{sequence:?} playback stalled"))
        .unwrap();
}

#[tokio::test]
async fn catalog_eof_after_video_is_a_clean_end() {
    verify(Sequence::CatalogFirst).await;
}
#[tokio::test]
async fn video_eof_then_catalog_eof_is_a_clean_end() {
    verify(Sequence::VideoFirst).await;
}
#[tokio::test]
async fn single_track_eof_selects_an_already_advertised_alternative() {
    verify(Sequence::AdvertisedAlternative).await;
}
#[tokio::test]
async fn single_track_eof_accepts_a_later_catalog_replacement() {
    verify(Sequence::LaterAlternative).await;
}

#[tokio::test]
async fn disabled_only_catalog_between_two_h264_tracks_keeps_the_same_watch() {
    verify(Sequence::DisabledOnlyBetweenTracks).await;
}

#[tokio::test]
async fn disabled_only_catalog_before_first_frame_keeps_the_same_watch() {
    verify(Sequence::DisabledOnlyBeforeFirstFrame).await;
}

#[tokio::test]
async fn rejected_startup_config_recovers_on_the_same_track() {
    verify(Sequence::RejectedStartupConfig).await;
}

#[tokio::test]
async fn rejected_replacement_config_recovers_on_the_same_track() {
    verify(Sequence::RejectedReplacementConfig).await;
}

#[tokio::test]
async fn disabled_only_catalog_at_startup_reports_no_supported_video() -> anyhow::Result<()> {
    let route =
        moq_tokio::origin::spawn().route("fixture", moq_net::origin::RouteOptions::hidden())?;
    let mut broadcast = route.broadcast().clone();
    let mut catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
    advertise_disabled_vp8(&mut catalog, false)?;
    let (events, mut inbox) = mpsc::channel(16);
    let (frames, received) = watch::channel(None);
    let (_stop, cancel) = watch::channel(None);
    let (_volume, volume) = watch::channel(50);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        run(
            crate::watch_session::WatchSession::new(1, WatchSource::Nearby, &Default::default()),
            "fixture".into(),
            broadcast.consume(),
            events,
            frames,
            cancel,
            volume,
        ),
    )
    .await?;
    assert_eq!(
        result.unwrap_err(),
        "remote screen has no enabled video rendition"
    );
    assert_eq!(
        terminal(&mut inbox).await.unwrap_err(),
        "remote screen has no enabled video rendition"
    );
    assert!(received.borrow().is_none());
    Ok(())
}
#[tokio::test]
async fn catalog_eof_before_the_first_playable_video_is_a_startup_failure() {
    verify(Sequence::NoPlayableFrame).await;
}
#[tokio::test]
async fn real_media_error_after_video_remains_a_failure() {
    verify(Sequence::MediaFailure).await;
}

#[tokio::test]
async fn removing_a_live_track_hides_its_frames_before_its_reader_ends() {
    verify(Sequence::RemovedReader).await;
}

#[tokio::test]
async fn same_catalog_id_replaces_both_pending_and_playing_subscriptions() {
    verify(Sequence::RetargetBeforeFirstFrame).await;
    verify(Sequence::RetargetAfterFirstFrame).await;
}

#[tokio::test]
async fn stopping_or_withdrawing_before_the_first_group_releases_the_subscription() {
    for reason in [
        WatchStop::User,
        WatchStop::Withdrawn,
        WatchStop::ConnectionLost,
    ] {
        verify(Sequence::StopBeforeFirstFrame(reason)).await;
    }
}

#[tokio::test]
async fn encoder_end_can_resume_without_replacing_the_subscription() {
    verify(Sequence::ResumeAfterEncoderEnd).await;
}

#[tokio::test]
async fn nearby_can_replace_an_ended_track_before_the_first_frame() {
    verify(Sequence::NearbySuccessor).await;
}

#[tokio::test]
async fn nearby_fails_when_the_catalog_ends_without_a_first_frame() {
    verify(Sequence::NearbyNoSuccessor).await;
}

#[tokio::test]
async fn relay_exhausted_before_any_frame_is_a_startup_failure() {
    verify(Sequence::UnplayedTrackEnds).await;
}

#[test]
fn watch_exit_reasons_are_exported_for_the_finished_session() {
    let root = tempfile::tempdir().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "playback::publication_end_tests::export_watch_exit_reasons",
            "--ignored",
            "--nocapture",
        ])
        .env("LOCALAPPDATA", root.path())
        .env("MOQCAST_TEST_WATCH_END_DIR", root.path())
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
}

#[tokio::test]
#[ignore = "requires its own process-wide diagnostic history and writer"]
async fn export_watch_exit_reasons() {
    use moqcast_diagnostics::{BuildInfo, Config, ExportRequest, Paths, Platform};
    use std::io::Read;
    let root = std::path::PathBuf::from(std::env::var_os("MOQCAST_TEST_WATCH_END_DIR").unwrap());
    let diagnostics = moqcast_diagnostics::init(
        Config::new(
            Paths::for_platform(Platform::Windows).unwrap(),
            BuildInfo::new("test"),
        )
        .with_stderr(false),
    );
    let mut previous_id = None;
    for (sequence, file, expected) in [
        (Sequence::VideoFirst, "catalog-eof", "ended"),
        (Sequence::Stop(WatchStop::Withdrawn), "withdrawn", "ended"),
        (Sequence::Stop(WatchStop::User), "user-stop", "stopped"),
        (
            Sequence::Stop(WatchStop::ConnectionLost),
            "connection-lost",
            "failed",
        ),
        (Sequence::MediaFailure, "media-failure", "failed"),
        (Sequence::NoPlayableFrame, "startup-failure", "failed"),
    ] {
        verify(sequence).await;
        let path = root.join(format!("{file}.zip"));
        diagnostics
            .handle()
            .export(ExportRequest::new(&path))
            .unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut json = String::new();
        archive
            .by_name("media-session.json")
            .unwrap()
            .read_to_string(&mut json)
            .unwrap();
        let record: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(record["current"].is_null(), "{sequence:?}");
        let ended = &record["last_ended"];
        assert_eq!(ended["status"], expected, "{sequence:?}");
        let id = ended["session_id"].as_u64().unwrap();
        assert!(previous_id.is_none_or(|prior| id > prior), "{sequence:?}");
        previous_id = Some(id);
    }
}

#[path = "../../../shared/test-media/hevc.rs"]
mod hevc_reference;

#[tokio::test]
#[ignore = "requires a Windows HEVC decoder; no capture or encoder is used"]
async fn watch_external_hevc_reference() -> anyhow::Result<()> {
    let source = moq_net::broadcast::Info::new().produce();
    let consumer = source.consume();
    let feed = hevc_reference::feed(source)?;
    let session =
        crate::watch_session::WatchSession::new(1, WatchSource::Nearby, &Default::default());
    let (events, mut inbox) = mpsc::channel(8);
    let (frames, mut decoded) = watch::channel(None);
    let (stop, canceled) = watch::channel(None);
    let (_volume, volume) = watch::channel(100);
    let playback = run(
        session,
        "reference".into(),
        consumer,
        events,
        frames,
        canceled,
        volume,
    );
    let observe = async {
        let mut samples = Vec::new();
        let mut decoder_info = None;
        while samples.len() < 8 || decoder_info.is_none() {
            tokio::select! {
                event = inbox.recv() => match event {
                    Some(ViewEvent::DecoderReady { decoder, video_codec, width:160, height:96, .. }) => decoder_info = Some((decoder,video_codec)),
                    Some(ViewEvent::Ended { result, .. }) => anyhow::bail!("decoder ended: {result:?}"),
                    None => anyhow::bail!("watcher closed"),
                    _ => {}
                },
                result = decoded.changed() => {
                    result?;
                    let Some(frame) = decoded.borrow_and_update().clone() else { continue; };
                    anyhow::ensure!((frame.width, frame.height) == (160,96));
                    let pts = frame.timestamp_us;
                    let level = frame.rgba[0];
                    let black = (pts / 100_000).is_multiple_of(2);
                    anyhow::ensure!(if black { level < 40 } else { level > 210 }, "pts={pts} red={level}");
                    if let Some(&(previous,_)) = samples.last() { anyhow::ensure!(pts > previous); }
                    samples.push((pts,level));
                }
            }
        }
        anyhow::ensure!(
            samples.iter().any(|&(_, y)| y < 40) && samples.iter().any(|&(_, y)| y > 210)
        );
        eprintln!("external HEVC 160x96 backend/codec={decoder_info:?} (pts_us,red)={samples:?}");
        Ok(())
    };
    tokio::pin!(playback);
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::select! {
            r = &mut playback => anyhow::bail!("watcher ended: {r:?}"),
            r = feed => r,
            r = observe => {
                r?;
                stop.send_replace(Some(WatchStop::User));
                playback.await.map_err(anyhow::Error::msg)
            }
        }
    })
    .await?
}
