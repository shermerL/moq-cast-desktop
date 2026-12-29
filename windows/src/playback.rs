//! Remote screen playback lifecycle and delivery of video frames or static pages.

#[cfg(target_os = "windows")]
#[path = "../../shared/video-tracks.rs"]
mod video_tracks;

#[cfg(target_os = "windows")]
mod audio;
#[cfg(any(target_os = "windows", test))]
mod output_diagnostics;
#[cfg(any(target_os = "windows", test))]
mod sync;

#[cfg(any(target_os = "windows", test))]
use std::future::Future;
use std::sync::Arc;

use crate::slide_watch::Page;
use crate::watch_session::WatchStop;
use tokio::sync::{mpsc, watch};

#[cfg(any(target_os = "windows", test))]
const AV_LIVE_EDGE_BUDGET: std::time::Duration = std::time::Duration::from_millis(80);
#[cfg(any(target_os = "windows", test))]
const VIDEO_EVENT_CAPACITY: usize = 1;

#[cfg(any(target_os = "windows", test))]
fn video_max_age(has_playable_audio: bool) -> std::time::Duration {
    if has_playable_audio {
        AV_LIVE_EDGE_BUDGET
    } else {
        crate::watch_session::VIDEO_ONLY_MAX_DELAY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewPhase {
    #[default]
    Idle,
    Preparing,
    Viewing,
    Stopping,
    Ended,
    Unavailable,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) enum ViewAudioPhase {
    #[default]
    Idle,
    Pending,
    TrackSelected,
    Decoded,
    NotPublished,
    Writing,
    CallbackConsumed,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ViewAudioSnapshot {
    pub(crate) phase: ViewAudioPhase,
    pub(crate) codec: Option<String>,
    pub(crate) sample_rate: Option<u32>,
    pub(crate) channels: Option<u32>,
    pub(crate) last_error: Option<String>,
}

// Only the first page changes the runtime snapshot. Flips replace the current
// page without putting decoded images into the playback event queue.
#[derive(Clone, Debug)]
pub(crate) struct SlidePages(watch::Receiver<Arc<Page>>);

impl SlidePages {
    pub(crate) fn current(&self) -> Arc<Page> {
        self.0.borrow().clone()
    }
}

impl PartialEq for SlidePages {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Eq for SlidePages {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ViewSnapshot {
    pub(crate) generation: u64,
    pub(crate) phase: ViewPhase,
    pub(crate) path: Option<String>,
    pub(crate) slides: Option<SlidePages>,
    pub(crate) decoder: Option<String>,
    pub(crate) video_codec: Option<String>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) audio: ViewAudioSnapshot,
    pub(crate) last_error: Option<String>,
}

impl ViewSnapshot {
    pub(crate) fn begin(&mut self, path: &str) -> Option<u64> {
        if self.phase != ViewPhase::Idle {
            return None;
        }
        self.generation = self.generation.saturating_add(1);
        self.phase = ViewPhase::Preparing;
        self.path = Some(path.to_owned());
        self.decoder = None;
        self.video_codec = None;
        self.width = None;
        self.height = None;
        self.audio = ViewAudioSnapshot {
            phase: ViewAudioPhase::Pending,
            ..ViewAudioSnapshot::default()
        };
        self.last_error = None;
        Some(self.generation)
    }

    pub(crate) fn slides_ready(&mut self, generation: u64, path: &str, pages: SlidePages) {
        if generation != self.generation
            || self.path.as_deref() != Some(path)
            || self.phase != ViewPhase::Preparing
        {
            return;
        }
        self.phase = ViewPhase::Viewing;
        self.slides = Some(pages);
        self.audio.phase = ViewAudioPhase::NotPublished;
    }

    pub(crate) fn decoder_ready(
        &mut self,
        generation: u64,
        path: &str,
        decoder: String,
        video_codec: String,
        width: u32,
        height: u32,
    ) -> bool {
        if generation != self.generation
            || self.path.as_deref() != Some(path)
            || !matches!(self.phase, ViewPhase::Preparing | ViewPhase::Viewing)
        {
            return false;
        }
        self.phase = ViewPhase::Viewing;
        self.decoder = Some(decoder);
        self.video_codec = Some(video_codec);
        self.width = Some(width);
        self.height = Some(height);
        true
    }

    pub(crate) fn audio_changed(
        &mut self,
        generation: u64,
        path: &str,
        audio: ViewAudioSnapshot,
    ) -> bool {
        if generation != self.generation
            || self.path.as_deref() != Some(path)
            || !matches!(self.phase, ViewPhase::Preparing | ViewPhase::Viewing)
        {
            return false;
        }
        self.audio = audio;
        true
    }

    pub(crate) fn begin_stop(&mut self) -> Option<u64> {
        if self.phase == ViewPhase::Idle || self.phase == ViewPhase::Stopping {
            return None;
        }
        self.phase = ViewPhase::Stopping;
        self.slides = None;
        Some(self.generation)
    }

    pub(crate) fn stopped(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.phase != ViewPhase::Stopping {
            return false;
        }
        self.reset(ViewPhase::Idle, None);
        true
    }

    pub(crate) fn ended(&mut self, generation: u64, result: Result<(), String>) -> bool {
        match result {
            Ok(()) => self.finish(generation, ViewPhase::Ended, None),
            Err(error) => self.finish(generation, ViewPhase::Failed, Some(error)),
        }
    }

    pub(crate) fn withdrawn(&mut self, generation: u64) -> bool {
        self.finish(generation, ViewPhase::Unavailable, None)
    }

    fn finish(&mut self, generation: u64, phase: ViewPhase, error: Option<String>) -> bool {
        if generation != self.generation
            || !matches!(self.phase, ViewPhase::Preparing | ViewPhase::Viewing)
        {
            return false;
        }
        self.reset(phase, error);
        true
    }

    fn reset(&mut self, phase: ViewPhase, error: Option<String>) {
        self.phase = phase;
        self.slides = None;
        if phase == ViewPhase::Idle {
            self.path = None;
        }
        self.decoder = None;
        self.video_codec = None;
        self.width = None;
        self.height = None;
        self.audio = ViewAudioSnapshot::default();
        self.last_error = error;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PlaybackFrameIdentity {
    pub(crate) view_generation: u64,
    pub(crate) decoder_generation: u64,
    pub(crate) sequence: u64,
}

#[derive(Clone)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct PlaybackFrame {
    #[cfg(target_os = "windows")]
    pub(crate) nearby: Option<crate::nearby_decode::selection::Source>,
    pub(crate) identity: PlaybackFrameIdentity,
    pub(crate) timestamp_us: u128,
    pub(crate) source_timed: bool,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) display_width: u32,
    pub(crate) display_height: u32,
    pub(crate) rgba: Vec<u8>,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) enum ViewEvent {
    SlidesReady {
        generation: u64,
        path: String,
        pages: SlidePages,
    },
    WaitingForVideo {
        generation: u64,
    },
    DecoderReady {
        generation: u64,
        path: String,
        decoder: String,
        video_codec: String,
        width: u32,
        height: u32,
    },
    AudioChanged {
        generation: u64,
        path: String,
        audio: ViewAudioSnapshot,
    },
    Ended {
        generation: u64,
        result: Result<(), String>,
    },
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug)]
struct VideoUpdate<T> {
    generation: u64,
    event: T,
}

#[cfg(any(target_os = "windows", test))]
fn accept_video_update<T>(generation: u64, update: VideoUpdate<T>) -> Option<T> {
    (update.generation == generation).then_some(update.event)
}

#[cfg(any(target_os = "windows", test))]
struct VideoTask {
    handle: Option<tokio::task::JoinHandle<()>>,
    // A full frame queue must not hide a failure already observed before cancellation.
    failure: Arc<std::sync::OnceLock<String>>,
}

#[cfg(any(target_os = "windows", test))]
trait VideoReader: Send + 'static {
    type Frame: Send + 'static;

    fn read(&mut self) -> impl Future<Output = anyhow::Result<VideoEvent<Self::Frame>>> + Send;
}

#[cfg(any(target_os = "windows", test))]
impl VideoTask {
    fn spawn<R>(
        generation: u64,
        counter: moqcast_playback_stats::DecoderCounter,
        mut reader: R,
        updates: &mpsc::Sender<VideoUpdate<VideoEvent<R::Frame>>>,
    ) -> Self
    where
        R: VideoReader,
    {
        let updates = updates.clone();
        let failure = Arc::<std::sync::OnceLock<String>>::default();
        let reader_failure = failure.clone();
        let handle = tokio::spawn(async move {
            let mut decoded_any = false;
            loop {
                let event = match reader.read().await {
                    Ok(event) => {
                        match &event {
                            VideoEvent::Frame(_) => {
                                decoded_any = true;
                                counter.decoded();
                            }
                            VideoEvent::Gap { .. } => counter.gap(),
                            VideoEvent::EncoderEnd => decoded_any = false,
                            _ => {}
                        }
                        event
                    }
                    Err(error) => {
                        counter.decode_error();
                        #[cfg(target_os = "windows")]
                        let rejection = if decoded_any {
                            None
                        } else {
                            match error.downcast_ref::<moq_video::Error>() {
                                Some(moq_video::Error::Codec(_)) => Some(true),
                                Some(error) if video_tracks::decoder_rejected(error) => Some(false),
                                _ => None,
                            }
                        };
                        #[cfg(not(target_os = "windows"))]
                        let rejection = {
                            let _ = decoded_any;
                            None
                        };
                        let error = error.to_string();
                        let _ = reader_failure.set(error.clone());
                        match rejection {
                            Some(recoverable) => VideoEvent::DecoderRejected { error, recoverable },
                            None => VideoEvent::Failed(error),
                        }
                    }
                };
                let terminal = matches!(
                    &event,
                    VideoEvent::Ended | VideoEvent::DecoderRejected { .. } | VideoEvent::Failed(_)
                );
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
            handle: Some(handle),
            failure,
        }
    }

    async fn stop_reader(&mut self) -> anyhow::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            if let Err(error) = handle.await
                && !error.is_cancelled()
            {
                return Err(error.into());
            }
        }
        Ok(())
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        self.stop_reader().await?;
        match self.failure.get() {
            Some(error) => Err(anyhow::Error::msg(error.clone())),
            None => Ok(()),
        }
    }
}

#[cfg(any(target_os = "windows", test))]
impl Drop for VideoTask {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug)]
enum VideoEvent<T> {
    Frame(T),
    Gap { upper_bound: std::time::Duration },
    EncoderEnd,
    Ended,
    DecoderRejected { error: String, recoverable: bool },
    Failed(String),
}

#[cfg(target_os = "windows")]
struct LiveVideo {
    decoder: moq_video::decode::Consumer,
    max_age: watch::Receiver<std::time::Duration>,
}

#[cfg(target_os = "windows")]
impl VideoReader for LiveVideo {
    type Frame = moq_video::Frame;

    async fn read(&mut self) -> anyhow::Result<VideoEvent<Self::Frame>> {
        use moq_video::decode::Read;
        loop {
            // Consumer::read keeps in-flight decoder work when a retune wins.
            tokio::select! {
                biased;
                changed = self.max_age.changed() => {
                    changed?;
                    self.decoder.set_max_delay(*self.max_age.borrow_and_update());
                }
                result = self.decoder.read() => return Ok(match result? {
                    Some(Read::Frame(frame)) => VideoEvent::Frame(frame),
                    Some(Read::End { .. }) => VideoEvent::EncoderEnd,
                    Some(Read::Gap { duration, .. }) => VideoEvent::Gap { upper_bound: duration },
                    Some(_) => anyhow::bail!("unknown remote video decoder event"),
                    None => VideoEvent::Ended,
                }),
            }
        }
    }
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AudioStatsReport {
    decoded_frames: u64,
    nonzero_pcm_frames: u64,
    decoded_bytes: u64,
    sink_writes: u64,
    sink_write_errors: u64,
    first_pts_us: Option<u128>,
    last_pts_us: Option<u128>,
    pts_gaps: u64,
    max_pts_gap_us: u128,
    pts_regressions: u64,
}

#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
struct AudioStats {
    report: AudioStatsReport,
    total_decoded_frames: u64,
    total_nonzero_pcm_frames: u64,
    total_sink_writes: u64,
    previous_pts_us: Option<u128>,
    previous_end_us: Option<u128>,
}

#[cfg(any(target_os = "windows", test))]
impl AudioStats {
    fn decoded(
        &mut self,
        pts_us: u128,
        bytes: usize,
        duration_us: u128,
        nonzero_pcm: bool,
    ) -> (bool, bool) {
        let first_frame = self.total_decoded_frames == 0;
        let first_nonzero_pcm = nonzero_pcm && self.total_nonzero_pcm_frames == 0;
        self.total_decoded_frames = self.total_decoded_frames.saturating_add(1);
        self.report.decoded_frames = self.report.decoded_frames.saturating_add(1);
        self.report.decoded_bytes = self.report.decoded_bytes.saturating_add(bytes as u64);
        if nonzero_pcm {
            self.total_nonzero_pcm_frames = self.total_nonzero_pcm_frames.saturating_add(1);
            self.report.nonzero_pcm_frames = self.report.nonzero_pcm_frames.saturating_add(1);
        }
        self.report.first_pts_us.get_or_insert(pts_us);
        self.report.last_pts_us = Some(pts_us);
        if self
            .previous_pts_us
            .is_some_and(|previous| pts_us < previous)
        {
            self.report.pts_regressions = self.report.pts_regressions.saturating_add(1);
        }
        if let Some(previous_end_us) = self.previous_end_us
            && pts_us > previous_end_us
        {
            let gap_us = pts_us - previous_end_us;
            self.report.pts_gaps = self.report.pts_gaps.saturating_add(1);
            self.report.max_pts_gap_us = self.report.max_pts_gap_us.max(gap_us);
        }
        self.previous_pts_us = Some(pts_us);
        self.previous_end_us = Some(pts_us.saturating_add(duration_us));
        (first_frame, first_nonzero_pcm)
    }

    fn wrote(&mut self, accepted_sample_frames: usize) -> bool {
        if accepted_sample_frames == 0 {
            return false;
        }
        let first = self.total_sink_writes == 0;
        self.total_sink_writes = self.total_sink_writes.saturating_add(1);
        self.report.sink_writes = self.report.sink_writes.saturating_add(1);
        first
    }

    fn write_failed(&mut self) {
        self.report.sink_write_errors = self.report.sink_write_errors.saturating_add(1);
    }

    fn take_report(&mut self) -> AudioStatsReport {
        std::mem::take(&mut self.report)
    }
}

#[cfg(any(target_os = "windows", test))]
fn pcm_duration_us(bytes: usize, channels: u32, sample_rate: u32) -> u128 {
    if channels == 0 || sample_rate == 0 {
        return 0;
    }
    let frames = bytes / std::mem::size_of::<f32>() / channels as usize;
    (frames as u128 * 1_000_000) / sample_rate as u128
}

#[cfg(any(target_os = "windows", test))]
fn pcm_has_nonzero_f32(data: &[u8]) -> bool {
    data.as_chunks::<4>()
        .0
        .iter()
        .any(|bytes| f32::from_ne_bytes(*bytes).abs() > 0.0)
}

#[cfg(any(target_os = "windows", test))]
fn callback_consumed_nonzero(peak: f32) -> bool {
    peak.is_finite() && peak > 0.0
}

#[cfg(target_os = "windows")]
fn video_config_requires_restart(
    current: &hang::catalog::VideoConfig,
    next: &hang::catalog::VideoConfig,
) -> bool {
    // Labels and stream measurements do not require reopening the decoder.
    current.broadcast != next.broadcast
        || current.codec != next.codec
        || current.description != next.description
        || current.coded_width != next.coded_width
        || current.coded_height != next.coded_height
        || current.display_aspect_width != next.display_aspect_width
        || current.display_aspect_height != next.display_aspect_height
        || current.enabled != next.enabled
        || current.optimize_for_latency != next.optimize_for_latency
        || current.container != next.container
}

// An open may already be waiting on a fallback, not the preferred rendition.
// A newer catalog must invalidate that pending subscription if its input moved.
#[cfg(target_os = "windows")]
fn pending_inputs_changed(previous: &hang::catalog::Video, next: &hang::catalog::Video) -> bool {
    use hang::catalog::Reference;
    previous.renditions.len() != next.renditions.len()
        || previous.renditions.iter().any(|(name, current)| {
            next.renditions.get(name).is_none_or(|updated| {
                current.track(name) != updated.track(name)
                    || video_config_requires_restart(current, updated)
            })
        })
}

#[cfg(target_os = "windows")]
#[derive(Clone, PartialEq)]
struct Selection {
    name: String,
    config: hang::catalog::VideoConfig,
    display: Option<(u32, u32)>,
    quarter_turns: u8,
    flip: bool,
}

#[cfg(target_os = "windows")]
impl Selection {
    fn from_catalog(
        catalog: &moq_mux::catalog::hang::Catalog,
        excluded_tracks: &video_tracks::Exclusions,
        presented_video: bool,
        preferred: Option<&str>,
    ) -> anyhow::Result<Option<Self>> {
        let Some((name, config)) =
            video_tracks::candidate(&catalog.video, preferred, excluded_tracks)
        else {
            if let Some(reason) = video_tracks::incompatible(&catalog.video, excluded_tracks) {
                anyhow::bail!(reason);
            }
            if !presented_video && !video_tracks::can_recover(excluded_tracks) {
                // Once a decoder has opened, an all-disabled update may be a
                // gap between renditions, even before the first frame.
                anyhow::ensure!(
                    preferred.is_some() || catalog.video.renditions.is_empty(),
                    "remote screen has no enabled video rendition"
                );
            }
            return Ok(None);
        };
        let rotation = catalog.video.rotation.unwrap_or(0.0);
        anyhow::ensure!(rotation.is_finite(), "remote screen rotation is invalid");
        let quarter_turns = ((rotation.rem_euclid(360.0) / 90.0).round() as u8) % 4;
        let display = catalog.video.display.as_ref().and_then(|display| {
            (display.width > 0 && display.height > 0).then_some((display.width, display.height))
        });
        Ok(Some(Self {
            name: name.clone(),
            config: config.clone(),
            display,
            quarter_turns,
            flip: catalog.video.flip.unwrap_or(false),
        }))
    }

    fn needs_decoder(&self, next: &Self) -> bool {
        use hang::catalog::Reference;
        next.name != self.name
            || next.config.track(&next.name) != self.config.track(&self.name)
            || video_config_requires_restart(&self.config, &next.config)
            || next.display != self.display
            || next.quarter_turns != self.quarter_turns
            || next.flip != self.flip
    }
}

// Media Foundation may use a pending or previous timestamp for an unmatched
// output sample. Compare original and lower pictures on OpenH264's source clock.
#[cfg(target_os = "windows")]
const SWITCH_DECODER: &str = "openh264";

#[cfg(target_os = "windows")]
fn video_options(
    max_age: std::time::Duration,
    selectable: bool,
    config: &hang::catalog::VideoConfig,
) -> moq_video::decode::Options {
    let mut options = video_tracks::live_options(max_age);
    // Nearby's catalog exposes only the selected original. Leave automatic
    // decoder selection intact for Relay and non-switchable screens.
    if selectable
        && matches!(config.codec, hang::catalog::VideoCodec::H264(_))
        && config.reorder == Some(0)
        && !config.interlaced
        && config
            .coded_width
            .zip(config.coded_height)
            .and_then(crate::nearby_quality::lower_size)
            .is_some()
    {
        options.decoder.backend = moq_video::decode::Backend::Named(SWITCH_DECODER.to_owned());
    }
    options
}

#[cfg(target_os = "windows")]
struct PendingFrame {
    decoded: moq_video::Frame,
    identity: PlaybackFrameIdentity,
    display: Option<(u32, u32)>,
    quarter_turns: u8,
    flip: bool,
}

#[cfg(any(target_os = "windows", test))]
async fn wait_for_cancel(
    cancel: &mut watch::Receiver<Option<WatchStop>>,
) -> anyhow::Result<WatchStop> {
    let reason = cancel
        .wait_for(Option::is_some)
        .await
        .map_err(|_| anyhow::anyhow!("playback controller closed unexpectedly"))?;
    Ok(reason.expect("wait_for returned an explicit stop reason"))
}

#[cfg(any(target_os = "windows", test))]
async fn send_unless_cancelled<T: Send>(
    cancel: &mut watch::Receiver<Option<WatchStop>>,
    events: &mpsc::Sender<T>,
    event: T,
) -> anyhow::Result<Option<WatchStop>> {
    tokio::select! {
        biased;
        reason = wait_for_cancel(cancel) => reason.map(Some),
        sent = events.send(event) => sent.map(|()| None).map_err(|_| anyhow::anyhow!("playback event receiver closed unexpectedly")),
    }
}

#[cfg(target_os = "windows")]
async fn read_slides(
    broadcast: &moq_net::broadcast::Consumer,
    generation: u64,
    path: String,
    events: &mpsc::Sender<ViewEvent>,
) -> anyhow::Result<()> {
    let mut reader = crate::slide_reader::Reader::open(broadcast).await?;
    let first = reader
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("remote presentation ended before the first page"))?;
    let (pages, current) = watch::channel(first);
    events
        .send(ViewEvent::SlidesReady {
            generation,
            path,
            pages: SlidePages(current),
        })
        .await
        .map_err(|_| anyhow::anyhow!("playback event receiver closed unexpectedly"))?;
    while let Some(page) = reader.next().await? {
        pages.send_replace(page);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) async fn run(
    watch: crate::watch_session::WatchSession,
    path: String,
    broadcast: moq_net::broadcast::Consumer,
    events: mpsc::Sender<ViewEvent>,
    frames: watch::Sender<Option<Arc<PlaybackFrame>>>,
    mut cancel: watch::Receiver<Option<WatchStop>>,
    volume: watch::Receiver<u8>,
) -> Result<(), String> {
    let generation = watch.media.generation();
    let result = async {
        let session = &watch.media;
        let catalog = tokio::select! {
            biased;
            reason = wait_for_cancel(&mut cancel) => return Ok(Some(reason?)),
            catalog = moq_mux::catalog::Consumer::<()>::new(
                &broadcast,
                moq_mux::catalog::CatalogFormat::Hang,
            ) => catalog?,
        };
        let mut catalog = video_tracks::WatchCatalog::new(catalog, watch.source);
        let mut current_catalog = tokio::select! {
            biased;
            reason = wait_for_cancel(&mut cancel) => return Ok(Some(reason?)),
            first = catalog.next() => first?
                .ok_or_else(|| anyhow::anyhow!("remote screen catalog ended before the first playable video frame"))?,
        };
        let mut excluded_tracks = video_tracks::Exclusions::new();
        let mut selection = loop {
            if matches!(watch.source, moqcast_diagnostics::media::WatchSource::Nearby)
                && crate::slide_reader::is_presentation(&current_catalog)
            {
                return tokio::select! {
                    biased;
                    reason = wait_for_cancel(&mut cancel) => reason.map(Some),
                    result = read_slides(&broadcast, generation, path, &events) => result.map(|()| None),
                };
            }
            if let Some(selected) = Selection::from_catalog(&current_catalog, &excluded_tracks, false, None)? {
                break selected;
            }
            current_catalog = tokio::select! {
                biased;
                reason = wait_for_cancel(&mut cancel) => return Ok(Some(reason?)),
                update = catalog.next() => update?.ok_or_else(|| anyhow::anyhow!("remote screen catalog ended before the first playable video frame"))?,
            };
        };
        let mut audio_selection = audio::Selection::from_catalog(&current_catalog.audio);
        let (max_age, _) = watch::channel(video_max_age(audio_selection.playable()));
        let choices = crate::nearby_decode::selection::Menu::observe(watch.nearby.as_ref(), &broadcast, || {});
        // A Latest join can wait indefinitely for a first group. Keep the opening
        // future in the owner so catalog changes, withdrawal and stop still win.
        let open_decoder = |selection: &Selection, video: &hang::catalog::Video, excluded: &video_tracks::Exclusions| {
            let broadcast = &broadcast;
            let preferred = selection.name.clone();
            let video = video.clone();
            let mut excluded = excluded.clone();
            let options = video_options(*max_age.borrow(), choices.is_some(), &selection.config);
            Box::pin(async move {
                let opened = video_tracks::open(&video, &preferred, &mut excluded, broadcast, session, options).await?;
                let opened = opened.map(|(name, decoder)| (name.to_owned(), video.renditions[name].clone(), decoder));
                Ok::<_, anyhow::Error>((excluded, opened))
            })
        };
        let mut opening = Some(open_decoder(&selection, &current_catalog.video, &excluded_tracks));
        let mut decoder_name = String::new();
        let (video_updates_tx, mut video_updates_rx) = mpsc::channel(VIDEO_EVENT_CAPACITY);
        let audio_events = audio::Events::new(generation, &path, &events);
        let mut audio_task = audio::Task::spawn(
            &broadcast,
            &audio_selection,
            audio_events.clone(),
            volume.clone(),
            watch.stats.audio(),
        );
        let mut scheduler = sync::VideoScheduler::<PendingFrame>::default();
        let mut audio_sync_allowed = audio_selection.playable();
        let mut clock_source = None;
        let mut last_delta_us = None;
        let mut reports = tokio::time::interval(std::time::Duration::from_secs(1));
        reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        reports.tick().await;
        let mut decoder_generation = 1_u64;
        let mut video_task: Option<VideoTask> = None;
        let mut sequence = 0_u64;
        let mut decoder_ready = false;
        let mut presented_video = false;
        let mut accepting_video_frames = true;
        let mut last_timestamp_us = None;
        let mut view_high_water_timestamp_us = None;
        let mut original_parked = false;
        let mut loop_result: anyhow::Result<Option<WatchStop>> = async {
            loop {
                if scheduler.lower.lower_visible() && let Some(mut task) = video_task.take() {
                    // Retire this viewer's video only. The lower reader still uses
                    // this scheduler, the broadcast and the original audio clock.
                    if let Err(error) = task.stop().await {
                        tracing::debug!(%error, "replaced original video reader ended with an error");
                    }
                    while video_updates_rx.try_recv().is_ok() {}
                    scheduler.discard_original();
                    watch.stats.clear_decoder();
                    original_parked = true;
                }
                if original_parked && !scheduler.lower.lower_visible() {
                    original_parked = false;
                    decoder_generation = decoder_generation.saturating_add(1);
                    sequence = 0;
                    decoder_ready = false;
                    last_timestamp_us = None;
                    opening = Some(open_decoder(&selection, &current_catalog.video, &excluded_tracks));
                }
                let anchor = if audio_sync_allowed {
                    audio_task.clock.anchor()
                } else {
                    None
                };
                let advance = scheduler.advance(anchor, std::time::Instant::now());
                watch.stats.late(advance.late_drops);
                if clock_source != Some(advance.audio_master) {
                    clock_source = Some(advance.audio_master);
                    tracing::info!(
                        view_generation = generation,
                        audio_master = advance.audio_master,
                        "video presentation clock changed; audio position is an estimate"
                    );
                }
                if let Some(pending) = advance.frame {
                    last_delta_us = advance.delta_us;
                    if !decoder_ready {
                        let size = pending.decoded.size();
                        session.frame_size(size.width, size.height);
                    }
                    let source_timed = decoder_name == SWITCH_DECODER;
                    let original_size = pending.decoded.size();
                    let mut frame = tokio::task::spawn_blocking(move || {
                        PlaybackFrame::from_video(
                            pending.decoded,
                            pending.identity,
                            pending.display,
                            pending.quarter_turns,
                            pending.flip,
                            source_timed,
                        )
                    })
                    .await??;
                    let width = frame.display_width;
                    let height = frame.display_height;
                    if frame.source_timed && frame.display_width as usize == frame.width && frame.display_height as usize == frame.height {
                        frame.nearby = choices.as_ref().and_then(|menu| menu.frame(scheduler.lower.clock(), original_size));
                    }
                    frames.send_replace(Some(Arc::new(frame)));
                    presented_video = true;
                    if !decoder_ready {
                        decoder_ready = true;
                        let interrupted = send_unless_cancelled(
                            &mut cancel,
                            &events,
                            ViewEvent::DecoderReady {
                                generation,
                                path: path.clone(),
                                decoder: decoder_name.clone(),
                                video_codec: selection.config.codec.to_string(),
                                width,
                                height,
                            },
                        )
                        .await?;
                        if interrupted.is_some() {
                            break Ok(interrupted);
                        }
                    }
                }
                let mut pending_changed = false;
                let decoded = tokio::select! {
                    biased;
                    reason = wait_for_cancel(&mut cancel) => break Ok(Some(reason?)),
                    _ = async {
                        match advance.deadline {
                            Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                            None => std::future::pending().await,
                        }
                    } => continue,
                    _ = scheduler.lower.changed() => continue,
                    _ = audio_task.clock.changed() => {
                        // Losing an audio estimate changes pacing, not the video timeline.
                        // The next iteration presents queued frames without an audio master.
                        continue;
                    }
                    _ = reports.tick() => {
                        let stats = scheduler.take_stats();
                        tracing::info!(
                            view_generation = generation,
                            decoder_generation,
                            audio_master = clock_source.unwrap_or(false),
                            estimated_av_delta_us = ?last_delta_us,
                            selected_for_ui = stats.selected,
                            late_drops = stats.late,
                            superseded = stats.superseded,
                            capacity_drops = stats.capacity,
                            expired_drops = stats.expired,
                            nonmonotonic_drops = stats.nonmonotonic,
                            resets = stats.resets,
                            peak_queue = stats.peak_queue,
                            "video presentation interval"
                        );
                        continue;
                    }
                    update = catalog.next() => {
                        let Some(update) = update? else {
                            anyhow::ensure!(presented_video, "remote screen catalog ended before the first playable video frame");
                            break Ok(None);
                        };
                        // Bound exhausted identities to this catalog and never retry a finished track
                        // just because an unrelated property changed.
                        pending_changed = opening.is_some() && pending_inputs_changed(&current_catalog.video, &update.video);
                        video_tracks::refresh(&mut excluded_tracks, &current_catalog.video, &update.video);
                        let next_audio = audio::Selection::from_catalog(&update.audio);
                        if next_audio != audio_selection {
                            scheduler.reset();
                            audio_task.stop().await;
                            audio_sync_allowed = next_audio.playable();
                            if next_audio.playable() != audio_selection.playable() {
                                max_age.send_replace(video_max_age(next_audio.playable()));
                            }
                            audio_task = audio::Task::spawn(
                                &broadcast, &next_audio, audio_events.clone(), volume.clone(),
                                watch.stats.audio(),
                            );
                            audio_selection = next_audio;
                        }
                        current_catalog = update;
                        None
                    }
                    // A withdrawn reader still owns its terminal result, even before the
                    // first group. Suspension here would hide a pre-frame EOF forever.
                    opened = async { opening.as_mut().expect("pending decoder").await }, if opening.is_some() => {
                        opening = None;
                        let (excluded, opened) = opened?;
                        excluded_tracks = excluded;
                        if let Some((name, config, mut decoder)) = opened {
                            if name != selection.name {
                                selection.config = config;
                                selection.name = name;
                            }
                            decoder_name = decoder.name().to_owned();
                            // Audio can appear or disappear while the first group is pending.
                            decoder.set_max_delay(*max_age.borrow());
                            tracing::info!(
                                view_generation = generation,
                                decoder_generation,
                                decoder = %decoder_name,
                                track = %selection.name,
                                "remote video decoder opened"
                            );
                            let counter = watch.stats.decoder(decoder_generation);
                            counter.set_payload_source(decoder.payload_counter());
                            video_task = Some(VideoTask::spawn(
                                decoder_generation,
                                counter,
                                LiveVideo { decoder, max_age: max_age.subscribe() },
                                &video_updates_tx,
                            ));
                            continue;
                        }
                        None
                    }
                    update = video_updates_rx.recv(), if video_task.is_some() => {
                        let Some(update) = update else {
                            anyhow::bail!("remote video decoder task ended without a terminal update");
                        };
                        let Some(update) = accept_video_update(decoder_generation, update) else {
                            continue;
                        };
                        match update {
                            VideoEvent::Frame(frame) => Some(frame),
                            VideoEvent::Gap { upper_bound } => {
                                tracing::info!(
                                    view_generation = generation,
                                    decoder_generation,
                                    previous_pts_us = ?last_timestamp_us,
                                    gap_upper_bound_us = %upper_bound.as_micros(),
                                    "remote video delivery gap"
                                );
                                last_timestamp_us = None;
                                continue;
                            }
                            VideoEvent::EncoderEnd => {
                                // Drained pictures stay queued. Only subscription EOF retires the track.
                                last_timestamp_us = None;
                                continue;
                            }
                            VideoEvent::Ended => {
                                tracing::info!(view_generation = generation, decoder_generation, "remote video track reached EOF");
                                excluded_tracks.insert(selection.name.clone(), video_tracks::Exclusion::TrackEnded);
                                None
                            }
                            VideoEvent::DecoderRejected { error, recoverable } => {
                                video_tracks::reject_startup(&mut excluded_tracks, &selection.name, &selection.config, Some(&decoder_name), recoverable);
                                let has_alternative = video_tracks::candidate(&current_catalog.video, None, &excluded_tracks).is_some();
                                if !has_alternative && !video_tracks::can_recover(&excluded_tracks) {
                                    return Err(video_tracks::exhausted_decoder(&current_catalog.video, &excluded_tracks, error, recoverable));
                                }
                                tracing::debug!(%error, recoverable, has_alternative, "decoder startup rejected; selecting another rendition or waiting for catalog");
                                if let Some(mut task) = video_task.take() {
                                    // The owner has classified this failure; don't report it again on stop.
                                    task.stop_reader().await?;
                                }
                                None
                            }
                            VideoEvent::Failed(error) => anyhow::bail!(error),
                        }
                    }
                };
                if let Some(decoded) = decoded {
                    if !accepting_video_frames {
                        continue;
                    }
                    sequence = sequence.saturating_add(1);
                    let pts = std::time::Duration::try_from(decoded.timestamp)?;
                    if !scheduler.lower.accepts_original(pts) {
                        continue;
                    }
                    let timestamp_us = pts.as_micros();
                    if let Some(previous_timestamp_us) = last_timestamp_us
                        && timestamp_us < previous_timestamp_us
                    {
                        scheduler.reset();
                        audio_sync_allowed = false;
                        tracing::warn!(
                            view_generation = generation,
                            decoder_generation,
                            sequence,
                            previous_pts_us = %previous_timestamp_us,
                            frame_pts_us = %timestamp_us,
                            decoder = %decoder_name,
                            "decoded video PTS regressed without a decoder boundary"
                        );
                    }
                    let behind_high_water_us = view_high_water_timestamp_us
                        .map(|high_water: u128| high_water.saturating_sub(timestamp_us))
                        .unwrap_or(0);
                    if behind_high_water_us > 0
                        && (sequence == 1 || sequence.is_multiple_of(30))
                    {
                        tracing::warn!(
                            view_generation = generation,
                            decoder_generation,
                            sequence,
                            frame_pts_us = %timestamp_us,
                            view_high_water_pts_us = %view_high_water_timestamp_us.unwrap_or_default(),
                            behind_high_water_us = %behind_high_water_us,
                            decoder = %decoder_name,
                            "decoded video remains behind the view PTS high-water mark"
                        );
                    }
                    last_timestamp_us = Some(timestamp_us);
                    view_high_water_timestamp_us = Some(
                        view_high_water_timestamp_us
                            .map_or(timestamp_us, |high_water| high_water.max(timestamp_us)),
                    );
                    if sequence == 1 || sequence.is_multiple_of(300) {
                        tracing::info!(
                            view_generation = generation,
                            decoder_generation,
                            sequence,
                            frame_pts_us = %timestamp_us,
                            decoder = %decoder_name,
                            "decoded remote video frame"
                        );
                    }
                    let identity = PlaybackFrameIdentity {
                        view_generation: generation,
                        decoder_generation,
                        sequence,
                    };
                    scheduler.push(
                        pts,
                        PendingFrame {
                            decoded,
                            identity,
                            display: selection.display,
                            quarter_turns: selection.quarter_turns,
                            flip: selection.flip,
                        },
                        std::time::Instant::now(),
                    );
                    continue;
                }
                let Some(next) = Selection::from_catalog(&current_catalog, &excluded_tracks, presented_video, Some(&selection.name))? else {
                    if accepting_video_frames {
                        accepting_video_frames = false;
                        original_parked = false;
                        scheduler.reset();
                        frames.send_replace(None);
                        watch.stats.clear_decoder();
                        if let Some(reason) = send_unless_cancelled(&mut cancel, &events, ViewEvent::WaitingForVideo { generation }).await? {
                            break Ok(Some(reason));
                        }
                    }
                    // A removed rendition can still report a stream error. Hide its frames
                    // immediately, but retain the reader for its typed terminal result.
                    if excluded_tracks.contains_key(&selection.name) && let Some(mut task) = video_task.take() {
                        task.stop().await?;
                        // Nearby's old track can finish before its replacement catalog arrives.
                        // A closed catalog without a first frame is still a startup failure.
                        if matches!(watch.source, moqcast_diagnostics::media::WatchSource::Relay) {
                            anyhow::ensure!(presented_video || video_tracks::can_recover(&excluded_tracks), "remote screen video track ended before the first playable frame");
                        }
                    }
                    continue;
                };
                let active = video_task.is_some() || opening.is_some() || original_parked;
                let video_changed = !active || !accepting_video_frames || pending_changed || selection.needs_decoder(&next);
                if !video_changed {
                    selection = next;
                    continue;
                }
                tracing::info!(
                    view_generation = generation,
                    decoder_generation,
                    old_track = %selection.name,
                    new_track = %next.name,
                    old_display = ?selection.display,
                    new_display = ?next.display,
                    old_quarter_turns = selection.quarter_turns,
                    new_quarter_turns = next.quarter_turns,
                    old_flip = selection.flip,
                    new_flip = next.flip,
                    "remote screen catalog changed"
                );
                watch.stats.clear_decoder();
                if accepting_video_frames && decoder_ready {
                    frames.send_replace(None);
                    if let Some(reason) = send_unless_cancelled(&mut cancel, &events, ViewEvent::WaitingForVideo { generation }).await? {
                        break Ok(Some(reason));
                    }
                }
                if let Some(task) = &mut video_task && let Err(error) = task.stop().await {
                    // The catalog selected a new decoder. Keep the superseded
                    // reader's diagnostic scoped to its own generation.
                    tracing::warn!(view_generation = generation, decoder_generation, %error, "replaced video decoder failed");
                }
                if active || decoder_ready {
                    decoder_generation = decoder_generation.saturating_add(1);
                }
                video_task = None;
                original_parked = false;
                selection = next;
                scheduler.reset();
                accepting_video_frames = true;
                audio_sync_allowed = audio_selection.playable();
                sequence = 0;
                decoder_ready = false;
                last_timestamp_us = None;
                opening = Some(open_decoder(&selection, &current_catalog.video, &excluded_tracks));
            }
        }
        .await;
        drop(opening);
        watch.stats.clear_decoder();
        if let Some(mut task) = video_task.take() {
            let reader_result = task.stop().await;
            if loop_result.is_ok() && let Err(error) = reader_result {
                loop_result = Err(error);
            }
        }
        audio_task.stop().await;
        loop_result
    }
    .await
    .map_err(video_tracks::watch_error);

    let interrupted = result.as_ref().ok().copied().flatten();
    let result = result.map(|_| ());
    if let Err(error) = &result {
        // A concurrent stop can suppress the UI notification, but the reader
        // has already observed this failure for this watch.
        tracing::warn!(view_generation = generation, %error, "remote screen subscription failed");
    }
    watch.finish(&result, interrupted);
    if interrupted.is_none() {
        let _ = send_unless_cancelled(
            &mut cancel,
            &events,
            ViewEvent::Ended {
                generation,
                result: result.clone(),
            },
        )
        .await;
    }
    result
}

#[cfg(not(target_os = "windows"))]
pub(crate) async fn run(
    watch: crate::watch_session::WatchSession,
    _path: String,
    _broadcast: moq_net::broadcast::Consumer,
    events: mpsc::Sender<ViewEvent>,
    _frames: watch::Sender<Option<Arc<PlaybackFrame>>>,
    _cancel: watch::Receiver<Option<WatchStop>>,
    _volume: watch::Receiver<u8>,
) -> Result<(), String> {
    let generation = watch.stats.generation();
    let result = Err("Windows playback is unavailable on this host".to_owned());
    watch.finish(&result, None);
    let _ = events
        .send(ViewEvent::Ended {
            generation,
            result: result.clone(),
        })
        .await;
    result
}

#[cfg(target_os = "windows")]
impl crate::nearby_decode::LowerPicture for PlaybackFrame {
    const SOURCE_DECODER: Option<&'static str> = Some(SWITCH_DECODER);

    fn from_lower(
        frame: moq_video::Frame,
        view_generation: u64,
        decoder_generation: u64,
        sequence: u64,
    ) -> anyhow::Result<Self> {
        let identity = PlaybackFrameIdentity {
            view_generation,
            decoder_generation,
            sequence,
        };
        Self::from_video(frame, identity, None, 0, false, true)
    }
}

#[cfg(target_os = "windows")]
impl PlaybackFrame {
    fn from_video(
        frame: moq_video::Frame,
        identity: PlaybackFrameIdentity,
        display: Option<(u32, u32)>,
        quarter_turns: u8,
        flip: bool,
        source_timed: bool,
    ) -> anyhow::Result<Self> {
        let width = frame.surface.width() as usize;
        let height = frame.surface.height() as usize;
        let timestamp_us = frame.timestamp.as_micros()?;
        anyhow::ensure!(
            width > 0 && height > 0 && width.is_multiple_of(2) && height.is_multiple_of(2),
            "remote I420 frame dimensions must be non-zero and even"
        );
        let image = frame
            .surface
            .to_rgba(&moq_video::convert::Config::default())?;
        let (rgba, width, height) =
            orient_rgba(image.into_data(), width, height, quarter_turns, flip);
        let (display_width, display_height) = display.unwrap_or((width as u32, height as u32));
        Ok(Self {
            identity,
            timestamp_us,
            #[cfg(target_os = "windows")]
            nearby: None,
            source_timed,
            width,
            height,
            display_width,
            display_height,
            rgba,
        })
    }
}

#[cfg(any(target_os = "windows", test))]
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
    for y in 0..height {
        for x in 0..width {
            let (mut output_x, output_y) = match quarter_turns {
                0 => (x, y),
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                3 => (y, width - 1 - x),
                _ => unreachable!(),
            };
            if flip {
                output_x = output_width - 1 - output_x;
            }
            let source_offset = (y * width + x) * 4;
            let output_offset = (output_y * output_width + output_x) * 4;
            output[output_offset..output_offset + 4]
                .copy_from_slice(&source[source_offset..source_offset + 4]);
        }
    }
    (output, output_width, output_height)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use super::*;

    struct InFlightRead {
        completed: bool,
        canceled: Arc<AtomicBool>,
    }

    impl Drop for InFlightRead {
        fn drop(&mut self) {
            if !self.completed {
                self.canceled.store(true, Ordering::SeqCst);
            }
        }
    }

    struct ControlledReader {
        next: u8,
        last: u8,
        started: mpsc::Sender<u8>,
        release: mpsc::Receiver<()>,
        canceled: Arc<AtomicBool>,
    }

    impl VideoReader for ControlledReader {
        type Frame = u8;

        async fn read(&mut self) -> anyhow::Result<VideoEvent<Self::Frame>> {
            if self.next > self.last {
                return Ok(VideoEvent::Ended);
            }
            let event = self.next;
            self.next = self.next.saturating_add(1);
            let mut read = InFlightRead {
                completed: false,
                canceled: self.canceled.clone(),
            };
            self.started
                .send(event)
                .await
                .map_err(|_| anyhow::anyhow!("read observer closed"))?;
            self.release
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("read release closed"))?;
            read.completed = true;
            Ok(VideoEvent::Frame(event))
        }
    }

    #[test]
    fn audio_video_share_80ms_and_video_only_allows_33ms() {
        assert_eq!(video_max_age(true), std::time::Duration::from_millis(80));
        assert_eq!(video_max_age(false), std::time::Duration::from_millis(33));
    }

    #[tokio::test]
    async fn control_events_do_not_cancel_continuous_owned_reads() {
        let canceled = Arc::new(AtomicBool::new(false));
        let observed = canceled.clone();
        let (started_tx, mut started_rx) = mpsc::channel(1);
        let (release_tx, release_rx) = mpsc::channel(1);
        let (updates_tx, mut updates_rx) = mpsc::channel(1);
        let session = moqcast_playback_stats::PlaybackStats::default().begin(1);
        let mut task = VideoTask::spawn(
            7,
            session.decoder(7),
            ControlledReader {
                next: 41,
                last: 42,
                started: started_tx,
                release: release_rx,
                canceled: observed,
            },
            &updates_tx,
        );

        let (control_tx, mut control_rx) = mpsc::channel(1);
        for expected in [41_u8, 42_u8] {
            assert_eq!(started_rx.recv().await, Some(expected));
            control_tx.send(()).await.expect("control event queued");
            tokio::select! {
                event = control_rx.recv() => assert_eq!(event, Some(())),
                update = updates_rx.recv() => panic!("read completed before release: {update:?}"),
            }
            assert!(!canceled.load(Ordering::SeqCst));

            release_tx.send(()).await.expect("release owned read");
            let update = tokio::time::timeout(std::time::Duration::from_secs(1), updates_rx.recv())
                .await
                .expect("owned read completion timed out")
                .expect("owned read update channel closed");
            assert!(matches!(
                accept_video_update(7, update),
                Some(VideoEvent::Frame(event)) if event == expected
            ));
            assert!(!canceled.load(Ordering::SeqCst));
        }

        task.stop().await.unwrap();
    }

    #[tokio::test]
    async fn decoded_output_counts_successful_read_before_bounded_queue_delivery() {
        let stats = moqcast_playback_stats::PlaybackStats::default();
        let session = stats.begin(3);
        let counter = session.decoder(7);
        stats.set_sampling(3, true);
        let (started, mut started_rx) = mpsc::channel(1);
        let (release, release_rx) = mpsc::channel(1);
        let (updates, mut updates_rx) = mpsc::channel(1);
        updates
            .try_send(VideoUpdate {
                generation: 6,
                event: VideoEvent::Ended,
            })
            .unwrap();
        let mut reader = VideoTask::spawn(
            7,
            counter,
            ControlledReader {
                next: 1,
                last: 1,
                started,
                release: release_rx,
                canceled: Arc::default(),
            },
            &updates,
        );
        assert_eq!(started_rx.recv().await, Some(1));
        release.send(()).await.unwrap();

        // Keep the queue full until the sampler has seen the SDK output.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let snapshot = stats.snapshot(3).unwrap();
                if let Some(sample) = snapshot
                    .samples
                    .iter()
                    .find(|s| s.decoded_fps.is_some_and(|v| v > 0.0))
                {
                    let frames = sample.decoded_fps.unwrap() * (sample.at - sample.start);
                    assert_eq!(frames.round(), 1.0);
                    assert_eq!(sample.ui_fps, Some(0.0));
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("frame blocked at queue delivery was not counted");
        assert_eq!(updates_rx.recv().await.unwrap().generation, 6);
        assert!(matches!(
            updates_rx.recv().await.unwrap().event,
            VideoEvent::Frame(1)
        ));
        assert!(matches!(
            updates_rx.recv().await.unwrap().event,
            VideoEvent::Ended
        ));
        reader.stop().await.unwrap();
    }

    #[tokio::test]
    async fn stopping_an_owned_read_awaits_teardown_and_replacement_is_generation_scoped() {
        let canceled = Arc::new(AtomicBool::new(false));
        let observed = canceled.clone();
        let (started_tx, mut started_rx) = mpsc::channel(1);
        let (_release_tx, release_rx) = mpsc::channel(1);
        let (old_updates_tx, _old_updates_rx) = mpsc::channel(1);
        let session = moqcast_playback_stats::PlaybackStats::default().begin(1);
        let mut task = VideoTask::spawn(
            7,
            session.decoder(7),
            ControlledReader {
                next: 7,
                last: 7,
                started: started_tx,
                release: release_rx,
                canceled: observed,
            },
            &old_updates_tx,
        );
        assert_eq!(started_rx.recv().await, Some(7));

        task.stop().await.unwrap();
        assert!(canceled.load(Ordering::SeqCst));

        let (updates_tx, mut updates_rx) = mpsc::channel(2);
        updates_tx
            .send(VideoUpdate {
                generation: 7,
                event: VideoEvent::Frame(7_u8),
            })
            .await
            .expect("queue stale completion");
        let (replacement_started_tx, mut replacement_started_rx) = mpsc::channel(1);
        let (replacement_release_tx, replacement_release_rx) = mpsc::channel(1);
        let replacement_canceled = Arc::new(AtomicBool::new(false));
        let mut replacement = VideoTask::spawn(
            8,
            session.decoder(8),
            ControlledReader {
                next: 8,
                last: 8,
                started: replacement_started_tx,
                release: replacement_release_rx,
                canceled: replacement_canceled.clone(),
            },
            &updates_tx,
        );
        assert_eq!(replacement_started_rx.recv().await, Some(8));
        replacement_release_tx
            .send(())
            .await
            .expect("release replacement read");

        let stale = updates_rx.recv().await.expect("stale completion queued");
        assert!(accept_video_update(8, stale).is_none());
        let current = updates_rx
            .recv()
            .await
            .expect("replacement completion queued");
        assert!(matches!(
            accept_video_update(8, current),
            Some(VideoEvent::Frame(8))
        ));
        assert!(!replacement_canceled.load(Ordering::SeqCst));

        replacement.stop().await.unwrap();
    }

    #[tokio::test]
    async fn a_full_frame_queue_cannot_hide_an_observed_decoder_error_at_stop() {
        struct FailingReader {
            first: bool,
            observed: Option<tokio::sync::oneshot::Sender<()>>,
        }
        impl VideoReader for FailingReader {
            type Frame = u8;
            async fn read(&mut self) -> anyhow::Result<VideoEvent<u8>> {
                if std::mem::take(&mut self.first) {
                    return Ok(VideoEvent::Frame(7));
                }
                self.observed.take().unwrap().send(()).unwrap();
                Err(anyhow::anyhow!("controlled decode failure"))
            }
        }
        let (observed, wait) = tokio::sync::oneshot::channel();
        let (updates, _undrained) = mpsc::channel(VIDEO_EVENT_CAPACITY);
        let stats = moqcast_playback_stats::PlaybackStats::default();
        let watch = stats.begin(1);
        let mut reader = VideoTask::spawn(
            1,
            watch.decoder(1),
            FailingReader {
                first: true,
                observed: Some(observed),
            },
            &updates,
        );
        wait.await.unwrap();
        assert_eq!(updates.capacity(), 0);
        assert_eq!(
            reader.stop().await.unwrap_err().to_string(),
            "controlled decode failure"
        );
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn first_read_distinguishes_recoverable_config_from_missing_backend() {
        struct RejectingReader(Option<moq_video::Error>);
        impl VideoReader for RejectingReader {
            type Frame = u8;

            async fn read(&mut self) -> anyhow::Result<VideoEvent<u8>> {
                Err(self.0.take().unwrap().into())
            }
        }

        let stats = moqcast_playback_stats::PlaybackStats::default();
        let session = stats.begin(1);
        for (error, expected) in [
            (moq_video::Error::Codec("bad settings".into()), true),
            (moq_video::Error::NoDecoder("missing".into()), false),
            (
                moq_video::Error::UnsupportedConfig("unsupported".into()),
                false,
            ),
            (
                moq_video::Error::UnsupportedCodec("unsupported".into()),
                false,
            ),
        ] {
            let message = error.to_string();
            let (updates, mut received) = mpsc::channel(1);
            let mut task = VideoTask::spawn(
                1,
                session.decoder(1),
                RejectingReader(Some(error)),
                &updates,
            );
            assert!(matches!(
                received.recv().await.unwrap().event,
                VideoEvent::DecoderRejected { error, recoverable }
                    if error == message && recoverable == expected
            ));
            task.stop_reader().await.unwrap();
        }
    }

    #[tokio::test]
    async fn cancellation_releases_a_terminal_notification_blocked_by_a_full_queue() {
        let (events, _events_rx) = mpsc::channel(1);
        events.send(1_u8).await.expect("fill event queue");
        let (cancel, mut canceled) = watch::channel(None);
        let mut send = Box::pin(send_unless_cancelled(&mut canceled, &events, 2_u8));
        std::future::poll_fn(|context| {
            assert!(send.as_mut().poll(context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;

        cancel.send_replace(Some(WatchStop::User));
        let sent = tokio::time::timeout(std::time::Duration::from_secs(1), send)
            .await
            .expect("terminal notification remained blocked");

        assert_eq!(sent.unwrap(), Some(WatchStop::User));
    }

    #[test]
    fn slide_view_tracks_only_the_latest_page_of_the_current_watch() {
        let mut view = ViewSnapshot::default();
        let path = "moqcast.screen/peer-a";
        let generation = view.begin(path).unwrap();
        let (pages, current) = watch::channel(Page::fixture());
        let slides = SlidePages(current);
        view.slides_ready(generation, "moqcast.screen/peer-b", slides.clone());
        view.slides_ready(generation + 1, path, slides.clone());
        assert_eq!(view.phase, ViewPhase::Preparing);
        assert!(view.slides.is_none());

        view.slides_ready(generation, path, slides.clone());
        assert_eq!(view.phase, ViewPhase::Viewing);
        assert_eq!(view.audio.phase, ViewAudioPhase::NotPublished);
        assert!(view.decoder.is_none() && view.video_codec.is_none());
        let snapshot = view.clone();
        let skipped = Page::fixture();
        pages.send_replace(skipped.clone());
        let last = Page::fixture();
        pages.send_replace(last.clone());
        assert_eq!(Arc::strong_count(&skipped), 1);
        assert!(Arc::ptr_eq(&snapshot.slides.unwrap().current(), &last));

        assert_eq!(view.begin_stop(), Some(generation));
        view.slides_ready(generation, path, slides.clone());
        assert!(view.slides.is_none());
        assert!(view.stopped(generation));
        let next = view.begin(path).unwrap();
        view.slides_ready(generation, path, slides);
        assert!(view.slides.is_none());
        let (_, current) = watch::channel(Page::fixture());
        view.slides_ready(next, path, SlidePages(current));
        assert!(view.ended(next, Ok(())));
        assert!(view.slides.is_none());
    }

    #[test]
    fn view_becomes_active_only_after_a_current_decoder_frame() {
        let mut view = ViewSnapshot::default();
        let generation = view.begin("moqcast.screen/peer-a").expect("begin");
        assert_eq!(view.phase, ViewPhase::Preparing);
        assert!(!view.decoder_ready(
            generation + 1,
            "moqcast.screen/peer-a",
            "mediafoundation".to_owned(),
            "avc1.640028".to_owned(),
            1920,
            1080,
        ));
        assert!(view.decoder_ready(
            generation,
            "moqcast.screen/peer-a",
            "mediafoundation".to_owned(),
            "avc1.640028".to_owned(),
            1920,
            1080,
        ));
        assert_eq!(view.phase, ViewPhase::Viewing);
        assert_eq!(view.decoder.as_deref(), Some("mediafoundation"));
        assert_eq!(view.video_codec.as_deref(), Some("avc1.640028"));
    }

    #[test]
    fn stale_view_and_decoder_frames_have_distinct_identities() {
        let first = PlaybackFrameIdentity {
            view_generation: 1,
            decoder_generation: 1,
            sequence: 7,
        };
        let replaced_decoder = PlaybackFrameIdentity {
            decoder_generation: 2,
            ..first
        };
        let next_view = PlaybackFrameIdentity {
            view_generation: 2,
            ..first
        };
        assert_ne!(first, replaced_decoder);
        assert_ne!(first, next_view);
        assert!(first < replaced_decoder);
        assert!(first < next_view);
    }

    #[test]
    fn stopping_and_failures_ignore_old_generations() {
        let mut view = ViewSnapshot::default();
        let old = view.begin("moqcast.screen/peer-a").expect("old");
        assert!(view.ended(old, Err("withdrawn".into())));
        assert_eq!(view.path.as_deref(), Some("moqcast.screen/peer-a"));
        assert!(view.begin("moqcast.screen/peer-a").is_none());
        assert_eq!(view.begin_stop(), Some(old));
        assert!(view.stopped(old));
        let current = view.begin("moqcast.screen/peer-a").expect("current");
        assert!(current > old);
        assert!(!view.ended(old, Err("late".to_owned())));
        assert_eq!(view.phase, ViewPhase::Preparing);
        assert_eq!(view.begin_stop(), Some(current));
        assert!(view.stopped(current));
        assert!(!view.ended(current, Err("late".to_owned())));
        assert_eq!(view.phase, ViewPhase::Idle);
        assert_eq!(view.audio.phase, ViewAudioPhase::Idle);
    }

    #[test]
    fn stop_and_replay_the_same_source_rejects_previous_frames_and_completion() {
        let mut view = ViewSnapshot::default();
        let path = "moqcast.screen/peer-a";
        let old = view.begin(path).unwrap();
        assert!(view.decoder_ready(old, path, "decoder".into(), "avc1.640028".into(), 640, 480));
        assert_eq!(view.begin_stop(), Some(old));
        assert!(view.begin(path).is_none());
        assert!(!view.decoder_ready(old, path, "decoder".into(), "avc1.640028".into(), 640, 480));
        assert!(view.stopped(old));
        let new = view.begin(path).unwrap();
        assert!(new > old);
        assert!(!view.stopped(old));
        assert!(!view.ended(old, Ok(())));
        assert!(!view.decoder_ready(old, path, "decoder".into(), "avc1.640028".into(), 640, 480));
        assert!(view.decoder_ready(new, path, "decoder".into(), "avc1.640028".into(), 640, 480));
        assert_eq!(view.phase, ViewPhase::Viewing);
    }

    #[test]
    fn audio_state_is_generation_scoped_and_does_not_end_video() {
        let mut view = ViewSnapshot::default();
        let generation = view.begin("moqcast.screen/peer-a").expect("begin");
        assert!(view.decoder_ready(
            generation,
            "moqcast.screen/peer-a",
            "mediafoundation".to_owned(),
            "avc1.640028".to_owned(),
            1920,
            1080,
        ));
        assert!(!view.audio_changed(
            generation + 1,
            "moqcast.screen/peer-a",
            ViewAudioSnapshot {
                phase: ViewAudioPhase::Failed,
                ..ViewAudioSnapshot::default()
            },
        ));
        assert!(view.audio_changed(
            generation,
            "moqcast.screen/peer-a",
            ViewAudioSnapshot {
                phase: ViewAudioPhase::CallbackConsumed,
                codec: Some("opus".to_owned()),
                sample_rate: Some(48_000),
                channels: Some(2),
                last_error: None,
            },
        ));
        assert_eq!(view.phase, ViewPhase::Viewing);
        assert_eq!(view.audio.phase, ViewAudioPhase::CallbackConsumed);
    }

    #[test]
    fn audio_stats_distinguish_pcm_writes_and_callback_evidence() {
        let mut stats = AudioStats::default();
        let silence = vec![0_u8; 480 * 2 * std::mem::size_of::<f32>()];
        let mut nonzero = silence.clone();
        nonzero[..4].copy_from_slice(&0.25_f32.to_ne_bytes());

        assert_eq!(
            stats.decoded(10_000, silence.len(), 10_000, pcm_has_nonzero_f32(&silence)),
            (true, false)
        );
        assert!(!stats.wrote(0));
        assert!(stats.wrote(480));
        assert_eq!(
            stats.decoded(21_000, nonzero.len(), 10_000, pcm_has_nonzero_f32(&nonzero),),
            (false, true)
        );
        assert!(!stats.wrote(480));
        stats.write_failed();

        let report = stats.take_report();
        assert_eq!(report.decoded_frames, 2);
        assert_eq!(report.nonzero_pcm_frames, 1);
        assert_eq!(report.sink_writes, 2);
        assert_eq!(report.sink_write_errors, 1);
        assert_eq!(report.first_pts_us, Some(10_000));
        assert_eq!(report.last_pts_us, Some(21_000));
        assert_eq!(report.pts_gaps, 1);
        assert_eq!(report.max_pts_gap_us, 1_000);
        assert!(!callback_consumed_nonzero(0.0));
        assert!(callback_consumed_nonzero(0.25));
        assert!(!callback_consumed_nonzero(f32::NAN));

        assert_eq!(
            stats.decoded(20_000, nonzero.len(), 10_000, true),
            (false, false)
        );
        assert!(!stats.wrote(480));
        let next = stats.take_report();
        assert_eq!(next.pts_regressions, 1);
        assert_eq!(next.decoded_frames, 1);
    }

    #[test]
    fn rotation_and_flip_transform_pixels_without_changing_identity() {
        let pixels = vec![1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255];
        let (rotated, width, height) = orient_rgba(pixels.clone(), 2, 2, 1, false);
        assert_eq!((width, height), (2, 2));
        assert_eq!(rotated[0], 3);
        assert_eq!(rotated[4], 1);
        assert_eq!(rotated[8], 4);
        assert_eq!(rotated[12], 2);

        let (flipped, _, _) = orient_rgba(pixels, 2, 2, 0, true);
        assert_eq!(flipped[0], 2);
        assert_eq!(flipped[4], 1);
        assert_eq!(flipped[8], 4);
        assert_eq!(flipped[12], 3);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod color_tests {
    use super::*;
    use moq_video::{Color, I420, Size, Surface};

    fn converted(
        size: Size,
        data: Vec<u8>,
        color: Option<Color>,
        turns: u8,
        flip: bool,
    ) -> PlaybackFrame {
        let mut surface = I420::new(size, data).unwrap();
        if let Some(color) = color {
            surface = surface.with_color(color);
        }
        let identity = PlaybackFrameIdentity {
            view_generation: 7,
            decoder_generation: 3,
            sequence: 19,
        };
        let timestamp = moq_net::Timestamp::from_micros(123_456).unwrap();
        let result = PlaybackFrame::from_video(
            moq_video::Frame::new(timestamp, Surface::I420(surface)),
            identity,
            Some((640, 360)),
            turns,
            flip,
            true,
        )
        .unwrap();
        assert_eq!(result.identity, identity);
        assert_eq!((result.display_width, result.display_height), (640, 360));
        assert_eq!(result.timestamp_us, 123_456);
        result
    }

    fn uniform(size: Size, y: u8, u: u8, v: u8) -> Vec<u8> {
        let pixels = size.width as usize * size.height as usize;
        let mut data = vec![y; pixels];
        data.extend(vec![u; pixels / 4]);
        data.extend(vec![v; pixels / 4]);
        data
    }

    fn assert_pixel(frame: &PlaybackFrame, expected: [u8; 4]) {
        for pixel in frame.rgba.as_chunks::<4>().0 {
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
            [[6, 4, 2, 0, 7, 5, 3, 1], [0, 2, 4, 6, 1, 3, 5, 7]],
            [[7, 6, 5, 4, 3, 2, 1, 0], [6, 7, 4, 5, 2, 3, 0, 1]],
            [[1, 3, 5, 7, 0, 2, 4, 6], [7, 5, 3, 1, 6, 4, 2, 0]],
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
                assert_eq!((result.width, result.height), dims);
                for (pixel, source_index) in result.rgba.as_chunks::<4>().0.iter().zip(expected) {
                    let offset = source_index * 4;
                    assert_eq!(pixel, &plain.rgba[offset..offset + 4]);
                }
                assert!(
                    result
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255)
                );
            }
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod catalog_tests {
    use super::video_config_requires_restart;
    use hang::catalog::{Container, VideoConfig};
    use std::time::Duration;

    fn config() -> VideoConfig {
        VideoConfig::new("avc1.640028".parse::<hang::catalog::VideoCodec>().unwrap())
    }

    #[tokio::test]
    async fn switchable_avc_uses_the_same_source_decoder_at_both_sizes() {
        use crate::nearby_decode::LowerPicture;
        use moq_video::decode::{Backend, Sink};

        let mut video = config();
        video.coded_width = Some(1920);
        video.coded_height = Some(1080);
        video.reorder = Some(0);
        let options = super::video_options(Duration::from_millis(33), true, &video);
        assert_eq!(options.decoder.backend, Backend::Named("openh264".into()));
        let original = Sink::open(&video, &options.decoder).await.unwrap();
        video.coded_width = Some(1280);
        video.coded_height = Some(720);
        let lower_config = super::PlaybackFrame::lower_config();
        assert_eq!(lower_config.backend, options.decoder.backend);
        let lower = Sink::open(&video, &lower_config).await.unwrap();
        assert_eq!(original.name(), "openh264");
        assert_eq!(lower.name(), original.name());
    }

    #[test]
    fn other_watches_keep_automatic_decoder_selection() {
        use moq_video::decode::Backend;
        let backend = |selectable, video: &VideoConfig| {
            super::video_options(Duration::from_millis(33), selectable, video)
                .decoder
                .backend
        };
        let mut video = config();
        video.coded_width = Some(1920);
        video.coded_height = Some(1080);
        video.reorder = Some(0);
        assert_eq!(backend(false, &video), Backend::Auto);
        video.reorder = Some(1);
        assert_eq!(backend(true, &video), Backend::Auto);
        video.reorder = Some(0);
        video.codec = "hev1.1.6.L93.B0".parse().unwrap();
        assert_eq!(backend(true, &video), Backend::Auto);
        video.codec = config().codec;
        video.coded_width = Some(1280);
        video.coded_height = Some(720);
        assert_eq!(backend(true, &video), Backend::Auto);
    }

    #[test]
    fn jitter_measurements_do_not_restart_video() {
        let mut current = config();
        for jitter in [Some(10), Some(40), None] {
            let mut next = current.clone();
            next.jitter = jitter.map(Duration::from_millis);
            assert!(!video_config_requires_restart(&current, &next));
            current = next;
        }
    }

    #[test]
    fn delay_measurements_do_not_restart_video() {
        let mut current = config();
        for delay in [Some(20), Some(80), None] {
            let mut next = current.clone();
            next.delay = delay.map(Duration::from_millis);
            assert!(!video_config_requires_restart(&current, &next));
            current = next;
        }
    }

    #[test]
    fn rendition_descriptions_do_not_restart_video() {
        let current = config();
        let mut unexpected = Vec::new();
        for field in ["label", "bitrate", "framerate"] {
            let mut next = current.clone();
            match field {
                "label" => next.label = Some("Screen".to_owned()),
                "bitrate" => next.bitrate = Some(4_000_000),
                "framerate" => next.framerate = Some(60.0),
                _ => unreachable!(),
            }
            if video_config_requires_restart(&current, &next)
                || video_config_requires_restart(&next, &current)
            {
                unexpected.push(field);
            }
        }
        assert!(
            unexpected.is_empty(),
            "metadata caused restart: {unexpected:?}"
        );
    }

    #[test]
    fn format_and_source_changes_still_restart_video() {
        let current = config();
        assert!(!video_config_requires_restart(&current, &current));
        for field in [
            "broadcast",
            "codec",
            "description",
            "coded_width",
            "coded_height",
            "display_aspect_width",
            "display_aspect_height",
            "enabled",
            "optimize_for_latency",
            "container",
        ] {
            let mut next = current.clone();
            match field {
                "broadcast" => next.broadcast = Some("./replacement".try_into().unwrap()),
                "codec" => next.codec = "avc1.42c01e".parse().unwrap(),
                "description" => next.description = Some(vec![1, 100, 0, 40].into()),
                "coded_width" => next.coded_width = Some(1920),
                "coded_height" => next.coded_height = Some(1080),
                "display_aspect_width" => next.display_aspect_width = Some(16),
                "display_aspect_height" => next.display_aspect_height = Some(9),
                "enabled" => next.enabled = false,
                "optimize_for_latency" => next.optimize_for_latency = Some(false),
                "container" => next.container = Container::Loc,
                _ => unreachable!(),
            }
            assert!(video_config_requires_restart(&current, &next), "{field}");
            assert!(video_config_requires_restart(&next, &current), "{field}");
            // A simultaneous measurement update must not hide a format change.
            next.jitter = Some(Duration::from_millis(40));
            assert!(video_config_requires_restart(&current, &next), "{field}");
        }
    }

    #[test]
    fn container_initialization_changes_still_restart_video() {
        let mut current = config();
        current.container = Container::Cmaf {
            init: vec![1, 2, 3].into(),
        };
        let mut next = current.clone();
        assert!(!video_config_requires_restart(&current, &next));
        next.container = Container::Cmaf {
            init: vec![1, 2, 4].into(),
        };
        assert!(video_config_requires_restart(&current, &next));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod publication_end_tests;
