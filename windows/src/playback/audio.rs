//! Remote audio selection, decode, and system-output ownership.

#[path = "../../../shared/playback-stats/audio.rs"]
mod payload_read;

use std::time::{Duration, Instant};

use hang::catalog::Reference;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

use super::sync::{self, AudioAnchor, AudioClockReader, AudioClockWriter};
use super::{
    AudioStats, ViewAudioPhase, ViewAudioSnapshot, ViewEvent, callback_consumed_nonzero,
    output_diagnostics, pcm_duration_us, pcm_has_nonzero_f32,
};

const REPORT_INTERVAL: Duration = Duration::from_secs(1);

fn remote_audio_decode_config() -> moq_audio::decode::Options {
    let mut options = moq_audio::decode::Options::new();
    options.start = moq_audio::decode::Start::Latest;
    options.output.format = moq_audio::Format::F32;
    options.delay.max = Some(super::AV_LIVE_EDGE_BUDGET);
    options
}

#[derive(Clone)]
pub(super) enum Selection {
    NotPublished,
    Unsupported,
    Playable {
        name: String,
        config: Box<hang::catalog::AudioConfig>,
    },
}

impl PartialEq for Selection {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NotPublished, Self::NotPublished) | (Self::Unsupported, Self::Unsupported) => {
                true
            }
            (
                Self::Playable {
                    name: current_name,
                    config: current,
                },
                Self::Playable {
                    name: next_name,
                    config: next,
                },
            ) => {
                // Labels and stream measurements do not change the decoder or sink.
                current_name == next_name
                    && current.track(current_name) == next.track(next_name)
                    && current.broadcast == next.broadcast
                    && current.codec == next.codec
                    && current.description == next.description
                    && current.sample_rate == next.sample_rate
                    && current.channel_count == next.channel_count
                    && current.container == next.container
                    && current.enabled == next.enabled
            }
            _ => false,
        }
    }
}

impl Selection {
    pub(super) fn from_catalog(audio: &hang::catalog::Audio) -> Self {
        let mut selection = Self::NotPublished;
        for (name, config) in &audio.renditions {
            if !config.enabled {
                continue;
            }
            if config.broadcast.is_none()
                && matches!(
                    config.codec,
                    hang::catalog::AudioCodec::Opus | hang::catalog::AudioCodec::Pcm
                )
            {
                return Self::Playable {
                    name: name.clone(),
                    config: Box::new(config.clone()),
                };
            }
            selection = Self::Unsupported;
        }
        selection
    }

    pub(super) fn playable(&self) -> bool {
        matches!(self, Self::Playable { .. })
    }
}

struct Playback {
    consumer: moq_audio::decode::Consumer,
    sink: Option<moq_audio::playback::Sink>,
    engine: moq_audio::playback::Engine,
}

struct VolumeListener {
    task: JoinHandle<()>,
}

impl VolumeListener {
    fn spawn(control: moq_audio::playback::Control, mut volume: watch::Receiver<u8>) -> Self {
        control.set_volume(volume_scalar(*volume.borrow_and_update()));
        let task = tokio::spawn(async move {
            while volume.changed().await.is_ok() {
                control.set_volume(volume_scalar(*volume.borrow_and_update()));
            }
        });
        Self { task }
    }
}

