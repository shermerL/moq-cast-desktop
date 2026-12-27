//! Stable build declaration and local pre-share advice. Neither opens a device.

use std::sync::OnceLock;

use crate::video_format::VideoFormat;
use mdns_avcaps::{AudioCodec, Capabilities, VideoCodec};
use moq_video::{decode, encode};

struct Build {
    software: Capabilities,
    hardware_encoders: Capabilities,
    txt: [u8; 16],
}

static BUILD: OnceLock<Build> = OnceLock::new();

pub(crate) fn local() -> &'static [u8; 16] {
    if let Some(build) = BUILD.get() {
        tracing::debug!(
            stage = "discovery",
            source = "build",
            "Reusing Nearby media capabilities"
        );
        return &build.txt;
    }
    let build = BUILD.get_or_init(|| {
        let start = std::time::Instant::now();
        let build = integrated();
        let caps = build.software;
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
        build
    });
    &build.txt
}

fn codecs(format: VideoFormat) -> (VideoCodec, encode::Codec, decode::Codec) {
    match format {
        VideoFormat::H264 => (VideoCodec::H264, encode::Codec::H264, decode::Codec::H264),
        VideoFormat::H265 => (VideoCodec::H265, encode::Codec::H265, decode::Codec::H265),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Av1 => (VideoCodec::AV1, encode::Codec::Av1, decode::Codec::Av1),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp8 => (VideoCodec::VP8, encode::Codec::Vp8, decode::Codec::Vp8),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp9 => (VideoCodec::VP9, encode::Codec::Vp9, decode::Codec::Vp9),
    }
}

fn integrated() -> Build {
    let mut caps = Capabilities::new()
        .send_audio([AudioCodec::Opus])
        .recv_audio([AudioCodec::Opus]);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        caps = caps.recv_audio([AudioCodec::PCM]);
    }

    let mut hardware_encoders = Capabilities::new();
    for &format in VideoFormat::FORMATS {
        let (codec, encoder, decoder) = codecs(format);
        // A compiled hardware backend alone cannot establish driver or codec availability.
        if encode::is_integrated(encoder, &encode::Backend::Software) {
            caps = caps.send_video([codec]);
        }
        if encode::is_integrated(encoder, &encode::Backend::Hardware) {
            hardware_encoders = hardware_encoders.send_video([codec]);
        }
        if decode::is_integrated(decoder, &decode::Backend::Software) {
            caps = caps.recv_video([codec]);
        }
    }
    Build {
        software: caps,
        hardware_encoders,
        txt: caps.to_txt_value(),
    }
}

pub(crate) enum SendPolicy {
    Compatible,
    #[cfg(any(target_os = "windows", test))]
    NativeQhd {
        source: Option<(u32, u32)>,
    },
}

