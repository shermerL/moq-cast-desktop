//! Stable application support only. No device opens, capture, or cached diagnostic reports.

use std::sync::OnceLock;

use crate::video_format::VideoFormat;
use mdns_avcaps::{AudioCodec, Capabilities, VideoCodec};
use moq_video::{decode, encode};

pub(crate) fn local() -> &'static [u8; 16] {
    static VALUE: OnceLock<[u8; 16]> = OnceLock::new();
    if let Some(value) = VALUE.get() {
        tracing::debug!(
            stage = "discovery",
            source = "build",
            "Reusing Nearby media capabilities"
        );
        return value;
    }
    VALUE.get_or_init(|| {
        let start = std::time::Instant::now();
        let caps = integrated();
        tracing::info!(
            stage = "discovery",
            source = "build",
            system_query = false,
            elapsed_us = start.elapsed().as_micros() as u64,
            send_video = caps.send_video_codecs().count(),
            recv_video = caps.recv_video_codecs().count(),
            send_audio = caps.send_audio_codecs().count(),
            recv_audio = caps.recv_audio_codecs().count(),
            "Nearby media capabilities ready"
        );
        caps.to_txt_value()
    })
}

fn integrated() -> Capabilities {
    let mut caps = Capabilities::new()
        .send_audio([AudioCodec::Opus])
        .recv_audio([AudioCodec::Opus]);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        caps = caps.recv_audio([AudioCodec::PCM]);
    }

    for format in VideoFormat::FORMATS {
        let (codec, encoder, decoder) = match format {
            VideoFormat::H264 => (VideoCodec::H264, encode::Codec::H264, decode::Codec::H264),
            VideoFormat::H265 => (VideoCodec::H265, encode::Codec::H265, decode::Codec::H265),
            #[cfg(feature = "software-codecs")]
            VideoFormat::Av1 => (VideoCodec::AV1, encode::Codec::Av1, decode::Codec::Av1),
            #[cfg(feature = "software-codecs")]
            VideoFormat::Vp8 => (VideoCodec::VP8, encode::Codec::Vp8, decode::Codec::Vp8),
            #[cfg(feature = "software-codecs")]
            VideoFormat::Vp9 => (VideoCodec::VP9, encode::Codec::Vp9, decode::Codec::Vp9),
        };
        // A compiled hardware backend alone cannot establish driver or codec availability.
        if encode::is_integrated(encoder, &encode::Backend::Software) {
            caps = caps.send_video([codec]);
        }
        if decode::is_integrated(decoder, &decode::Backend::Software) {
            caps = caps.recv_video([codec]);
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_registrations_share_the_build_declaration_only() {
        assert!(std::ptr::eq(local(), local()));
        let caps = Capabilities::from_txt_value(local()).unwrap();
        assert!(caps.can_send_audio(AudioCodec::Opus));
        assert!(caps.can_recv_audio(AudioCodec::Opus));
        assert!(!caps.can_send_audio(AudioCodec::PCM));
        assert_eq!(
            caps.can_recv_audio(AudioCodec::PCM),
            !cfg!(target_os = "macos")
        );
        assert!(caps.can_send_video(VideoCodec::H264));
        assert!(caps.can_recv_video(VideoCodec::H264));
        assert!(!caps.can_send_video(VideoCodec::H265));
        assert!(!caps.can_recv_video(VideoCodec::H265));
        for codec in [VideoCodec::AV1, VideoCodec::VP8, VideoCodec::VP9] {
            assert_eq!(
                caps.can_send_video(codec),
                cfg!(feature = "software-codecs")
            );
            assert_eq!(
                caps.can_recv_video(codec),
                cfg!(feature = "software-codecs")
            );
        }
        assert_eq!(caps.iter_sources().count(), 0);
    }
}
