//! Remote Opus selection, decode, and default-output ownership.

#[path = "../../../shared/playback-stats/audio.rs"]
mod payload_read;

use std::sync::Arc;
use std::time::{Duration, Instant};

use hang::catalog::Reference;
use tokio::sync::{OnceCell, mpsc, watch};
use tokio::task::JoinHandle;

use super::sync::{self, AudioLease, MediaClock};
use super::{AudioPhase, AudioSnapshot};

pub(super) const LIVE_EDGE_BUDGET: Duration = Duration::from_millis(80);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Identity {
    track: String,
    codec: hang::catalog::AudioCodec,
    description: Option<Vec<u8>>,
    container: hang::catalog::Container,
    sample_rate: u32,
    channel_count: u32,
}

#[derive(Clone, Debug)]
pub(super) enum Selection {
    NotPublished,
    Unsupported,
    Playable {
        name: String,
        config: Box<hang::catalog::AudioConfig>,
        identity: Identity,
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
                    identity: current, ..
                },
                Self::Playable { identity: next, .. },
            ) => current == next,
            _ => false,
        }
    }
}

impl Selection {
    pub(super) fn from_catalog(mut audio: hang::catalog::Audio, preferred: Option<&str>) -> Self {
        audio.renditions.retain(|_, config| config.enabled);
        if audio.renditions.is_empty() {
            return Self::NotPublished;
        }
        let selected = preferred
            .and_then(|name| {
                audio
                    .renditions
                    .remove(name)
                    .filter(supported_audio)
                    .map(|config| (name.to_owned(), config))
            })
            .or_else(|| {
                audio
                    .renditions
                    .into_iter()
                    .find(|(_, config)| supported_audio(config))
            });
        selected.map_or(Self::Unsupported, |(name, config)| {
            let identity = Identity {
                track: config.track(&name).to_owned(),
                codec: config.codec.clone(),
                description: config.description.as_deref().map(<[u8]>::to_vec),
                container: config.container.clone(),
                sample_rate: config.sample_rate,
                channel_count: config.channel_count,
            };
            Self::Playable {
                name,
                config: Box::new(config),
                identity,
            }
        })
    }

    pub(super) fn name(&self) -> Option<&str> {
        match self {
            Self::Playable { name, .. } => Some(name),
            Self::NotPublished | Self::Unsupported => None,
        }
    }
}

fn supported_audio(config: &hang::catalog::AudioConfig) -> bool {
    config.broadcast.is_none() && matches!(&config.codec, hang::catalog::AudioCodec::Opus)
}

fn decode_config() -> moq_audio::decode::Options {
    let mut options = moq_audio::decode::Options::new();
    options.start = moq_audio::decode::Start::Latest;
    options.output.format = moq_audio::Format::F32;
    options.delay.max = Some(LIVE_EDGE_BUDGET);
    options
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OwnerTeardownReason {
    Stop,
    Replacement,
    Withdraw,
}

impl OwnerTeardownReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Replacement => "replacement",
            Self::Withdraw => "withdraw",
        }
    }
}

pub(super) fn transition_teardown_reason(
    current: &Selection,
    next: &Selection,
) -> OwnerTeardownReason {
    match (current, next) {
        (Selection::Playable { .. }, Selection::NotPublished | Selection::Unsupported) => {
            OwnerTeardownReason::Withdraw
        }
        _ => OwnerTeardownReason::Replacement,
    }
}

pub(super) struct Update {
    pub(super) generation: u64,
    pub(super) snapshot: AudioSnapshot,
}

struct Playback {
    consumer: moq_audio::decode::Consumer,
    sink: moq_audio::playback::Sink,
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

struct OutputClock {
    media: Arc<MediaClock>,
    generation: u64,
    lease: Option<AudioLease>,
    frames_since_drop: Option<usize>,
    ended_at: Option<moq_net::Timestamp>,
}

impl OutputClock {
    fn new(media: Arc<MediaClock>, generation: u64) -> Self {
        let lease = Some(media.audio(generation));
        Self {
            media,
            generation,
            lease,
            frames_since_drop: None,
            ended_at: None,
        }
    }

