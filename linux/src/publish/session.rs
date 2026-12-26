//! One Linux capture source published as the MoQCast screen broadcast.

#[cfg(target_os = "linux")]
#[path = "../../../shared/relay/publication.rs"]
mod local_video;

#[cfg(target_os = "linux")]
#[path = "../../../shared/diagnostics/publication_payload.rs"]
mod payload;

use super::source::CaptureSource;

use tokio::sync::watch;

#[cfg(target_os = "linux")]
use super::{audio, nearby};

#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error("{0}")]
    Source(String),
    #[error("{0}")]
    Other(String),
    #[error("{1}")]
    Encoder(crate::video_format::EncoderFailure, String),
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        #[cfg(target_os = "linux")]
        match error.downcast_ref::<moq_video::Error>() {
            Some(moq_video::Error::EncoderBusy(_)) => {
                return Self::Encoder(crate::video_format::EncoderFailure::Busy, error.to_string());
            }
            Some(moq_video::Error::NoEncoder(_)) => {
                return Self::Encoder(
                    crate::video_format::EncoderFailure::Unavailable,
                    error.to_string(),
                );
            }
            _ => {}
        }
        let unavailable = error.is::<super::source::Unavailable>();
        #[cfg(target_os = "linux")]
        let unavailable = unavailable
            || matches!(
                error.downcast_ref::<moq_video::Error>(),
                Some(moq_video::Error::SourceUnavailable(_))
            );
        if unavailable {
            Self::Source(error.to_string())
        } else {
            Self::Other(error.to_string())
        }
    }
}

pub(crate) struct Options {
    pub(crate) system_audio: bool,
    pub(crate) video: crate::video_format::ShareVideo,
    pub(crate) source: CaptureSource,
}

/// A prepared screen publication whose future owns capture and encoding.
pub(crate) struct Publication {
    #[cfg(target_os = "linux")]
    route: moq_net::origin::Route,
    #[cfg(target_os = "linux")]
    nearby_quality: Option<nearby::Control>,
    #[cfg(target_os = "linux")]
    bandwidth: Option<crate::relay::PublishBandwidth>,
    #[cfg(target_os = "linux")]
    monitor: Option<moq_tokio::connection::Monitor>,
    #[cfg(target_os = "linux")]
    catalog: moq_mux::catalog::Producer,
    #[cfg(target_os = "linux")]
    video: crate::video_format::ShareVideo,
    #[cfg(target_os = "linux")]
    system_audio: bool,
    #[cfg(target_os = "linux")]
    source: CaptureSource,
}

