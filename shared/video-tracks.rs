//! Select enabled in-broadcast renditions. Keep a working track on catalog updates.
use hang::catalog::{Video, VideoCodec, VideoConfig};
use std::collections::BTreeSet;

pub(crate) fn candidate<'a>(
    video: &'a Video,
    preferred: Option<&str>,
    excluded: &BTreeSet<String>,
) -> Option<(&'a String, &'a VideoConfig)> {
    video
        .renditions
        .iter()
        .filter(|(name, config)| {
            config.enabled
                && config.broadcast.is_none()
                && !excluded.contains(name.as_str())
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
pub(crate) fn try_alternative(video: &Video, name: &str, excluded: &mut BTreeSet<String>) -> bool {
    excluded.insert(name.to_owned());
    candidate(video, None, excluded).is_some()
}

/// Open the actual backend before committing to a selection. Transport errors
/// belong to the watch and must retain their original cause.
pub(crate) async fn open<'a>(
    video: &'a Video,
    preferred: &str,
    excluded: &BTreeSet<String>,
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
        let mut selected = options.clone();
        // NVDEC can defer its AV1 capability check until the first picture.
        // The desktop AV1 path uses the bundled decoder verified for this profile.
        if matches!(config.codec, VideoCodec::AV1(_))
            && selected.decoder.kind == moq_video::decode::Kind::Auto
        {
            selected.decoder.kind = moq_video::decode::Kind::Software;
        }
        match moq_video::decode::Consumer::new(broadcast, config, name.clone(), selected)
            .instrument(session.decoder_span())
            .await
        {
            Ok(decoder) => {
                session.decoder(decoder.name());
                return Ok((name, decoder));
            }
            Err(error) if decoder_rejected(&error) => {
                tracing::debug!(codec = %config.codec, %error, "could not open rendition decoder");
                skipped.insert(name.clone());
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