    fn discontinuity(&mut self) {
        self.lease.take();
        if self.frames_since_drop.is_some() {
            self.frames_since_drop = Some(0);
        }
    }

    fn end_span(&mut self, end: moq_net::Timestamp) {
        self.discontinuity();
        self.ended_at = Some(end);
    }

    fn resume_at(&mut self, start: moq_net::Timestamp) -> bool {
        if self.ended_at.is_none_or(|end| start < end) {
            return false;
        }
        self.ended_at = None;
        true
    }

    fn observe_write(
        &mut self,
        buffered_before: Duration,
        accepted_sample_frames: usize,
        dropped_sample_frames: usize,
        sample_rate: u32,
    ) -> bool {
        if dropped_sample_frames > 0 {
            self.discontinuity();
            self.frames_since_drop = Some(0);
            return false;
        }
        // The previous encoder may drain PCM after End. Keep playing it
        // without letting it steer video across the declared silence.
        if self.ended_at.is_some() || accepted_sample_frames == 0 {
            return false;
        }
        // buffered() includes device latency and may never reach zero. Re-anchor
        // once uninterrupted PCM since the loss covers the queue before this write.
        if let Some(frames) = self.frames_since_drop.as_mut() {
            if accepted_pcm_end(Duration::ZERO, *frames, sample_rate) < buffered_before {
                *frames = frames.saturating_add(accepted_sample_frames);
                return false;
            }
            self.frames_since_drop = None;
        }
        if self.lease.is_none() {
            // The playback owner awaits this task's stop before replacing its generation.
            self.lease = Some(self.media.audio(self.generation));
        }
        true
    }

    fn anchor(&self, end: Duration, buffered: Duration, now: Instant) -> bool {
        self.lease
            .as_ref()
            .is_some_and(|lease| lease.anchor(end, buffered, now))
    }
}

fn volume_scalar(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

impl Playback {
    fn snapshot(&self, phase: AudioPhase, track: &str, codec: &str) -> AudioSnapshot {
        AudioSnapshot {
            phase,
            track: Some(track.to_owned()),
            codec: Some(codec.to_owned()),
            sample_rate: Some(self.consumer.sample_rate()),
            channels: Some(self.consumer.layout().channels()),
            last_error: None,
        }
    }
}

pub(super) struct Task {
    handle: Option<JoinHandle<()>>,
    generation: u64,
    path: String,
    track: Option<String>,
}

pub(super) struct TaskConfig<'a> {
    pub(super) generation: u64,
    pub(super) path: &'a str,
    pub(super) broadcast: &'a moq_net::broadcast::Consumer,
    pub(super) selection: &'a Selection,
    pub(super) updates: &'a mpsc::Sender<Update>,
    pub(super) engine: &'a Arc<OnceCell<moq_audio::playback::Engine>>,
    pub(super) clock: &'a Arc<MediaClock>,
    pub(super) volume: watch::Receiver<u8>,
    pub(super) payload: moqcast_playback_stats::PayloadCounter,
}

impl Task {
    pub(super) fn spawn(config: TaskConfig<'_>) -> Self {
        let TaskConfig {
            generation,
            path,
            broadcast,
            selection,
            updates,
            engine,
            clock,
            volume,
            payload,
        } = config;
        let broadcast = broadcast.clone();
        let selection = selection.clone();
        let track = selection.name().map(str::to_owned);
        let events = Events {
            generation,
            path: path.to_owned(),
            sender: updates.clone(),
        };
        let engine = engine.clone();
        let clock = OutputClock::new(clock.clone(), generation);
        let handle = tokio::spawn(async move {
            run(broadcast, selection, events, engine, clock, volume, payload).await;
        });
        Self {
            handle: Some(handle),
            generation,
            path: path.to_owned(),
            track,
        }
    }

