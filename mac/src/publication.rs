//! ScreenCaptureKit source selection and screen publication ownership.

// The native frame adapter remains an isolated harness. The opt-in path
// uses the common capture owner instead of a second capture driver.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no mapped-frame hook in the capture driver")
)]
mod lower;

#[cfg(feature = "app")]
mod original;

#[path = "../../shared/diagnostics/publication_payload.rs"]
mod payload;
use moqcast_diagnostics::media::PublicationTracks;
use std::future::{Future, pending};
use std::pin::Pin;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Display {
        display_id: u32,
        primary: bool,
        label: String,
    },
    Window {
        window_id: u32,
        label: String,
    },
}

impl Selection {
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Display { label, .. } | Self::Window { label, .. } => label,
        }
    }

    pub(crate) fn kind(&self) -> SourceKind {
        match self {
            Self::Display { .. } => SourceKind::Display,
            Self::Window { .. } => SourceKind::Window,
        }
    }

    pub(crate) fn supports_system_audio(&self) -> bool {
        matches!(self, Self::Display { primary: true, .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceKind {
    Display,
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    message: String,
    source_unavailable: bool,
    pub(crate) encoder: Option<crate::video_format::EncoderFailure>,
}

impl Failure {
    pub(crate) fn pipeline(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            source_unavailable: false,
            encoder: None,
        }
    }

    pub(crate) fn video(video: crate::video_format::ShareVideo, error: moq_video::Error) -> Self {
        use crate::video_format::{EncoderFailure, ResolutionLimit};
        let format = video.format.label();
        let encoder = match error {
            moq_video::Error::EncoderBusy(_) => Some(EncoderFailure::Busy),
            // A software fallback may report its size limit as a generic codec error.
            moq_video::Error::NoEncoder(_) | moq_video::Error::Codec(_)
                if video.limit == ResolutionLimit::Original =>
            {
                Some(EncoderFailure::OriginalSize)
            }
            moq_video::Error::NoEncoder(_) => Some(EncoderFailure::Unavailable),
            _ => None,
        };
        let message = match encoder {
            Some(EncoderFailure::Unavailable) => {
                format!("No {format} encoder could open for this source.")
            }
            Some(EncoderFailure::Busy) => format!("The {format} encoder is temporarily busy."),
            _ => format!("Screen capture or {format} encoding failed: {error}"),
        };
        Self {
            message,
            source_unavailable: false,
            encoder,
        }
    }

    pub(crate) fn source_unavailable() -> Self {
        Self {
            message: "The selected screen is no longer available. Choose it again.".to_owned(),
            source_unavailable: true,
            encoder: None,
        }
    }

    pub(crate) fn into_parts(self) -> (String, bool) {
        (self.message, self.source_unavailable)
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AudioStatus {
    Off,
    Included,
    Unavailable(String),
}

pub(crate) enum Event {
    Announced {
        generation: u64,
        path: String,
        audio: AudioStatus,
    },
    AudioFailed {
        generation: u64,
        message: String,
    },
    Ended {
        generation: u64,
        result: Result<(), Failure>,
    },
}

type Operation = Pin<Box<dyn Future<Output = Result<ActivePublication, Failure>>>>;
type Running = Pin<Box<dyn Future<Output = Result<(), Failure>>>>;
type AudioRunning = Pin<Box<dyn Future<Output = Result<(), String>>>>;

struct ActivePublication {
    path: String,
    audio: AudioStatus,
    source_size: (u32, u32),
    format: crate::video_format::VideoFormat,
    operation: Running,
    stop: tokio::sync::oneshot::Sender<()>,
    audio_events: tokio::sync::mpsc::UnboundedReceiver<String>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Preparing {
        generation: u64,
        operation: Operation,
    },
    Running {
        generation: u64,
        operation: Running,
        stop: tokio::sync::oneshot::Sender<()>,
        audio_events: Option<tokio::sync::mpsc::UnboundedReceiver<String>>,
    },
}

pub(crate) enum Destination {
    Nearby(String),
    Relay(String),
}

impl Destination {
    fn path(self) -> Result<String, Failure> {
        match self {
            Self::Nearby(peer) => canonical_path(&peer),
            Self::Relay(path) => Ok(path),
        }
    }
}

#[derive(Default)]
pub(crate) struct Owner {
    stage: Stage,
    observation: Option<moqcast_diagnostics::media::Session>,
}

impl Owner {
    pub(crate) fn start(
        &mut self,
        generation: u64,
        target: crate::relay::PublishTarget,
        destination: Destination,
        selection: Selection,
        video: crate::video_format::ShareVideo,
        system_audio: bool,
    ) {
        self.stop();
        use moqcast_diagnostics::media::{Session, Source};
        let source = match selection.kind() {
            SourceKind::Display => Source::Display,
            SourceKind::Window => Source::Window,
        };
        let session = Session::publish(generation, source, false);
        if let Some(limit) = video.limit.bounds() {
            session.set_send_limit(limit);
        }
        let span = session.capture_span();
        let tracks = session.publication_tracks();
        self.observation = Some(session);
        self.stage = Stage::Preparing {
            generation,
            operation: Box::pin(async move {
                let publication =
                    prepare(target, destination, selection, video, system_audio).await?;
                publication.start_video(span, tracks).await
            }),
        };
    }

    pub(crate) fn stop(&mut self) {
        self.stage = Stage::Idle;
        if let Some(session) = self.observation.take() {
            session.stopped();
        }
    }

    pub(crate) async fn finish(&mut self) -> Result<(), String> {
        let result = match std::mem::take(&mut self.stage) {
            Stage::Running {
                operation, stop, ..
            } => {
                let _ = stop.send(());
                operation.await.map_err(|error| error.message)
            }
            Stage::Idle | Stage::Preparing { .. } => Ok(()),
        };
        if let Some(session) = self.observation.take() {
            if result.is_ok() {
                session.stopped();
            } else {
                session.finish(true);
            }
        }
        result
    }

    pub(crate) fn connection_lost(&mut self) {
        self.stage = Stage::Idle;
        if let Some(session) = self.observation.take() {
            session.finish(true);
        }
    }

    pub(crate) async fn recv(&mut self) -> Event {
        loop {
            match &mut self.stage {
                Stage::Idle => pending().await,
                Stage::Preparing {
                    generation,
                    operation,
                } => {
                    let generation = *generation;
                    match operation.as_mut().await {
                        Ok(publication) => {
                            if let Some(session) = &self.observation {
                                session.format(
                                    publication.format.label(),
                                    Some(publication.source_size),
                                );
                            }
                            self.stage = Stage::Running {
                                generation,
                                operation: publication.operation,
                                stop: publication.stop,
                                audio_events: Some(publication.audio_events),
                            };
                            return Event::Announced {
                                generation,
                                path: publication.path,
                                audio: publication.audio,
                            };
                        }
                        Err(error) => {
                            if let Some(session) = self.observation.take() {
                                session.finish(true);
                            }
                            self.stage = Stage::Idle;
                            return Event::Ended {
                                generation,
                                result: Err(error),
                            };
                        }
                    }
                }
                Stage::Running {
                    generation,
                    operation,
                    audio_events,
                    ..
                } => {
                    let generation = *generation;
                    if let Some(events) = audio_events.as_mut() {
                        tokio::select! {
                            result = operation.as_mut() => {
                                if let Some(session) = self.observation.take() {session.finish(result.is_err());}
                                self.stage = Stage::Idle;
                                return Event::Ended { generation, result };
                            }
                            message = events.recv() => match message {
                                Some(message) => return Event::AudioFailed { generation, message },
                                None => *audio_events = None,
                            }
                        }
                    } else {
                        let result = operation.as_mut().await;
                        if let Some(session) = self.observation.take() {
                            session.finish(result.is_err());
                        }
                        self.stage = Stage::Idle;
                        return Event::Ended { generation, result };
                    }
                }
            }
        }
    }
}

struct Publication {
    path: String,
    route: moq_net::origin::Route,
    catalog: moq_mux::catalog::Producer,
    source: moq_video::capture::Source,
    source_size: (u32, u32),
    video: crate::video_format::ShareVideo,
    audio: AudioPlan,
    sharing: Option<crate::nearby_quality::link::sharing::Sharing>,
    bandwidth: Option<crate::relay::PublishBandwidth>,
    monitor: Option<moq_tokio::connection::Monitor>,
}

impl Publication {
    fn audio_status(&self) -> AudioStatus {
        match &self.audio {
            AudioPlan::Off => AudioStatus::Off,
            AudioPlan::Capture => AudioStatus::Included,
            AudioPlan::Unavailable(message) => AudioStatus::Unavailable(message.clone()),
        }
    }

    async fn start_video(
        self,
        span: tracing::Span,
        tracks: PublicationTracks,
    ) -> Result<ActivePublication, Failure> {
        use moq_mux::catalog::Stream;
        use tracing::Instrument;
        let mut catalog = self
            .catalog
            .consume()
            .map_err(|error| Failure::pipeline(error.to_string()))?;
        let (tx, audio_events) = tokio::sync::mpsc::unbounded_channel();
        let path = self.path.clone();
        let source_size = self.source_size;
        let format = self.video.format;
        let audio = self.audio_status();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut operation: Running = Box::pin(self.run(tx, stopped, tracks).instrument(span));
        // Only advertise Sharing to the UI once the requested encoder produced a rendition.
        loop {
            tokio::select! {
                biased;
                result = &mut operation => {
                    result?;
                    return Err(Failure::pipeline("Video sharing ended before its track was ready."));
                }
                next = catalog.next() => {
                    let next = next.map_err(|error| Failure::pipeline(error.to_string()))?
                        .ok_or_else(|| Failure::pipeline("The local video catalog closed before sharing started."))?;
                    if !next.value.video.renditions.is_empty() { break; }
                }
            }
        }
        Ok(ActivePublication {
            path,
            source_size,
            format,
            audio,
            operation,
            stop,
            audio_events,
        })
    }

    async fn run(
        mut self,
        audio_events: tokio::sync::mpsc::UnboundedSender<String>,
        stopped: tokio::sync::oneshot::Receiver<()>,
        tracks: PublicationTracks,
    ) -> Result<(), Failure> {
        let sharing = self
            .sharing
            .take()
            .filter(|_| {
                self.monitor.is_none()
                    && crate::nearby_sender::eligible(self.video, self.bandwidth.is_none())
            })
            .map(|sharing| (self.route.clone(), sharing));
        let (video_bandwidth, audio_bandwidth, bridge) = match self.bandwidth.take() {
            Some(bandwidth) => {
                let (video, audio, bridge) = bandwidth.into_parts();
                (Some(video), Some(audio), bridge)
            }
            None => (None, None, None),
        };
        let mut options = screen_options(&self.source, self.source_size, self.video);
        if let Some(video_bandwidth) = video_bandwidth {
            options.bandwidth = video_bandwidth.allocator;
            options.track_observer = video_bandwidth
                .track_observer
                .map(moq_video::encode::TrackObserver::new);
        }

        let video_broadcast = self.route.broadcast().clone();
        let video_catalog = self.catalog.clone();
        let monitor = self.monitor.clone();
        let video_config = self.video;
        let format = video_config.format;
        let video: Running = Box::pin(async move {
            tracing::info!(
                codec = format.label(),
                capture_width = options.capture.width,
                capture_height = options.capture.height,
                max_width = options.max_size.map(|size| size.width),
                max_height = options.max_size.map(|size| size.height),
                "screen publication requested"
            );
            if let Some((route, sharing)) = sharing {
                let mut primary = tracks.video;
                payload::bind_video(&mut primary, &video_catalog);
                return crate::nearby_sender::run_until(
                    &route,
                    &video_catalog,
                    options,
                    sharing,
                    stopped,
                )
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "Nearby screen publication ended");
                    Failure::pipeline("Nearby screen publication ended.")
                });
            }
            let encode = async {
                let (publication, driver) = moq_video::encode::publish_capture(
                    video_broadcast,
                    video_catalog.clone(),
                    options,
                )?;
                let capture = driver.run_until(async {
                    let _ = stopped.await;
                });
                payload::video(
                    tracks.video,
                    tracks.health,
                    &video_catalog,
                    publication,
                    monitor,
                    capture,
                )
                .await
            };
            encode.await.map_err(|error| {
                tracing::warn!(%error, "screen publication ended");
                Failure::video(video_config, error)
            })
        });

        let audio = match self.audio {
            AudioPlan::Capture => {
                let mut capture = moq_audio::capture::Config::default();
                capture.source = moq_audio::capture::Source::System;
                capture.sample_rate = Some(48_000);
                capture.channels = Some(2);

                let audio_broadcast = self.route.broadcast().clone();
                let audio_catalog = self.catalog.clone();
                Some(Box::pin(async move {
                    tracing::info!(codec = "Opus", "system audio publication requested");
                    let audio = async {
                        let input = moq_audio::capture::Producer::open(capture).await?;
                        match select_audio_driver(audio_bandwidth) {
                            AudioDriverPlan::SdkCapture { bandwidth } => {
                                let mut options = moq_audio::encode::Capture::new(input.consume());
                                // The SDK capture driver reserves the actual Opus rate once it opens.
                                if let Some(bandwidth) = bandwidth {
                                    options.encode.bandwidth = bandwidth;
                                }
                                options.encode.config.codec = moq_audio::encode::Codec::Opus;
                                options.encode.config.sample_rate = 48_000;
                                options.encode.config.layout = moq_audio::Layout::Stereo;
                                let (publication, driver) = moq_audio::encode::publish_capture(
                                    audio_broadcast,
                                    audio_catalog.clone(),
                                    options,
                                )?;
                                tokio::select! {
                                    result = input.run() => result,
                                    result = payload::audio(
                                        tracks.audio,
                                        &audio_catalog,
                                        publication,
                                        driver.run(),
                                    ) => result,
                                }
                            }
                            AudioDriverPlan::NearbyAdaptive(registrar) => {
                                let reader = input.consume();
                                tokio::select! {
                                    result = input.run() => result,
                                    result = drive_nearby_audio(
                                        reader,
                                        &audio_broadcast,
                                        &audio_catalog,
                                        registrar,
                                        tracks.audio,
                                    ) => result,
                                }
                            }
                        }
                    };
                    audio.await.map_err(|error| {
                        tracing::warn!(%error, "system audio publication ended");
                        "System audio is unavailable. Video sharing continues.".to_owned()
                    })
                }) as AudioRunning)
            }
            AudioPlan::Off | AudioPlan::Unavailable(_) => None,
        };

        let tracks = run_tracks(video, audio, audio_events);
        tokio::pin!(tracks);
        crate::relay::drive_bridge(bridge, tracks).await?;
        self.catalog
            .finish()
            .map_err(|error| Failure::pipeline(error.to_string()))
    }
}

fn screen_options(
    source: &moq_video::capture::Source,
    source_size: (u32, u32),
    video: crate::video_format::ShareVideo,
) -> moq_video::encode::Capture {
    let mut capture = moq_video::capture::Config::default();
    capture.source = source.clone();
    capture.framerate = Some(moq_video::FrameRate::new(30, 1).expect("valid frame rate"));
    capture.cursor = moq_video::capture::Cursor::Drawn;
    if video.limit == crate::video_format::ResolutionLimit::Original {
        // Without explicit dimensions the macOS backend captures points.
        capture.width = Some(source_size.0);
        capture.height = Some(source_size.1);
    }

    let mut options = moq_video::encode::Capture::default();
    options.capture = capture;
    options.on_demand = true;
    options.max_size = video.limit.bounds().map(Into::into);
    options.codec = match video.format {
        crate::video_format::VideoFormat::H264 => moq_video::encode::Codec::H264,
        crate::video_format::VideoFormat::H265 => moq_video::encode::Codec::H265,
        #[cfg(feature = "software-codecs")]
        crate::video_format::VideoFormat::Av1 => moq_video::encode::Codec::Av1,
        #[cfg(feature = "software-codecs")]
        crate::video_format::VideoFormat::Vp8 => moq_video::encode::Codec::Vp8,
        #[cfg(feature = "software-codecs")]
        crate::video_format::VideoFormat::Vp9 => moq_video::encode::Codec::Vp9,
    };
    options.backend = moq_video::encode::Backend::Auto;
    options
}

enum AudioDriverPlan {
    SdkCapture {
        bandwidth: Option<moq_net::bandwidth::Allocator>,
    },
    NearbyAdaptive(crate::relay::NearbyAudioRegistrar),
}

fn select_audio_driver(audio_bandwidth: Option<crate::relay::AudioBandwidth>) -> AudioDriverPlan {
    match audio_bandwidth {
        Some(crate::relay::AudioBandwidth::Nearby(registrar)) => {
            AudioDriverPlan::NearbyAdaptive(registrar)
        }
        Some(crate::relay::AudioBandwidth::Relay(allocator)) => AudioDriverPlan::SdkCapture {
            bandwidth: Some(allocator),
        },
        None => AudioDriverPlan::SdkCapture { bandwidth: None },
    }
}

struct CapturedAudioChunk {
    gap: bool,
    captured: moq_net::clock::Instant,
    data: Vec<f32>,
}

trait AudioSampleSource {
    fn input(&self) -> moq_audio::encode::Input;
    fn read(
        &mut self,
    ) -> impl std::future::Future<Output = Result<CapturedAudioChunk, moq_audio::Error>> + Send;
}

impl AudioSampleSource for moq_audio::capture::Consumer {
    fn input(&self) -> moq_audio::encode::Input {
        self.input().clone()
    }

    async fn read(&mut self) -> Result<CapturedAudioChunk, moq_audio::Error> {
        let samples = moq_audio::capture::Consumer::read(self).await?;
        Ok(CapturedAudioChunk {
            gap: samples.gap,
            captured: samples.captured,
            data: samples.data.as_ref().to_vec(),
        })
    }
}

trait AudioPayloadSink: Send {
    fn bind(&mut self, catalog: &moq_mux::catalog::Producer);
    fn idle(&mut self);
}

impl AudioPayloadSink for moqcast_diagnostics::media::PayloadTrack {
    fn bind(&mut self, catalog: &moq_mux::catalog::Producer) {
        payload::bind_audio(self, catalog);
    }

    fn idle(&mut self) {
        moqcast_diagnostics::media::PayloadTrack::idle(self);
    }
}

/// Drive macOS system audio for opted-in Nearby adaptive H.264 shares while keeping
/// encoding and payload diagnostics strictly on-demand (zero Opus encoding without listeners).
async fn drive_nearby_audio<S: AudioSampleSource, P: AudioPayloadSink>(
    mut reader: S,
    audio_broadcast: &moq_net::broadcast::Producer,
    audio_catalog: &moq_mux::catalog::Producer,
    registrar: crate::relay::NearbyAudioRegistrar,
    mut audio_track: P,
) -> Result<(), moq_audio::Error> {
    let clock = audio_catalog.clock();
    let mut options = moq_audio::encode::Options::default();
    options.config.codec = moq_audio::encode::Codec::Opus;
    options.config.sample_rate = 48_000;
    options.config.layout = moq_audio::Layout::Stereo;
    options.clock = Some(moq_audio::encode::Clock::Host);
    let mut producer = moq_audio::encode::Producer::new(
        audio_broadcast,
        audio_catalog.clone(),
        reader.input(),
        &options,
    )?;
    let _audio_budget = crate::relay::AudioBandwidth::Nearby(registrar)
        .reserve(producer.demand(), producer.bitrate());
    let mut demand = producer.demand();
    let mut live = false;
    audio_track.idle();

    let result = loop {
        tokio::select! {
            biased;
            changed = demand.wanted_changed() => match changed {
                Ok(true) => {
                    if !live {
                        live = true;
                        producer.reanchor();
                        audio_track.bind(audio_catalog);
                    }
                }
                Ok(false) => {
                    if live {
                        live = false;
                        audio_track.idle();
                        if let Err(error) = producer.discontinuity() {
                            break Err(error);
                        }
                    }
                }
                Err(_) => break Ok(()),
            },
            samples = reader.read() => {
                let samples = match samples {
                    Ok(samples) => samples,
                    Err(error) => break Err(error),
                };
                if !live {
                    continue;
                }
                if samples.gap {
                    producer.reanchor();
                }
                if samples.data.is_empty() {
                    continue;
                }
                let timestamp = audio_timestamp(&clock, samples.captured);
                let mut bytes = Vec::with_capacity(std::mem::size_of_val(samples.data.as_slice()));
                for sample in &samples.data {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
                if let Err(error) = producer.write(&moq_audio::Frame::new(timestamp, bytes.into())) {
                    break Err(error);
                }
            }
        }
    };
    audio_track.idle();
    result
}

fn audio_timestamp(
    clock: &moq_mux::Clock,
    captured: moq_net::clock::Instant,
) -> moq_net::Timestamp {
    match clock.capture(captured) {
        Ok(timestamp) => timestamp,
        Err(_) => {
            let now = clock.now();
            let ago = moq_net::clock::Instant::now()
                .saturating_duration_since(captured)
                .as_micros();
            if ago > now.as_micros().expect("broadcast clock is scaled") {
                moq_net::Timestamp::ZERO
            } else {
                now
            }
        }
    }
}

enum AudioPlan {
    Off,
    Capture,
    Unavailable(String),
}

async fn run_tracks(
    mut video: Running,
    audio: Option<AudioRunning>,
    audio_events: tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<(), Failure> {
    let Some(mut audio) = audio else {
        return video.await;
    };
    tokio::select! {
        result = &mut video => result,
        result = &mut audio => {
            let message = match result {
                Ok(()) => "System audio stopped. Video sharing continues.".to_owned(),
                Err(message) => message,
            };
            let _ = audio_events.send(message);
            video.await
        }
    }
}

impl Drop for Publication {
    fn drop(&mut self) {
        self.route.withdraw();
        self.route.broadcast().close();
    }
}

async fn prepare(
    target: crate::relay::PublishTarget,
    destination: Destination,
    selection: Selection,
    video: crate::video_format::ShareVideo,
    system_audio: bool,
) -> Result<Publication, Failure> {
    let source_kind = selection.kind();
    let supports_system_audio = selection.supports_system_audio();
    #[cfg(feature = "app")]
    let (source, source_size) = match video.limit {
        crate::video_format::ResolutionLimit::Original => original::resolve(selection).await?,
        _ => resolve(selection).await?,
    };
    #[cfg(not(feature = "app"))]
    let (source, source_size) = resolve(selection).await?;
    let audio = audio_plan(system_audio, supports_system_audio, &source);
    let path = destination.path()?;
    let route = target
        .origin
        .route(path.as_str(), moq_net::origin::RouteOptions::hidden())
        .map_err(|error| {
            tracing::warn!(%error, "could not create screen broadcast");
            Failure::pipeline("Screen sharing could not create its local broadcast.")
        })?;
    let mut broadcast = route.broadcast().clone();
    let clock = moq_mux::Clock::new();
    let catalog = moq_mux::catalog::Producer::new(
        &mut broadcast,
        moq_mux::catalog::Config::default().with_clock(clock),
    )
    .map_err(|error| {
        tracing::warn!(%error, "could not create screen catalog");
        Failure::pipeline("Screen sharing could not create its media catalog.")
    })?;
    route.announce().map_err(|error| {
        tracing::warn!(%error, "could not announce screen broadcast");
        Failure::pipeline("Screen sharing could not announce its local broadcast.")
    })?;
    tracing::info!(?source_kind, "screen source prepared");
    Ok(Publication {
        path,
        route,
        catalog,
        source,
        source_size,
        video,
        audio,
        bandwidth: target.video_bandwidth(video.format),
        monitor: target.monitor(),
        sharing: target.sharing,
    })
}

fn audio_plan(
    requested: bool,
    supported_selection: bool,
    source: &moq_video::capture::Source,
) -> AudioPlan {
    if !requested {
        AudioPlan::Off
    } else if supported_selection
        && matches!(source, moq_video::capture::Source::Display(display) if display.id.as_deref() == Some("0"))
    {
        AudioPlan::Capture
    } else {
        AudioPlan::Unavailable(
            "System audio is available only when sharing the main display.".to_owned(),
        )
    }
}

async fn resolve(
    selection: Selection,
) -> Result<(moq_video::capture::Source, (u32, u32)), Failure> {
    match selection {
        Selection::Display { display_id, .. } => {
            let displays = moq_video::capture::displays().await.map_err(|error| {
                tracing::warn!(%error, "could not enumerate displays");
                Failure::source_unavailable()
            })?;
            let index = display_index(display_id, displays.iter().map(|d| d.name.as_str()))
                .ok_or_else(Failure::source_unavailable)?;
            let display = &displays[index];
            Ok((display.source(), (display.width, display.height)))
        }
        Selection::Window { window_id, .. } => {
            let windows = moq_video::capture::windows().await.map_err(|error| {
                tracing::warn!(%error, "could not enumerate windows");
                Failure::source_unavailable()
            })?;
            windows
                .into_iter()
                .find(|window| window.id == window_id.to_string())
                .map(|window| (window.source(), (window.width, window.height)))
                .ok_or_else(Failure::source_unavailable)
        }
    }
}

fn display_index<'a>(display_id: u32, mut names: impl Iterator<Item = &'a str>) -> Option<usize> {
    let expected = format!("Display {display_id}");
    names.position(|name| name == expected)
}

fn canonical_path(local_peer_id: &str) -> Result<String, Failure> {
    let path = crate::contract::screen_path(local_peer_id);
    (crate::contract::screen_peer_id(&path) == Some(local_peer_id))
        .then_some(path)
        .ok_or_else(|| Failure::pipeline("Screen sharing could not create a canonical local path."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "app")]
    #[tokio::test]
    #[ignore = "requires a designated macOS test window and Screen Recording access"]
    async fn native_window_publication_observes_open_encoder() -> anyhow::Result<()> {
        use moq_mux::catalog::Stream;
        use moqcast_diagnostics::{Config, ExportRequest, Paths, Platform};
        use std::time::Duration;

        // Only accept the explicitly designated synthetic window. Never fall back to the display.
        let window_id = std::env::var("MOQCAST_TEST_WINDOW_ID")?.parse()?;
        let directory = std::path::PathBuf::from(
            std::env::var_os("MOQCAST_TEST_EXPORT_DIR").expect("test export directory"),
        );
        // Keep this test's logs and exports outside the user's application log directory.
        let state_root = std::path::PathBuf::from(
            std::env::var_os("XDG_STATE_HOME").expect("isolated test log directory"),
        );
        anyhow::ensure!(state_root.is_absolute() && state_root.starts_with(&directory));
        let diagnostics = moqcast_diagnostics::init(
            Config::new(
                Paths::for_platform(Platform::Linux)?,
                crate::build_info::diagnostics(),
            )
            .with_minimal_export_metadata()
            .with_private_location_redaction()
            .with_stderr(false),
        );
        let (origin, driver) = moq_net::origin::Producer::new(Default::default());
        let _driver = tokio::spawn(moq_net::clock::run(driver));
        let consumer = origin.consume();
        let mut owner = Owner::default();
        owner.start(
            1,
            crate::relay::PublishTarget::nearby(origin, crate::relay::NearbyPeers::empty()),
            Destination::Nearby("native-fixture".into()),
            Selection::Window {
                window_id,
                label: "designated test window".into(),
            },
            crate::video_format::ShareVideo::default(),
            false,
        );
        let exchange = async {
            let path = match owner.recv().await {
                Event::Announced { path, .. } => path,
                Event::Ended { result: Err(e), .. } => anyhow::bail!("{}", e.message()),
                _ => anyhow::bail!("test window did not announce"),
            };
            let receive = async {
                let mut routes = consumer.routes();
                let event = routes
                    .next()
                    .await
                    .ok_or_else(|| anyhow::anyhow!("publication ended"))?;
                anyhow::ensure!(event.announce.prefix.as_str() == path);
                let broadcast = consumer
                    .request(path.as_str(), event.announce.route.identity().clone())
                    .await?;
                let mut catalog = moq_mux::catalog::Consumer::<()>::new(
                    &broadcast,
                    moq_mux::catalog::CatalogFormat::Hang,
                )
                .await?;
                loop {
                    let entry = catalog
                        .next()
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("catalog ended"))?;
                    if let Some((name, config)) = entry.value.video.renditions.into_iter().next() {
                        let mut decoder = moq_video::decode::Consumer::new(
                            &broadcast,
                            &config,
                            name,
                            Default::default(),
                        )
                        .await?;
                        let frame = loop {
                            match decoder.read().await? {
                                Some(moq_video::decode::Read::Frame(frame)) => break frame,
                                Some(moq_video::decode::Read::End { .. }) | None => {
                                    anyhow::bail!("video ended")
                                }
                                Some(_) => continue,
                            }
                        };
                        let record = moqcast_diagnostics::media::publication()
                            .expect("active local publisher");
                        anyhow::ensure!(record.backend.is_some(), "no scoped encoder observation");
                        println!(
                            "publisher={:?} execution={:?} decoded={}x{} receiver={}",
                            record.backend,
                            record.execution(),
                            frame.size().width,
                            frame.size().height,
                            decoder.name()
                        );
                        diagnostics
                            .handle()
                            .export(ExportRequest::new(directory.join("running.zip")))?;
                        return Ok::<_, anyhow::Error>(());
                    }
                }
            };
            tokio::select! {
                result = receive => result,
                event = owner.recv() => match event {
                    Event::Ended {result:Err(e),..}=>Err(anyhow::anyhow!("{}",e.message())),
                    _ => Err(anyhow::anyhow!("publisher ended prematurely")),
                },
            }
        };
        tokio::time::timeout(Duration::from_secs(25), exchange).await??;
        owner.stop();
        diagnostics
            .handle()
            .export(ExportRequest::new(directory.join("stopped.zip")))?;
        Ok(())
    }

    #[test]
    fn original_size_retry_excludes_capture_errors_and_capped_shares() {
        use crate::video_format::{EncoderFailure, ResolutionLimit, ShareVideo};
        use moq_video::Error;

        for error in [
            Error::PermissionDenied("permission".into()),
            Error::SourceUnavailable("window closed".into()),
        ] {
            assert_eq!(Failure::video(ShareVideo::default(), error).encoder, None);
        }
        for limit in [ResolutionLimit::P1080, ResolutionLimit::P720] {
            let video = ShareVideo {
                limit,
                ..Default::default()
            };
            assert_eq!(
                Failure::video(video, Error::Codec("frame".into())).encoder,
                None
            );
            assert_eq!(
                Failure::video(video, Error::NoEncoder("encoder".into())).encoder,
                Some(EncoderFailure::Unavailable)
            );
        }
    }

    #[test]
    fn single_track_capture_uses_source_pixels_only_at_original_size() {
        use crate::video_format::{ResolutionLimit, ShareVideo};
        use moq_video::capture::{DisplaySelection, Source};
        use moq_video::{FrameRate, Size};

        for source in [
            Source::Window("17".into()),
            Source::Display(DisplaySelection::new("0")),
        ] {
            for (limit, expected) in [
                (ResolutionLimit::Original, None),
                (ResolutionLimit::P1080, Some(Size::new(1920, 1080))),
                (ResolutionLimit::P720, Some(Size::new(1280, 720))),
            ] {
                let video = ShareVideo {
                    limit,
                    ..Default::default()
                };
                let options = screen_options(&source, (2560, 1600), video);
                assert_eq!(options.capture.source, source);
                assert_eq!(
                    options.capture.framerate,
                    Some(FrameRate::new(30, 1).unwrap())
                );
                assert!(options.on_demand && options.renditions.is_empty());
                assert_eq!(options.max_size, expected);
                let original = limit == ResolutionLimit::Original;
                assert_eq!(options.capture.width, original.then_some(2560));
                assert_eq!(options.capture.height, original.then_some(1600));
                assert_eq!(
                    crate::nearby_sender::eligible(video, true),
                    limit == ResolutionLimit::P1080
                );
            }
        }
    }

    #[test]
    fn local_publication_path_is_canonical() {
        assert_eq!(
            canonical_path("local-peer").expect("canonical path"),
            "moqcast.screen/local-peer"
        );
        assert!(canonical_path("not/a/segment").is_err());
    }

    #[test]
    fn picker_display_id_resolves_to_the_current_capture_index() {
        let displays = ["Display 42", "Display 84"];
        assert_eq!(display_index(84, displays.into_iter()), Some(1));
        assert_eq!(display_index(7, displays.into_iter()), None);
        assert_eq!(display_index(84, displays.into_iter().rev()), Some(0));
    }

    #[test]
    fn only_the_primary_display_supports_system_audio() {
        let primary = Selection::Display {
            display_id: 42,
            primary: true,
            label: "Display 42".to_owned(),
        };
        let secondary = Selection::Display {
            display_id: 84,
            primary: false,
            label: "Display 84".to_owned(),
        };
        let window = Selection::Window {
            window_id: 7,
            label: "Window".to_owned(),
        };

        assert!(primary.supports_system_audio());
        assert!(!secondary.supports_system_audio());
        assert!(!window.supports_system_audio());
    }

    #[test]
    fn system_audio_capture_requires_the_first_resolved_display() {
        assert!(matches!(
            audio_plan(
                true,
                true,
                &moq_video::capture::Source::Display(moq_video::capture::DisplaySelection::new(
                    "0"
                )),
            ),
            AudioPlan::Capture
        ));
        assert!(matches!(
            audio_plan(
                true,
                true,
                &moq_video::capture::Source::Display(moq_video::capture::DisplaySelection::new(
                    "1"
                )),
            ),
            AudioPlan::Unavailable(_)
        ));
        assert!(matches!(
            audio_plan(
                true,
                false,
                &moq_video::capture::Source::Display(moq_video::capture::DisplaySelection::new(
                    "0"
                )),
            ),
            AudioPlan::Unavailable(_)
        ));
    }

    #[tokio::test]
    async fn audio_failure_does_not_end_video_publication() {
        let (video_tx, video_rx) = tokio::sync::oneshot::channel();
        let (audio_events_tx, mut audio_events) = tokio::sync::mpsc::unbounded_channel();
        let video: Running =
            Box::pin(async move { video_rx.await.expect("video completion signal") });
        let audio: AudioRunning = Box::pin(async { Err("audio unavailable".to_owned()) });
        let operation = run_tracks(video, Some(audio), audio_events_tx);
        tokio::pin!(operation);

        let message = tokio::select! {
            result = &mut operation => panic!("video ended after audio failure: {result:?}"),
            message = audio_events.recv() => message,
        };
        assert_eq!(message.as_deref(), Some("audio unavailable"));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut operation)
                .await
                .is_err(),
            "audio failure must not end video publication"
        );

        video_tx.send(Ok(())).expect("finish video");
        assert!(operation.await.is_ok());
    }

    // The diagnostics subscriber and media history belong to the whole process.
    #[test]
    fn publication_observations_follow_real_output() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "publication::tests::observe_synthetic_publication",
                "--ignored",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[cfg(feature = "app")]
    fn render_sharing_info(ctx: &eframe::egui::Context, width: u32, developer: bool) {
        use eframe::egui;
        let input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            crate::app::sharing_information(ui, false, false, developer)
        });
        output.textures_delta.clear();
        for label in ["Video payload bitrate", "Audio payload bitrate"] {
            let visible = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)
            });
            assert_eq!(visible, developer, "{label}");
        }
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Original")
        }));
        let size = format!("{width} × 96");
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == size)
            }),
            "missing sent size {size}"
        );
    }

    #[tokio::test]
    #[ignore = "runs in a separate process from publication_observations_follow_real_output"]
    async fn observe_synthetic_publication() -> anyhow::Result<()> {
        use moqcast_diagnostics::{BuildInfo, Config, media};
        use tracing::Instrument;
        let _diagnostics = moqcast_diagnostics::init(
            Config::without_file(BuildInfo::new("test"), "in-memory check").with_stderr(false),
        );
        let session = media::Session::publish(9, media::Source::Window, false);
        let mut tracks = session.publication_tracks();
        let retained = media::publication().unwrap();
        let mut broadcast = moq_net::broadcast::Info::new().produce();
        let catalog = moq_mux::catalog::Producer::new(&mut broadcast, Default::default())?;
        #[cfg(feature = "app")]
        let ctx = {
            use eframe::egui;
            let ctx = egui::Context::default();
            egui::collapsing_header::CollapsingState::load_with_default_open(
                &ctx,
                egui::Id::new("publication-information"),
                true,
            )
            .store(&ctx);
            ctx
        };
        for width in [160, 320] {
            let mut config =
                moq_video::encode::Config::new(width, 96, moq_video::FrameRate::new(30, 1)?);
            config.backend = moq_video::encode::Backend::Software;
            let mut options = moq_video::encode::Options::new(config);
            options.track = Some(format!("video-{width}"));
            let mut video = moq_video::encode::Producer::new(&broadcast, catalog.clone(), options)
                .instrument(session.capture_span())
                .await?;
            // Producer::write drops unwatched frames. Keep a real subscriber through finish.
            let _viewer = broadcast
                .consume()
                .track(&format!("video-{width}"))
                .unwrap()
                .subscribe(None)
                .await?;
            let before = media::publication().unwrap();
            assert_eq!(
                before.published_size,
                if width == 160 { None } else { Some((160, 96)) }
            );
            #[cfg(feature = "app")]
            if width == 320 {
                for _ in 0..3 {
                    render_sharing_info(&ctx, 160, false);
                }
                assert!(!ctx.has_requested_repaint());
            }
            let size = moq_video::Size::new(width, 96);
            let pixels = [0x77_u8, 0, 0, 255].repeat(size.pixels() as usize);
            video
                .write(moq_video::Frame::new(
                    moq_net::Timestamp::from_micros(0)?,
                    moq_video::Surface::rgba(&pixels, size)?,
                ))
                .instrument(session.capture_span())
                .await?;
            let record = media::publication().unwrap();
            assert_eq!(record.published_codec, Some("H.264"));
            assert_eq!(record.published_size, Some((width, 96)));
            assert_eq!(record.backend, Some("openh264"));
            assert_eq!(record.execution(), Some("software"));
            #[cfg(feature = "app")]
            if width == 320 {
                assert!(
                    ctx.has_requested_repaint(),
                    "new output did not wake the sharing panel"
                );
                render_sharing_info(&ctx, 320, true);
            }
            if width == 160 {
                payload::bind_video(&mut tracks.video, &catalog);
                let mut audio = moq_audio::encode::Producer::new(
                    &broadcast,
                    catalog.clone(),
                    Default::default(),
                    &Default::default(),
                )?;
                payload::bind_audio(&mut tracks.audio, &catalog);
                let mut silence = moq_audio::Frame::new(
                    moq_net::Timestamp::from_micros(0)?,
                    vec![0; 1920 * 2 * 4].into(),
                );
                audio.write(&silence)?;
                assert_eq!(retained.payload_mbps(), (None, None));
                silence.timestamp = moq_net::Timestamp::from_micros(40_000)?;
                audio.write(&silence)?;
                video
                    .write(moq_video::Frame::new(
                        silence.timestamp,
                        moq_video::Surface::rgba(&pixels, size)?,
                    ))
                    .await?;
                tokio::time::sleep(std::time::Duration::from_millis(1010)).await;
                let (v, a) = retained.payload_mbps();
                eprintln!("Developer payload readings in Mbps: {v:?} / {a:?}");
                assert!(v.is_some_and(|r| r > 0.0) && a.is_some_and(|r| r > 0.0));
                drop(audio.finish()?);
                tracks.audio.idle();
                assert_eq!(retained.payload_mbps(), (v, None));
                tracks.video.idle();
            } else {
                payload::bind_video(&mut tracks.video, &catalog);
                assert_eq!(retained.payload_mbps(), (None, None));
            }
            drop(video.finish().await?);
        }
        let consumer = broadcast.consume();
        drop(tracks);
        drop(catalog);
        drop(broadcast);
        tokio::time::timeout(std::time::Duration::from_secs(1), consumer.closed()).await?;
        assert_eq!(retained.payload_mbps(), (None, None));
        session.stopped();
        assert!(media::publication().is_none());
        let _new = media::Session::publish(10, media::Source::Window, false);
        assert!(media::publication().unwrap().awaiting_backend());
        assert_eq!(media::publication().unwrap().published_size, None);
        Ok(())
    }

    struct ChannelAudioSource {
        input: moq_audio::encode::Input,
        rx: tokio::sync::mpsc::UnboundedReceiver<CapturedAudioChunk>,
    }

    impl AudioSampleSource for ChannelAudioSource {
        fn input(&self) -> moq_audio::encode::Input {
            self.input.clone()
        }

        async fn read(&mut self) -> Result<CapturedAudioChunk, moq_audio::Error> {
            self.rx
                .recv()
                .await
                .ok_or_else(|| moq_audio::Error::Device("test audio source ended".into()))
        }
    }

    #[test]
    fn audio_driver_selection_keeps_sdk_capture_for_default_and_relay() {
        assert!(matches!(
            select_audio_driver(None),
            AudioDriverPlan::SdkCapture { bandwidth: None }
        ));
        let relay_alloc = moq_net::bandwidth::Allocator::unlimited();
        assert!(matches!(
            select_audio_driver(Some(crate::relay::AudioBandwidth::Relay(relay_alloc))),
            AudioDriverPlan::SdkCapture { bandwidth: Some(_) }
        ));
        let (_, audio_bw, _) =
            crate::relay::PublishBandwidth::nearby_for_test(crate::relay::NearbyPeers::empty())
                .into_parts();
        assert!(matches!(
            select_audio_driver(Some(audio_bw)),
            AudioDriverPlan::NearbyAdaptive(_)
        ));
    }

    #[derive(Clone, Default)]
    struct RecordingPayloadSink {
        transitions: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    }

    impl AudioPayloadSink for RecordingPayloadSink {
        fn bind(&mut self, _catalog: &moq_mux::catalog::Producer) {
            self.transitions.lock().unwrap().push(true);
        }

        fn idle(&mut self) {
            self.transitions.lock().unwrap().push(false);
        }
    }

    #[tokio::test]
    async fn nearby_audio_encodes_and_binds_payload_only_while_subscribed() -> anyhow::Result<()> {
        use std::time::Duration;

        let payload_sink = RecordingPayloadSink::default();
        let transitions = payload_sink.transitions.clone();
        let mut broadcast = moq_net::broadcast::Info::new().produce();
        let consumer = broadcast.consume();
        let clock = moq_mux::Clock::new();
        let catalog = moq_mux::catalog::Producer::new(
            &mut broadcast,
            moq_mux::catalog::Config::default().with_clock(clock),
        )?;
        let (_, audio_bw, _bridge) =
            crate::relay::PublishBandwidth::nearby_for_test(crate::relay::NearbyPeers::empty())
                .into_parts();
        let crate::relay::AudioBandwidth::Nearby(registrar) = audio_bw else {
            panic!("expected nearby audio bandwidth");
        };

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut input = moq_audio::encode::Input::default();
        input.sample_rate = 48_000;
        input.layout = moq_audio::Layout::Stereo;
        input.format = moq_audio::Format::F32;
        let source = ChannelAudioSource { input, rx };
        let audio_task = tokio::spawn({
            let broadcast = broadcast.clone();
            let catalog = catalog.clone();
            async move {
                drive_nearby_audio(source, &broadcast, &catalog, registrar, payload_sink).await
            }
        });

        let send_chunks = |count: usize, base: moq_net::clock::Instant| {
            for i in 0..count {
                tx.send(CapturedAudioChunk {
                    gap: false,
                    captured: base.saturating_add(Duration::from_millis(20 * i as u64)),
                    data: vec![0.05_f32; 960 * 2],
                })
                .unwrap();
            }
        };

        let track_key = loop {
            if let Some(key) = catalog.snapshot().audio.renditions.keys().next().cloned() {
                break key;
            }
            tokio::task::yield_now().await;
        };

        // Phase 1: no listener, samples flowing -> zero Opus packets encoded, payload stays idle.
        let t0 = moq_net::clock::Instant::now();
        send_chunks(6, t0);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let idle_sent = catalog.sent(&track_key).unwrap();
        assert_eq!(idle_sent.frames, 0, "unsubscribed audio must not encode");
        assert_eq!(idle_sent.bytes, 0);
        assert_eq!(*transitions.lock().unwrap(), vec![false]);

        // Phase 2: first subscription -> encoding starts, packets flow, payload binds live.
        let sub1 = consumer.track(&track_key).unwrap().subscribe(None).await?;
        let t1 = t0.saturating_add(Duration::from_millis(200));
        send_chunks(6, t1);
        let after_sub1 = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let sent = catalog.sent(&track_key).unwrap();
                if sent.frames > 0 {
                    break sent;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert!(after_sub1.bytes > 0);
        assert_eq!(*transitions.lock().unwrap(), vec![false, true]);

        // Phase 3: last listener unsubscribes while samples keep flowing -> encoding stops, payload idles.
        drop(sub1);
        tokio::time::sleep(Duration::from_millis(40)).await;
        let frozen_frames = catalog.sent(&track_key).unwrap().frames;
        let t2 = t1.saturating_add(Duration::from_millis(200));
        send_chunks(6, t2);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            catalog.sent(&track_key).unwrap().frames,
            frozen_frames,
            "encoding must stop after last listener disconnects"
        );
        assert_eq!(*transitions.lock().unwrap(), vec![false, true, false]);

        // Phase 4: rejoin -> encoding resumes cleanly on a fresh anchor, payload binds live again.
        let sub2 = consumer.track(&track_key).unwrap().subscribe(None).await?;
        let t3 = t2.saturating_add(Duration::from_millis(200));
        send_chunks(6, t3);
        let after_rejoin = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let sent = catalog.sent(&track_key).unwrap();
                if sent.frames > frozen_frames {
                    break sent;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert!(after_rejoin.frames > frozen_frames);
        assert_eq!(*transitions.lock().unwrap(), vec![false, true, false, true]);

        drop(sub2);
        drop(tx);
        drop(broadcast);
        let _ = tokio::time::timeout(Duration::from_secs(2), audio_task).await?;
        assert_eq!(transitions.lock().unwrap().last().copied(), Some(false));
        Ok(())
    }
}