impl Publication {
    /// Create the announced broadcast before opening the selected source.
    pub(crate) fn prepare(
        target: &crate::relay::PublishTarget,
        path: &str,
        options: Options,
    ) -> anyhow::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let route = target
                .origin
                .route(path, moq_net::origin::RouteOptions::hidden())?;
            let mut broadcast = route.broadcast().clone();
            let clock = moq_mux::Clock::new();
            let catalog = moq_mux::catalog::Producer::new(
                &mut broadcast,
                moq_mux::catalog::Config::default().with_clock(clock),
            )?;
            route.announce()?;
            Ok(Self {
                route,
                nearby_quality: None,
                catalog,
                bandwidth: target.video_bandwidth(options.video.format),
                monitor: target.monitor(),
                system_audio: options.system_audio,
                video: options.video,
                source: options.source,
            })
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (
                target,
                path,
                options.system_audio,
                options.video,
                options.source,
            );
            anyhow::bail!("screen sharing is available only on Linux")
        }
    }

    /// Internal integration point for the owner of a verified Nearby share.
    /// The regular publisher never installs it. The adaptive bridge can only
    /// account for one video track, so it stays on the regular driver too.
    #[cfg(target_os = "linux")]
    #[allow(dead_code, reason = "awaiting a Nearby read-permission owner")]
    pub(crate) fn nearby_quality(&mut self) -> anyhow::Result<nearby::Access> {
        anyhow::ensure!(
            self.monitor.is_none()
                && self.bandwidth.is_none()
                && self.video.format == crate::video_format::VideoFormat::H264
                && self.video.limit == crate::video_format::ResolutionLimit::P1080,
            "optional video requires fixed-rate Nearby H.264 with a 1080p limit"
        );
        anyhow::ensure!(
            self.nearby_quality.is_none(),
            "Nearby quality already attached"
        );
        let (control, access) = nearby::Control::new();
        self.nearby_quality = Some(control);
        Ok(access)
    }

    #[cfg(target_os = "linux")]
    async fn run_tracks<V: std::future::Future>(
        &self,
        video: V,
        mut audio_track: moqcast_diagnostics::media::PayloadTrack,
        audio_bandwidth: Option<crate::relay::AudioBandwidth>,
        audio_failed: impl AsyncFnOnce(String),
    ) -> V::Output {
        local_video::with_audio(video, self.system_audio, || async {
            payload::bind_audio(&mut audio_track, &self.catalog);
            let result = audio::publish(
                self.route.broadcast().clone(),
                self.catalog.clone(),
                audio_bandwidth.as_ref(),
            )
            .await;
            drop(audio_track);
            let message = match result {
                Err(error) => format!("{error:#}"),
                Ok(()) => "System audio capture ended.".to_owned(),
            };
            tracing::warn!(stage = "audio", %message, "system audio stopped");
            audio_failed(message).await;
        })
        .await
    }

    /// Validate the selected source, open capture, and publish the requested video format.
    pub(crate) async fn run(
        mut self,
        mut cancelled: watch::Receiver<bool>,
        tracks: moqcast_diagnostics::media::PublicationTracks,
        ready: Option<impl std::future::Future<Output = ()>>,
        audio_failed: impl AsyncFnOnce(String),
    ) -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        {
            if *cancelled.borrow() {
                return Ok(());
            }
            let source = tokio::select! {
                biased;
                _ = cancelled.changed() => return Ok(()),
                source = super::source::prepare(self.source.clone()) => source?,
            };
            let mut capture = moq_video::capture::Config::default();
            capture.source = source;
            capture.framerate = Some(moq_video::FrameRate::new(30, 1).expect("valid frame rate"));
            if let Some(control) = self.nearby_quality.take() {
                let mut primary = tracks.video;
                payload::bind_video(&mut primary, &self.catalog);
                let video = nearby::run(
                    &self.route,
                    &self.catalog,
                    self.video.limit.bounds(),
                    capture,
                    control,
                    cancelled,
                );
                let video = local_video::run(video, &self.catalog, ready);
                self.run_tracks(video, tracks.audio, None, audio_failed)
                    .await?;
                drop(primary);
                self.catalog.finish()?;
                return Ok(());
            }
            let cleanup = moq_video::capture::cleanup::Owner::default();
            capture.cleanup = Some(cleanup.handle());

            let mut options = moq_video::encode::Capture::default();
            options.capture = capture;
            options.codec = match self.video.format {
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
            options.on_demand = true;
            let (video_bandwidth, audio_bandwidth, bridge) = match self.bandwidth.take() {
                Some(bandwidth) => {
                    let (video, audio, bridge) = bandwidth.into_parts();
                    (Some(video), Some(audio), bridge)
                }
                None => (None, None, None),
            };
            if let Some(video_bandwidth) = video_bandwidth {
                options.bandwidth = video_bandwidth.allocator;
                options.track_observer = video_bandwidth
                    .track_observer
                    .map(moq_video::encode::TrackObserver::new);
            }
            let (width, height) = self.video.limit.bounds();
            options.max_size = Some(moq_video::Size::new(width, height));
            tracing::info!(
                codec = self.video.format.label(),
                max_width = width,
                max_height = height,
                "screen publication requested"
            );
            let result = async {
                let (publication, driver) = moq_video::encode::publish_capture(
                    self.route.broadcast().clone(),
                    self.catalog.clone(),
                    options,
                )?;
                {
                    let video = driver.run_until(async {
                        let _ = cancelled.changed().await;
                    });
                    // Keep the capture future out of the nested monitoring and readiness futures.
                    tokio::pin!(video);
                    let video = payload::video(
                        tracks.video,
                        tracks.health,
                        &self.catalog,
                        publication,
                        self.monitor.take(),
                        video,
                    );
                    let video = local_video::run(video, &self.catalog, ready);
                    let tracks_run =
                        self.run_tracks(video, tracks.audio, audio_bandwidth, audio_failed);
                    tokio::pin!(tracks_run);
                    crate::relay::drive_bridge(bridge, tracks_run).await?;
                }
                self.catalog.finish()?;
                Ok::<(), anyhow::Error>(())
            }
            .await;
            // Drop the media future before awaiting the parent-owned portal close.
            let closed = cleanup.finish().await;
            match (result, closed) {
                (Err(error), Err(close)) => {
                    Err(error.context(format!("capture cleanup also failed: {close}")))
                }
                (Err(error), Ok(())) => Err(error),
                (Ok(()), Err(close)) => Err(anyhow::anyhow!(close)),
                (Ok(()), Ok(())) => Ok(()),
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = (&mut cancelled, tracks, ready, audio_failed);
            unreachable!("non-Linux publication cannot be prepared")
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Publication {
    fn drop(&mut self) {
        self.route.withdraw();
        self.route.broadcast().close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn optional_video_is_explicit_and_limited_to_fixed_rate_nearby_h264() {
        use crate::relay::{NearbyPeers, PublishBandwidth, PublishTarget};
        use crate::video_format::{ResolutionLimit, VideoFormat};

        let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
        let target = PublishTarget::nearby(origin, NearbyPeers::empty());
        let mut share = Publication::prepare(
            &target,
            "screen",
            Options {
                source: CaptureSource::PortalWindow,
                system_audio: true,
                video: Default::default(),
            },
        )
        .unwrap();
        assert!(share.nearby_quality.is_none());
        share.bandwidth = Some(PublishBandwidth::nearby_for_test(NearbyPeers::empty()));
        assert!(share.nearby_quality().is_err());
        share.bandwidth = None;
        share.video.format = VideoFormat::H265;
        assert!(share.nearby_quality().is_err());
        share.video.format = VideoFormat::H264;
        share.video.limit = ResolutionLimit::P720;
        assert!(share.nearby_quality().is_err());
        share.video.limit = ResolutionLimit::P1080;
        let access = share.nearby_quality().unwrap();
        assert!(access.current.borrow().is_none());
        assert!(share.nearby_quality().is_err());
        assert!(share.system_audio);
        assert_eq!(share.source, CaptureSource::PortalWindow);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn encoder_recovery_uses_typed_open_failure_through_context() {
        use crate::video_format::EncoderFailure;
        for (error, expected) in [
            (
                moq_video::Error::NoEncoder("none".into()),
                EncoderFailure::Unavailable,
            ),
            (
                moq_video::Error::EncoderBusy("busy".into()),
                EncoderFailure::Busy,
            ),
        ] {
            assert!(
                matches!(Failure::from(anyhow::Error::new(error).context("capture cleanup")), Failure::Encoder(kind, _) if kind == expected)
            );
        }
        assert!(matches!(
            Failure::from(anyhow::anyhow!("device busy")),
            Failure::Other(_)
        ));
    }

    #[test]
    fn source_rejection_remains_distinct_from_other_publication_errors() {
        let source = anyhow::Error::new(super::super::source::Unavailable("select again".into()));
        assert!(
            matches!(Failure::from(source), Failure::Source(message) if message == "select again")
        );
        assert!(matches!(
            Failure::from(anyhow::anyhow!("encoder failed")),
            Failure::Other(_)
        ));
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "session_tests.rs"]
mod audio_relay_tests;