    pub(super) async fn stop(&mut self, reason: OwnerTeardownReason) {
        if let Some(handle) = self.handle.take() {
            let running = !handle.is_finished();
            handle.abort();
            let _ = handle.await;
            if running {
                tracing::info!(
                    broadcast = %self.path,
                    track = ?self.track,
                    audio_generation = self.generation,
                    teardown_reason = reason.as_str(),
                    "remote audio generation stopped by playback owner"
                );
            }
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

async fn run(
    broadcast: moq_net::broadcast::Consumer,
    selection: Selection,
    events: Events,
    engine: Arc<OnceCell<moq_audio::playback::Engine>>,
    mut clock: OutputClock,
    volume: watch::Receiver<u8>,
    payload: moqcast_playback_stats::PayloadCounter,
) {
    events.send(AudioSnapshot::pending()).await;

    let (name, config) = match selection {
        Selection::NotPublished => {
            tracing::debug!(
                broadcast = %events.path,
                audio_generation = events.generation,
                "remote screen has no audio track"
            );
            events.send(AudioSnapshot::no_audio()).await;
            return;
        }
        Selection::Unsupported => {
            tracing::warn!(
                broadcast = %events.path,
                audio_generation = events.generation,
                "remote screen has no supported local Opus rendition; video continues"
            );
            events
                .send(AudioSnapshot::failed(
                    "Remote screen has no supported Opus audio rendition.",
                ))
                .await;
            return;
        }
        Selection::Playable { name, config, .. } => (name, config),
    };

    let codec = config.codec.to_string();
    events
        .send(AudioSnapshot {
            phase: AudioPhase::TrackSelected,
            track: Some(name.clone()),
            codec: Some(codec.clone()),
            sample_rate: Some(config.sample_rate),
            channels: Some(config.channel_count),
            last_error: None,
        })
        .await;

    let consumer =
        match moq_audio::decode::Consumer::new(&broadcast, &config, &name, decode_config()).await {
            Ok(consumer) => consumer,
            Err(error) => {
                tracing::warn!(
                    broadcast = %events.path,
                    track = %name,
                    audio_generation = events.generation,
                    error = %error,
                    "could not open remote Opus decoder; video continues"
                );
                events
                    .send(AudioSnapshot {
                        phase: AudioPhase::Failed,
                        track: Some(name),
                        codec: Some(codec),
                        sample_rate: Some(config.sample_rate),
                        channels: Some(config.channel_count),
                        last_error: Some("Remote Opus audio could not be decoded.".into()),
                    })
                    .await;
                return;
            }
        };
    let output = match engine
        .get_or_try_init(|| moq_audio::playback::Engine::open(Default::default()))
        .await
    {
        Ok(output) => output,
        Err(error) => {
            tracing::warn!(
                broadcast = %events.path,
                track = %name,
                audio_generation = events.generation,
                error = %error,
                "could not open the default audio output; video continues"
            );
            events
                .send(AudioSnapshot {
                    phase: AudioPhase::Failed,
                    track: Some(name),
                    codec: Some(codec),
                    sample_rate: Some(consumer.sample_rate()),
                    channels: Some(consumer.layout().channels()),
                    last_error: Some(
                        "Remote audio could not start on the default output device.".into(),
                    ),
                })
                .await;
            return;
        }
    };
    let mut input = moq_audio::playback::Input::default();
    input.format = moq_audio::Format::F32;
    input.sample_rate = consumer.sample_rate();
    input.layout = consumer.layout();
    let sink = match output.sink(input) {
        Ok(sink) => sink,
        Err(error) => {
            tracing::warn!(
                broadcast = %events.path,
                track = %name,
                audio_generation = events.generation,
                error = %error,
                "could not configure the default audio output; video continues"
            );
            events
                .send(AudioSnapshot {
                    phase: AudioPhase::Failed,
                    track: Some(name),
                    codec: Some(codec),
                    sample_rate: Some(consumer.sample_rate()),
                    channels: Some(consumer.layout().channels()),
                    last_error: Some(
                        "Remote audio could not use the default output device.".into(),
                    ),
                })
                .await;
            return;
        }
    };
    let mut playback = Playback { consumer, sink };
    let _volume_listener = VolumeListener::spawn(playback.sink.control(), volume);

    tracing::info!(
        broadcast = %events.path,
        track = %name,
        codec = %codec,
        sample_rate = playback.consumer.sample_rate(),
        channels = playback.consumer.layout().channels(),
        live_edge_budget_ms = LIVE_EDGE_BUDGET.as_millis() as u64,
        audio_generation = events.generation,
        "remote audio decoder and output sink opened with a live-edge freshness budget"
    );

    let mut decoded = false;
    let mut submitted = false;
    let mut anchored = false;
    let mut expected_end: Option<Duration> = None;
    let mut discontinuity_reported = false;
    let sample_rate = playback.consumer.sample_rate();
    let channels = playback.consumer.layout().channels();
    let stride = (channels as usize * size_of::<f32>()).max(size_of::<f32>());
    // This limits how far a writer can run ahead. It is not startup prebuffering.
    let chunk = (sample_rate as usize * stride).max(stride);
    loop {
        let read = payload_read::read(&mut playback.consumer, &payload).await;
        let frame = match read {
            Ok(Some(moq_audio::decode::Read::Frame(frame))) => frame,
            Ok(Some(event)) => {
                // The track may resume after a gap or an encoder boundary.
                tracing::debug!(?event, "remote audio timeline changed");
                if let moq_audio::decode::Read::End { end, .. } = event {
                    playback.sink.silence();
                    clock.end_span(end);
                } else {
                    clock.discontinuity();
                }
                expected_end = None;
                anchored = false;
                discontinuity_reported = false;
                continue;
            }
            Ok(None) => {
                events
                    .send(failed_snapshot(
                        &playback,
                        &name,
                        &codec,
                        "Remote audio track ended.",
                    ))
                    .await;
                tracing::info!(
                    broadcast = %events.path,
                    track = %name,
                    audio_generation = events.generation,
                    teardown_reason = "ended",
                    "remote audio generation ended; video continues"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(
                    broadcast = %events.path,
                    track = %name,
                    audio_generation = events.generation,
                    error = %error,
                    teardown_reason = "decode_error",
                    "remote audio decode failed; video continues"
                );
                events
                    .send(failed_snapshot(
                        &playback,
                        &name,
                        &codec,
                        "Remote audio decode failed; video is continuing.",
                    ))
                    .await;
                return;
            }
        };

        let Ok(start) = Duration::try_from(frame.timestamp) else {
            events
                .send(failed_snapshot(
                    &playback,
                    &name,
                    &codec,
                    "Remote audio has no presentation time. Video is continuing.",
                ))
                .await;
            return;
        };
        if !decoded {
            decoded = true;
            tracing::info!(
                broadcast = %events.path,
                track = %name,
                audio_generation = events.generation,
                pcm_bytes = frame.data.len(),
                timestamp_us = start.as_micros() as u64,
                "first remote PCM frame decoded"
            );
            events
                .send(playback.snapshot(AudioPhase::PcmDecoded, &name, &codec))
                .await;
        }
        if clock.resume_at(frame.timestamp) {
            playback.sink.resume();
            expected_end = None;
        }
        let end = sync::pcm_frame_end(start, frame.data.len(), sample_rate, channels);
        if let Some(expected) = expected_end
            && !discontinuity_reported
        {
            let tolerance = Duration::from_millis(1);
            if start.saturating_add(tolerance) < expected {
                discontinuity_reported = true;
                tracing::warn!(
                    broadcast = %events.path,
                    track = %name,
                    audio_generation = events.generation,
                    expected_pts_us = expected.as_micros() as u64,
                    actual_pts_us = start.as_micros() as u64,
                    "remote audio PTS regressed; continuing with the new wire timeline"
                );
            } else if start > expected.saturating_add(tolerance) {
                discontinuity_reported = true;
                tracing::warn!(
                    broadcast = %events.path,
                    track = %name,
                    audio_generation = events.generation,
                    expected_pts_us = expected.as_micros() as u64,
                    actual_pts_us = start.as_micros() as u64,
                    gap_us = start.saturating_sub(expected).as_micros() as u64,
                    "remote audio PTS gap detected; continuing with the new wire timeline"
                );
            }
        }
        expected_end = Some(end);

        let mut consumed_frames = 0_usize;
        let mut accepted_end = None;
        let mut output_trusted = true;
        for part in frame.data.chunks(chunk) {
            let buffered = playback.sink.buffered();
            if buffered > sync::AUDIO_PACING_CEILING {
                tokio::time::sleep(buffered - sync::AUDIO_PACING_CEILING).await;
            }
            let buffered_before = playback.sink.buffered();
            let write = match playback.sink.write(part) {
                Ok(write) => write,
                Err(error) => {
                    tracing::warn!(
                        broadcast = %events.path,
                        track = %name,
                        audio_generation = events.generation,
                        error = %error,
                        teardown_reason = "sink_error",
                        "remote PCM submission failed; video continues"
                    );
                    events
                        .send(failed_snapshot(
                            &playback,
                            &name,
                            &codec,
                            "Remote PCM submission failed; video is continuing.",
                        ))
                        .await;
                    return;
                }
            };
            if write.dropped_sample_frames > 0 {
                anchored = false;
            }
            payload.observe_underruns(playback.sink.stats().underruns);
            output_trusted &= clock.observe_write(
                buffered_before,
                write.accepted_sample_frames,
                write.dropped_sample_frames,
                sample_rate,
            );
            if write.accepted_sample_frames > 0 {
                accepted_end = Some(accepted_pcm_end(
                    start,
                    consumed_frames.saturating_add(write.accepted_sample_frames),
                    sample_rate,
                ));
            }
            consumed_frames = consumed_frames.saturating_add(part.len() / stride);
        }
        let Some(accepted_end) = accepted_end else {
            continue;
        };
        let buffered = playback.sink.buffered();
        if output_trusted && clock.anchor(accepted_end, buffered, Instant::now()) && !anchored {
            anchored = true;
            tracing::info!(
                broadcast = %events.path,
                track = %name,
                audio_generation = events.generation,
                buffered_ms = buffered.as_millis() as u64,
                "remote playback clock anchored to submitted CoreAudio PCM"
            );
        }
        if !submitted {
            submitted = true;
            events
                .send(playback.snapshot(AudioPhase::PcmSubmitted, &name, &codec))
                .await;
        }
    }
}

fn accepted_pcm_end(start: Duration, frames: usize, sample_rate: u32) -> Duration {
    let micros = (frames as u128)
        .saturating_mul(1_000_000)
        .checked_div(u128::from(sample_rate))
        .unwrap_or_default();
    start.saturating_add(Duration::from_micros(
        micros.min(u128::from(u64::MAX)) as u64
    ))
}

fn failed_snapshot(playback: &Playback, track: &str, codec: &str, error: &str) -> AudioSnapshot {
    let mut snapshot = playback.snapshot(AudioPhase::Failed, track, codec);
    snapshot.last_error = Some(error.to_owned());
    snapshot
}

struct Events {
    generation: u64,
    path: String,
    sender: mpsc::Sender<Update>,
}

impl Events {
    async fn send(&self, snapshot: AudioSnapshot) {
        let _ = self
            .sender
            .send(Update {
                generation: self.generation,
                snapshot,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn playback_clock_uses_only_pcm_accepted_by_the_sink() {
        let start = Duration::from_millis(10);
        assert_eq!(
            accepted_pcm_end(start, 480, 48_000),
            Duration::from_millis(20)
        );
        assert_eq!(
            accepted_pcm_end(start, 240, 48_000),
            Duration::from_millis(15)
        );
    }

    #[test]
    fn only_the_new_encoder_can_restore_the_clock_after_an_end() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let now = Instant::now();
        let buffered = Duration::from_millis(5);
        let end = moq_net::Timestamp::from_micros(20_000).unwrap();
        assert!(clock.anchor(Duration::from_millis(10), buffered, now));
        clock.end_span(end);
        assert!(media.audio_anchor().is_none());
        assert!(!clock.resume_at(moq_net::Timestamp::from_micros(19_999).unwrap()));
        assert!(!clock.observe_write(Duration::ZERO, 480, 0, 48_000));
        assert!(!clock.anchor(Duration::from_millis(20), buffered, now));
        assert!(clock.resume_at(end));
        assert!(!clock.resume_at(end));
        assert!(clock.observe_write(buffered, 480, 0, 48_000));
        assert!(clock.anchor(Duration::from_millis(30), buffered, now));
        assert!(media.audio_anchor().is_some());
    }

    #[test]
    fn gap_after_end_resumes_audio_master_with_device_latency() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let now = Instant::now();
        let latency = Duration::from_millis(5);
        let end = moq_net::Timestamp::from_micros(20_000).unwrap();
        assert!(clock.anchor(Duration::from_millis(10), latency, now));
        clock.end_span(end);
        clock.discontinuity();
        assert!(!clock.resume_at(moq_net::Timestamp::from_micros(19_999).unwrap()));
        assert!(!clock.observe_write(latency, 48, 0, 48_000));
        assert!(media.audio_anchor().is_none());

        assert!(clock.resume_at(moq_net::Timestamp::from_micros(80_000).unwrap()));
        assert!(!clock.observe_write(latency, 0, 0, 48_000));
        assert!(media.audio_anchor().is_none());
        assert!(clock.observe_write(latency, 480, 0, 48_000));
        assert!(clock.anchor(Duration::from_millis(90), latency, now));
        assert_eq!(
            media.audio_anchor().unwrap().now_at(now),
            Duration::from_millis(85)
        );
    }

    #[test]
    fn gap_invalidates_the_anchor_but_does_not_drop_pcm() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let now = Instant::now();
        let latency = Duration::from_millis(5);
        assert!(clock.anchor(Duration::from_millis(10), latency, now));
        clock.discontinuity();
        assert!(media.audio_anchor().is_none());
        assert!(clock.observe_write(latency, 480, 0, 48_000));
        assert!(clock.anchor(Duration::from_millis(90), latency, now));
    }

    #[test]
    fn gap_after_end_cannot_clear_a_real_sink_drop() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let latency = Duration::from_millis(5);
        let end = moq_net::Timestamp::from_micros(20_000).unwrap();
        clock.end_span(end);
        assert!(!clock.observe_write(latency, 240, 240, 48_000));
        clock.discontinuity();
        assert!(clock.resume_at(end));
        assert!(!clock.observe_write(latency, 480, 0, 48_000));
        assert!(media.audio_anchor().is_none());
        assert!(clock.observe_write(Duration::ZERO, 480, 0, 48_000));
        assert!(clock.anchor(Duration::from_millis(40), latency, Instant::now()));
    }

    #[test]
    fn output_recovers_after_new_pcm_covers_nonzero_device_latency() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let buffered = Duration::from_millis(40);
        for accepted in [0, 240] {
            assert!(!clock.observe_write(buffered, accepted, 480, 48_000));
            assert!(media.audio_anchor().is_none());
            assert!(!clock.observe_write(buffered, 960, 0, 48_000));
            assert!(!clock.observe_write(buffered, 960, 0, 48_000));
            assert!(clock.observe_write(buffered, 960, 0, 48_000));
            assert!(clock.anchor(Duration::from_millis(100), buffered, Instant::now()));
            assert!(media.audio_anchor().is_some());
        }
    }

    #[test]
    fn new_drop_or_gap_restarts_the_recovery_window() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media, 1);
        let buffered = Duration::from_millis(20);
        assert!(!clock.observe_write(buffered, 240, 240, 48_000));
        assert!(!clock.observe_write(buffered, 960, 0, 48_000));
        assert!(!clock.observe_write(buffered, 0, 960, 48_000));
        assert!(!clock.observe_write(buffered, 960, 0, 48_000));
        clock.discontinuity();
        assert!(!clock.observe_write(buffered, 960, 0, 48_000));
        assert!(clock.observe_write(buffered, 960, 0, 48_000));
    }