impl Drop for VolumeListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn volume_scalar(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

fn timestamp_rounding(scale: u64) -> Duration {
    let quantum = scale.min(moq_net::Timescale::MILLI.as_u64());
    Duration::from_micros(1_000_000u64.div_ceil(quantum) + 1_000_000u64.div_ceil(scale) + 1)
}

impl Playback {
    async fn open(
        broadcast: &moq_net::broadcast::Consumer,
        name: &str,
        config: &hang::catalog::AudioConfig,
    ) -> anyhow::Result<Self> {
        let decode = remote_audio_decode_config();
        let consumer = moq_audio::decode::Consumer::new(broadcast, config, name, decode).await?;
        let engine = moq_audio::playback::Engine::open(Default::default()).await?;
        let mut input = moq_audio::playback::Input::default();
        input.format = moq_audio::Format::F32;
        input.sample_rate = consumer.sample_rate();
        input.layout = consumer.layout();
        let sink = engine.sink(input)?;
        Ok(Self {
            consumer,
            sink: Some(sink),
            engine,
        })
    }

    fn sink(&self) -> &moq_audio::playback::Sink {
        self.sink
            .as_ref()
            .expect("sink is only absent while draining")
    }

    async fn restart_sink(&mut self) -> anyhow::Result<()> {
        let mut input = moq_audio::playback::Input::default();
        input.format = moq_audio::Format::F32;
        input.sample_rate = self.consumer.sample_rate();
        input.layout = self.consumer.layout();
        replace_sink(&mut self.sink, moq_audio::playback::Sink::finish, || {
            self.engine.sink(input)
        })
        .await?;
        Ok(())
    }

    fn snapshot(&self, phase: ViewAudioPhase, codec: &str) -> ViewAudioSnapshot {
        ViewAudioSnapshot {
            phase,
            codec: Some(codec.to_owned()),
            sample_rate: Some(self.consumer.sample_rate()),
            channels: Some(self.consumer.layout().channels()),
            last_error: None,
        }
    }
}

// Taking the sink gives the pending drain sole cleanup ownership. A cancelled
// replacement must not create an output or leave old PCM behind in a reused sink.
async fn replace_sink<S, F: std::future::Future<Output = ()>, E>(
    sink: &mut Option<S>,
    finish: impl FnOnce(S) -> F,
    reopen: impl FnOnce() -> Result<S, E>,
) -> Result<(), E> {
    finish(sink.take().expect("active sink")).await;
    *sink = Some(reopen()?);
    Ok(())
}

pub(super) struct Task {
    task: JoinHandle<()>,
    pub(super) clock: AudioClockReader,
}

impl Task {
    pub(super) fn spawn(
        broadcast: &moq_net::broadcast::Consumer,
        selection: &Selection,
        events: Events,
        volume: watch::Receiver<u8>,
        payload: moqcast_playback_stats::PayloadCounter,
    ) -> Self {
        let broadcast = broadcast.clone();
        let selection = selection.clone();
        let (writer, clock) = sync::audio_clock();
        let task = tokio::spawn(async move {
            run(broadcast, selection, events, writer, volume, payload).await;
        });
        Self { task, clock }
    }

    pub(super) async fn stop(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    broadcast: moq_net::broadcast::Consumer,
    selection: Selection,
    events: Events,
    clock: AudioClockWriter,
    volume: watch::Receiver<u8>,
    payload: moqcast_playback_stats::PayloadCounter,
) {
    let started_at = Instant::now();
    events
        .send(ViewAudioSnapshot {
            phase: ViewAudioPhase::Pending,
            ..ViewAudioSnapshot::default()
        })
        .await;

    let (name, config) = match selection {
        Selection::NotPublished => {
            tracing::debug!(
                broadcast = ?events.path,
                view_generation = events.generation,
                "remote screen has no audio track"
            );
            events
                .send(ViewAudioSnapshot {
                    phase: ViewAudioPhase::NotPublished,
                    ..ViewAudioSnapshot::default()
                })
                .await;
            return;
        }
        Selection::Unsupported => {
            tracing::warn!(
                broadcast = ?events.path,
                view_generation = events.generation,
                "remote screen has no supported audio track; video continues"
            );
            events
                .send(ViewAudioSnapshot {
                    phase: ViewAudioPhase::Failed,
                    last_error: Some("Remote screen has no supported audio rendition.".to_owned()),
                    ..ViewAudioSnapshot::default()
                })
                .await;
            return;
        }
        Selection::Playable { name, config } => (name, config),
    };

    let codec = config.codec.to_string();
    events
        .send(ViewAudioSnapshot {
            phase: ViewAudioPhase::TrackSelected,
            codec: Some(codec.clone()),
            sample_rate: Some(config.sample_rate),
            channels: Some(config.channel_count),
            ..ViewAudioSnapshot::default()
        })
        .await;
    tracing::info!(
        broadcast = ?events.path,
        view_generation = events.generation,
        track = ?name,
        codec = %codec,
        catalog_sample_rate = config.sample_rate,
        catalog_channels = config.channel_count,
        container = ?config.container,
        output_device = "system-default",
        "remote audio track selected"
    );

    let mut playback = match Playback::open(&broadcast, &name, &config).await {
        Ok(playback) => playback,
        Err(error) => {
            tracing::warn!(
                broadcast = ?events.path,
                view_generation = events.generation,
                track = ?name,
                error = %error,
                "could not start remote audio; video continues"
            );
            events
                .send(ViewAudioSnapshot {
                    phase: ViewAudioPhase::Failed,
                    codec: Some(config.codec.to_string()),
                    sample_rate: Some(config.sample_rate),
                    channels: Some(config.channel_count),
                    last_error: Some(
                        "Remote audio could not start on the default output device.".to_owned(),
                    ),
                })
                .await;
            return;
        }
    };
    let mut _volume_listener = VolumeListener::spawn(playback.sink().control(), volume.clone());
    tracing::info!(
        broadcast = ?events.path,
        view_generation = events.generation,
        track = ?name,
        codec = %codec,
        decoded_sample_rate = playback.consumer.sample_rate(),
        decoded_channels = playback.consumer.layout().channels(),
        live_edge_budget_ms = super::AV_LIVE_EDGE_BUDGET.as_millis() as u64,
        elapsed_ms = elapsed_ms(started_at),
        output_device = "system-default",
        "remote audio pipeline opened; output callback has not been observed"
    );
    output_diagnostics::spawn("pipeline_open", events.generation, elapsed_ms(started_at));

    let mut stats = AudioStats::default();
    let mut reports = tokio::time::interval(REPORT_INTERVAL);
    reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    reports.tick().await;
    let mut callback_nonzero_observed = false;
    let mut timeline = sync::AudioTimeline::default();
    let mut output_trust = sync::AudioOutputTrust::default();
    let mut previous_rounding = Duration::ZERO;
    let mut ended_at = None;
    let mut gap = false;

    loop {
        tokio::select! {
            decoded = payload_read::read(&mut playback.consumer, &payload) => {
                use moq_audio::decode::Read;
                let frame = match decoded {
                    Ok(Some(Read::Frame(frame))) => frame,
                    Ok(Some(Read::End { end, .. })) => {
                        // The old encoder's drain can still follow the marker before this PTS.
                        // Timestamp ordering breaks ties by scale. Compare media times
                        // so a new packet at the same instant resumes immediately.
                        let Ok(end) = Duration::try_from(end) else {
                            let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                            audio.last_error = Some("Remote audio has no end time. Video is continuing.".to_owned());
                            events.send(audio).await;
                            return;
                        };
                        ended_at = Some(end);
                        playback.sink.as_mut().expect("active sink").silence();
                        clock.update(None);
                        continue;
                    }
                    Ok(Some(Read::Gap { .. })) => {
                        gap = true;
                        clock.update(None);
                        continue;
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) => {
                        clock.update(None);
                        playback.sink.take().expect("active sink").finish().await;
                        tracing::debug!(
                            broadcast = ?events.path,
                            view_generation = events.generation,
                            track = ?name,
                            "remote audio track ended"
                        );
                        let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                        audio.last_error = Some("Remote audio track ended.".to_owned());
                        events.send(audio).await;
                        return;
                    }
                    Err(error) => {
                        tracing::warn!(
                            broadcast = ?events.path,
                            view_generation = events.generation,
                            track = ?name,
                            error = %error,
                            "remote audio decode failed; video continues"
                        );
                        let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                        audio.last_error =
                            Some("Remote audio playback failed; video is continuing.".to_owned());
                        events.send(audio).await;
                        return;
                    }
                };

                let (Ok(pts), Some(scale)) = (Duration::try_from(frame.timestamp), frame.timestamp.scale()) else {
                    let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                    audio.last_error = Some("Remote audio has no presentation time. Video is continuing.".to_owned());
                    events.send(audio).await;
                    return;
                };
                let timestamp_us = pts.as_micros();
                let bytes = frame.data.len();
                let duration_us = pcm_duration_us(
                    bytes,
                    playback.consumer.layout().channels(),
                    playback.consumer.sample_rate(),
                );
                let nonzero_pcm = pcm_has_nonzero_f32(&frame.data);
                let (first_frame, first_nonzero_pcm) =
                    stats.decoded(timestamp_us, bytes, duration_us, nonzero_pcm);
                if first_frame {
                    tracing::info!(
                        broadcast = ?events.path,
                        view_generation = events.generation,
                        track = ?name,
                        frame_pts_us = %timestamp_us,
                        pcm_bytes = bytes,
                        pcm_duration_us = %duration_us,
                        nonzero_pcm,
                        elapsed_ms = elapsed_ms(started_at),
                        "decoded first remote PCM frame"
                    );
                    events
                        .send(playback.snapshot(ViewAudioPhase::Decoded, &codec))
                        .await;
                }
                if first_nonzero_pcm {
                    tracing::info!(
                        broadcast = ?events.path,
                        view_generation = events.generation,
                        track = ?name,
                        frame_pts_us = %timestamp_us,
                        pcm_bytes = bytes,
                        elapsed_ms = elapsed_ms(started_at),
                        "decoded first nonzero remote PCM frame"
                    );
                }

                let duration = Duration::from_micros(duration_us.min(u128::from(u64::MAX)) as u64);
                // Match the decoder's transport-quantization allowance. Conversion
                // to microseconds can round the sum of PTS and duration once more.
                let rounding = timestamp_rounding(scale.as_u64());
                let boundary_rounding = rounding.max(previous_rounding);
                previous_rounding = rounding;
                // A declared pause keeps the sink and its volume listener. Only
                // unannounced loss requires draining and replacing the output span.
                if gap || (ended_at.is_none() && timeline.needs_drain(pts, boundary_rounding)) {
                    clock.update(None);
                    tracing::info!(view_generation = events.generation, frame_pts_us = %timestamp_us,
                        "draining previous audio span before resuming after a timestamp gap");
                    // Keep this one decoded frame and the old volume listener while
                    // draining. Cancelling the audio task drops the drain and frame.
                    if let Err(error) = playback.restart_sink().await {
                        tracing::warn!(view_generation = events.generation, error = %error,
                            "could not resume audio after a timestamp gap; video continues");
                        let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                        audio.last_error = Some("Remote audio output could not resume.".to_owned());
                        events.send(audio).await;
                        return;
                    }
                    _volume_listener = VolumeListener::spawn(playback.sink().control(), volume.clone());
                    timeline = sync::AudioTimeline::default();
                    output_trust = sync::AudioOutputTrust::default();
                    gap = false;
                    ended_at = None;
                    tracing::info!(view_generation = events.generation, frame_pts_us = %timestamp_us,
                        "audio output span replaced on the existing engine");
                } else if ended_at.is_some_and(|end| pts >= end) {
                    playback.sink.as_mut().expect("active sink").resume();
                    ended_at = None;
                    timeline = sync::AudioTimeline::default();
                }
                if clock.observe_source(&mut timeline, pts, duration) {
                    tracing::warn!(
                        view_generation = events.generation,
                        "audio PTS discontinuity; video uses latest frames until the audio task is replaced"
                    );
                }

                let buffered_before = playback.sink().buffered();
                let write = match playback.sink.as_mut().expect("active sink").write(&frame.data) {
                    Ok(write) => write,
                    Err(error) => {
                        stats.write_failed();
                        tracing::warn!(
                            broadcast = ?events.path,
                            view_generation = events.generation,
                            track = ?name,
                            frame_pts_us = %timestamp_us,
                            error = %error,
                            "remote PCM sink write failed; video continues"
                        );
                        log_interval(&events, &name, &codec, &playback, &mut stats);
                        let mut audio = playback.snapshot(ViewAudioPhase::Failed, &codec);
                        audio.last_error =
                            Some("Remote audio playback failed; video is continuing.".to_owned());
                        events.send(audio).await;
                        return;
                    }
                };
                payload.observe_underruns(playback.sink().stats().underruns);
                let output_trusted = output_trust.observe(
                    buffered_before,
                    write.accepted_sample_frames,
                    write.dropped_sample_frames,
                );
                if !output_trusted {
                    clock.update(None);
                }
                if write.accepted_sample_frames == 0 {
                    continue;
                }
                let now = Instant::now();
                let anchor = if ended_at.is_none() && timeline.is_continuous() && output_trusted {
                    AudioAnchor::new(
                        sync::accepted_pcm_end(
                            pts,
                            write.accepted_sample_frames,
                            playback.consumer.sample_rate(),
                        ),
                        playback.sink().buffered(),
                        now,
                    )
                } else {
                    None
                };
                clock.update(anchor);
                if stats.wrote(write.accepted_sample_frames) {
                    let elapsed_ms = elapsed_ms(started_at);
                    tracing::info!(
                        broadcast = ?events.path,
                        view_generation = events.generation,
                        track = ?name,
                        frame_pts_us = %timestamp_us,
                        buffered_us = %playback.sink().buffered().as_micros(),
                        accepted_sample_frames = write.accepted_sample_frames,
                        dropped_sample_frames = write.dropped_sample_frames,
                        elapsed_ms,
                        "first remote PCM sink write returned successfully; output callback has not been observed"
                    );
                    output_diagnostics::spawn("first_sink_write", events.generation, elapsed_ms);
                    events
                        .send(playback.snapshot(ViewAudioPhase::Writing, &codec))
                        .await;
                }
            }
            _ = reports.tick() => {
                let peak = log_interval(&events, &name, &codec, &playback, &mut stats);
                if !callback_nonzero_observed && callback_consumed_nonzero(peak) {
                    callback_nonzero_observed = true;
                    let elapsed_ms = elapsed_ms(started_at);
                    tracing::info!(
                        broadcast = ?events.path,
                        view_generation = events.generation,
                        track = ?name,
                        peak,
                        elapsed_ms,
                        "audio output callback consumed nonzero PCM; audible output is not proven"
                    );
                    output_diagnostics::spawn(
                        "first_nonzero_callback",
                        events.generation,
                        elapsed_ms,
                    );
                    events
                        .send(playback.snapshot(ViewAudioPhase::CallbackConsumed, &codec))
                        .await;
                }
            }
        }
    }
}

fn elapsed_ms(started_at: Instant) -> u64 {
    started_at
        .elapsed()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn log_interval(
    events: &Events,
    track: &str,
    codec: &str,
    playback: &Playback,
    stats: &mut AudioStats,
) -> f32 {
    let report = stats.take_report();
    let buffered_us = playback.sink().buffered().as_micros();
    let peak = playback.sink().control().peak();
    tracing::info!(
        broadcast = ?events.path,
        view_generation = events.generation,
        track,
        codec,
        decoded_frames = report.decoded_frames,
        nonzero_pcm_frames = report.nonzero_pcm_frames,
        decoded_bytes = report.decoded_bytes,
        sink_writes = report.sink_writes,
        sink_write_errors = report.sink_write_errors,
        first_pts_us = ?report.first_pts_us,
        last_pts_us = ?report.last_pts_us,
        pts_gaps = report.pts_gaps,
        max_pts_gap_us = %report.max_pts_gap_us,
        pts_regressions = report.pts_regressions,
        buffered_us = %buffered_us,
        peak,
        callback_consumed_nonzero_pcm = callback_consumed_nonzero(peak),
        "remote audio playback interval"
    );
    peak
}

#[derive(Clone)]
pub(super) struct Events {
    generation: u64,
    path: String,
    sender: mpsc::Sender<ViewEvent>,
}

impl Events {
    pub(super) fn new(generation: u64, path: &str, sender: &mpsc::Sender<ViewEvent>) -> Self {
        Self {
            generation,
            path: path.to_owned(),
            sender: sender.clone(),
        }
    }

    async fn send(&self, audio: ViewAudioSnapshot) {
        let _ = self
            .sender
            .send(ViewEvent::AudioChanged {
                generation: self.generation,
                path: self.path.clone(),
                audio,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stopping_the_audio_task_aborts_a_pending_drain_without_touching_replay() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct Owned(Arc<AtomicUsize>);
        impl Drop for Owned {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        struct Finished(Option<tokio::sync::oneshot::Sender<()>>);
        impl Drop for Finished {
            fn drop(&mut self) {
                let _ = self.0.take().unwrap().send(());
            }
        }
        let released = Arc::new(AtomicUsize::new(0));
        let created = Arc::new(AtomicUsize::new(0));
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let (cleaned, cleanup) = tokio::sync::oneshot::channel();
        let (writer, clock) = sync::audio_clock();
        let released_task = released.clone();
        let created_task = created.clone();
        let task = tokio::spawn(async move {
            // Last local to drop, so the acknowledgement covers the owned state.
            let _finished = Finished(Some(cleaned));
            let _writer = writer;
            let _pending_frame = Owned(released_task.clone());
            let mut sink = Some(Owned(released_task.clone()));
            replace_sink(
                &mut sink,
                |old| async move {
                    let _old = old;
                    entered.send(()).unwrap();
                    std::future::pending::<()>().await;
                },
                || {
                    created_task.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, ()>(Owned(released_task))
                },
            )
            .await
            .unwrap();
        });
        let playback = Task { task, clock };
        waiting.await.unwrap();
        let (next_writer, next_clock) = sync::audio_clock();
        next_writer.update(AudioAnchor::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Instant::now(),
        ));
        drop(playback);
        cleanup.await.unwrap();
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert_eq!(created.load(Ordering::SeqCst), 0);
        assert!(next_clock.anchor().is_some());
    }

    #[test]
    fn continuous_pcm_survives_long_quantized_timestamp_sequences() {
        let rate = 44_100u64;
        let duration = sync::accepted_pcm_end(Duration::ZERO, 1_024, rate as u32);
        for scale in [1_000u64, 48_000, 1_000_000] {
            let mut timeline = sync::AudioTimeline::default();
            for index in 0..10_000u64 {
                let stamp = index * 1_024 * scale / rate;
                let pts = Duration::from_micros(stamp * 1_000_000 / scale);
                assert!(
                    !timeline.needs_drain(pts, timestamp_rounding(scale)),
                    "continuous frame {index}, timescale {scale}"
                );
                assert!(!timeline.observe(pts, duration));
            }
        }
    }

    #[test]
    fn timestamp_tolerance_tracks_transport_precision_not_frame_duration() {
        assert_eq!(timestamp_rounding(1_000_000), Duration::from_micros(1_002));
        assert_eq!(timestamp_rounding(1_000), Duration::from_micros(2_001));
        assert_eq!(timestamp_rounding(48_000), Duration::from_micros(1_022));
    }

    #[test]
    fn sink_replacement_waits_for_drain_and_samples_the_latest_volume() {
        use std::{
            cell::Cell,
            future::Future,
            task::{Context, Waker},
        };
        let (done, drained) = tokio::sync::oneshot::channel();
        let (volume, latest) = watch::channel(80u8);
        let created = Cell::new(0);
        let mut sink = Some(80u8);
        let mut replace = Box::pin(replace_sink(
            &mut sink,
            |_| async { drained.await.unwrap() },
            || {
                created.set(created.get() + 1);
                Ok::<_, ()>(*latest.borrow())
            },
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(replace.as_mut().poll(&mut cx).is_pending());
        volume.send_replace(0);
        assert_eq!(created.get(), 0);
        done.send(()).unwrap();
        assert_eq!(
            replace.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        );
        drop(replace);
        assert_eq!(created.get(), 1);
        assert_eq!(sink, Some(0));
    }

    #[test]
    fn cancelling_a_pending_drain_releases_ownership_without_reopening() {
        use std::{
            cell::Cell,
            future::Future,
            task::{Context, Waker},
        };
        struct Owned<'a>(&'a Cell<usize>);
        impl Drop for Owned<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let released = Cell::new(0);
        let created = Cell::new(0);
        let mut sink = Some(Owned(&released));
        let (writer, reader) = sync::audio_clock();
        writer.update(AudioAnchor::new(
            Duration::from_secs(1),
            Duration::from_millis(20),
            Instant::now(),
        ));
        let mut replacement = Box::pin(async {
            let _clock = writer;
            // Model the one retained decoded frame, owned by the same audio task.
            let _frame = Owned(&released);
            replace_sink(
                &mut sink,
                |old| async move {
                    let _old = old;
                    std::future::pending::<()>().await;
                },
                || {
                    created.set(1);
                    Ok::<_, ()>(Owned(&released))
                },
            )
            .await
        });
        assert!(
            replacement
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(replacement);
        assert_eq!(released.get(), 2);
        assert_eq!(created.get(), 0);
        assert!(sink.is_none());
        assert!(reader.anchor().is_none());
        // A later task owns its own clock; old cleanup cannot clear it.
        let (next, next_reader) = sync::audio_clock();
        next.update(AudioAnchor::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Instant::now(),
        ));
        assert!(next_reader.anchor().is_some());
    }

    #[test]
    fn failed_reopening_does_not_restore_a_drained_sink() {
        use std::{
            future::Future,
            task::{Context, Waker},
        };
        let mut sink = Some(1);
        let mut replacement = Box::pin(replace_sink(
            &mut sink,
            |_| async {},
            || Err::<i32, _>("failed"),
        ));
        assert_eq!(
            replacement
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            std::task::Poll::Ready(Err("failed"))
        );
        drop(replacement);
        assert!(sink.is_none());
    }

    #[test]
    fn playback_volume_percent_maps_to_the_sink_gain_range() {
        assert_eq!(volume_scalar(0), 0.0);
        assert_eq!(volume_scalar(40), 0.4);
        assert_eq!(volume_scalar(100), 1.0);
        assert_eq!(volume_scalar(u8::MAX), 1.0);
    }

    #[test]
    fn remote_audio_decode_config_uses_f32_and_80ms_live_edge_budget() {
        let config = remote_audio_decode_config();

        assert_eq!(config.output.format, moq_audio::Format::F32);
        assert!(matches!(config.start, moq_audio::decode::Start::Latest));
        assert_eq!(config.delay.max, Some(Duration::from_millis(80)));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::Selection;
    use hang::catalog::{AudioCodec, AudioConfig, Container};
    use std::time::Duration;

    fn selected(name: &str, config: AudioConfig) -> Selection {
        Selection::Playable {
            name: name.to_owned(),
            config: Box::new(config),
        }
    }

    #[test]
    fn disabled_audio_is_unpublished_and_does_not_mask_a_playable_track() {
        let mut audio = hang::catalog::Audio::default();
        let mut disabled = AudioConfig::new(AudioCodec::Opus, 48_000, 2);
        disabled.enabled = false;
        audio.renditions.insert("a-muted".into(), disabled);
        let silent = Selection::from_catalog(&audio);
        assert!(silent == Selection::NotPublished);
        assert_eq!(
            super::super::video_max_age(silent.playable()),
            Duration::from_millis(33)
        );

        let pcm = AudioConfig::new(AudioCodec::Pcm, 48_000, 2);
        audio.renditions.insert("b-live".into(), pcm.clone());
        let live = Selection::from_catalog(&audio);
        assert!(live == selected("b-live", pcm));
        assert_eq!(
            super::super::video_max_age(live.playable()),
            Duration::from_millis(80)
        );

        audio.renditions.get_mut("b-live").unwrap().broadcast = Some("./other".try_into().unwrap());
        assert!(Selection::from_catalog(&audio) == Selection::Unsupported);
    }

    #[test]
    fn audio_restarts_only_when_the_resolved_track_changes_for_the_same_id() {
        let mut config = AudioConfig::new(AudioCodec::Opus, 48_000, 2);
        let implicit = selected("audio", config.clone());
        config.track = Some("audio".to_owned());
        assert!(implicit == selected("audio", config.clone()));
        config.track = Some("audio/1".to_owned());
        let replacement = selected("audio", config.clone());
        assert!(implicit != replacement);
        config.track = Some("audio/2".to_owned());
        assert!(replacement != selected("audio", config));
    }

    #[test]
    fn audio_measurements_and_labels_preserve_the_running_task() {
        let current = AudioConfig::new(AudioCodec::Opus, 48_000, 2);
        let mut restarted = Vec::new();
        for field in ["label", "bitrate", "jitter", "delay"] {
            let mut next = current.clone();
            match field {
                "label" => next.label = Some("System sound".to_owned()),
                "bitrate" => next.bitrate = Some(128_000),
                "jitter" => next.jitter = Some(Duration::from_millis(40)),
                "delay" => next.delay = Some(Duration::from_millis(80)),
                _ => unreachable!(),
            }
            let old = selected("audio", current.clone());
            let new = selected("audio", next);
            if old != new {
                restarted.push(field);
            }
        }
        assert!(
            restarted.is_empty(),
            "metadata restarted audio: {restarted:?}"
        );
    }

    #[test]
    fn audio_source_and_format_changes_still_replace_the_task() {
        let current = AudioConfig::new(AudioCodec::Opus, 48_000, 2);
        for field in [
            "broadcast",
            "codec",
            "description",
            "sample_rate",
            "channel_count",
            "container",
            "enabled",
        ] {
            let mut next = current.clone();
            match field {
                "broadcast" => next.broadcast = Some("./replacement".try_into().unwrap()),
                "codec" => next.codec = AudioCodec::Pcm,
                "description" => next.description = Some(vec![1, 2, 3].into()),
                "sample_rate" => next.sample_rate = 44_100,
                "channel_count" => next.channel_count = 1,
                "container" => next.container = Container::Loc,
                "enabled" => next.enabled = false,
                _ => unreachable!(),
            }
            next.jitter = Some(Duration::from_millis(40));
            let old = selected("audio", current.clone());
            let new = selected("audio", next);
            assert!(old != new, "{field} failed to replace audio");
        }
        let old = selected("audio", current.clone());
        assert!(old != selected("replacement", current));
        assert!(old != Selection::NotPublished);
        assert!(old != Selection::Unsupported);
        assert!(Selection::NotPublished != Selection::Unsupported);
        assert!(Selection::NotPublished == Selection::NotPublished);
        assert!(Selection::Unsupported == Selection::Unsupported);
    }

    #[test]
    fn audio_container_initialization_changes_replace_the_task() {
        let mut current = AudioConfig::new(AudioCodec::Opus, 48_000, 2);
        current.container = Container::Cmaf {
            init: vec![1, 2, 3].into(),
        };
        let mut next = current.clone();
        assert!(selected("audio", current.clone()) == selected("audio", next.clone()));
        next.container = Container::Cmaf {
            init: vec![1, 2, 4].into(),
        };
        assert!(selected("audio", current) != selected("audio", next));
    }
}
