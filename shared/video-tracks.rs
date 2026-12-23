//! Select enabled in-broadcast renditions. Keep a working track on catalog updates.
use hang::catalog::{Reference, Video, VideoCodec, VideoConfig};
use moq_mux::catalog::{Consumer, Stream};
use moqcast_diagnostics::media::WatchSource;
use std::collections::{BTreeMap, BTreeSet};

/// Apply the entry point's video policy before selecting or opening any decoder.
/// Audio and video configuration updates pass through the same catalog subscription.
pub(crate) struct WatchCatalog {
    stream: Consumer,
    tracks: VideoTracks,
}

impl WatchCatalog {
    pub(crate) fn new(stream: Consumer, source: WatchSource) -> Self {
        Self {
            stream,
            tracks: match source {
                WatchSource::Nearby => VideoTracks::Nearby {
                    track: None,
                    parallel: false,
                },
                WatchSource::Relay => VideoTracks::Relay,
            },
        }
    }

    pub(crate) async fn next(
        &mut self,
    ) -> moq_mux::Result<Option<moq_mux::catalog::hang::Catalog>> {
        let Some(update) = self.stream.next().await? else {
            return Ok(None);
        };
        // Select from the latest received snapshot. Its group key on older
        // links is unscaled and cannot be used as a media presentation time.
        tracing::trace!(catalog_at = ?update.at, "received watch catalog");
        let mut catalog = update.value;
        self.tracks.apply(&mut catalog.video);
        Ok(Some(catalog))
    }
}

enum VideoTracks {
    Nearby {
        track: Option<String>,
        parallel: bool,
    },
    Relay,
}

impl VideoTracks {
    fn apply(&mut self, video: &mut Video) {
        let Self::Nearby { track, parallel } = self else {
            return;
        };
        let (first, multiple) = {
            let mut candidates = enabled_in_broadcast(video);
            (candidates.next(), candidates.next().is_some())
        };
        if let Some((first, _)) = first {
            let current_present = track
                .as_ref()
                .is_some_and(|id| video.renditions.contains_key(id));
            // A decoder change can retire the sole ID. Never substitute a
            // competing rendition that was offered alongside the original.
            if track.is_none() || (!current_present && !*parallel && !multiple) {
                *track = Some(first.clone());
            }
            if current_present || multiple {
                *parallel = multiple;
            }
        }
        if let Some(track) = track {
            video.renditions.retain(|name, _| name == track);
        }
    }
}

fn enabled_in_broadcast(video: &Video) -> impl Iterator<Item = (&String, &VideoConfig)> {
    video
        .renditions
        .iter()
        .filter(|(_, config)| config.enabled && config.broadcast.is_none())
}

#[derive(Clone, Copy)]
pub(crate) enum Exclusion {
    TrackEnded,
    DecoderRejected,
    AwaitingDescription,
    RetryWithSoftware(&'static str),
}

pub(crate) type Exclusions = BTreeMap<String, Exclusion>;

/// EOF belongs to the track. A decoder refusal belongs to its input configuration.
pub(crate) fn refresh(excluded: &mut Exclusions, previous: &Video, next: &Video) {
    excluded.retain(|name, cause| {
        let (Some(old), Some(new)) = (previous.renditions.get(name), next.renditions.get(name))
        else {
            return false;
        };
        // The catalog ID can survive a move to another underlying track.
        if old.track(name) != new.track(name) || old.broadcast != new.broadcast {
            return false;
        }
        match cause {
            Exclusion::TrackEnded => true,
            Exclusion::DecoderRejected
            | Exclusion::AwaitingDescription
            | Exclusion::RetryWithSoftware(_) => {
                new.enabled
                    && old.codec == new.codec
                    && old.description == new.description
                    && old.coded_width == new.coded_width
                    && old.coded_height == new.coded_height
                    && old.container == new.container
            }
        }
    });
}

pub(crate) fn can_open(excluded: &Exclusions, name: &str) -> bool {
    matches!(
        excluded.get(name),
        None | Some(Exclusion::RetryWithSoftware(_))
    )
}

pub(crate) fn candidate<'a>(
    video: &'a Video,
    preferred: Option<&str>,
    excluded: &Exclusions,
) -> Option<(&'a String, &'a VideoConfig)> {
    enabled_in_broadcast(video)
        .filter(|(name, config)| {
            can_open(excluded, name)
                && (matches!(config.codec, VideoCodec::H264(_) | VideoCodec::H265(_))
                    || (cfg!(feature = "software-codecs")
                        && matches!(
                            config.codec,
                            VideoCodec::AV1(_) | VideoCodec::VP8 | VideoCodec::VP9(_)
                        )))
        })
        .min_by_key(|(name, config)| {
            (
                Some(name.as_str()) != preferred,
                !matches!(config.codec, VideoCodec::H264(_)),
                name.as_str(),
            )
        })
}