    #[test]
    fn sink_drop_revokes_audio_master_and_empty_queue_recovers_immediately() {
        let media = Arc::new(MediaClock::default());
        let mut clock = OutputClock::new(media.clone(), 1);
        let now = Instant::now();
        assert!(clock.anchor(Duration::from_millis(20), Duration::from_millis(5), now));
        assert!(media.audio_anchor().is_some());

        assert!(!clock.observe_write(Duration::from_millis(5), 240, 240, 48_000));
        assert!(media.audio_anchor().is_none());
        assert!(!clock.observe_write(Duration::from_millis(2), 0, 480, 48_000));
        assert!(!clock.observe_write(Duration::from_millis(2), 480, 0, 48_000));
        assert!(clock.observe_write(Duration::ZERO, 480, 0, 48_000));
        assert!(clock.anchor(Duration::from_millis(40), Duration::from_millis(5), now));
        assert!(media.audio_anchor().is_some());
    }

    #[test]
    fn playback_volume_percent_maps_to_the_sink_gain_range() {
        assert_eq!(volume_scalar(0), 0.0);
        assert_eq!(volume_scalar(40), 0.4);
        assert_eq!(volume_scalar(100), 1.0);
        assert_eq!(volume_scalar(u8::MAX), 1.0);
    }

    #[test]
    fn empty_catalog_reports_no_audio() {
        assert_eq!(
            Selection::from_catalog(hang::catalog::Audio::default(), None),
            Selection::NotPublished
        );
    }

