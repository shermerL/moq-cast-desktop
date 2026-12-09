//! ScreenCaptureKit source selection and screen publication ownership.

use std::future::{Future, pending};
use std::pin::Pin;

use moq_tokio::moq_net;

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
    Relay(crate::relay::PublishPrefix),
}

impl Destination {
    fn path(self) -> Result<String, Failure> {
        match self {
            Self::Nearby(peer) => canonical_path(&peer),
            Self::Relay(prefix) => Ok(prefix.broadcast_path()),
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
        origin: moq_net::origin::Producer,
        destination: Destination,
        selection: Selection,
        format: crate::video_format::VideoFormat,
        system_audio: bool,
    ) {
        self.stop();
        use moqcast_diagnostics::media::{Session, Source};
        let source = match selection.kind() {
            SourceKind::Display => Source::Display,
            SourceKind::Window => Source::Window,
        };
        let session = Session::publish(generation, source, false);
        let span = session.capture_span();
        self.observation = Some(session);
        self.stage = Stage::Preparing {
            generation,
            operation: Box::pin(async move {
                let publication =
                    prepare(origin, destination, selection, format, system_audio).await?;
                publication.start_video(span).await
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
    broadcast: moq_net::broadcast::Producer,
    catalog: moq_mux::catalog::Producer,
    source: moq_video::capture::Source,
    source_size: (u32, u32),
    format: crate::video_format::VideoFormat,
    audio: AudioPlan,
}

impl Publication {
    fn audio_status(&self) -> AudioStatus {
        match &self.audio {
            AudioPlan::Off => AudioStatus::Off,
            AudioPlan::Capture => AudioStatus::Included,
            AudioPlan::Unavailable(message) => AudioStatus::Unavailable(message.clone()),
        }
    }

    async fn start_video(self, span: tracing::Span) -> Result<ActivePublication, Failure> {
        use tracing::Instrument;
        let mut catalog = self
            .catalog
            .consume()
            .map_err(|error| Failure::pipeline(error.to_string()))?;
        let (tx, audio_events) = tokio::sync::mpsc::unbounded_channel();
        let path = self.path.clone();
        let source_size = self.source_size;
        let format = self.format;
        let audio = self.audio_status();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut operation: Running = Box::pin(self.run(tx, stopped).instrument(span));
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
                    if !next.video.renditions.is_empty() { break; }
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
    ) -> Result<(), Failure> {
        let mut capture = moq_video::capture::Config::default();
        capture.source = self.source.clone();
        capture.framerate = Some(moq_video::Rate::new(30, 1).expect("valid frame rate"));
        capture.cursor = true;

        let mut encode = moq_video::encode::Options::default();
        encode.codec = match self.format {
            crate::video_format::VideoFormat::H264 => moq_video::encode::Codec::H264,
            crate::video_format::VideoFormat::H265 => moq_video::encode::Codec::H265,
            #[cfg(feature = "software-codecs")]
            crate::video_format::VideoFormat::Av1 => moq_video::encode::Codec::Av1,
            #[cfg(feature = "software-codecs")]
            crate::video_format::VideoFormat::Vp8 => moq_video::encode::Codec::Vp8,
            #[cfg(feature = "software-codecs")]
            crate::video_format::VideoFormat::Vp9 => moq_video::encode::Codec::Vp9,
        };
        encode.kind = moq_video::encode::Kind::Auto;

        let video_broadcast = self.broadcast.clone();
        let video_catalog = self.catalog.clone();
        let mut options = moq_video::encode::Capture::default();
        options.capture = capture;
        options.encode = encode;
        let format = self.format;
        let video: Running = Box::pin(async move {
            tracing::info!(codec = format.label(), "screen publication requested");
            let encode = async {
                let (control, driver) =
                    moq_video::encode::Control::new(video_broadcast, video_catalog, options)?;
                let run = driver.run();
                tokio::pin!(run);
                tokio::select! {
                    biased;
                    result = &mut run => result,
                    Ok(()) = stopped => {
                        drop(control);
                        run.await
                    }
                }
            };
            encode.await.map_err(|error| {
                tracing::warn!(%error, "screen publication ended");
                let kind = match error {
                    moq_video::Error::NoEncoder(_) => {
                        Some(crate::video_format::EncoderFailure::Unavailable)
                    }
                    moq_video::Error::EncoderBusy(_) => {
                        Some(crate::video_format::EncoderFailure::Busy)
                    }
                    _ => None,
                };
                let message = match kind {
                    Some(crate::video_format::EncoderFailure::Unavailable) => {
                        format!("No {} encoder could open for this source.", format.label())
                    }
                    Some(crate::video_format::EncoderFailure::Busy) => {
                        format!("The {} encoder is temporarily busy.", format.label())
                    }
                    None => format!(
                        "Screen capture or {} encoding failed: {error}",
                        format.label()
                    ),
                };
                Failure {
                    message,
                    source_unavailable: false,
                    encoder: kind,
                }
            })
        });

        let audio = match self.audio {
            AudioPlan::Capture => {
                let mut capture = moq_audio::capture::Config::default();
                capture.source = moq_audio::capture::Source::System;
                capture.sample_rate = Some(48_000);
                capture.channels = Some(2);

                let mut encode = moq_audio::encode::Options::default();
                encode.settings.codec = moq_audio::encode::Codec::Opus;
                encode.settings.sample_rate = 48_000;
                encode.settings.layout = moq_audio::Layout::Stereo;
                let mut options = moq_audio::encode::Capture::default();
                options.capture = capture;
                options.encode = encode;

                let audio_broadcast = self.broadcast.clone();
                let audio_catalog = self.catalog.clone();
                Some(Box::pin(async move {
                    tracing::info!(codec = "Opus", "system audio publication requested");
                    moq_audio::encode::publish_capture(audio_broadcast, audio_catalog, options)
                        .await
                        .map_err(|error| {
                            tracing::warn!(%error, "system audio publication ended");
                            "System audio is unavailable. Video sharing continues.".to_owned()
                        })
                }) as AudioRunning)
            }
            AudioPlan::Off | AudioPlan::Unavailable(_) => None,
        };

        run_tracks(video, audio, audio_events).await?;
        self.catalog
            .finish()
            .map_err(|error| Failure::pipeline(error.to_string()))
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
        self.broadcast.close();
    }
}

async fn prepare(
    origin: moq_net::origin::Producer,
    destination: Destination,
    selection: Selection,
    format: crate::video_format::VideoFormat,
    system_audio: bool,
) -> Result<Publication, Failure> {
    let source_kind = selection.kind();
    let supports_system_audio = selection.supports_system_audio();
    let (source, source_size) = resolve(selection).await?;
    let audio = audio_plan(system_audio, supports_system_audio, &source);
    let path = destination.path()?;
    let mut broadcast = origin.create_broadcast(&path).map_err(|error| {
        tracing::warn!(%error, "could not create screen broadcast");
        Failure::pipeline("Screen sharing could not create its local broadcast.")
    })?;
    let clock = moq_mux::Clock::new();
    let catalog = moq_mux::catalog::Producer::new(
        &mut broadcast,
        moq_mux::catalog::Config::default().with_clock(clock),
    )
    .map_err(|error| {
        tracing::warn!(%error, "could not create screen catalog");
        Failure::pipeline("Screen sharing could not create its media catalog.")
    })?;
    broadcast
        .announce(moq_net::origin::Route::default())
        .map_err(|error| {
            tracing::warn!(%error, "could not announce screen broadcast");
            Failure::pipeline("Screen sharing could not announce its local broadcast.")
        })?;
    tracing::info!(?source_kind, "screen source prepared");
    Ok(Publication {
        path,
        broadcast,
        catalog,
        source,
        source_size,
        format,
        audio,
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
        && matches!(source, moq_video::capture::Source::Display(Some(index)) if index == "0")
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
            resolve_display(display_id, &displays).ok_or_else(Failure::source_unavailable)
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

fn resolve_display(
    display_id: u32,
    displays: &[moq_video::capture::Display],
) -> Option<(moq_video::capture::Source, (u32, u32))> {
    let name = format!("Display {display_id}");
    displays
        .iter()
        .find(|display| display.name == name)
        .map(|display| (display.source(), (display.width, display.height)))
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
        let _driver = tokio::spawn(moq_net::time::run(driver));
        let consumer = origin.consume();
        let mut owner = Owner::default();
        owner.start(
            1,
            origin,
            Destination::Nearby("native-fixture".into()),
            Selection::Window {
                window_id,
                label: "designated test window".into(),
            },
            crate::video_format::VideoFormat::H264,
            false,
        );
        let exchange = async {
            let path = match owner.recv().await {
                Event::Announced { path, .. } => path,
                Event::Ended { result: Err(e), .. } => anyhow::bail!("{}", e.message()),
                _ => anyhow::bail!("test window did not announce"),
            };
            let receive = async {
                let broadcast = consumer.routed_broadcast(&path).await?;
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
                    if let Some((name, config)) = entry.video.renditions.into_iter().next() {
                        let mut decoder = moq_video::decode::Consumer::new(
                            &broadcast,
                            &config,
                            name,
                            Default::default(),
                        )
                        .await?;
                        let frame = decoder
                            .read()
                            .await?
                            .ok_or_else(|| anyhow::anyhow!("video ended"))?;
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
    fn local_publication_path_is_canonical() {
        assert_eq!(
            canonical_path("local-peer").expect("canonical path"),
            "moqcast.screen/local-peer"
        );
        assert!(canonical_path("not/a/segment").is_err());
    }

    #[test]
    fn picker_display_id_resolves_to_the_current_capture_index() {
        let displays = vec![
            moq_video::capture::Display {
                id: "0".to_owned(),
                name: "Display 42".to_owned(),
                width: 1728,
                height: 1117,
            },
            moq_video::capture::Display {
                id: "1".to_owned(),
                name: "Display 84".to_owned(),
                width: 1920,
                height: 1080,
            },
        ];

        assert_eq!(
            resolve_display(84, &displays),
            Some((
                moq_video::capture::Source::Display(Some("1".to_owned())),
                (1920, 1080)
            ))
        );
        assert_eq!(resolve_display(7, &displays), None);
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
                &moq_video::capture::Source::Display(Some("0".to_owned())),
            ),
            AudioPlan::Capture
        ));
        assert!(matches!(
            audio_plan(
                true,
                true,
                &moq_video::capture::Source::Display(Some("1".to_owned())),
            ),
            AudioPlan::Unavailable(_)
        ));
        assert!(matches!(
            audio_plan(
                true,
                false,
                &moq_video::capture::Source::Display(Some("0".to_owned())),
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
}
