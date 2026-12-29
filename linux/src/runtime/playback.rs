//! Linux remote-screen playback ownership and catalog-driven media replacement.

#[path = "../../../shared/video-tracks.rs"]
mod video_tracks;
pub(super) use video_tracks::watch_error;

mod audio;

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::watch_session::{WatchSession, WatchStop};
use moqcast_playback_stats::DecoderCounter;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::app::{RemoteAudioSnapshot, RemoteVideoSnapshot};

use super::playback_sync as sync;
use super::{PlaybackFrame, PlaybackFrameIdentity, PlaybackOutput, Slide};

const AUDIO_EVENT_CAPACITY: usize = 8;
const VIDEO_EVENT_CAPACITY: usize = 1;

/// Events emitted by one playback owner to the runtime supervisor.
pub(super) enum Event {
    /// A renderable video frame or presentation page is available.
    Started { ack: oneshot::Sender<()> },
    /// Remote audio progressed without changing the video lifecycle.
    Audio(RemoteAudioSnapshot),
    /// The selected video track or decoder backend changed.
    Video(RemoteVideoSnapshot),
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
    fn from_catalog(video: hang::catalog::Video, preferred: Option<&str>) -> Option<Self> {
        let selected = video_tracks::candidate(&video, preferred, &Default::default())
            .map(|(name, config)| (name.clone(), config.clone()));
        let (name, config) = selected?;
        let identity = VideoIdentity {
            track: hang::catalog::Reference::track(&config, &name).to_owned(),
            broadcast: config.broadcast.clone(),
            codec: config.codec.clone(),
            description: config.description.as_deref().map(<[u8]>::to_vec),
            container: config.container.clone(),
            coded_width: config.coded_width,
            coded_height: config.coded_height,
        };
        Some(Self {
            name,
            config: Box::new(config),
            identity,
        })
    }