impl Build {
    // Hardware observations are local to this process and never change the advertised TXT.
    fn sender(&self, policy: SendPolicy, hardware: Option<(&str, (u32, u32))>) -> Capabilities {
        let (mut local, hardware) = match policy {
            SendPolicy::Compatible => (self.software, hardware),
            #[cfg(any(target_os = "windows", test))]
            SendPolicy::NativeQhd { source } => {
                let matching =
                    hardware.filter(|&(_, size)| size == (2560, 1440) && source == Some(size));
                (Capabilities::new(), matching)
            }
        };
        if let Some((label, _)) = hardware
            && let Some(&format) = VideoFormat::FORMATS.iter().find(|f| f.label() == label)
        {
            let (codec, _, _) = codecs(format);
            if self.hardware_encoders.can_send_video(codec) {
                local = local.send_video([codec]);
            }
        }
        local
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Advice {
    known: usize,
    unknown: usize,
    common: Option<VideoCodec>,
}

fn advise(
    local: Capabilities,
    chosen: VideoCodec,
    peers: impl IntoIterator<Item = Option<Capabilities>>,
) -> Advice {
    let mut known = 0;
    let mut unknown = 0;
    let mut all_chosen = true;
    let mut all_h264 = true;
    for peer in peers {
        let Some(caps) = peer.filter(|caps| caps.recv_video_codecs().next().is_some()) else {
            unknown += 1;
            continue;
        };
        known += 1;
        all_chosen &= caps.can_recv_video(chosen);
        all_h264 &= caps.can_recv_video(VideoCodec::H264);
    }
    // Missing local evidence for the selection does not mean it cannot be sent.
    let common = if known == 0 {
        None
    } else if all_chosen {
        local.can_send_video(chosen).then_some(chosen)
    } else if all_h264 && local.can_send_video(VideoCodec::H264) {
        Some(VideoCodec::H264)
    } else {
        None
    };
    Advice {
        known,
        unknown,
        common,
    }
}

pub(crate) fn format_hint(
    selected: VideoFormat,
    policy: SendPolicy,
    peers: impl IntoIterator<Item = Option<Capabilities>>,
    chinese: bool,
) -> Option<String> {
    // Registration owns initialization. Never wait for it on the UI thread.
    let build = BUILD.get()?;
    let local = build.sender(policy, moqcast_diagnostics::media::last_hardware_output());
    let (chosen, _, _) = codecs(selected);
    let Advice {
        known,
        unknown,
        common,
    } = advise(local, chosen, peers);
    let mut hint = String::new();
    if let Some(codec) = common {
        let suggest = codec != chosen;
        let label = if suggest { "H.264" } else { selected.label() };
        hint = if chinese {
            let prefix = if suggest { "建议选用 " } else { "" };
            format!("{prefix}{label}（{known} 台附近设备声明可接收）")
        } else {
            let prefix = if suggest { "Consider " } else { "" };
            let receivers = if known == 1 { "receiver" } else { "receivers" };
            format!("{prefix}{label} (listed by {known} nearby {receivers})")
        };
    }
    if unknown > 0 {
        if !hint.is_empty() {
            hint.push_str(" · ");
        }
        if chinese {
            hint.push_str(&format!("{unknown} 台接收格式未知"));
        } else if common.is_some() {
            hint.push_str(&format!("{unknown} unknown"));
        } else {
            let devices = if unknown == 1 { "device" } else { "devices" };
            hint.push_str(&format!("Playback formats unknown for {unknown} {devices}"));
        }
    }
    (!hint.is_empty()).then_some(hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use VideoCodec::{AV1, H264, H265};
    use mdns_avcaps::Media;

    #[test]
    fn advice_uses_only_explicit_receive_formats_and_local_sending() {
        let local = Capabilities::new().send_video([AV1, H264]);
        let read = |value: &[u8]| Capabilities::from_txt_value(value).ok();
        let both = read(b"0000000000110002");
        let baseline = read(b"0000000000010002");
        let other = Some(Capabilities::new().recv_video([H265]));
        let send_only = Some(Capabilities::new().send_video([H264]));
        let direction_only = read(b"0000000000000002");
        let invalid = read(b"invalid");
        let mixed = advise(local, AV1, [both, baseline]);
        assert_eq!(
            mixed,
            Advice {
                known: 2,
                unknown: 0,
                common: Some(H264)
            }
        );
        let partial = advise(local, AV1, [both, send_only, invalid, None, direction_only]);
        assert_eq!(
            partial,
            Advice {
                known: 1,
                unknown: 4,
                common: Some(AV1)
            }
        );
        assert_eq!(
            advise(local, AV1, [baseline, None]),
            Advice {
                known: 1,
                unknown: 1,
                common: Some(H264)
            }
        );
        assert_eq!(advise(local, AV1, [baseline, other]).common, None);
        assert_eq!(advise(local, H264, [both, baseline]).common, Some(H264));
        let av1_only = Capabilities::new().send_video([AV1]).recv_video([H264]);
        assert_eq!(advise(av1_only, AV1, [baseline]).common, None);
        assert_eq!(
            advise(local, AV1, []),
            Advice {
                known: 0,
                unknown: 0,
                common: None
            }
        );
    }

    #[test]
    fn incomplete_declarations_do_not_rule_out_the_selected_format() {
        let local = Capabilities::new().send_video([H264]);
        let both = Some(Capabilities::new().recv_video([H264, H265]));
        assert_eq!(advise(local, H265, [both]).common, None);
        let send_only = Capabilities::new().send_video([H264]).recv([Media::Video]);
        let audio = Capabilities::new().recv_audio([AudioCodec::Opus]);
        let unlisted = advise(local, H265, [Some(send_only), Some(audio), None]);
        assert_eq!(
            unlisted,
            Advice {
                known: 0,
                unknown: 3,
                common: None
            }
        );
        let opposite = Capabilities::new().send_video([H264]).recv_video([AV1]);
        assert_eq!(advise(local, H265, [Some(opposite)]).common, None);
    }

    #[test]
    fn hardware_evidence_is_local_and_native_qhd_requires_matching_output() {
        use SendPolicy::{Compatible, NativeQhd};
        let declaration = *local();
        let build = BUILD.get().unwrap();
        let hd = (1920, 1080);
        let qhd = (2560, 1440);
        let native = |source| NativeQhd { source };
        let observed = Some(("H.264", qhd));
        assert!(!build.sender(Compatible, None).can_send_video(H265));
        assert!(
            build
                .sender(Compatible, Some(("H.265", hd)))
                .can_send_video(H265)
        );
        assert!(!build.sender(native(Some(qhd)), None).can_send_video(H264));
        assert!(
            !build
                .sender(native(Some(qhd)), Some(("H.264", hd)))
                .can_send_video(H264)
        );
        for source in [None, Some(hd)] {
            assert!(!build.sender(native(source), observed).can_send_video(H264));
        }
        let verified = build.sender(native(Some(qhd)), observed);
        assert!(verified.can_send_video(H264));
        assert!(!verified.can_send_video(AV1));
        assert!(!verified.can_recv_video(H264));
        assert_eq!(*local(), declaration);
    }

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
