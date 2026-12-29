//! Catalog-driven video and Opus playback with decoded-frame delivery.

#[path = "../../shared/video-tracks.rs"]
mod video_tracks;

mod audio;
mod sync;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::watch_session::WatchStop;
use moqcast_diagnostics::media::WatchSource;
use moqcast_ui::DEFAULT_PLAYER_VOLUME_PERCENT;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FrameIdentity {
    pub(crate) view_generation: u64,
    pub(crate) decoder_generation: u64,
    pub(crate) sequence: u64,
}

pub(crate) struct Frame {
    #[cfg(feature = "app")]
    pub(crate) nearby: Option<crate::nearby_decode::selection::Source>,
    pub(crate) identity: FrameIdentity,
    pub(crate) display_width: u32,
    pub(crate) display_height: u32,
    pub(crate) video: moq_video::Frame,
    pub(crate) quarter_turns: u8,
    pub(crate) flip: bool,
    pub(crate) presentation_error: Option<watch::Sender<Option<String>>>,
}

#[cfg(all(feature = "app", target_arch = "aarch64"))]
#[derive(Clone, Debug)]
pub(crate) struct SlidePages(pub(crate) watch::Receiver<Arc<crate::slide_watch::Page>>);

#[cfg(all(feature = "app", target_arch = "aarch64"))]
impl PartialEq for SlidePages {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}
#[cfg(all(feature = "app", target_arch = "aarch64"))]
impl Eq for SlidePages {}