    async fn decoder(
        &mut self,
        session: &moqcast_diagnostics::media::Session,
        broadcast: &moq_net::broadcast::Consumer,
        max_age: std::time::Duration,
        video: &hang::catalog::Video,
        excluded: &mut video_tracks::Exclusions,
    ) -> anyhow::Result<Option<moq_video::decode::Consumer>> {
        let mut options = video_tracks::live_options(max_age);
        options.decoder.output = moq_video::Output::Cpu;
        let Some((name, decoder)) =
            video_tracks::open(video, &self.name, excluded, broadcast, session, options).await?
        else {
            return Ok(None);
        };
        if name != self.name {
            *self = Self::from_catalog(video.clone(), Some(name)).expect("opened rendition");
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

    fn video_max_age(&self) -> Duration {
        super::playback_audio_config::remote_video_max_age(self.has_playable_audio())
    }

    fn from_catalog(catalog: moq_mux::catalog::hang::Catalog<()>, current: Option<&Self>) -> Self {
        Self {
            video: VideoSelection::from_catalog(
                catalog.video,
                current.and_then(|selection| {
                    selection.video.as_ref().map(|video| video.name.as_str())
                }),
            ),
            audio: audio::Selection::from_catalog(
                catalog.audio,
                current.and_then(|selection| selection.audio.name()),
            ),
        }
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

    fn next(&mut self) -> (PlaybackFrameIdentity, bool) {
        self.sequence = self.sequence.wrapping_add(1);
        let first_view_frame = !self.started;
        self.started = true;
        (
            PlaybackFrameIdentity {
                view_generation: self.view_generation,
                decoder_generation: self.decoder_generation,
                sequence: self.sequence,
            },
            first_view_frame,
        )
    }
}

fn accept_audio_update(
    current_generation: u64,
    update: audio::Update,
) -> Option<RemoteAudioSnapshot> {
    (update.generation == current_generation).then_some(update.snapshot)
}

enum VideoEvent {
    Frame(moq_video::Frame),
    Discontinuity,
    Ended,
    DecoderRejected { error: String, recoverable: bool },
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoEventDisposition {
    Frame,
    Discontinuity,
    WaitForCatalog,
    TryAlternative,
    FailOwner,
}

fn video_event_disposition(event: &VideoEvent) -> VideoEventDisposition {
    match event {
        VideoEvent::Frame(_) => VideoEventDisposition::Frame,
        VideoEvent::Discontinuity => VideoEventDisposition::Discontinuity,
        VideoEvent::Ended => VideoEventDisposition::WaitForCatalog,
        VideoEvent::DecoderRejected { .. } => VideoEventDisposition::TryAlternative,
        VideoEvent::Failed(_) => VideoEventDisposition::FailOwner,
    }
}

struct VideoUpdate {
    generation: u64,
    event: VideoEvent,
}

fn accept_video_update(current_generation: u64, update: VideoUpdate) -> Option<VideoEvent> {
    (update.generation == current_generation).then_some(update.event)
}

struct VideoTask {
    max_delay: watch::Sender<Duration>,
    // A bounded frame queue must not hide an error the SDK has already returned.
    failure: watch::Receiver<Option<String>>,
    handle: Option<JoinHandle<()>>,
}

impl VideoTask {
    fn spawn(
        generation: u64,
        mut decoder: moq_video::decode::Consumer,
        counter: DecoderCounter,
        updates: &mpsc::Sender<VideoUpdate>,
    ) -> Self {
        let updates = updates.clone();
        let (failed, failure) = watch::channel(None);
        counter.set_payload_source(decoder.payload_counter());
        let (max_delay, mut delay) = watch::channel(decoder.max_delay());
        let handle = tokio::spawn(async move {
            let mut decoded_any = false;
            loop {
                // The SDK retains a pending decode across read cancellation. Retune
                // the live subscription without losing a picture or rejoining the GOP.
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
                        let message = error.to_string();
                        failed.send_replace(Some(message.clone()));
                        if rejected {
                            VideoEvent::DecoderRejected {
                                error: message,
                                recoverable,
                            }
                        } else {
                            VideoEvent::Failed(message)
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
            failure,
            handle: Some(handle),
        }
    }

    async fn stop(&mut self) -> anyhow::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            if let Err(error) = handle.await
                && !error.is_cancelled()
            {
                return Err(error.into());
            }
        }
        if let Some(error) = self.failure.borrow().as_ref() {
            anyhow::bail!(error.clone());
        }
        Ok(())
    }
}

impl Drop for VideoTask {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

async fn wait_for_cancel(
    cancel: &mut watch::Receiver<Option<WatchStop>>,
) -> anyhow::Result<WatchStop> {
    cancel
        .wait_for(Option::is_some)
        .await
        .map(|reason| reason.expect("the watch has a stop reason"))
        .map_err(|_| anyhow::anyhow!("playback owner closed"))
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending::<()>().await,
    }
}

async fn confirm_start(events: &mpsc::Sender<Event>) -> anyhow::Result<()> {
    let (ack, ready) = oneshot::channel();
    events
        .send(Event::Started { ack })
        .await
        .map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
    ready
        .await
        .map_err(|_| anyhow::anyhow!("playback start acknowledgement closed"))
}

async fn watch_slides(
    session: &moqcast_diagnostics::media::Session,
    broadcast: &moq_net::broadcast::Consumer,
    events: &mpsc::Sender<Event>,
    slides: &watch::Sender<Option<Slide>>,
) -> anyhow::Result<()> {
    let mut reader = crate::slide_reader::Reader::open(broadcast).await?;
    let mut started = false;
    while let Some(page) = reader.next().await? {
        let [width, height] = page.size;
        slides.send_replace(Some(Slide {
            view_generation: session.generation(),
            page,
        }));
        if !started {
            session.frame_size(width as u32, height as u32);
            events
                .send(Event::Audio(RemoteAudioSnapshot {
                    phase: crate::app::RemoteAudioPhase::NoAudio,
                    ..Default::default()
                }))
                .await
                .map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
            confirm_start(events).await?;
            started = true;
        }
    }
    anyhow::ensure!(started, "remote presentation ended before the first page");
    Ok(())
}

/// Consume one screen broadcast until its catalog ends or the watch stops.
pub(super) async fn run(
    watch: &WatchSession,
    path: String,
    broadcast: moq_net::broadcast::Consumer,
    mut cancel: watch::Receiver<Option<WatchStop>>,
    events: mpsc::Sender<Event>,
    output: PlaybackOutput,
    volume: watch::Receiver<u8>,
) -> anyhow::Result<Option<WatchStop>> {
    let session = &watch.media;
    let view_generation = session.generation();
    let catalog = tokio::select! {
        biased;
        reason = wait_for_cancel(&mut cancel) => return reason.map(Some),
        result = moq_mux::catalog::Consumer::<()>::new(
            &broadcast,
            moq_mux::catalog::CatalogFormat::Hang,
        ) => result?,
    };
    let mut catalog = video_tracks::WatchCatalog::new(catalog, watch.source);
    let first = tokio::select! {
        biased;
        reason = wait_for_cancel(&mut cancel) => return reason.map(Some),
        result = catalog.next() => result?
            .ok_or_else(|| anyhow::anyhow!("remote screen catalog ended"))?,
    };
    if matches!(
        watch.source,
        moqcast_diagnostics::media::WatchSource::Nearby
    ) && crate::slide_reader::is_presentation(&first)
    {
        // The page track owns the entire presentation, including its end.
        drop(catalog);
        return tokio::select! {
            biased;
            reason = wait_for_cancel(&mut cancel) => reason.map(Some),
            result = watch_slides(session, &broadcast, &events, &output.slides) => result.map(|()| None),
        };
    }
    let frames = output.frames;
    let mut latest = first;
    let mut excluded_tracks = video_tracks::Exclusions::new();
    let mut reselect = false;
    // A live join can wait for a first frame indefinitely. The catalog can
    // replace that track, or finish, while the original producer is still alive.
    let (mut selection, first_decoder) = loop {
        let mut selection = Selection::from_catalog(latest.clone(), None);
        let video_max_age = selection.video_max_age();
        let Some(video) = &mut selection.video else {
            if let Some(reason) = video_tracks::incompatible(&latest.video, &excluded_tracks) {
                anyhow::bail!(reason);
            }
            break (selection, None);
        };
        tokio::select! {
            biased;
            reason = wait_for_cancel(&mut cancel) => return reason.map(Some),
            result = video.decoder(session, &broadcast, video_max_age, &latest.video, &mut excluded_tracks) => {
                break (selection, result?);
            }
            update = catalog.next() => {
                let update = update?.ok_or_else(|| anyhow::anyhow!("remote screen catalog ended before the first video frame"))?;
                video_tracks::refresh(&mut excluded_tracks, &latest.video, &update.video);
                latest = update;
            }
        }
    };
    let mut frames_sequence = FrameSequence::new(view_generation);
    let choices =
        crate::nearby_decode::selection::Menu::observe(watch.nearby.as_ref(), &broadcast, || {});
    let mut video_scheduler = sync::VideoScheduler::<moq_video::Frame>::default();
    let (video_updates_tx, mut video_updates_rx) = mpsc::channel(VIDEO_EVENT_CAPACITY);
    let mut video_task = None;
    let mut decoder_name = None;
    if let Some(video) = &mut selection.video {
        frames_sequence.replace_decoder();
        if let Some(decoder) = first_decoder {
            tracing::info!(
                view_generation,
                decoder_generation = frames_sequence.decoder_generation,
                decoder = decoder.name(),
                track = %video.name,
                "remote video decoder opened"
            );
            let counter = watch.stats.decoder(frames_sequence.decoder_generation);
            decoder_name = Some(decoder.name().to_owned());
            video_task = Some(VideoTask::spawn(
                frames_sequence.decoder_generation,
                decoder,
                counter,
                &video_updates_tx,
            ));
        } else {
            selection.video = None;
        }
    } else {
        tracing::debug!(
            view_generation,
            "waiting for a playable remote video rendition"
        );
    }
    let (audio_updates_tx, mut audio_updates_rx) = mpsc::channel(AUDIO_EVENT_CAPACITY);
    let audio_engine = Arc::new(tokio::sync::OnceCell::new());
    let media_clock = Arc::new(sync::MediaClock::default());
    let mut audio_generation = 1_u64;
    let mut audio_task = audio::Task::spawn(
        audio_generation,
        &path,
        &broadcast,
        &selection.audio,
        &audio_updates_tx,
        &audio_engine,
        &media_clock,
        volume.clone(),
        watch.stats.audio(),
    );

    let mut original_parked = false;
    let result = async {
        loop {
            if video_scheduler.lower.lower_visible() && let Some(mut task) = video_task.take() {
                // Retire this viewer's video only. The lower reader still uses
                // this scheduler, the broadcast and the original audio clock.
                if let Err(error) = task.stop().await {
                    tracing::debug!(%error, "replaced original video reader ended with an error");
                }
                while video_updates_rx.try_recv().is_ok() {}
                video_scheduler.discard_original();
                watch.stats.clear_decoder();
                original_parked = true;
            }
            let returning = original_parked && !video_scheduler.lower.lower_visible();
            let advance = video_scheduler.advance(media_clock.audio_anchor(), Instant::now());
            if advance.skipped_due > 0 {
                watch.stats.late(advance.skipped_due as u64);
            }
            if let Some(decoded) = advance.due {
                let (identity, _) = frames_sequence.next();
                if identity.sequence == 1 {
                    let size = decoded.size();
                    session.frame_size(size.width, size.height);
                }
                let original_size = decoded.size();
                let mut frame = tokio::task::spawn_blocking(move || {
                    PlaybackFrame::from_video(decoded, identity)
                })
                .await??;
                frame.nearby = choices.as_ref().and_then(|menu| menu.frame(video_scheduler.lower.clock(), original_size));
                frames.send_replace(Some(Arc::new(frame)));
                if identity.sequence == 1 {
                    events.send(Event::Video(RemoteVideoSnapshot {
                        codec: selection.video.as_ref().map(|video| video.config.codec.to_string()),
                        decoder: decoder_name.take(),
                    })).await.map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
                    confirm_start(&events).await?;
                }
            }
            tokio::select! {
                biased;
                reason = wait_for_cancel(&mut cancel) => {
                    tracing::debug!(view_generation, "remote playback cancellation received");
                    break reason.map(Some);
                }
                _ = wait_for_deadline(advance.deadline), if advance.deadline.is_some() => {}
                _ = video_scheduler.lower.changed() => {}
                _ = media_clock.changed() => {}
                update = async {
                    if reselect || returning { Ok(Some(latest.clone())) } else { catalog.next().await }
                } => {
                    let Some(update) = update? else {
                        anyhow::ensure!(frames_sequence.started, "remote screen catalog ended before the first video frame");
                        break Ok(None);
                    };
                    video_tracks::refresh(&mut excluded_tracks, &latest.video, &update.video);
                    latest = update;
                    reselect = false;
                    let mut available = latest.clone();
                    available.video.renditions.retain(|name, _| video_tracks::can_open(&excluded_tracks, name));
                    let mut next = Selection::from_catalog(available, Some(&selection));
                    if next.video.is_none() && let Some(reason) = video_tracks::incompatible(&latest.video, &excluded_tracks) { anyhow::bail!(reason); }
                    let active = video_task.is_some() || (original_parked && !returning);
                    let changes = media_changes(&selection, &next, active);
                    if !changes.video && !changes.audio {
                        selection = next;
                        continue;
                    }

                    tracing::info!(
                        view_generation,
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
                        video_scheduler.reset_fallback();
                        let teardown_reason = audio::transition_teardown_reason(
                            &selection.audio,
                            &next.audio,
                        );
                        audio_task.stop(teardown_reason).await;
                        audio_generation = audio_generation.wrapping_add(1);
                        audio_task = audio::Task::spawn(
                            audio_generation,
                            &path,
                            &broadcast,
                            &next.audio,
                            &audio_updates_tx,
                            &audio_engine,
                            &media_clock,
                            volume.clone(),
                            watch.stats.audio(),
                        );
                    }
                    let video_max_age = next.video_max_age();
                    if !changes.video && video_max_age != selection.video_max_age()
                        && let Some(task) = &video_task
                    {
                        task.max_delay.send_replace(video_max_age);
                    }
                    if changes.video {
                        // Await the previous reader's teardown before opening a replacement.
                        original_parked = false;
                        watch.stats.clear_decoder();
                        decoder_name = None;
                        if !returning || selection.video != next.video {
                            video_scheduler.reset();
                            frames.send_replace(None);
                            events.send(Event::Video(RemoteVideoSnapshot::default())).await
                                .map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
                        }
                        if let Some(video) = &mut next.video {
                            if let Some(mut task) = video_task.take()
                                && let Err(error) = task.stop().await
                            {
                                tracing::debug!(view_generation, decoder_generation = frames_sequence.decoder_generation, %error, "replaced decoder ended with an error");
                            }
                            frames_sequence.replace_decoder();
                            let Some(decoder) = (tokio::select! {
                                biased;
                                reason = wait_for_cancel(&mut cancel) => break reason.map(Some),
                                result = video.decoder(session, &broadcast, video_max_age, &latest.video, &mut excluded_tracks) => result?,
                                update = catalog.next() => {
                                    let Some(update) = update? else {
                                        anyhow::ensure!(frames_sequence.started, "remote screen catalog ended before the first video frame");
                                        break Ok(None);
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
                            tracing::info!(
                                view_generation,
                                decoder_generation = frames_sequence.decoder_generation,
                                decoder = decoder.name(),
                                track = %video.name,
                                "remote video decoder rebuilt after catalog change"
                            );
                            let counter = watch.stats.decoder(frames_sequence.decoder_generation);
                            decoder_name = Some(decoder.name().to_owned());
                            video_task = Some(VideoTask::spawn(
                                frames_sequence.decoder_generation,
                                decoder,
                                counter,
                                &video_updates_tx,
                            ));
                        } else {
                            // Removal can race a typed failure on this subscription. Keep
                            // its reader until EOF, error, replacement or user cancellation.
                            tracing::debug!(
                                view_generation,
                                decoder_generation = frames_sequence.decoder_generation,
                                "remote video rendition withdrawn; waiting for catalog replacement"
                            );
                        }
                    }
                    selection = next;
                }
                update = audio_updates_rx.recv() => {
                    let Some(update) = update else {
                        anyhow::bail!("remote audio event channel closed");
                    };
                    if let Some(snapshot) = accept_audio_update(audio_generation, update) {
                        events
                            .send(Event::Audio(snapshot))
                            .await
                            .map_err(|_| anyhow::anyhow!("playback event receiver closed"))?;
                    }
                }
                update = video_updates_rx.recv(), if video_scheduler.has_capacity() => {
                    let Some(update) = update else {
                        anyhow::bail!("remote video event channel closed");
                    };
                    let Some(event) = accept_video_update(
                        frames_sequence.decoder_generation,
                        update,
                    ) else {
                        continue;
                    };
                    match video_event_disposition(&event) {
                        VideoEventDisposition::Frame => {
                            if selection.video.is_none() {
                                continue;
                            }
                            let VideoEvent::Frame(decoded) = event else {
                                unreachable!("frame disposition carries a frame")
                            };
                            let pts = Duration::try_from(decoded.timestamp)?;
                            if !video_scheduler.lower.accepts_original(pts) {
                                continue;
                            }
                            let _ = video_scheduler.push(
                                pts,
                                decoded,
                                Instant::now(),
                                selection.has_playable_audio(),
                            );
                        }
                        VideoEventDisposition::Discontinuity => {
                            // The decoder has drained, but this subscription can resume.
                            video_scheduler.reset_fallback();
                        }
                        VideoEventDisposition::WaitForCatalog => {
                            if let Some(mut task) = video_task.take() {
                                task.stop().await?;
                            }
                            if let Some(video) = &selection.video {
                                excluded_tracks.insert(video.name.clone(), video_tracks::Exclusion::TrackEnded);
                            }
                            reselect = true;
                        }
                        VideoEventDisposition::TryAlternative => {
                            let VideoEvent::DecoderRejected { error, recoverable } = event else { unreachable!("startup rejection carries an error") };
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
                        VideoEventDisposition::FailOwner => {
                            let VideoEvent::Failed(error) = event else {
                                unreachable!("failure disposition carries an error")
                            };
                            break Err(anyhow::anyhow!(error));
                        }
                    }
                }
            }
        }
    }
    .await;

    watch.stats.clear_decoder();
    let reader_result = if let Some(mut task) = video_task {
        task.stop().await
    } else {
        Ok(())
    };
    audio_task.stop(audio::OwnerTeardownReason::Stop).await;
    drop(audio_engine);
    reader_result.and(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn decoded_frames_are_measured_before_the_ui_accepts_a_texture() {
        use moq_video::encode::{Backend, Config, Options, Producer};
        use moqcast_playback_stats::PlaybackStats;

        let mut broadcast = moq_net::broadcast::Info::new().produce();
        let subscriber = broadcast.consume();
        let catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
        let mut config = Config::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
        config.backend = Backend::Software;
        let mut catalog = catalog;
        // This rendition sorts before the real H.264 track and has no readable stream.
        catalog
            .mutate(
                |entry| {
                    entry.video.renditions.insert(
                        "0-alternate".into(),
                        hang::catalog::VideoConfig::new(
                            "hev1.1.6.L93.B0"
                                .parse::<hang::catalog::VideoCodec>()
                                .unwrap(),
                        ),
                    );
                },
                None,
            )
            .unwrap();
        let mut producer = Producer::new(&broadcast, catalog, Options::new(config))
            .await
            .unwrap();
        let stats = PlaybackStats::default();
        let session = WatchSession::new(3, moqcast_diagnostics::media::WatchSource::Relay, &stats);
        stats.set_sampling(3, true);
        let (cancel, cancelled) = watch::channel(None);
        let (events, mut received) = mpsc::channel(8);
        let output = PlaybackOutput::default();
        let latest = output.frames.subscribe();
        let (_volume, volume) = watch::channel(100);
        let owner = tokio::spawn(async move {
            run(
                &session,
                "source".into(),
                subscriber,
                cancelled,
                events,
                output,
                volume,
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            let mut index = 0;
            let mut started = false;
            loop {
                tokio::select! {
                    event = received.recv() => {
                        if let Event::Started { ack } = event.expect("playback owner stopped early") {
                            ack.send(()).unwrap();
                            started = true;
                        }
                    }
                    _ = tick.tick() => {
                        let pixels = vec![(index % 255) as u8; 160 * 96 * 4];
                        let surface = moq_video::Surface::rgba(
                            &pixels, moq_video::Size::new(160, 96),
                        ).unwrap();
                        let at = moq_net::Timestamp::from_micros(index * 100_000).unwrap();
                        let frame = moq_video::Frame::new(at, surface);
                        producer.write(frame).await.unwrap();
                        index += 1;
                    }
                }
                if started && let Some(frame) = latest.borrow().as_ref() {
                    assert_eq!((frame.width, frame.height), (160, 96));
                    let snapshot = stats.snapshot(3).unwrap();
                    if snapshot.samples.iter().any(|sample| {
                        sample.codec_generation == Some(frame.identity.decoder_generation)
                            && sample.decoded_fps.is_some_and(|rate| rate > 0.0)
                            && sample.video_mbps.is_some_and(|rate| rate > 0.0)
                            && sample.audio_mbps.is_none()
                            && sample.ui_fps == Some(0.0)
                    }) {
                        break;
                    }
                }
            }
        })
        .await
        .expect("independent session sampling observed the SDK output");
        cancel.send_replace(Some(WatchStop::User));
        owner.await.unwrap().unwrap();
        assert!(stats.snapshot(3).is_none());
    }

    #[tokio::test]
    async fn audio_track_updates_retune_the_live_h264_subscription_without_restarting_video() {
        use moq_video::encode::{Backend, Config, Encoder, Publisher};

        async fn expect_budget(video: &mut moq_net::track::Producer, budget: Duration) {
            let subscription = video.subscription_changed().await.unwrap().unwrap();
            assert_eq!(subscription.ranges.len(), 1);
            assert_eq!(
                subscription.ranges[0].start,
                moq_net::track::Start::Live {
                    min: Some(Duration::ZERO),
                    max: Some(budget),
                }
            );
        }

        let mut broadcast = moq_net::broadcast::Info::new().produce();
        let mut catalog =
            moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default()).unwrap();
        let mut config = Config::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
        config.backend = Backend::Software;
        let mut video = broadcast
            .create_track("screen", catalog.track_info(hang::catalog::PRIORITY.video))
            .unwrap();
        let mut publisher = Publisher::new(
            video.clone(),
            catalog.reserve(),
            config.probe().await.unwrap(),
        )
        .unwrap();
        // Keep both audio tracks empty. Latest waits for their live edge before
        // opening an output engine, so this test never needs an audio device.
        let audio_info = catalog.track_info(hang::catalog::PRIORITY.audio);
        let mut first = broadcast.create_track("audio", audio_info.clone()).unwrap();
        let mut second = broadcast.create_track("next", audio_info).unwrap();
        let mut set_audio = |enabled, track: Option<&str>| {
            let mut config =
                hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
            config.enabled = enabled;
            config.track = track.map(str::to_owned);
            catalog
                .mutate(
                    |entry| {
                        entry.audio.renditions.insert("audio".into(), config);
                    },
                    None,
                )
                .unwrap();
        };
        set_audio(false, None);
        let session = WatchSession::new(
            1,
            moqcast_diagnostics::media::WatchSource::Relay,
            &Default::default(),
        );
        let (cancel, cancelled) = watch::channel(None);
        let (events, mut received) = mpsc::channel(16);
        let output = PlaybackOutput::default();
        let latest = output.frames.subscribe();
        let (_volume, muted) = watch::channel(0);
        let playback = run(
            &session,
            "source".into(),
            broadcast.consume(),
            cancelled,
            events,
            output,
            muted,
        );
        let exercise = async {
            expect_budget(&mut video, Duration::from_millis(33)).await;
            let mut encoder = Encoder::new(&config).unwrap();
            let surface =
                moq_video::Surface::rgba(&vec![128; 160 * 96 * 4], config.size()).unwrap();
            encoder
                .encode(&moq_video::Frame::new(
                    moq_net::Timestamp::from_micros(0).unwrap(),
                    surface,
                ))
                .unwrap();
            encoder.flush().unwrap();
            while let Some(encoded) = encoder.receive().unwrap() {
                publisher.publish(&encoded).unwrap();
            }
            loop {
                if let Event::Started { ack } = received.recv().await.expect("playback ended") {
                    ack.send(()).unwrap();
                    break;
                }
            }
            let decoder = latest
                .borrow()
                .as_ref()
                .unwrap()
                .identity
                .decoder_generation;
            assert!(first.subscription().is_none());
            set_audio(true, None);
            assert!(first.subscription_changed().await.unwrap().is_some());
            expect_budget(&mut video, Duration::from_millis(80)).await;
            set_audio(true, Some("next"));
            assert!(second.subscription_changed().await.unwrap().is_some());
            assert!(first.subscription_changed().await.unwrap().is_none());
            set_audio(false, Some("next"));
            assert!(second.subscription_changed().await.unwrap().is_none());
            expect_budget(&mut video, Duration::from_millis(33)).await;
            assert_eq!(
                latest
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .identity
                    .decoder_generation,
                decoder
            );
            cancel.send_replace(Some(WatchStop::User));
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(playback, exercise)
        })
        .await
        .expect("live subscriptions followed audio availability and track references");
        assert_eq!(result.unwrap(), Some(WatchStop::User));
        assert!(video.subscription().is_none());
    }

    #[tokio::test]
    async fn retiring_a_reader_preserves_an_observed_fault_with_a_full_queue() {
        use moq_video::encode::{Backend, Config, Options, Producer};

        let mut broadcast = moq_net::broadcast::Info::new().produce();
        let mut catalog =
            moq_mux::catalog::Producer::new(&mut broadcast, Default::default()).unwrap();
        let mut config = Config::new(160, 96, moq_video::FrameRate::new(10, 1).unwrap());
        config.backend = Backend::Software;
        let mut publish = Options::new(config);
        publish.track = Some("test".into());
        let producer = Producer::new(&broadcast, catalog.clone(), publish)
            .await
            .unwrap();
        let rendition = catalog.snapshot().video.renditions["test"].clone();
        let session = WatchSession::new(
            1,
            moqcast_diagnostics::media::WatchSource::Nearby,
            &Default::default(),
        );
        let mut options = moq_video::decode::Options::new();
        options.decoder.backend = moq_video::decode::Backend::Software;
        let decoder =
            moq_video::decode::Consumer::new(&broadcast.consume(), &rendition, "test", options)
                .await
                .unwrap();
        let (updates, _full) = mpsc::channel(1);
        updates
            .try_send(VideoUpdate {
                generation: 0,
                event: VideoEvent::Ended,
            })
            .unwrap();
        let mut reader = VideoTask::spawn(1, decoder, session.stats.decoder(1), &updates);
        // Drop before finish so the in-flight subscription observes a real SDK fault.
        drop(producer);
        let fault = tokio::time::timeout(
            Duration::from_secs(5),
            reader.failure.wait_for(Option::is_some),
        )
        .await
        .unwrap()
        .unwrap()
        .clone()
        .unwrap();
        catalog.finish().unwrap();
        // The owner can retire this reader on EOF or cancellation without consuming the queue.
        assert_eq!(reader.stop().await.unwrap_err().to_string(), fault);
    }

    fn selection() -> Selection {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264(0x1f));
        Selection::from_catalog(catalog, None)
    }

    fn h264(level: u8) -> hang::catalog::VideoConfig {
        hang::catalog::VideoConfig::new(hang::catalog::H264 {
            in_band: true,
            profile: 0x42,
            constraints: 0xc0,
            level,
        })
    }

    #[test]
    fn identical_catalog_selection_does_not_replace_media() {
        let selection = selection();

        assert_eq!(
            media_changes(&selection, &selection.clone(), true),
            MediaChanges {
                video: false,
                audio: false,
            }
        );
    }

    #[test]
    fn current_supported_video_is_retained_when_another_rendition_appears() {
        let mut initial = hang::catalog::Video::default();
        initial.renditions.insert("screen-b".into(), h264(0x1f));
        let current = VideoSelection::from_catalog(initial, None).expect("initial selection");

        let mut updated = hang::catalog::Video::default();
        updated.renditions.insert("screen-a".into(), h264(0x1e));
        updated
            .renditions
            .insert("screen-b".into(), (*current.config).clone());
        let retained = VideoSelection::from_catalog(updated, Some(&current.name))
            .expect("preferred selection");

        assert_eq!(retained, current);
    }

    #[test]
    fn video_estimates_do_not_change_decoder_identity() {
        let mut current = hang::catalog::Video::default();
        current.renditions.insert("screen".into(), h264(0x1f));
        let selected = VideoSelection::from_catalog(current.clone(), None).expect("selection");

        let config = current.renditions.get_mut("screen").expect("video config");
        config.bitrate = Some(8_000_000);
        config.framerate = Some(60.0);
        config.jitter = Some(std::time::Duration::from_millis(40));
        let updated = VideoSelection::from_catalog(current, Some("screen")).expect("selection");

        assert_eq!(selected, updated);
    }

    #[test]
    fn audio_only_catalog_change_does_not_replace_video() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264(0x1f));
        let current = Selection::from_catalog(catalog.clone(), None);
        catalog.audio.renditions.insert(
            "audio".into(),
            hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2),
        );
        let next = Selection::from_catalog(catalog, Some(&current));

        assert_eq!(
            media_changes(&current, &next, true),
            MediaChanges {
                video: false,
                audio: true,
            }
        );
        assert_eq!(current.video_max_age(), Duration::from_millis(33));
        assert_eq!(next.video_max_age(), Duration::from_millis(80));
    }

    #[test]
    fn disabled_audio_is_absent_unless_another_local_rendition_can_play() {
        let mut catalog = moq_mux::catalog::hang::Catalog::<()>::default();
        catalog.video.renditions.insert("screen".into(), h264(0x1f));
        let opus = hang::catalog::AudioConfig::new(hang::catalog::AudioCodec::Opus, 48_000, 2);
        catalog.audio.renditions.insert("a".into(), opus.clone());
        let first = Selection::from_catalog(catalog.clone(), None);
        catalog.audio.renditions.get_mut("a").unwrap().enabled = false;
        let silent = Selection::from_catalog(catalog.clone(), Some(&first));
        assert_eq!(silent.audio, audio::Selection::NotPublished);
        assert_eq!(silent.video_max_age(), Duration::from_millis(33));
        assert_eq!(
            media_changes(&first, &silent, true),
            MediaChanges {
                video: false,
                audio: true
            }
        );

        catalog.audio.renditions.insert("b".into(), opus);
        let alternative = Selection::from_catalog(catalog.clone(), Some(&first));
        assert_eq!(alternative.audio.name(), Some("b"));
        assert_eq!(alternative.video_max_age(), Duration::from_millis(80));
        assert_eq!(Selection::from_catalog(catalog.clone(), None), alternative);
        catalog.audio.renditions.get_mut("b").unwrap().enabled = false;
        assert_eq!(Selection::from_catalog(catalog, Some(&alternative)), silent);
    }

    #[test]
    fn video_withdrawal_waits_for_a_catalog_replacement() {
        let current = selection();
        let withdrawn = Selection {
            video: None,
            audio: current.audio.clone(),
        };
        let replacement = selection();

        assert!(media_changes(&current, &withdrawn, true).video);
        assert!(media_changes(&withdrawn, &replacement, false).video);
    }

    #[test]
    fn ended_video_reader_keeps_the_catalog_owner_alive() {
        let current = selection();

        assert_eq!(
            video_event_disposition(&VideoEvent::Ended),
            VideoEventDisposition::WaitForCatalog
        );
        assert!(media_changes(&current, &current.clone(), false).video);
    }

    #[test]
    fn stale_video_generation_event_is_ignored() {
        let stale = VideoUpdate {
            generation: 4,
            event: VideoEvent::Ended,
        };
        let current = VideoUpdate {
            generation: 5,
            event: VideoEvent::Ended,
        };

        assert!(accept_video_update(5, stale).is_none());
        assert!(matches!(
            accept_video_update(5, current),
            Some(VideoEvent::Ended)
        ));
    }

    #[test]
    fn video_decoder_generation_isolates_equal_sequences() {
        let mut frames = FrameSequence::new(7);
        let (before, _) = frames.next();
        frames.replace_decoder();
        let (after, _) = frames.next();

        assert_eq!(before.sequence, after.sequence);
        assert_ne!(before, after);
    }

    #[test]
    fn replacement_before_first_frame_starts_only_on_new_frame() {
        let mut frames = FrameSequence::new(7);
        frames.replace_decoder();
        let (_, starts_view) = frames.next();

        assert!(starts_view);
    }

    #[test]
    fn replacement_keeps_the_last_published_frame() {
        let mut frames = FrameSequence::new(7);
        let (published, _) = frames.next();
        let (tx, rx) = watch::channel(Some(published));
        frames.replace_decoder();

        assert_eq!(*rx.borrow(), Some(published));
        drop(tx);
    }

    #[test]
    fn stale_audio_generation_is_ignored() {
        let update = audio::Update {
            generation: 4,
            snapshot: RemoteAudioSnapshot::default(),
        };

        assert!(accept_audio_update(5, update).is_none());
    }
}

#[cfg(test)]
#[path = "../../../shared/test-media/hevc.rs"]
mod hevc_reference;

#[cfg(test)]
#[tokio::test]
#[ignore = "requires a Linux reference environment without an available HEVC backend"]
async fn unavailable_decoder_reports_external_hevc() -> anyhow::Result<()> {
    let source = moq_net::broadcast::Info::new().produce();
    let consumer = source.consume();
    let feed = hevc_reference::feed(source)?;
    let session = WatchSession::new(
        1,
        moqcast_diagnostics::media::WatchSource::Nearby,
        &Default::default(),
    );
    let (events, _inbox) = mpsc::channel(8);
    let output = PlaybackOutput::default();
    let decoded = output.frames.subscribe();
    let (_cancel, stopped) = watch::channel(None);
    let (_volume, volume) = watch::channel(100);
    tokio::time::timeout(Duration::from_secs(12), async {
        tokio::select! {
            error = feed => error,
            result = run(&session, "reference".into(), consumer, stopped, events, output, volume) => {
                let reason = result.expect_err("expected CPU-only HEVC failure").to_string();
                anyhow::ensure!(reason.starts_with("No playable local video rendition (") || reason.to_ascii_lowercase().contains("decoder"), "{reason}");
                anyhow::ensure!(decoded.borrow().is_none());
                eprintln!("external HEVC 160x96: {reason}");
                Ok(())
            }
        }
    }).await?
}