#[derive(Debug)]
pub(crate) struct UnsupportedRenditions(String);

impl std::fmt::Display for UnsupportedRenditions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "No playable local video rendition ({})", self.0)
    }
}

impl std::error::Error for UnsupportedRenditions {}

/// Keep the typed verdict through contextual errors until the platform snapshot is produced.
pub(crate) fn watch_error(error: anyhow::Error) -> String {
    match error.downcast_ref::<UnsupportedRenditions>() {
        Some(unsupported) => unsupported.to_string(),
        None => format!("{error:#}"),
    }
}

// Use the latest enabled offer when the local decoder rejects the format.
pub(crate) fn exhausted_decoder(
    video: &Video,
    excluded: &Exclusions,
    error: String,
    codec_error: bool,
) -> anyhow::Error {
    if !codec_error && let Some(reason) = incompatible(video, excluded) {
        return reason.into();
    }
    anyhow::anyhow!(error)
}

/// Called after selection found no candidate. Ended tracks are no longer an
/// offer; a missing description is still an offer the publisher can complete.
pub(crate) fn incompatible(video: &Video, excluded: &Exclusions) -> Option<UnsupportedRenditions> {
    if can_recover(excluded) {
        return None;
    }
    let formats: BTreeSet<_> = enabled_in_broadcast(video)
        .filter(|(name, _)| !matches!(excluded.get(name.as_str()), Some(Exclusion::TrackEnded)))
        .map(|(_, config)| config.codec.to_string())
        .collect();
    if formats.is_empty() {
        return None;
    }
    Some(UnsupportedRenditions(
        formats.into_iter().collect::<Vec<_>>().join(", "),
    ))
}

pub(crate) fn decoder_rejected(error: &moq_video::Error) -> bool {
    matches!(
        error,
        moq_video::Error::UnsupportedConfig(_)
            | moq_video::Error::NoDecoder(_)
            | moq_video::Error::UnsupportedCodec(_)
            | moq_video::Error::Codec(_)
    )
}

/// Wait only when the catalog is missing setup data required by the decoder.
/// A complete but undecodable stream should fail promptly when no fallback works.
pub(crate) fn reject(
    excluded: &mut Exclusions,
    name: &str,
    config: &VideoConfig,
    codec_error: bool,
) {
    let cmaf = matches!(config.container, hang::catalog::Container::Cmaf { .. });
    let needs_description = match &config.codec {
        VideoCodec::H264(_) => cmaf,
        VideoCodec::H265(hevc) => cmaf || !hevc.in_band,
        _ => false,
    };
    let cause = if codec_error && needs_description && config.description.is_none() {
        Exclusion::AwaitingDescription
    } else {
        Exclusion::DecoderRejected
    };
    excluded.insert(name.to_owned(), cause);
}

/// A native decoder may not learn the actual stream profile until its first
/// keyframe. Retry the same track in software before dropping the rendition.
pub(crate) fn reject_startup(
    excluded: &mut Exclusions,
    name: &str,
    config: &VideoConfig,
    backend: Option<&str>,
    codec_error: bool,
) {
    if let Some(backend) = backend
        .and_then(|backend| moq_video::decode::software_fallback_from(&config.codec, backend))
        && !matches!(excluded.get(name), Some(Exclusion::RetryWithSoftware(_)))
    {
        excluded.insert(name.to_owned(), Exclusion::RetryWithSoftware(backend));
    } else {
        reject(excluded, name, config, codec_error);
    }
}

pub(crate) fn can_recover(excluded: &Exclusions) -> bool {
    excluded
        .values()
        .any(|reason| matches!(reason, Exclusion::AwaitingDescription))
}

pub(crate) fn live_options(max_age: std::time::Duration) -> moq_video::decode::Options {
    let mut options = moq_video::decode::Options::new();
    options.start = moq_video::decode::Start::Latest;
    // The player schedules pictures. Keep a zero join delay even when the catalog declares jitter.
    options.estimate = false;
    options.delay.max = Some(max_age);
    options
}

