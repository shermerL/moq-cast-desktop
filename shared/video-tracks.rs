//! Select enabled in-broadcast renditions. Keep a working track on catalog updates.
use hang::catalog::{Video, VideoCodec, VideoConfig};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(crate) enum Exclusion {
    TrackEnded,
    DecoderRejected,
}

pub(crate) type Exclusions = BTreeMap<String, Exclusion>;

/// EOF belongs to the track. A decoder refusal belongs to its input configuration.
pub(crate) fn refresh(excluded: &mut Exclusions, previous: &Video, next: &Video) {
    excluded.retain(|name, cause| {
        let Some(new) = next.renditions.get(name) else {
            return false;
        };
        match cause {
            Exclusion::TrackEnded => true,
            Exclusion::DecoderRejected => previous.renditions.get(name).is_some_and(|old| {
                old.codec == new.codec
                    && old.description == new.description
                    && old.coded_width == new.coded_width
                    && old.coded_height == new.coded_height
                    && old.container == new.container
                    && old.broadcast == new.broadcast
            }),
        }
    });
}

pub(crate) fn candidate<'a>(
    video: &'a Video,
    preferred: Option<&str>,
    excluded: &Exclusions,
) -> Option<(&'a String, &'a VideoConfig)> {
    video
        .renditions
        .iter()
        .filter(|(name, config)| {
            config.enabled
                && config.broadcast.is_none()
                && !excluded.contains_key(name.as_str())
                && matches!(config.codec, VideoCodec::H264(_) | VideoCodec::H265(_))
        })
        .min_by_key(|(name, config)| {
            (
                Some(name.as_str()) != preferred,
                !matches!(config.codec, VideoCodec::H264(_)),
                name.as_str(),
            )
        })
}

pub(crate) fn incompatible(video: &Video) -> Option<String> {
    let formats: BTreeSet<_> = video
        .renditions
        .values()
        .filter(|config| config.enabled)
        .map(|config| config.codec.to_string())
        .collect();
    if formats.is_empty() {
        return None;
    }
    Some(format!(
        "No playable local video rendition ({})",
        formats.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

pub(crate) fn decoder_rejected(error: &moq_video::Error) -> bool {
    matches!(
        error,
        moq_video::Error::NoDecoder(_)
            | moq_video::Error::UnsupportedCodec(_)
            | moq_video::Error::Codec(_)
    )
}

/// A native backend can defer opening until it reads the first parameter sets.
pub(crate) fn try_alternative(video: &Video, name: &str, excluded: &mut Exclusions) -> bool {
    excluded.insert(name.to_owned(), Exclusion::DecoderRejected);
    candidate(video, None, excluded).is_some()
}

/// Open the actual backend before committing to a selection. Transport errors
/// belong to the watch and must retain their original cause.
pub(crate) async fn open<'a>(
    video: &'a Video,
    preferred: &str,
    excluded: &Exclusions,
    broadcast: &moq_tokio::moq_net::broadcast::Consumer,
    session: &moqcast_diagnostics::media::Session,
    options: moq_video::decode::Options,
) -> anyhow::Result<(&'a str, moq_video::decode::Consumer)> {
    use tracing::Instrument;
    let mut skipped = excluded.clone();
    let mut last_error = None;
    while let Some((name, config)) = candidate(video, Some(preferred), &skipped) {
        session.format(
            &config.codec.to_string(),
            config.coded_width.zip(config.coded_height),
        );
        match moq_video::decode::Consumer::new(broadcast, config, name.clone(), options.clone())
            .instrument(session.decoder_span())
            .await
        {
            Ok(decoder) => {
                session.decoder(decoder.name());
                return Ok((name, decoder));
            }
            Err(error) if decoder_rejected(&error) => {
                tracing::debug!(codec = %config.codec, %error, "could not open rendition decoder");
                skipped.insert(name.clone(), Exclusion::DecoderRejected);
                last_error = Some(anyhow::anyhow!(
                    "Could not decode {}: {error}",
                    config.codec
                ));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("No playable video rendition")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
