use super::*;
use crate::media::{CaptureSourceKind, MediaPhase};
use crate::video_format::VideoFormat;
use std::time::Duration;

async fn until(
    owner: &RuntimeOwner,
    stage: &str,
    predicate: impl Fn(&RuntimeSnapshot) -> bool,
) -> anyhow::Result<RuntimeSnapshot> {
    let mut state = owner.snapshots.clone();
    let wait = state.wait_for(|s| {
        predicate(s)
            || s.media.phase == MediaPhase::Failed
            || s.view.phase == ViewPhase::Failed
            || s.relay.lifecycle.phase() == relay::Phase::Failed
    });
    let snapshot = match tokio::time::timeout(Duration::from_secs(25), wait).await {
        Ok(result) => result?.clone(),
        Err(_) => owner.snapshots.borrow().clone(),
    };
    anyhow::ensure!(
        predicate(&snapshot),
        "{stage}: relay={:?} publish={:?} {:?} watch={:?} {:?}",
        snapshot.relay.lifecycle.phase(),
        snapshot.media.phase,
        snapshot.media.last_error,
        snapshot.view.phase,
        snapshot.view.last_error
    );
    Ok(snapshot)
}

async fn watch_card(viewer: &RuntimeOwner, path: &str, format: VideoFormat) -> anyhow::Result<()> {
    let state = until(viewer, "announcement", |s| {
        s.relay.entries.contains_key(path)
    })
    .await?;
    viewer.try_send(RuntimeCommand::Relay(relay::Command::Watch(
        relay::Selection {
            generation: state.relay.lifecycle.generation(),
            revision: state.relay.entries[path],
            path: path.into(),
        },
    )))?;
    let state = until(viewer, "decoder", |s| s.view.phase == ViewPhase::Viewing).await?;
    let codec = state.view.video_codec.as_deref().unwrap_or_default();
    let matches_format = match format {
        VideoFormat::H265 => codec.starts_with("hev") || codec.starts_with("hvc"),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Av1 => codec.starts_with("av01"),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp8 => codec.starts_with("vp8"),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp9 => codec.starts_with("vp09"),
        VideoFormat::H264 => codec.starts_with("avc"),
    };
    anyhow::ensure!(matches_format, "requested {format:?}, decoded {codec}");
    let mut frames = viewer.playback.clone();
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut samples = Vec::new();
        let mut levels = std::collections::BTreeSet::new();
        loop {
            let frame = frames.borrow_and_update().clone();
            if let Some(frame) = frame {
                let sample = (frame.identity.sequence, frame.timestamp_us);
                if let Some(&(seq, pts)) = samples.last() {
                    anyhow::ensure!(sample.0 > seq && sample.1 > pts, "stalled at {sample:?}");
                }
                samples.push(sample);
                let pixels = frame.rgba.as_chunks::<4>().0.iter();
                anyhow::ensure!(pixels.len() > 0);
                let count = pixels.len() as u64;
                let mean = pixels.map(|p| u64::from(p[0])).sum::<u64>() / count;
                levels.insert(mean);
                if samples.len() >= 8 && levels.last().unwrap() - levels.first().unwrap() >= 20 {
                    eprintln!("decoded={codec} decoder={:?} size={}x{} samples={samples:?} mean_red={levels:?}",state.view.decoder, frame.width, frame.height);
                    return Ok(());
                }
            }
            frames.changed().await?;
        }
    }).await?
}