/// Open the actual backend before committing to a selection. Transport errors
/// belong to the watch and must retain their original cause.
pub(crate) async fn open<'a>(
    video: &'a Video,
    preferred: &str,
    excluded: &mut Exclusions,
    broadcast: &moq_net::broadcast::Consumer,
    session: &moqcast_diagnostics::media::Session,
    options: moq_video::decode::Options,
) -> anyhow::Result<Option<(&'a str, moq_video::decode::Consumer)>> {
    use tracing::Instrument;
    let mut decode_failure = None;
    let mut unavailable = None;
    while let Some((name, config)) = candidate(video, Some(preferred), excluded) {
        session.format(
            &config.codec.to_string(),
            config.coded_width.zip(config.coded_height),
        );
        let mut selected = options.clone();
        if let Some(Exclusion::RetryWithSoftware(decoder)) = excluded.get(name) {
            tracing::warn!(target: "moq_video::decode::backend", parent: &session.decoder_span(), decoder = *decoder, fallback_reason = "hardware_startup_failed",
                codec = %config.codec, "retrying the same rendition with a software decoder");
            selected.decoder.backend = moq_video::decode::Backend::Software;
        }
        match moq_video::decode::Consumer::new(broadcast, config, name.clone(), selected)
            .instrument(session.decoder_span())
            .await
        {
            Ok(decoder) => {
                session.decoder(decoder.name());
                return Ok(Some((name, decoder)));
            }
            Err(error) if decoder_rejected(&error) => {
                tracing::debug!(codec = %config.codec, %error, "could not open rendition decoder");
                reject(
                    excluded,
                    name,
                    config,
                    matches!(error, moq_video::Error::Codec(_))
                        || (matches!(error, moq_video::Error::UnsupportedConfig(_))
                            && matches!(config.container, hang::catalog::Container::Cmaf { .. })),
                );
                let detail = anyhow::anyhow!("Could not decode {}: {error}", config.codec);
                if matches!(error, moq_video::Error::Codec(_)) {
                    decode_failure.get_or_insert(detail);
                } else {
                    unavailable = Some(detail);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    if can_recover(excluded) {
        return Ok(None);
    }
    if let Some(error) = decode_failure {
        return Err(error);
    }
    if unavailable.is_some()
        && let Some(reason) = incompatible(video, excluded)
    {
        return Err(reason.into());
    }
    Err(unavailable.unwrap_or_else(|| anyhow::anyhow!("No playable video rendition")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn live_video_joins_without_an_estimated_delay() {
        for millis in [33, 80] {
            let budget = std::time::Duration::from_millis(millis);
            let options = super::live_options(budget);
            assert_eq!(options.start, moq_video::decode::Start::Latest);
            assert!(!options.estimate);
            assert_eq!(
                options.delay.min.unwrap_or_default(),
                std::time::Duration::ZERO
            );
            assert_eq!(options.delay.max, Some(budget));
        }
    }

    use super::*;

    #[test]
    fn nearby_keeps_its_one_video_track_while_relay_can_use_an_alternative() {
        let mut nearby = VideoTracks::Nearby {
            track: None,
            parallel: false,
        };
        let mut relay = VideoTracks::Relay;
        let mut video = Video::default();
        nearby.apply(&mut video);
        video
            .renditions
            .insert("screen".into(), VideoConfig::new(VideoCodec::VP8));
        nearby.apply(&mut video);
        let h264 = VideoConfig::new("avc1.42c01e".parse::<VideoCodec>().unwrap());
        video.renditions.insert("alternate".into(), h264.clone());

        let mut direct = video.clone();
        nearby.apply(&mut direct);
        let mut via_relay = video.clone();
        relay.apply(&mut via_relay);
        assert_eq!(direct.renditions.len(), 1);
        assert!(direct.renditions.contains_key("screen"));
        let mut excluded = Exclusions::new();
        reject(&mut excluded, "screen", &direct.renditions["screen"], false);
        assert!(candidate(&direct, None, &excluded).is_none());
        assert!(candidate(&via_relay, None, &excluded).is_some());

        video.renditions.remove("screen");
        nearby.apply(&mut video);
        assert!(video.renditions.is_empty());
        // The same track can return with new decoder parameters.
        video.renditions.insert("screen".into(), h264.clone());
        nearby.apply(&mut video);
        assert_eq!(video.renditions["screen"].codec, h264.codec);
    }

    #[test]
    fn nearby_waits_through_empty_or_ambiguous_catalog_updates() {
        let mut nearby = VideoTracks::Nearby {
            track: None,
            parallel: false,
        };
        let h264 = VideoConfig::new("avc1.42c01e".parse::<VideoCodec>().unwrap());
        for (offered, expected) in [
            (&["a"][..], Some("a")),
            (&[], None),
            (&["b"], Some("b")),
            (&["c", "d"], None),
            (&["d"], None),
            (&["b"], Some("b")),
            (&["e"], Some("e")),
        ] {
            let mut video = Video::default();
            for id in offered {
                video.renditions.insert((*id).into(), h264.clone());
            }
            nearby.apply(&mut video);
            assert_eq!(
                video
                    .renditions
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                expected.into_iter().collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn h264_startup_failure_retries_the_same_track_in_software_once() {
        check_software_retry("avc3.42001e", "openh264");
    }

    #[cfg(all(feature = "software-codecs", target_os = "linux"))]
    #[test]
    fn av1_nvdec_startup_failure_retries_the_same_track_in_software_once() {
        check_software_retry("av01.0.04M.08", "libaom");
    }

    #[cfg(all(feature = "software-codecs", target_os = "windows"))]
    #[test]
    fn media_foundation_startup_failure_retries_vp9_and_av1_in_software_once() {
        check_software_retry("vp09.00.40.08", "vpx");
        check_software_retry("av01.0.08M.08", "libaom");
    }

    #[cfg(all(feature = "software-codecs", target_os = "macos"))]
    #[test]
    fn av1_software_startup_failure_does_not_retry_the_same_decoder() {
        use moq_video::decode;

        let screen = VideoConfig::new("av01.0.04M.08".parse::<VideoCodec>().unwrap());
        assert!(!decode::is_integrated(
            decode::Codec::Av1,
            &decode::Backend::Hardware
        ));
        let decoder = decode::Decoder::new(&screen, &decode::Config::new()).unwrap();
        assert_eq!(decoder.name(), "libaom");

        let mut video = Video::default();
        video.renditions.insert("screen".into(), screen.clone());
        let mut excluded = Exclusions::new();
        reject_startup(&mut excluded, "screen", &screen, Some(decoder.name()), true);
        assert!(matches!(
            excluded.get("screen"),
            Some(Exclusion::DecoderRejected)
        ));
        assert!(candidate(&video, Some("screen"), &excluded).is_none());
        let h264 = VideoConfig::new("avc3.42001e".parse::<VideoCodec>().unwrap());
        video.renditions.insert("other".into(), h264);
        assert_eq!(
            candidate(&video, Some("screen"), &excluded).unwrap().0,
            "other"
        );
    }

    fn check_software_retry(codec: &str, software: &str) {
        let mut video = Video::default();
        let screen = VideoConfig::new(codec.parse::<VideoCodec>().unwrap());
        let h264 = VideoConfig::new("avc3.42001e".parse::<VideoCodec>().unwrap());
        video.renditions.insert("screen".into(), screen.clone());
        video.renditions.insert("other".into(), h264);
        let native = if cfg!(target_os = "windows") {
            "mediafoundation"
        } else if cfg!(target_os = "macos") {
            "videotoolbox"
        } else {
            "nvdec"
        };
        let mut excluded = Exclusions::new();
        reject_startup(&mut excluded, "screen", &screen, Some(native), true);
        assert!(matches!(
            excluded.get("screen"),
            Some(Exclusion::RetryWithSoftware(source)) if *source == native
        ));
        assert_eq!(
            candidate(&video, Some("screen"), &excluded).unwrap().0,
            "screen"
        );
        refresh(&mut excluded, &video, &video);
        assert!(matches!(
            excluded.get("screen"),
            Some(Exclusion::RetryWithSoftware(source)) if *source == native
        ));
        reject_startup(&mut excluded, "screen", &screen, Some(software), true);
        assert_eq!(
            candidate(&video, Some("screen"), &excluded).unwrap().0,
            "other"
        );
        let mut resized = video.clone();
        resized.renditions.get_mut("screen").unwrap().coded_height = Some(720);
        refresh(&mut excluded, &video, &resized);
        assert!(excluded.is_empty());
    }

    #[test]
    fn only_missing_decoder_setup_waits_without_an_alternative() {
        let mut config = VideoConfig::new("hvc1.1.6.L30.B0".parse::<VideoCodec>().unwrap());
        let mut excluded = Exclusions::new();
        reject(&mut excluded, "track", &config, false);
        assert!(!can_recover(&excluded));
        reject(&mut excluded, "track", &config, true);
        assert!(can_recover(&excluded));
        config.codec = "hev1.1.6.L30.B0".parse().unwrap();
        reject(&mut excluded, "track", &config, true);
        assert!(!can_recover(&excluded));
    }

    #[test]
    fn withdrawal_of_the_last_incomplete_offer_exposes_decoder_exhaustion() {
        let mut before = Video::default();
        let pending = VideoConfig::new("hvc1.1.6.L30.B0".parse::<VideoCodec>().unwrap());
        let unavailable = VideoConfig::new("hev1.1.6.L30.B0".parse::<VideoCodec>().unwrap());
        before.renditions.insert("A".to_owned(), pending);
        before.renditions.insert("B".to_owned(), unavailable);
        let mut excluded = Exclusions::new();
        reject(&mut excluded, "A", &before.renditions["A"], true);
        reject(&mut excluded, "B", &before.renditions["B"], false);
        assert!(incompatible(&before, &excluded).is_none());
        let mut next = before.clone();
        next.renditions.remove("A");
        refresh(&mut excluded, &before, &next);
        assert!(candidate(&next, None, &excluded).is_none());
        assert!(
            incompatible(&next, &excluded)
                .unwrap()
                .to_string()
                .contains("hev1")
        );
        let exhausted =
            exhausted_decoder(&next, &excluded, "unsupported local format".into(), false);
        assert!(
            watch_error(exhausted.context("reading first picture"))
                .starts_with("No playable local video rendition (")
        );
        let data_error = exhausted_decoder(&next, &excluded, "invalid bitstream".into(), true);
        assert_eq!(watch_error(data_error), "invalid bitstream");
        excluded.insert("B".to_owned(), Exclusion::TrackEnded);
        assert!(incompatible(&next, &excluded).is_none());
    }

    #[test]
    fn eof_is_bound_to_the_effective_track_not_just_the_catalog_id() {
        let mut video = Video::default();
        let config = VideoConfig::new("avc3.42001e".parse::<VideoCodec>().unwrap());
        video.renditions.insert("screen".into(), config);
        let mut excluded = Exclusions::from([("screen".into(), Exclusion::TrackEnded)]);
        let mut updated = video.clone();
        updated.renditions.get_mut("screen").unwrap().track = Some("screen".into());
        refresh(&mut excluded, &video, &updated);
        assert!(candidate(&updated, None, &excluded).is_none());
        updated.renditions.get_mut("screen").unwrap().track = Some("screen/1".into());
        refresh(&mut excluded, &video, &updated);
        let (id, config) = candidate(&updated, None, &excluded).unwrap();
        assert_eq!(id, "screen");
        assert_eq!(config.track(id), "screen/1");
    }

    #[test]
    fn catalog_reopens_changed_decoder_input_and_preserves_eof() {
        let mut before = Video::default();
        let mut config = VideoConfig::new("hev1.1.6.L30.B0".parse::<VideoCodec>().unwrap());
        config.coded_width = Some(319);
        for name in ["retry", "ended"] {
            before.renditions.insert(name.to_owned(), config.clone());
        }
        let mut excluded = Exclusions::from([
            ("ended".to_owned(), Exclusion::TrackEnded),
            ("retry".to_owned(), Exclusion::DecoderRejected),
        ]);
        let mut after = before.clone();
        after.renditions.get_mut("retry").unwrap().bitrate = Some(1_000_000);
        refresh(&mut excluded, &before, &after);
        assert!(candidate(&after, None, &excluded).is_none());
        for entry in after.renditions.values_mut() {
            entry.coded_width = Some(320);
        }
        refresh(&mut excluded, &before, &after);
        assert_eq!(candidate(&after, None, &excluded).unwrap().0, "retry");
        assert!(excluded.contains_key("ended"));

        refresh(&mut excluded, &after, &Video::default());
        assert!(excluded.is_empty());
    }
}