    #[test]
    fn selects_only_local_opus_renditions() {
        let mut audio = hang::catalog::Audio::default();
        audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );
        assert!(matches!(
            Selection::from_catalog(audio, None),
            Selection::Playable { name, .. } if name == "audio"
        ));

        let mut pcm = hang::catalog::Audio::default();
        pcm.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Pcm, 48_000, 2),
        );
        assert_eq!(Selection::from_catalog(pcm, None), Selection::Unsupported);
    }

    #[test]
    fn rejects_opus_in_an_external_broadcast() {
        let mut audio = hang::catalog::Audio::default();
        let mut config =
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
        config.broadcast = Some(moq_net::path::Relative::new("./audio").unwrap());
        audio.renditions.insert("audio".into(), config);

        assert_eq!(
            Selection::from_catalog(audio.clone(), None),
            Selection::Unsupported
        );
        assert_eq!(
            Selection::from_catalog(audio, Some("audio")),
            Selection::Unsupported
        );
    }

    #[test]
    fn decode_policy_uses_f32_and_live_edge_freshness_budget() {
        let config = decode_config();

        assert_eq!(config.output.format, moq_audio::Format::F32);
        assert!(matches!(config.start, moq_audio::decode::Start::Latest));
        assert_eq!(config.delay.max, Some(Duration::from_millis(80)));
        assert_eq!(config.delay.min, None);
        assert!(config.estimate);
    }

    #[test]
    fn playable_audio_withdrawal_has_a_distinct_teardown_reason() {
        let mut audio = hang::catalog::Audio::default();
        audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );
        let current = Selection::from_catalog(audio, None);

        assert_eq!(
            transition_teardown_reason(&current, &Selection::NotPublished),
            OwnerTeardownReason::Withdraw
        );
    }

    #[tokio::test]
    async fn stop_aborts_and_awaits_audio_task() {
        struct Teardown(Arc<AtomicBool>);
        impl Drop for Teardown {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let stopped = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let task_stopped = stopped.clone();
        let handle = tokio::spawn(async move {
            let _teardown = Teardown(task_stopped);
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        started_rx.await.expect("test task started");
        let mut task = Task {
            handle: Some(handle),
            generation: 7,
            path: "moqcast.screen/peer".into(),
            track: Some("audio".into()),
        };

        task.stop(OwnerTeardownReason::Stop).await;

        assert!(stopped.load(Ordering::Acquire));
        assert!(task.handle.is_none());
    }
}