// The runner supplies the numeric HWND of its own named synthetic window.
#[test]
#[ignore = "requires the Windows synthetic card in an interactive desktop session"]
fn native_codec_window_roundtrip() -> anyhow::Result<()> {
    let hwnd: usize = std::env::var("MOQCAST_TEST_WINDOW_ID")?.parse()?;
    anyhow::ensure!(hwnd != 0);
    let id = format!("window:{hwnd}");
    let format = match std::env::var("MOQCAST_TEST_CODEC")?.as_str() {
        "H265" => VideoFormat::H265,
        #[cfg(feature = "software-codecs")]
        "AV1" => VideoFormat::Av1,
        #[cfg(feature = "software-codecs")]
        "VP8" => VideoFormat::Vp8,
        #[cfg(feature = "software-codecs")]
        "VP9" => VideoFormat::Vp9,
        "H264" => VideoFormat::H264,
        _ => anyhow::bail!("unknown or unavailable MOQCAST_TEST_CODEC"),
    };
    let config = RuntimeConfig {
        bind: "127.0.0.1:0".parse()?,
        node: None,
        secret_file: None,
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let publisher = RuntimeOwner::start(config.clone())?;
    let early = RuntimeOwner::start(config.clone())?;
    let late = RuntimeOwner::start(config)?;
    rt.block_on(async {
        let (address, pin, _server) = relay::test_server::listen().await;
        let config = relay::Config::parse(&format!("moqt://{address}/"), &pin)
            .map_err(|_| anyhow::anyhow!("loopback relay configuration"))?;
        for owner in [&publisher, &early, &late] {
            owner.try_send(RuntimeCommand::StopScan)?;
        }
        for owner in [&publisher, &early] {
            owner.try_send(RuntimeCommand::Relay(relay::Command::Connect(
                config.clone(),
            )))?;
            until(owner, "connect", |s| {
                s.relay.lifecycle.phase() == relay::Phase::Connected
            })
            .await?;
        }
        publisher.try_send(RuntimeCommand::RefreshCaptureSources)?;
        let matches = |choice: &CaptureSourceChoice| {
            choice.kind == CaptureSourceKind::Window
                && choice.id == id
                && choice.name == "MoQCast Synthetic Codec Card"
        };
        let catalog = until(&publisher, "synthetic window", |s| {
            s.media.capture_sources.choices.iter().any(matches)
        })
        .await?;
        let choice = catalog
            .media
            .capture_sources
            .choices
            .iter()
            .find(|c| matches(c))
            .unwrap()
            .clone();
        publisher.try_send(RuntimeCommand::SelectCaptureSource { choice })?;
        until(&publisher, "confirmed synthetic selection", |s| {
            s.media
                .capture_sources
                .selected
                .as_ref()
                .is_some_and(matches)
        })
        .await?;
        publisher.try_send(RuntimeCommand::StartRelayShare {
            connection: catalog.relay.lifecycle.generation(),
            prefix: relay::PublishPrefix::parse("codec-card").unwrap(),
            video: crate::video_format::ShareVideo {
                format,
                ..Default::default()
            },
            system_audio: false,
        })?;
        let started = until(&publisher, "encoder", |s| {
            s.media.phase == MediaPhase::Sharing
        })
        .await?;
        let path = started.media.path.as_deref().unwrap();
        eprintln!(
            "published={format:?} path={path} protocol={:?}",
            started.relay.version
        );
        watch_card(&early, path, format).await?;
        late.try_send(RuntimeCommand::Relay(relay::Command::Connect(config)))?;
        watch_card(&late, path, format).await?;
        let watches = [&early, &late].map(|owner| (owner, owner.snapshots.borrow().clone()));
        publisher.try_send(RuntimeCommand::Relay(relay::Command::Stop(started.route)))?;
        until(&publisher, "publisher stopped", |s| {
            s.media.phase == MediaPhase::Idle
                && s.relay.lifecycle.phase() == relay::Phase::Connected
                && s.relay.lifecycle.generation() == started.relay.lifecycle.generation()
        })
        .await?;
        for (viewer, original) in watches {
            let ended = until(viewer, "withdraw", |s| {
                s.relay.entries.is_empty() && s.view.phase == ViewPhase::Unavailable
            })
            .await?;
            anyhow::ensure!(
                ended.relay.lifecycle.phase() == relay::Phase::Connected
                    && ended.relay.lifecycle.generation() == original.relay.lifecycle.generation()
                    && ended.route == original.route
                    && ended.view.generation == original.view.generation
                    && ended.view.path.as_deref() == Some(path)
                    && ended.view.last_error.is_none()
                    && viewer.playback.borrow().is_none(),
                "withdrawal lost watch identity, frame cleanup or Relay connection"
            );
            eprintln!(
                "withdraw={:?} relay={:?} entries={} generation={} path={path} frame_cleared=true",
                ended.view.phase,
                ended.relay.lifecycle.phase(),
                ended.relay.entries.len(),
                ended.view.generation
            );
        }
        Ok(())
    })
}