pub(crate) enum Event {
    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    SlidesReady {
        generation: u64,
        pages: SlidePages,
    },
    Started {
        generation: u64,
        decoder: String,
        width: u32,
        height: u32,
    },
    VideoCleared {
        generation: u64,
    },
    VideoChanged {
        generation: u64,
        decoder: String,
        codec: String,
        width: u32,
        height: u32,
    },
    Audio {
        generation: u64,
        snapshot: AudioSnapshot,
    },
    Ended {
        generation: u64,
        result: Result<(), String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AudioPhase {
    #[default]
    Idle,
    Pending,
    NoAudio,
    TrackSelected,
    PcmDecoded,
    PcmSubmitted,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AudioSnapshot {
    pub(crate) phase: AudioPhase,
    pub(crate) track: Option<String>,
    pub(crate) codec: Option<String>,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) channels: Option<u32>,
    pub(crate) last_error: Option<String>,
}

impl AudioSnapshot {
    fn pending() -> Self {
        Self {
            phase: AudioPhase::Pending,
            ..Self::default()
        }
    }

    fn no_audio() -> Self {
        Self {
            phase: AudioPhase::NoAudio,
            ..Self::default()
        }
    }

    fn failed(message: &str) -> Self {
        Self {
            phase: AudioPhase::Failed,
            last_error: Some(message.to_owned()),
            ..Self::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct Owner {
    stats: moqcast_playback_stats::PlaybackStats,
    task: Option<JoinHandle<Result<(), String>>>,
    cancel: Option<watch::Sender<Option<WatchStop>>>,
    volume: Option<watch::Sender<u8>>,
    generation: u64,
}

pub(crate) struct WatchBroadcast {
    pub source: WatchSource,
    pub nearby: Option<moq_net::origin::Consumer>,
    pub path: String,
    pub consumer: moq_net::broadcast::Consumer,
    pub monitor: Option<moq_tokio::connection::Monitor>,
}

struct PlaybackRun {
    path: String,
    broadcast: moq_net::broadcast::Consumer,
    cancel: watch::Receiver<Option<WatchStop>>,
    events: mpsc::Sender<Event>,
    frames: watch::Sender<Option<Arc<Frame>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    volume: watch::Receiver<u8>,
}

impl Owner {
    pub(crate) fn with_stats(stats: moqcast_playback_stats::PlaybackStats) -> Self {
        Self {
            stats,
            task: None,
            cancel: None,
            volume: None,
            generation: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_task_for_test(task: JoinHandle<Result<(), String>>) -> Self {
        Self {
            task: Some(task),
            stats: Default::default(),
            cancel: None,
            volume: None,
            generation: 0,
        }
    }

    pub(crate) fn start(
        &mut self,
        generation: u64,
        broadcast: WatchBroadcast,
        events: mpsc::Sender<Event>,
        frames: watch::Sender<Option<Arc<Frame>>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        debug_assert!(self.task.is_none());
        self.generation = generation;
        let (cancel, cancelled) = watch::channel(None);
        let (volume, volume_rx) = watch::channel(DEFAULT_PLAYER_VOLUME_PERCENT);
        self.cancel = Some(cancel);
        self.volume = Some(volume);
        self.task = Some(tokio::spawn(run(
            PlaybackRun {
                path: broadcast.path,
                broadcast: broadcast.consumer,
                cancel: cancelled,
                events,
                frames,
                wake,
                volume: volume_rx,
            },
            crate::watch_session::WatchSession::with_monitor(
                generation,
                broadcast.source,
                &self.stats,
                broadcast.monitor,
            )
            .with_nearby(broadcast.nearby),
        )));
    }

    pub(crate) fn set_volume(&self, generation: u64, percent: u8) -> bool {
        if self.generation != generation {
            return false;
        }
        let Some(volume) = &self.volume else {
            return false;
        };
        volume.send_replace(percent.min(100));
        true
    }

    pub(crate) async fn stop(&mut self) -> Result<(), String> {
        self.stop_with_reason(WatchStop::User).await
    }

    pub(crate) async fn withdrawn(&mut self) -> Result<(), String> {
        self.stop_with_reason(WatchStop::Withdrawn).await
    }

    pub(crate) fn connection_lost(&self) {
        self.interrupt(WatchStop::ConnectionLost);
    }

    fn interrupt(&self, reason: WatchStop) {
        if let Some(cancel) = &self.cancel {
            cancel.send_if_modified(|current| {
                if current.is_some() {
                    return false;
                }
                *current = Some(reason);
                true
            });
        }
    }

    async fn stop_with_reason(&mut self, reason: WatchStop) -> Result<(), String> {
        self.volume = None;
        self.interrupt(reason);
        self.cancel = None;
        if let Some(task) = self.task.take() {
            let playback = task
                .await
                .map_err(|error| format!("playback shutdown task failed: {error}"))?;
            // A withdrawal may win the runtime's select after playback found a real error.
            // An explicit Stop, including recovery from that error, only waits for cleanup.
            if reason == WatchStop::Withdrawn {
                return playback;
            }
        }
        Ok(())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.interrupt(WatchStop::User);
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct VideoIdentity {
    track: String,
    broadcast: Option<moq_net::path::Relative>,
    codec: hang::catalog::VideoCodec,
    description: Option<Vec<u8>>,
    container: hang::catalog::Container,
    coded_width: Option<u32>,
    coded_height: Option<u32>,
    display: Option<(u32, u32)>,
    quarter_turns: u8,
    flip: bool,
}

#[derive(Clone, Debug)]
struct VideoSelection {
    name: String,
    config: Box<hang::catalog::VideoConfig>,
    identity: VideoIdentity,
}

impl PartialEq for VideoSelection {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl VideoSelection {
    fn from_catalog(
        video: hang::catalog::Video,
        preferred: Option<&str>,
    ) -> anyhow::Result<Option<Self>> {
        let selected = video_tracks::candidate(&video, preferred, &Default::default())
            .map(|(name, config)| (name.clone(), config.clone()));
        let Some((name, config)) = selected else {
            return Ok(None);
        };
        let rotation = video.rotation.unwrap_or(0.0);
        anyhow::ensure!(rotation.is_finite(), "remote screen rotation is invalid");
        let quarter_turns = ((rotation.rem_euclid(360.0) / 90.0).round() as u8) % 4;
        let display = video.display.and_then(|display| {
            (display.width > 0 && display.height > 0).then_some((display.width, display.height))
        });
        let identity = VideoIdentity {
            track: hang::catalog::Reference::track(&config, &name).to_owned(),
            broadcast: config.broadcast.clone(),
            codec: config.codec.clone(),
            description: config.description.as_deref().map(<[u8]>::to_vec),
            container: config.container.clone(),
            coded_width: config.coded_width,
            coded_height: config.coded_height,
            display,
            quarter_turns,
            flip: video.flip.unwrap_or(false),
        };
        Ok(Some(Self {
            name,
            config: Box::new(config),
            identity,
        }))
    }

    async fn decoder(
        &mut self,
        session: &moqcast_diagnostics::media::Session,
        broadcast: &moq_net::broadcast::Consumer,
        max_age: std::time::Duration,
        video: &hang::catalog::Video,
        excluded: &mut video_tracks::Exclusions,
    ) -> anyhow::Result<Option<moq_video::decode::Consumer>> {
        let options = video_tracks::live_options(max_age);
        let Some((name, decoder)) =
            video_tracks::open(video, &self.name, excluded, broadcast, session, options).await?
        else {
            return Ok(None);
        };
        if name != self.name {
            *self = Self::from_catalog(video.clone(), Some(name))?.expect("opened rendition");
        }
        Ok(Some(decoder))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Selection {
    video: Option<VideoSelection>,
    audio: audio::Selection,
}

impl Selection {
    fn has_playable_audio(&self) -> bool {
        matches!(self.audio, audio::Selection::Playable { .. })
    }

    fn video_fallback_ceiling(&self) -> Duration {
        // An audio clock can be temporarily absent during startup or recovery.
        if self.has_playable_audio() {
            sync::AV_FALLBACK_CEILING
        } else {
            sync::VIDEO_ONLY_CEILING
        }
    }

    fn video_max_age(&self) -> Duration {
        if self.has_playable_audio() {
            audio::LIVE_EDGE_BUDGET
        } else {
            crate::watch_session::VIDEO_ONLY_MAX_DELAY
        }
    }

    fn from_catalog(
        catalog: moq_mux::catalog::hang::Catalog<()>,
        current: Option<&Self>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            video: VideoSelection::from_catalog(
                catalog.video,
                current.and_then(|selection| {
                    selection.video.as_ref().map(|video| video.name.as_str())
                }),
            )?,
            audio: audio::Selection::from_catalog(
                catalog.audio,
                current.and_then(|selection| selection.audio.name()),
            ),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MediaChanges {
    video: bool,
    audio: bool,
}

fn media_changes(current: &Selection, next: &Selection, video_reader_active: bool) -> MediaChanges {
    MediaChanges {
        video: next.video != current.video || (next.video.is_some() && !video_reader_active),
        audio: next.audio != current.audio,
    }
}

struct FrameSequence {
    view_generation: u64,
    decoder_generation: u64,
    sequence: u64,
    started: bool,
}

impl FrameSequence {
    fn new(view_generation: u64) -> Self {
        Self {
            view_generation,
            decoder_generation: 0,
            sequence: 0,
            started: false,
        }
    }

    fn replace_decoder(&mut self) {
        self.decoder_generation = self.decoder_generation.wrapping_add(1);
        self.sequence = 0;
    }

    fn next(&mut self) -> (FrameIdentity, bool) {
        self.sequence = self.sequence.wrapping_add(1);
        let first_view_frame = !self.started;
        self.started = true;
        (
            FrameIdentity {
                view_generation: self.view_generation,
                decoder_generation: self.decoder_generation,
                sequence: self.sequence,
            },
            first_view_frame,
        )
    }
}

enum VideoEvent {
    Frame(moq_video::Frame),
    Discontinuity,
    Ended,
    DecoderRejected { error: String, recoverable: bool },
    Failed(String),
}

enum VideoEventDisposition {
    Frame(moq_video::Frame),
    Discontinuity,
    WaitForCatalog,
    TryAlternative { error: String, recoverable: bool },
    FailOwner(String),
}

fn video_event_disposition(event: VideoEvent) -> VideoEventDisposition {
    match event {
        VideoEvent::Frame(frame) => VideoEventDisposition::Frame(frame),
        VideoEvent::Discontinuity => VideoEventDisposition::Discontinuity,
        VideoEvent::Ended => VideoEventDisposition::WaitForCatalog,
        VideoEvent::DecoderRejected { error, recoverable } => {
            VideoEventDisposition::TryAlternative { error, recoverable }
        }
        VideoEvent::Failed(error) => VideoEventDisposition::FailOwner(error),
    }
}

struct VideoUpdate {
    generation: u64,
    event: VideoEvent,
}

fn accept_audio_update(current_generation: u64, update: audio::Update) -> Option<AudioSnapshot> {
    (update.generation == current_generation).then_some(update.snapshot)
}

struct VideoTask {
    max_delay: watch::Sender<Duration>,
    task: Option<JoinHandle<()>>,
    failure: watch::Receiver<Option<String>>,
}

impl VideoTask {
    fn spawn(
        generation: u64,
        mut decoder: moq_video::decode::Consumer,
        counter: moqcast_playback_stats::DecoderCounter,
        updates: &mpsc::Sender<VideoUpdate>,
    ) -> Self {
        let updates = updates.clone();
        let (failed, failure) = watch::channel(None);
        counter.set_payload_source(decoder.payload_counter());
        let (max_delay, mut delay) = watch::channel(decoder.max_delay());
        let task = tokio::spawn(async move {
            let mut decoded_any = false;
            loop {
                // The SDK keeps an in-flight decode across cancelled reads.
                let read = tokio::select! {
                    biased;
                    changed = delay.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        decoder.set_max_delay(*delay.borrow_and_update());
                        continue;
                    }
                    read = decoder.read() => read,
                };
                let event = match read {
                    Ok(Some(moq_video::decode::Read::Frame(frame))) => {
                        decoded_any = true;
                        counter.decoded();
                        VideoEvent::Frame(frame)
                    }
                    Ok(Some(moq_video::decode::Read::End { .. })) => {
                        decoded_any = false;
                        VideoEvent::Discontinuity
                    }
                    Ok(Some(moq_video::decode::Read::Gap { .. })) => {
                        counter.gap();
                        VideoEvent::Discontinuity
                    }
                    Ok(Some(_)) => VideoEvent::Failed("Unknown video decoder event".into()),
                    Ok(None) => VideoEvent::Ended,
                    Err(error) => {
                        counter.decode_error();
                        let rejected = !decoded_any && video_tracks::decoder_rejected(&error);
                        let recoverable = matches!(error, moq_video::Error::Codec(_));
                        let error = error.to_string();
                        // Teardown can win while the terminal event awaits queue capacity.
                        failed.send_replace(Some(error.clone()));
                        if rejected {
                            VideoEvent::DecoderRejected { error, recoverable }
                        } else {
                            VideoEvent::Failed(error)
                        }
                    }
                };
                let terminal = !matches!(&event, VideoEvent::Frame(_) | VideoEvent::Discontinuity);
                if terminal {
                    counter.finish();
                }
                if updates
                    .send(VideoUpdate { generation, event })
                    .await
                    .is_err()
                    || terminal
                {
                    return;
                }
            }
        });
        Self {
            max_delay,
            task: Some(task),
            failure,
        }
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        if let Some(task) = self.task.take() {
            task.abort();
            if let Err(error) = task.await
                && !error.is_cancelled()
            {
                return Err(error.into());
            }
        }
        match self.failure.borrow().as_ref() {
            Some(error) => Err(anyhow::Error::msg(error.clone())),
            None => Ok(()),
        }
    }
}

impl Drop for VideoTask {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn wait_for_cancel(cancel: &mut watch::Receiver<Option<WatchStop>>) {
    if cancel.borrow_and_update().is_some() {
        return;
    }
    loop {
        if cancel.changed().await.is_err() || cancel.borrow_and_update().is_some() {
            return;
        }
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

async fn run(
    playback: PlaybackRun,
    session: crate::watch_session::WatchSession,
) -> Result<(), String> {
    let mut stopped = playback.cancel.clone();
    let generation = session.media.generation();
    let events = playback.events.clone();
    let (result, stop) = match run_inner(playback, &session).await {
        Ok(PlaybackExit::CatalogEnded) => (Ok(()), None),
        Ok(PlaybackExit::Interrupted) => (Ok(()), *stopped.borrow()),
        Err(error) => (Err(video_tracks::watch_error(error)), None),
    };
    session.finish(&result, stop);
    let event = Event::Ended {
        generation,
        result: result.clone(),
    };
    let _ = send_event(&mut stopped, &events, event).await;
    result
}

// The coordinator stops polling this queue while it awaits playback teardown.
async fn send_event(
    cancel: &mut watch::Receiver<Option<WatchStop>>,
    events: &mpsc::Sender<Event>,
    event: Event,
) -> anyhow::Result<bool> {
    tokio::select! {
        biased;
        _ = wait_for_cancel(cancel) => Ok(false),
        result = events.send(event) => {
            result.map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
            Ok(true)
        }
    }
}

enum PlaybackExit {
    CatalogEnded,
    Interrupted,
}

async fn run_inner(
    playback: PlaybackRun,
    watch: &crate::watch_session::WatchSession,
) -> anyhow::Result<PlaybackExit> {
    let stats = &watch.stats;
    let session = &watch.media;
    let generation = session.generation();
    let PlaybackRun {
        path,
        broadcast,
        mut cancel,
        events,
        frames,
        wake,
        volume,
    } = playback;
    // Each run owns its feedback channel; retained frames cannot fail a later run.
    let (presentation_error, mut presentation_errors) = watch::channel(None::<String>);
    let catalog = tokio::select! {
        biased;
        _ = wait_for_cancel(&mut cancel) => return Ok(PlaybackExit::Interrupted),
        result = moq_mux::catalog::Consumer::<()>::new(
            &broadcast,
            moq_mux::catalog::CatalogFormat::Hang,
        ) => result?,
    };
    let mut catalog = video_tracks::WatchCatalog::new(catalog, watch.source);
    let first = tokio::select! {
        biased;
        _ = wait_for_cancel(&mut cancel) => return Ok(PlaybackExit::Interrupted),
        result = catalog.next() => result?
            .ok_or_else(|| anyhow::anyhow!("remote screen catalog ended before the first playable video frame"))?,
    };
    #[cfg(all(feature = "app", target_arch = "aarch64"))]
    if matches!(watch.source, WatchSource::Nearby) && crate::slide_reader::is_presentation(&first) {
        return tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel) => Ok(PlaybackExit::Interrupted),
            result = async {
                let mut reader = crate::slide_reader::Reader::open(&broadcast).await?;
                let first = reader.next().await?.ok_or_else(|| anyhow::anyhow!("Presentation ended before the first page"))?;
                let (latest,pages) = watch::channel(first);
                events.send(Event::SlidesReady {generation, pages:SlidePages(pages)})
                    .await.map_err(|_|anyhow::anyhow!("Playback receiver closed"))?;
                while let Some(page)=reader.next().await? {
                    latest.send_replace(page);
                    wake();
                }
                Ok(PlaybackExit::CatalogEnded)
            } => result,
        };
    }
    let mut latest = first;
    let mut excluded_tracks = video_tracks::Exclusions::new();
    let mut reselect = false;
    // Start::Latest can wait for a keyframe. Keep following the catalog if the
    // publisher replaces an empty track or ends before sending its first frame.
    let (mut selection, first_decoder) = loop {
        let mut selection = Selection::from_catalog(latest.clone(), None)?;
        let video_max_age = selection.video_max_age();
        let Some(video) = &mut selection.video else {
            if let Some(reason) = video_tracks::incompatible(&latest.video, &excluded_tracks) {
                anyhow::bail!(reason);
            }
            break (selection, None);
        };
        tokio::select! {
            biased;
            _ = wait_for_cancel(&mut cancel) => return Ok(PlaybackExit::Interrupted),
            result = video.decoder(session, &broadcast, video_max_age, &latest.video, &mut excluded_tracks) => {
                break (selection, result?);
            }
            update = catalog.next() => {
                let update = update?.ok_or_else(|| anyhow::anyhow!("remote screen catalog ended before the first playable video frame"))?;
                video_tracks::refresh(&mut excluded_tracks, &latest.video, &update.video);
                latest = update;
            }
        }
    };
    let mut sequence = FrameSequence::new(generation);
    let (video_tx, mut video_rx) = mpsc::channel(1);
    let mut decoder_name = None;
    let mut reported_decoder_generation = None;
    let mut video_task = None;
    let media_clock = Arc::new(sync::MediaClock::default());
    #[cfg(feature = "app")]
    let choices =
        crate::nearby_decode::selection::Menu::observe(watch.nearby.as_ref(), &broadcast, {
            let wake = wake.clone();
            move || wake()
        });
    let mut video_scheduler = sync::VideoScheduler::default();
    let mut queue_drops = 0_u64;
    let mut due_skips = 0_u64;
    let mut fallback_reanchors = 0_u64;
    let mut last_video_pts: Option<Duration> = None;
    let mut video_discontinuity_reported = false;

    if let Some(video) = &mut selection.video {
        sequence.replace_decoder();
        if let Some(decoder) = first_decoder {
            decoder_name = Some(decoder.name().to_owned());
            tracing::info!(
                broadcast = path,
                view_generation = generation,
                decoder_generation = sequence.decoder_generation,
                decoder = decoder.name(),
                track = %video.name,
                "remote video decoder opened"
            );
            video_task = Some(VideoTask::spawn(
                sequence.decoder_generation,
                decoder,
                stats.decoder(sequence.decoder_generation),
                &video_tx,
            ));
        } else {
            selection.video = None;
        }
    } else {
        tracing::debug!(
            view_generation = generation,
            "waiting for a playable remote video rendition"
        );
    }

    let (audio_tx, mut audio_rx) = mpsc::channel(8);
    let audio_engine = Arc::new(tokio::sync::OnceCell::new());
    let mut audio_generation = 1_u64;
    let mut audio_task = audio::Task::spawn(audio::TaskConfig {
        generation: audio_generation,
        path: &path,
        broadcast: &broadcast,
        selection: &selection.audio,
        updates: &audio_tx,
        engine: &audio_engine,
        clock: &media_clock,
        volume: volume.clone(),
        payload: stats.audio(),
    });

    let mut original_parked = false;
    let result = async {
        loop {
            if video_scheduler.lower.lower_visible() && let Some(mut task) = video_task.take() {
                // Retire this viewer's video only. The lower reader still uses
                // this scheduler, the broadcast and the original audio clock.
                if let Err(error) = task.stop().await {
                    tracing::debug!(%error, "replaced original video reader ended with an error");
                }
                while video_rx.try_recv().is_ok() {}
                video_scheduler.discard_original();
                stats.clear_decoder();
                original_parked = true;
            }
            let returning = original_parked && !video_scheduler.lower.lower_visible();
            let advance = video_scheduler.advance(media_clock.audio_anchor(), Instant::now());
            if let Some(source) = advance.source_changed {
                tracing::info!(
                    broadcast = path,
                    view_generation = generation,
                    clock_source = ?source,
                    "remote video playback clock source changed"
                );
            }
            if advance.skipped_due > 0 {
                due_skips = due_skips.saturating_add(advance.skipped_due as u64);
                stats.late(advance.skipped_due as u64);
                tracing::debug!(
                    broadcast = path,
                    view_generation = generation,
                    skipped_due = advance.skipped_due,
                    skipped_due_total = due_skips,
                    "remote video scheduler selected the latest due frame"
                );
            }
            if let Some(decoded) = advance.due {
                let selected = selection
                    .video
                    .as_ref()
                    .expect("scheduled video frame has a selection");
                let (identity, first_view_frame) = sequence.next();
                let display = selected.identity.display;
                let quarter_turns = selected.identity.quarter_turns;
                let flip = selected.identity.flip;
                let mut frame = Frame::from_video(decoded, identity, display, quarter_turns, flip)?;
                frame.presentation_error = Some(presentation_error.clone());
                let width = frame.display_width;
                let height = frame.display_height;
                let decoder_generation = frame.identity.decoder_generation;
                if reported_decoder_generation != Some(decoder_generation) {
                    let size = frame.video.size();
                    session.frame_size(size.width, size.height);
                }
                #[cfg(feature = "app")]
                if quarter_turns == 0 && !flip {
                    frame.nearby = choices.as_ref().and_then(|menu| {
                        menu.frame(video_scheduler.lower.clock(), frame.video.size())
                    });
                }
                frames.send_replace(Some(Arc::new(frame)));
                wake();
                if reported_decoder_generation != Some(decoder_generation) {
                    if !send_event(&mut cancel, &events, Event::VideoChanged {
                            generation,
                            decoder: decoder_name
                                .clone()
                                .expect("scheduled video frame has a decoder name"),
                            codec: selected.config.codec.to_string(),
                            width,
                            height,
                        }).await? {
                            break Ok(PlaybackExit::Interrupted);
                        }
                    reported_decoder_generation = Some(decoder_generation);
                }
                if first_view_frame
                    && !send_event(&mut cancel, &events, Event::Started {
                            generation,
                            decoder: decoder_name
                                .clone()
                                .expect("scheduled video frame has a decoder name"),
                            width,
                            height,
                        }).await? {
                            break Ok(PlaybackExit::Interrupted);
                        }
            }

            tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel) => {
                    tracing::debug!(
                        view_generation = generation,
                        "remote playback cancellation received"
                    );
                    break Ok(PlaybackExit::Interrupted);
                }
                changed = presentation_errors.changed() => {
                    changed.expect("playback owns the presentation sender");
                    if let Some(error) = presentation_errors.borrow_and_update().clone() {
                        break Err(anyhow::anyhow!("video presentation failed: {error}"));
                    }
                }
                update = async {
                    if reselect || returning {
                        Ok(Some(latest.clone()))
                    } else {
                        catalog.next().await
                    }
                } => {
                    let Some(update) = update? else {
                        anyhow::ensure!(sequence.started, "remote screen catalog ended before the first playable video frame");
                        tracing::info!(view_generation = generation, "remote screen catalog ended after playback started");
                        break Ok(PlaybackExit::CatalogEnded);
                    };
                    video_tracks::refresh(&mut excluded_tracks, &latest.video, &update.video);
                    latest = update;
                    reselect = false;
                    let mut available = latest.clone();
                    available.video.renditions.retain(|name, _| video_tracks::can_open(&excluded_tracks, name));
                    let mut next = Selection::from_catalog(available, Some(&selection))?;
                    if next.video.is_none() && let Some(reason) = video_tracks::incompatible(&latest.video, &excluded_tracks) { anyhow::bail!(reason); }
                    let active = video_task.is_some() || (original_parked && !returning);
                    let changes = media_changes(&selection, &next, active);
                    if !changes.video && !changes.audio {
                        selection = next;
                        continue;
                    }

                    tracing::info!(
                        view_generation = generation,
                        video_changed = changes.video,
                        audio_changed = changes.audio,
                        old_video_track = %selection
                            .video
                            .as_ref()
                            .map(|video| video.name.as_str())
                            .unwrap_or("<none>"),
                        new_video_track = %next
                            .video
                            .as_ref()
                            .map(|video| video.name.as_str())
                            .unwrap_or("<none>"),
                        "remote screen catalog changed"
                    );

                    if changes.audio {
                        let reason = audio::transition_teardown_reason(
                            &selection.audio,
                            &next.audio,
                        );
                        video_scheduler.reset_fallback();
                        audio_task.stop(reason).await;
                        audio_generation = audio_generation.wrapping_add(1);
                        audio_task = audio::Task::spawn(audio::TaskConfig {
                            generation: audio_generation,
                            path: &path,
                            broadcast: &broadcast,
                            selection: &next.audio,
                            updates: &audio_tx,
                            engine: &audio_engine,
                            clock: &media_clock,
                            volume: volume.clone(),
                            payload: stats.audio(),
                        });
                    }
                    let video_max_age = next.video_max_age();
                    if !changes.video && video_max_age != selection.video_max_age()
                        && let Some(task) = &video_task
                    {
                        task.max_delay.send_replace(video_max_age);
                    }
                    if changes.video {
                        original_parked = false;
                        stats.clear_decoder();
                        if !returning || selection.video != next.video {
                            video_scheduler.reset();
                            frames.send_replace(None);
                            wake();
                            if !send_event(&mut cancel, &events, Event::VideoCleared { generation }).await? {
                                break Ok(PlaybackExit::Interrupted);
                            }
                        }
                        // A withdrawn rendition can still deliver the terminal result of its
                        // existing subscription. Keep it until then, or until a replacement opens.
                        if next.video.is_some() && let Some(mut task) = video_task.take() {
                            tracing::info!(
                                broadcast = path,
                                view_generation = generation,
                                decoder_generation = sequence.decoder_generation,
                                teardown_reason = "replacement",
                                queue_drops,
                                due_skips,
                                fallback_reanchors,
                                "remote video generation stopped by playback owner"
                            );
                            if let Err(error) = task.stop().await {
                                tracing::warn!(view_generation = generation, decoder_generation = sequence.decoder_generation, %error, "replaced video reader ended with an error");
                            }
                        }
                        queue_drops = 0;
                        due_skips = 0;
                        fallback_reanchors = 0;
                        last_video_pts = None;
                        video_discontinuity_reported = false;
                        decoder_name = None;
                        if let Some(video) = &mut next.video {
                            sequence.replace_decoder();
                            let Some(decoder) = (tokio::select! {
                                biased;
                                _ = wait_for_cancel(&mut cancel) => break Ok(PlaybackExit::Interrupted),
                                error = presentation_errors.wait_for(Option::is_some) => {
                                    let error = error.expect("playback owns the presentation sender").clone().expect("nonempty presentation error");
                                    break Err(anyhow::anyhow!("video presentation failed: {error}"));
                                }
                                result = video.decoder(session, &broadcast, video_max_age, &latest.video, &mut excluded_tracks) => result?,
                                update = catalog.next() => {
                                    let Some(update) = update? else {
                                        anyhow::ensure!(sequence.started, "remote screen catalog ended before the first playable video frame");
                                        break Ok(PlaybackExit::CatalogEnded);
                                    };
                                    video_tracks::refresh(&mut excluded_tracks, &latest.video, &update.video);
                                    latest = update;
                                    selection = next;
                                    reselect = true;
                                    continue;
                                }
                            }) else {
                                next.video = None;
                                selection = next;
                                continue;
                            };
                            decoder_name = Some(decoder.name().to_owned());
                            tracing::info!(
                                broadcast = path,
                                view_generation = generation,
                                decoder_generation = sequence.decoder_generation,
                                decoder = decoder.name(),
                                track = %video.name,
                                "remote video decoder rebuilt after catalog change"
                            );
                            video_task = Some(VideoTask::spawn(
                                sequence.decoder_generation,
                                decoder,
                                stats.decoder(sequence.decoder_generation),
                                &video_tx,
                            ));
                        } else {
                            tracing::debug!(
                                view_generation = generation,
                                decoder_generation = sequence.decoder_generation,
                                "remote video rendition withdrawn; waiting for catalog replacement"
                            );
                        }
                    }
                    selection = next;
                }
                update = audio_rx.recv() => {
                    let Some(update) = update else {
                        anyhow::bail!("remote audio event channel closed");
                    };
                    if let Some(snapshot) = accept_audio_update(audio_generation, update)
                        && !send_event(&mut cancel, &events, Event::Audio {
                                generation,
                                snapshot,
                            }).await? {
                            break Ok(PlaybackExit::Interrupted);
                        }
                }
                update = video_rx.recv(), if video_task.is_some() => {
                    let Some(update) = update else {
                        anyhow::bail!("remote video reader stopped");
                    };
                    if update.generation != sequence.decoder_generation {
                        continue;
                    }
                    match video_event_disposition(update.event) {
                        VideoEventDisposition::Frame(_) if selection.video.is_none() => continue,
                        VideoEventDisposition::Frame(decoded) => {
                            let pts = Duration::try_from(decoded.timestamp)?;
                            if !video_scheduler.lower.accepts_original(pts) {
                                continue;
                            }
                            if let Some(previous) = last_video_pts
                                && !video_discontinuity_reported
                            {
                                if pts < previous {
                                    video_discontinuity_reported = true;
                                    tracing::warn!(
                                        broadcast = path,
                                        view_generation = generation,
                                        decoder_generation = sequence.decoder_generation,
                                        previous_pts_us = previous.as_micros() as u64,
                                        actual_pts_us = pts.as_micros() as u64,
                                        "remote video PTS regressed"
                                    );
                                } else if pts.saturating_sub(previous) > Duration::from_secs(1) {
                                    video_discontinuity_reported = true;
                                    tracing::warn!(
                                        broadcast = path,
                                        view_generation = generation,
                                        decoder_generation = sequence.decoder_generation,
                                        gap_us = pts.saturating_sub(previous).as_micros() as u64,
                                        "remote video PTS gap detected"
                                    );
                                }
                            }
                            last_video_pts = Some(pts);
                            let fallback_ceiling = selection.video_fallback_ceiling();
                            let pushed = video_scheduler.push(pts, decoded, Instant::now(), fallback_ceiling);
                            if pushed.fallback_reanchored {
                                fallback_reanchors = fallback_reanchors.saturating_add(1);
                                if fallback_reanchors == 1 {
                                    tracing::info!(
                                        broadcast = path,
                                        view_generation = generation,
                                        decoder_generation = sequence.decoder_generation,
                                        frame_pts_us = pts.as_micros() as u64,
                                        latency_ceiling_ms = fallback_ceiling.as_millis() as u64,
                                        "remote video fallback clock re-anchored to the live edge"
                                    );
                                }
                            }
                            if pushed.dropped.is_some() {
                                queue_drops = queue_drops.saturating_add(1);
                                if queue_drops == 1 {
                                    tracing::warn!(
                                        broadcast = path,
                                        view_generation = generation,
                                        decoder_generation = sequence.decoder_generation,
                                        queue_capacity = sync::MAX_VIDEO_FRAMES,
                                        rejected_incoming = !pushed.accepted,
                                        "remote decoded video frame dropped by the bounded scheduler"
                                    );
                                }
                            }
                        }
                        VideoEventDisposition::Discontinuity => {
                            // Keep drained pictures. Only subscription EOF retires the track.
                            video_scheduler.reset_fallback();
                            last_video_pts = None;
                            video_discontinuity_reported = false;
                        }
                        VideoEventDisposition::WaitForCatalog => {
                            // An already-announced alternative requires no further catalog update.
                            if let Some(video) = &selection.video {
                                excluded_tracks.insert(video.name.clone(), video_tracks::Exclusion::TrackEnded);
                            }
                            reselect = true;
                            stats.clear_decoder();
                            if let Some(mut task) = video_task.take() {
                                task.stop().await?;
                            }
                            video_scheduler.reset();
                            decoder_name = None;
                            tracing::info!(
                                broadcast = path,
                                view_generation = generation,
                                decoder_generation = sequence.decoder_generation,
                                teardown_reason = "ended",
                                queue_drops,
                                due_skips,
                                fallback_reanchors,
                                "remote video track ended; waiting for catalog replacement"
                            );
                        }
                        VideoEventDisposition::TryAlternative { error, recoverable } => {
                            // The reader has delivered its terminal result; its failure
                            // belongs to this configuration, not a later catalog revision.
                            drop(video_task.take());
                            if let Some(video) = &selection.video {
                                video_tracks::reject_startup(&mut excluded_tracks, &video.name, &video.config, decoder_name.as_deref(), recoverable);
                                if !video_tracks::can_recover(&excluded_tracks)
                                    && video_tracks::candidate(&latest.video, None, &excluded_tracks).is_none()
                                {
                                    return Err(video_tracks::exhausted_decoder(&latest.video, &excluded_tracks, error, recoverable));
                                }
                            }
                            tracing::debug!(%error, "trying another rendition after decoder startup failed");
                            reselect = true;
                        }
                        VideoEventDisposition::FailOwner(error) => anyhow::bail!(error),
                    }
                }
                _ = video_scheduler.lower.changed() => {}
                _ = media_clock.changed() => {}
                _ = wait_for_deadline(advance.deadline) => {}
            }
        }
    }
    .await;

    // A cancellation or catalog EOF can win the select after this watch's UI
    // has already reported a presentation failure. Capture it before teardown.
    let result = result.and_then(|exit| {
        if let Some(error) = presentation_errors.borrow().as_ref() {
            anyhow::bail!("video presentation failed: {error}");
        }
        Ok(exit)
    });
    stats.clear_decoder();
    let reader = if let Some(mut task) = video_task {
        tracing::info!(
            broadcast = path,
            view_generation = generation,
            decoder_generation = sequence.decoder_generation,
            teardown_reason = "stop",
            queue_drops,
            due_skips,
            fallback_reanchors,
            "remote video generation stopped by playback owner"
        );
        task.stop().await
    } else {
        Ok(())
    };
    audio_task.stop(audio::OwnerTeardownReason::Stop).await;
    result.and_then(|exit| reader.map(|()| exit))
}

#[cfg(feature = "app")]
impl crate::nearby_decode::LowerPicture for Frame {
    fn from_lower(
        frame: moq_video::Frame,
        view_generation: u64,
        decoder_generation: u64,
        sequence: u64,
    ) -> anyhow::Result<Self> {
        let identity = FrameIdentity {
            view_generation,
            decoder_generation,
            sequence,
        };
        Self::from_video(frame, identity, None, 0, false)
    }
}

impl Frame {
    pub(crate) fn from_video(
        frame: moq_video::Frame,
        identity: FrameIdentity,
        display: Option<(u32, u32)>,
        quarter_turns: u8,
        flip: bool,
    ) -> anyhow::Result<Self> {
        let width = frame.surface.width() as usize;
        let height = frame.surface.height() as usize;
        anyhow::ensure!(
            width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2),
            "remote I420 frame dimensions must be non-zero and even"
        );
        let quarter_turns = quarter_turns % 4;
        let (width, height) = if quarter_turns.is_multiple_of(2) {
            (width, height)
        } else {
            (height, width)
        };
        let (display_width, display_height) = display.unwrap_or((width as u32, height as u32));
        Ok(Self {
            identity,
            display_width,
            display_height,
            video: frame,
            quarter_turns,
            flip,
            #[cfg(feature = "app")]
            nearby: None,
            presentation_error: None,
        })
    }
    #[cfg(test)]
    pub(crate) fn rgba_reference(&self) -> Vec<u8> {
        let image = self.video.surface.to_rgba(&Default::default()).unwrap();
        orient_rgba(
            image.into_data(),
            self.video.size().width as usize,
            self.video.size().height as usize,
            self.quarter_turns,
            self.flip,
        )
        .0
    }

    /// Map displayed coordinates back to the unrotated source, then undo its mirror.
    pub(crate) fn source_uv(&self, x: f32, y: f32) -> [f32; 2] {
        let (x, y) = match self.quarter_turns {
            0 => (x, y),
            1 => (y, 1.0 - x),
            2 => (1.0 - x, 1.0 - y),
            3 => (1.0 - y, x),
            _ => unreachable!("orientation normalized at frame creation"),
        };
        [if self.flip { 1.0 - x } else { x }, y]
    }
}

#[cfg(test)]
fn orient_rgba(
    source: Vec<u8>,
    width: usize,
    height: usize,
    quarter_turns: u8,
    flip: bool,
) -> (Vec<u8>, usize, usize) {
    let quarter_turns = quarter_turns % 4;
    if quarter_turns == 0 && !flip {
        return (source, width, height);
    }
    let (output_width, output_height) = if quarter_turns.is_multiple_of(2) {
        (width, height)
    } else {
        (height, width)
    };
    let mut output = vec![0; source.len()];
    for output_y in 0..output_height {
        for output_x in 0..output_width {
            let (mut source_x, source_y) = match quarter_turns {
                0 => (output_x, output_y),
                1 => (output_y, height - 1 - output_x),
                2 => (width - 1 - output_x, height - 1 - output_y),
                3 => (width - 1 - output_y, output_x),
                _ => unreachable!(),
            };
            if flip {
                source_x = width - 1 - source_x;
            }
            let source_offset = (source_y * width + source_x) * 4;
            let output_offset = (output_y * output_width + output_x) * 4;
            output[output_offset..output_offset + 4]
                .copy_from_slice(&source[source_offset..source_offset + 4]);
        }
    }
    (output, output_width, output_height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nearby_audit_all_playback_notifications_observe_queue_cancellation() {
        use std::future::Future;
        use std::task::Poll;
        for event in [
            Event::Started {
                generation: 1,
                decoder: "test".into(),
                width: 1,
                height: 1,
            },
            Event::VideoChanged {
                generation: 1,
                decoder: "test".into(),
                codec: "test".into(),
                width: 1,
                height: 1,
            },
            Event::Audio {
                generation: 1,
                snapshot: AudioSnapshot::default(),
            },
        ] {
            let (events, mut receiver) = mpsc::channel(1);
            events
                .try_send(Event::Ended {
                    generation: 0,
                    result: Ok(()),
                })
                .unwrap();
            let (cancel, mut cancelled) = watch::channel(None);
            let mut send = std::pin::pin!(send_event(&mut cancelled, &events, event));
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(send.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            cancel.send_replace(Some(WatchStop::User));
            assert!(!send.await.unwrap());
            assert!(matches!(
                receiver.try_recv(),
                Ok(Event::Ended { generation: 0, .. })
            ));
            assert!(receiver.try_recv().is_err());
        }
        let (events, mut receiver) = mpsc::channel(1);
        let (_cancel, mut cancelled) = watch::channel(None);
        assert!(
            send_event(
                &mut cancelled,
                &events,
                Event::Ended {
                    generation: 2,
                    result: Ok(())
                }
            )
            .await
            .unwrap()
        );
        assert!(matches!(
            receiver.recv().await,
            Some(Event::Ended { generation: 2, .. })
        ));
        drop(receiver);
        assert!(
            send_event(
                &mut cancelled,
                &events,
                Event::Ended {
                    generation: 3,
                    result: Ok(())
                }
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn nearby_audit_viewer_panic_is_not_successful_stop() {
        let mut owner = Owner::default();
        owner.task = Some(tokio::spawn(async { panic!("injected viewer failure") }));
        assert!(
            owner.stop().await.is_err(),
            "task failure must reach the LAN coordinator"
        );
    }

    #[tokio::test]
    async fn nearby_audit_cancel_unblocks_queued_playback_end() {
        use std::future::Future;
        use std::task::Poll;
        let producer = moq_net::broadcast::Producer::new(Default::default());
        let broadcast = producer.consume();
        producer.close();
        let (events, _receiver) = mpsc::channel(1);
        events
            .try_send(Event::Ended {
                generation: 0,
                result: Ok(()),
            })
            .unwrap();
        let (cancel, cancelled) = watch::channel(None);
        let (frames, _) = watch::channel(None);
        let (_, volume) = watch::channel(DEFAULT_PLAYER_VOLUME_PERCENT);
        let mut playback = std::pin::pin!(run(
            PlaybackRun {
                path: "moqcast.screen/test".into(),
                broadcast,
                cancel: cancelled,
                events,
                frames,
                wake: Arc::new(|| {}),
                volume,
            },
            crate::watch_session::WatchSession::new(1, WatchSource::Nearby, &Default::default())
        ));
        let first = std::future::poll_fn(|cx| Poll::Ready(playback.as_mut().poll(cx))).await;
        assert!(
            first.is_pending(),
            "full event queue should hold the end notification"
        );
        cancel.send_replace(Some(WatchStop::User));
        let after = std::future::poll_fn(|cx| Poll::Ready(playback.as_mut().poll(cx))).await;
        assert!(
            after.is_ready(),
            "Nearby Off must interrupt a queued end notification"
        );
    }

    #[tokio::test]
    async fn reader_returns_observed_track_failure_even_with_a_full_frame_queue()
    -> anyhow::Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            let broadcast = moq_net::broadcast::Producer::new(Default::default());
            let track = broadcast
                .create_track("screen", None)
                .ok_or(moq_net::Error::Duplicate)?;
            let mut demand = track.demand();
            let partial = track.append_frame(moq_net::frame::Info {
                size: 10,
                timestamp: moq_net::Timestamp::unscaled(0),
            })?;
            let session = crate::watch_session::WatchSession::new(
                32,
                WatchSource::Nearby,
                &Default::default(),
            );
            let mut video = hang::catalog::Video::default();
            video.renditions.insert("screen".into(), h264());
            let mut selected = VideoSelection::from_catalog(video.clone(), None)?.unwrap();
            let decoder = selected
                .decoder(
                    &session.media,
                    &broadcast.consume(),
                    Duration::ZERO,
                    &video,
                    &mut Default::default(),
                )
                .await?
                .expect("H.264 decoder");
            let (updates, mut inbox) = mpsc::channel(1);
            updates
                .try_send(VideoUpdate {
                    generation: 0,
                    event: VideoEvent::Ended,
                })
                .unwrap();
            let mut reader = VideoTask::spawn(1, decoder, session.stats.decoder(1), &updates);
            while !demand.wanted_changed().await? {}
            drop((partial, track));
            let failure = reader
                .failure
                .wait_for(Option::is_some)
                .await?
                .clone()
                .unwrap();
            // The playback loop may now be handling EOF or withdrawal before this event.
            assert_eq!(reader.stop().await.unwrap_err().to_string(), failure);
            assert_eq!(inbox.try_recv().unwrap().generation, 0);
            assert!(inbox.try_recv().is_err());
            Ok(())
        })
        .await?
    }

    fn h264() -> hang::catalog::VideoConfig {
        hang::catalog::VideoConfig::new(hang::catalog::H264 {
            in_band: true,
            profile: 0x42,
            constraints: 0xc0,
            level: 0x1f,
        })
    }

    #[tokio::test]
    async fn unavailable_preferred_hevc_backend_opens_the_other_rendition() {
        let producer = moq_net::broadcast::Producer::new(Default::default());
        let _track = producer.create_track("screen", None).unwrap();
        let mut video = hang::catalog::Video::default();
        video.renditions.insert("screen".into(), h264());
        video.renditions.insert(
            "preferred".into(),
            hang::catalog::VideoConfig::new(
                "hev1.1.6.L93.B0"
                    .parse::<hang::catalog::VideoCodec>()
                    .unwrap(),
            ),
        );
        let session = moqcast_diagnostics::media::Session::watch(701, WatchSource::Nearby);
        let mut options = moq_video::decode::Options::new();
        options.decoder.backend = moq_video::decode::Backend::Software;
        let mut excluded = Default::default();
        let (name, decoder) = video_tracks::open(
            &video,
            "preferred",
            &mut excluded,
            &producer.consume(),
            &session,
            options,
        )
        .await
        .unwrap()
        .expect("fallback decoder");
        assert!(excluded.contains_key("preferred"));
        assert_eq!(name, "screen");
        assert_eq!(decoder.name(), "openh264");
    }

    #[test]
    fn replacing_decoder_advances_only_decoder_generation() {
        let mut sequence = FrameSequence::new(7);
        sequence.replace_decoder();
        let (first, first_view_frame) = sequence.next();
        sequence.replace_decoder();
        let (replacement, replacement_first_view_frame) = sequence.next();

        assert_eq!(first.view_generation, 7);
        assert_eq!(replacement.view_generation, 7);
        assert!(replacement.decoder_generation > first.decoder_generation);
        assert_eq!(replacement.sequence, 1);
        assert!(first_view_frame);
        assert!(!replacement_first_view_frame);
    }

    #[test]
    fn stale_view_generation_cannot_change_current_playback_volume() {
        let (volume, mut current) = watch::channel(DEFAULT_PLAYER_VOLUME_PERCENT);
        let owner = Owner {
            stats: Default::default(),
            task: None,
            cancel: None,
            volume: Some(volume),
            generation: 7,
        };

        assert!(!owner.set_volume(6, 25));
        assert_eq!(*current.borrow_and_update(), DEFAULT_PLAYER_VOLUME_PERCENT);
        assert!(owner.set_volume(7, 25));
        assert_eq!(*current.borrow_and_update(), 25);
    }

    #[test]
    fn conversion_rotates_and_flips_without_changing_pixels() {
        let source = vec![
            0, 0, 0, 255, 64, 64, 64, 255, 128, 128, 128, 255, 255, 255, 255, 255,
        ];
        let (plain, _, _) = orient_rgba(source.clone(), 2, 2, 0, false);
        let (rotated, width, height) = orient_rgba(source.clone(), 2, 2, 1, false);
        assert_eq!((width, height), (2, 2));
        assert_eq!(&rotated[0..4], &plain[8..12]);
        assert_eq!(&rotated[4..8], &plain[0..4]);
        assert_eq!(&rotated[8..12], &plain[12..16]);
        assert_eq!(&rotated[12..16], &plain[4..8]);

        let (flipped, _, _) = orient_rgba(source.clone(), 2, 2, 0, true);
        assert_eq!(&flipped[0..4], &plain[4..8]);
        assert_eq!(&flipped[4..8], &plain[0..4]);
    }

    #[test]
    fn video_only_catalog_does_not_wait_for_audio() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());

        let selection = Selection::from_catalog(catalog, None).expect("valid catalog");

        assert!(selection.video.is_some());
        assert_eq!(selection.audio, audio::Selection::NotPublished);
    }

    #[test]
    fn audio_only_catalog_selects_opus_independently() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );

        let selection = Selection::from_catalog(catalog, None).expect("valid catalog");

        assert!(selection.video.is_none());
        assert!(matches!(
            selection.audio,
            audio::Selection::Playable { name, .. } if name == "audio"
        ));
    }

    #[test]
    fn audio_only_catalog_change_does_not_replace_video() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());
        let current = Selection::from_catalog(catalog.clone(), None).expect("valid catalog");
        catalog.audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );
        let next = Selection::from_catalog(catalog, Some(&current)).expect("valid catalog");

        assert_eq!(
            media_changes(&current, &next, true),
            MediaChanges {
                video: false,
                audio: true,
            }
        );
        assert_eq!(current.video_max_age(), Duration::from_millis(33));
        assert_eq!(current.video_fallback_ceiling(), Duration::from_millis(16));
        assert_eq!(next.video_max_age(), Duration::from_millis(80));
        assert_eq!(next.video_fallback_ceiling(), Duration::from_millis(33));
    }

    #[test]
    fn playable_audio_keeps_its_fallback_ceiling_across_clock_loss() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());
        catalog.audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );
        let selection = Selection::from_catalog(catalog, None).unwrap();
        let ceiling = selection.video_fallback_ceiling();
        let media = Arc::new(sync::MediaClock::default());
        let mut video = sync::VideoScheduler::default();
        let wall = Instant::now();
        let ms = Duration::from_millis;

        video.push(ms(0), 0, wall, ceiling);
        assert_eq!(video.advance(media.audio_anchor(), wall).due, Some(0));
        video.push(ms(60), 1, wall, ceiling);
        assert_eq!(
            video.advance(media.audio_anchor(), wall).deadline,
            Some(wall + ms(33))
        );

        let audio = media.audio(1);
        assert!(audio.anchor(ms(60), Duration::ZERO, wall));
        assert_eq!(video.advance(media.audio_anchor(), wall).due, Some(1));
        assert!(!video.push(ms(160), 2, wall, ceiling).fallback_reanchored);
        assert_eq!(
            video.advance(media.audio_anchor(), wall).deadline,
            Some(wall + ms(100))
        );

        drop(audio);
        assert_eq!(video.advance(media.audio_anchor(), wall).due, Some(2));
        video.push(ms(220), 3, wall, ceiling);
        assert_eq!(
            video.advance(media.audio_anchor(), wall).deadline,
            Some(wall + ms(33))
        );

        let recovered = media.audio(2);
        assert!(recovered.anchor(ms(220), Duration::ZERO, wall));
        assert_eq!(video.advance(media.audio_anchor(), wall).due, Some(3));
    }

    #[test]
    fn unsupported_audio_uses_video_only_timing() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());
        catalog.audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Pcm, 48_000, 2),
        );
        let selection = Selection::from_catalog(catalog, None).unwrap();
        assert_eq!(selection.audio, audio::Selection::Unsupported);
        assert_eq!(selection.video_max_age(), Duration::from_millis(33));
        assert_eq!(
            selection.video_fallback_ceiling(),
            Duration::from_millis(16)
        );
    }

    #[test]
    fn disabled_audio_keeps_the_video_only_budget() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());
        let mut opus = hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
        opus.enabled = false;
        catalog
            .audio
            .renditions
            .insert("audio".into(), opus.clone());
        let silent = Selection::from_catalog(catalog.clone(), None).unwrap();
        assert_eq!(silent.audio, audio::Selection::NotPublished);
        assert_eq!(silent.video_max_age(), Duration::from_millis(33));
        assert_eq!(silent.video_fallback_ceiling(), Duration::from_millis(16));

        opus.enabled = true;
        catalog
            .audio
            .renditions
            .insert("audio".into(), opus.clone());
        let playing = Selection::from_catalog(catalog.clone(), Some(&silent)).unwrap();
        assert_eq!(playing.video_max_age(), audio::LIVE_EDGE_BUDGET);
        assert_eq!(playing.video_fallback_ceiling(), Duration::from_millis(33));
        catalog.audio.renditions.get_mut("audio").unwrap().enabled = false;
        catalog.audio.renditions.insert("alternate".into(), opus);
        let alternate = Selection::from_catalog(catalog, Some(&playing)).unwrap();
        assert_eq!(alternate.audio.name(), Some("alternate"));
    }

    #[test]
    fn changing_the_referenced_track_restarts_only_audio() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264());
        let mut opus = hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
        catalog
            .audio
            .renditions
            .insert("audio".into(), opus.clone());
        let current = Selection::from_catalog(catalog.clone(), None).unwrap();

        opus.track = Some("audio".into());
        catalog
            .audio
            .renditions
            .insert("audio".into(), opus.clone());
        let same = Selection::from_catalog(catalog.clone(), Some(&current)).unwrap();
        assert_eq!(current, same);

        opus.track = Some("audio/1".into());
        catalog.audio.renditions.insert("audio".into(), opus);
        let next = Selection::from_catalog(catalog, Some(&same)).unwrap();
        assert_eq!(next.audio.name(), Some("audio"));
        assert_eq!(
            media_changes(&same, &next, true),
            MediaChanges {
                video: false,
                audio: true,
            }
        );
    }

    #[test]
    fn stale_audio_generation_update_is_ignored() {
        let stale = audio::Update {
            generation: 4,
            snapshot: AudioSnapshot::failed("stale"),
        };
        let current = audio::Update {
            generation: 5,
            snapshot: AudioSnapshot::no_audio(),
        };

        assert!(accept_audio_update(5, stale).is_none());
        assert_eq!(
            accept_audio_update(5, current).map(|snapshot| snapshot.phase),
            Some(AudioPhase::NoAudio)
        );
    }

    #[test]
    fn video_track_end_waits_for_catalog_replacement() {
        assert!(matches!(
            video_event_disposition(VideoEvent::Ended),
            VideoEventDisposition::WaitForCatalog
        ));
        assert!(matches!(
            video_event_disposition(VideoEvent::Failed("decode".into())),
            VideoEventDisposition::FailOwner(error) if error == "decode"
        ));
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;
    use moq_video::{Color, I420, Size, Surface};

    fn converted(size: Size, data: Vec<u8>, color: Option<Color>, turns: u8, flip: bool) -> Frame {
        let mut surface = I420::new(size, data).unwrap();
        if let Some(color) = color {
            surface = surface.with_color(color);
        }
        let identity = FrameIdentity {
            view_generation: 7,
            decoder_generation: 3,
            sequence: 19,
        };
        let timestamp = moq_net::Timestamp::from_micros(123_456).unwrap();
        let result = Frame::from_video(
            moq_video::Frame::new(timestamp, Surface::I420(surface)),
            identity,
            Some((640, 360)),
            turns,
            flip,
        )
        .unwrap();
        assert_eq!(result.identity, identity);
        assert_eq!((result.display_width, result.display_height), (640, 360));

        result
    }

    fn uniform(size: Size, y: u8, u: u8, v: u8) -> Vec<u8> {
        let pixels = size.width as usize * size.height as usize;
        let mut data = vec![y; pixels];
        data.extend(vec![u; pixels / 4]);
        data.extend(vec![v; pixels / 4]);
        data
    }

    fn assert_pixel(frame: &Frame, expected: [u8; 4]) {
        for pixel in frame.rgba_reference().as_chunks::<4>().0 {
            for (actual, expected) in pixel.iter().zip(expected) {
                assert!(
                    actual.abs_diff(expected) <= 2,
                    "pixel {pixel:?}, expected {expected:?}"
                );
            }
        }
    }

    #[test]
    fn full_range_preserves_dark_and_light_gray() {
        let size = Size::new(2, 2);
        for color in [
            Color {
                range: moq_video::color::Range::Full,
                ..Color::BT601
            },
            Color {
                range: moq_video::color::Range::Full,
                ..Color::BT709
            },
        ] {
            for y in [16, 235] {
                let result = converted(size, uniform(size, y, 128, 128), Some(color), 0, false);
                assert_pixel(&result, [y, y, y, 255]);
            }
        }
    }

    #[test]
    fn explicit_matrix_controls_saturated_red() {
        let size = Size::new(2, 2);
        for (color, y, u, v) in [
            (Color::BT601, 81, 90, 240),
            (Color::BT709, 63, 102, 240),
            (
                Color {
                    range: moq_video::color::Range::Full,
                    ..Color::BT601
                },
                76,
                85,
                255,
            ),
            (
                Color {
                    range: moq_video::color::Range::Full,
                    ..Color::BT709
                },
                54,
                99,
                255,
            ),
        ] {
            let result = converted(size, uniform(size, y, u, v), Some(color), 0, false);
            assert_pixel(&result, [255, 0, 0, 255]);
        }
    }

    #[test]
    fn limited_range_preserves_black_and_white() {
        let size = Size::new(2, 2);
        for color in [Color::BT601, Color::BT709] {
            for (y, expected) in [(16, 0), (235, 255)] {
                let result = converted(size, uniform(size, y, 128, 128), Some(color), 0, false);
                assert_pixel(&result, [expected, expected, expected, 255]);
            }
        }
    }

    #[test]
    fn missing_color_uses_library_sd_hd_fallback() {
        for (size, y, u, v) in [
            (Size::new(2, 2), 81, 90, 240),
            (Size::new(2, 578), 63, 102, 240),
        ] {
            let result = converted(size, uniform(size, y, u, v), None, 0, false);
            assert_pixel(&result, [255, 0, 0, 255]);
        }
    }

    #[test]
    fn conversion_preserves_orientation_and_frame_metadata() {
        let size = Size::new(2, 4);
        let mut data = vec![32, 64, 96, 128, 160, 192, 208, 224];
        data.extend([128; 4]);
        let plain = converted(
            size,
            data.clone(),
            Some(Color {
                range: moq_video::color::Range::Full,
                ..Color::BT601
            }),
            0,
            false,
        );
        // Fixed asymmetric landmarks check all rotations and the existing platform flip order.
        let expected = [
            [[0, 1, 2, 3, 4, 5, 6, 7], [1, 0, 3, 2, 5, 4, 7, 6]],
            [[6, 4, 2, 0, 7, 5, 3, 1], [7, 5, 3, 1, 6, 4, 2, 0]],
            [[7, 6, 5, 4, 3, 2, 1, 0], [6, 7, 4, 5, 2, 3, 0, 1]],
            [[1, 3, 5, 7, 0, 2, 4, 6], [0, 2, 4, 6, 1, 3, 5, 7]],
        ];
        for (turns, orientations) in expected.iter().enumerate() {
            for (flip, expected) in orientations.iter().enumerate() {
                let result = converted(
                    size,
                    data.clone(),
                    Some(Color {
                        range: moq_video::color::Range::Full,
                        ..Color::BT601
                    }),
                    turns as u8,
                    flip != 0,
                );
                let dims = if turns % 2 == 0 { (2, 4) } else { (4, 2) };
                let actual_dims = if result.quarter_turns.is_multiple_of(2) {
                    (result.video.size().width, result.video.size().height)
                } else {
                    (result.video.size().height, result.video.size().width)
                };
                assert_eq!(actual_dims, dims);
                for (pixel, source_index) in result
                    .rgba_reference()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(expected)
                {
                    let offset = source_index * 4;
                    assert_eq!(pixel, &plain.rgba_reference()[offset..offset + 4]);
                }
                assert!(
                    result
                        .rgba_reference()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "../../shared/test-media/hevc.rs"]
mod hevc_reference;

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a working native HEVC decoder"]
async fn watch_external_hevc_reference() -> anyhow::Result<()> {
    let source = moq_net::broadcast::Info::new().produce();
    let consumer = source.consume();
    let feed = hevc_reference::feed(source)?;
    let (events, mut inbox) = mpsc::channel(8);
    let (frames, mut decoded) = watch::channel(None);
    let mut owner = Owner::default();
    owner.start(
        1,
        WatchBroadcast {
            path: "reference".into(),
            nearby: None,
            source: WatchSource::Nearby,
            consumer,
            monitor: None,
        },
        events,
        frames,
        Arc::new(|| {}),
    );
    let observe = async {
        let mut samples = Vec::new();
        let mut decoder_name = None;
        while samples.len() < 8 || decoder_name.is_none() {
            tokio::select! {
                event = inbox.recv() => match event {
                    Some(Event::Started { decoder, width: 160, height: 96, .. }) => decoder_name = Some(decoder),
                    Some(Event::Ended { result, .. }) => anyhow::bail!("decoder ended: {result:?}"),
                    None => anyhow::bail!("decoder closed"),
                    _ => {}
                },
                result = decoded.changed() => {
                    result?;
                    let Some(frame) = decoded.borrow_and_update().clone() else { continue; };
                    anyhow::ensure!((frame.display_width,frame.display_height) == (160,96));
                    let surface = frame.video.surface.to_i420()?;
                    let pts = frame.video.timestamp.as_micros()?;
                    let y = surface.y()[0];
                    let expected: u8 = if (pts / 100_000) % 2 == 0 { 16 } else { 235 };
                    anyhow::ensure!(y.abs_diff(expected) < 8, "PTS {pts}: luma {y} expected {expected}");
                    if let Some(&(previous,_)) = samples.last() { anyhow::ensure!(pts > previous); }
                    samples.push((pts,y));
                }
            }
        }
        anyhow::ensure!(
            samples.iter().any(|&(_, y)| y < 50) && samples.iter().any(|&(_, y)| y > 200)
        );
        eprintln!("external HEVC 160x96 decoder={decoder_name:?} (pts_us,luma)={samples:?}");
        Ok(())
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::select! { result = feed => result, result = observe => result }
    })
    .await?;
    owner.stop().await.map_err(anyhow::Error::msg)?;
    result
}
