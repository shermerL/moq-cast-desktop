//! Read-only Nearby device details modal adapter backed by `moqcast_ui::v2::peer_details`.

use eframe::egui;
use mdns_avcaps::{Capabilities, Media, Source, VideoCodec};
use moqcast_ui::{
    PlayerInfoLocale,
    v2::{
        BandwidthEstimates, CapabilityCell, PeerCapabilities, PeerDetails, PeerDetailsModal,
        PeerDetailsState, PeerNotice, StatusTone,
    },
};

/// Platform-supplied snapshot fields for one Nearby peer in the shared details modal.
#[derive(Clone, Copy)]
pub(crate) struct PeerSummary<'a> {
    pub name: &'a str,
    pub id: Option<&'a str>,
    pub status: &'a str,
    pub tone: StatusTone,
    pub notice: Option<PeerNotice<'a>>,
    pub capabilities: Option<Capabilities>,
    pub send_bps: Option<u64>,
    pub recv_bps: Option<u64>,
}

/// Renders the unified Nearby device details modal across Windows, Linux, and macOS.
///
/// Returns `true` when the modal should close (close button, `Esc`, or outside click).
pub(crate) fn show_modal(
    ctx: &egui::Context,
    peer_key: &str,
    chinese: bool,
    peer: Option<PeerSummary<'_>>,
    unavailable_message: &str,
) -> bool {
    let locale = locale_for(chinese);
    match peer {
        Some(summary) => {
            let owned_caps = summary
                .capabilities
                .filter(|caps| !caps.is_empty())
                .map(|caps| OwnedCapabilities::from_avcaps(caps, chinese));
            let audio_send_refs: Vec<&str> = owned_caps
                .as_ref()
                .map(|c| c.send_audio.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let audio_recv_refs: Vec<&str> = owned_caps
                .as_ref()
                .map(|c| c.recv_audio.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let caps_view = owned_caps
                .as_ref()
                .map(|c| c.as_view(&audio_send_refs, &audio_recv_refs));

            moqcast_ui::v2::peer_details_modal(
                ctx,
                PeerDetailsModal {
                    peer_key,
                    locale,
                    state: PeerDetailsState::Available(PeerDetails {
                        name: summary.name,
                        id: summary.id,
                        status: summary.status,
                        tone: summary.tone,
                        notice: summary.notice,
                        capabilities: caps_view,
                        bandwidth: BandwidthEstimates {
                            send_bps: summary.send_bps,
                            recv_bps: summary.recv_bps,
                        },
                    }),
                },
            )
        }
        None => moqcast_ui::v2::peer_details_modal(
            ctx,
            PeerDetailsModal {
                peer_key,
                locale,
                state: PeerDetailsState::Unavailable {
                    id: Some(peer_key),
                    message: unavailable_message,
                },
            },
        ),
    }
}

#[cfg(test)]
pub(crate) fn show(ui: &mut egui::Ui, capabilities: Option<Capabilities>, chinese: bool) {
    let locale = locale_for(chinese);
    let owned_caps = capabilities
        .filter(|caps| !caps.is_empty())
        .map(|caps| OwnedCapabilities::from_avcaps(caps, chinese));
    let audio_send_refs: Vec<&str> = owned_caps
        .as_ref()
        .map(|c| c.send_audio.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let audio_recv_refs: Vec<&str> = owned_caps
        .as_ref()
        .map(|c| c.recv_audio.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let caps_view = owned_caps
        .as_ref()
        .map(|c| c.as_view(&audio_send_refs, &audio_recv_refs));
    moqcast_ui::v2::peer_details::show_capabilities(ui, caps_view, locale);
}

fn locale_for(chinese: bool) -> PlayerInfoLocale {
    if chinese {
        PlayerInfoLocale::Chinese
    } else {
        PlayerInfoLocale::English
    }
}

struct OwnedCapabilities {
    can_send_video: bool,
    send_video: Vec<&'static str>,
    can_recv_video: bool,
    recv_video: Vec<&'static str>,
    can_send_audio: bool,
    send_audio: Vec<String>,
    can_recv_audio: bool,
    recv_audio: Vec<String>,
    sources: Vec<&'static str>,
}

impl OwnedCapabilities {
    fn from_avcaps(caps: Capabilities, chinese: bool) -> Self {
        let text = |zh, en| if chinese { zh } else { en };
        let sources = caps
            .iter_sources()
            .filter_map(|source| {
                Some(match source {
                    Source::Screen => text("屏幕或窗口", "Screen or window"),
                    Source::Camera => text("摄像头", "Camera"),
                    Source::Mic => text("麦克风", "Microphone"),
                    Source::SystemAudio => text("系统声音", "System audio"),
                    _ => return None,
                })
            })
            .collect();
        Self {
            can_send_video: caps.can_send(Media::Video),
            send_video: video_labels(|codec| caps.can_send_video(codec)),
            can_recv_video: caps.can_recv(Media::Video),
            recv_video: video_labels(|codec| caps.can_recv_video(codec)),
            can_send_audio: caps.can_send(Media::Audio),
            send_audio: caps.send_audio_codecs().map(|c| c.to_string()).collect(),
            can_recv_audio: caps.can_recv(Media::Audio),
            recv_audio: caps.recv_audio_codecs().map(|c| c.to_string()).collect(),
            sources,
        }
    }

    fn as_view<'a>(
        &'a self,
        send_audio: &'a [&'a str],
        recv_audio: &'a [&'a str],
    ) -> PeerCapabilities<'a> {
        PeerCapabilities {
            send_video: cell(self.can_send_video, &self.send_video),
            recv_video: cell(self.can_recv_video, &self.recv_video),
            send_audio: cell(self.can_send_audio, send_audio),
            recv_audio: cell(self.can_recv_audio, recv_audio),
            sources: &self.sources,
        }
    }
}

fn cell<'a>(declared: bool, labels: &'a [&'a str]) -> CapabilityCell<'a> {
    if !declared {
        CapabilityCell::NotReported
    } else if labels.is_empty() {
        CapabilityCell::FormatsNotListed
    } else {
        CapabilityCell::Formats(labels)
    }
}

fn video_labels(available: impl Fn(VideoCodec) -> bool) -> Vec<&'static str> {
    [
        (VideoCodec::H264, "H.264"),
        (VideoCodec::H265, "H.265"),
        (VideoCodec::AV1, "AV1"),
        (VideoCodec::VP8, "VP8"),
        (VideoCodec::VP9, "VP9"),
    ]
    .into_iter()
    .filter(|(codec, _)| available(*codec))
    .map(|(_, label)| label)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdns_avcaps::AudioCodec;

    fn render_capabilities(
        caps: Option<Capabilities>,
        chinese: bool,
        width: f32,
    ) -> (Vec<(String, egui::Rect, Vec<String>)>, f32) {
        let ctx = egui::Context::default();
        moqcast_ui::install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        let mut left = 0.0;
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(width);
            left = ui.cursor().left();
            show(ui, caps, chinese);
            assert!(ui.min_rect().right() <= left + width + 1.0);
        });
        frame.textures_delta.clear();
        let texts = frame
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    let rows = t.galley.rows.iter().map(|r| r.text().to_owned()).collect();
                    Some((
                        t.galley.text().to_owned(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                        rows,
                    ))
                } else {
                    None
                }
            })
            .collect();
        (texts, left)
    }

    #[test]
    fn absent_and_empty_hints_keep_a_title_without_a_table() {
        for caps in [None, Some(Capabilities::new())] {
            let (zh, _) = render_capabilities(caps, true, 240.0);
            let zh_text: Vec<_> = zh.into_iter().map(|(t, _, _)| t).collect();
            assert_eq!(zh_text, ["音视频能力", "暂无设备能力信息"]);
            let (en, _) = render_capabilities(caps, false, 480.0);
            let en_text: Vec<_> = en.into_iter().map(|(t, _, _)| t).collect();
            assert_eq!(
                en_text,
                [
                    "Media capabilities",
                    "No device capability information available"
                ]
            );
        }
    }

    #[test]
    fn directions_are_the_peers_columns_align_and_tokens_never_split() {
        let caps = Capabilities::new()
            .send_video([
                VideoCodec::VP9,
                VideoCodec::H264,
                VideoCodec::VP8,
                VideoCodec::AV1,
                VideoCodec::H265,
            ])
            .recv([Media::Video])
            .recv_audio([AudioCodec::Opus, AudioCodec::PCM])
            .sources([Source::Screen]);
        for width in [240.0, 360.0, 480.0] {
            for chinese in [true, false] {
                let (items, left) = render_capabilities(Some(caps), chinese, width);
                let find = |needle: &str| {
                    items
                        .iter()
                        .find(|(text, _, _)| {
                            text.replace('\n', " ") == needle || text.replace('\n', " · ") == needle
                        })
                        .unwrap_or_else(|| panic!("missing {needle} at width={width}: {items:?}"))
                };

                let send_hdr = find(if chinese {
                    "对方可发送"
                } else {
                    "Peer can send"
                });
                let recv_hdr = find(if chinese {
                    "对方可接收"
                } else {
                    "Peer can receive"
                });
                let video_lbl = find(if chinese { "视频" } else { "Video" });
                let audio_lbl = find(if chinese { "音频" } else { "Audio" });
                let video_send = find("H.264 · H.265 · AV1 · VP8 · VP9");
                let video_recv = find(if chinese {
                    "支持，格式未列出"
                } else {
                    "Supported, formats not listed"
                });
                let audio_send = find(if chinese { "未提供" } else { "Not reported" });
                let audio_recv = find("Opus · PCM");
                let _sources_lbl = find(if chinese { "共享来源" } else { "Sources" });
                let _sources_val = find(if chinese {
                    "屏幕或窗口"
                } else {
                    "Screen or window"
                });

                // All three columns align strictly across header, video, and audio rows.
                assert!((video_lbl.1.left() - audio_lbl.1.left()).abs() <= 0.5);
                assert!((send_hdr.1.left() - video_send.1.left()).abs() <= 0.5);
                assert!((send_hdr.1.left() - audio_send.1.left()).abs() <= 0.5);
                assert!((recv_hdr.1.left() - video_recv.1.left()).abs() <= 0.5);
                assert!((recv_hdr.1.left() - audio_recv.1.left()).abs() <= 0.5);

                // Send and receive columns are equal width.
                let col1_w = recv_hdr.1.left() - send_hdr.1.left();
                let col2_w = (left + width + 12.0) - recv_hdr.1.left();
                assert!((col1_w - col2_w).abs() <= 14.0);

                for row in video_send.2.iter().chain(&audio_recv.2) {
                    let trimmed = row.trim();
                    assert!(!trimmed.starts_with('·'), "leading middot in row: {row:?}");
                    assert!(!trimmed.ends_with('·'), "trailing middot in row: {row:?}");
                }
                for token in ["H.264", "H.265", "AV1", "VP8", "VP9"] {
                    assert!(
                        video_send.2.iter().any(|row| row.contains(token)),
                        "token {token} was split across rows: {:?}",
                        video_send.2
                    );
                }
            }
        }
    }

    #[test]
    fn show_modal_maps_peer_summary_and_unavailable_state() {
        let ctx = egui::Context::default();
        moqcast_ui::install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        let caps = Capabilities::new()
            .send_video([
                VideoCodec::H264,
                VideoCodec::AV1,
                VideoCodec::VP8,
                VideoCodec::VP9,
            ])
            .recv_video([
                VideoCodec::H264,
                VideoCodec::AV1,
                VideoCodec::VP8,
                VideoCodec::VP9,
            ])
            .send_audio([AudioCodec::Opus])
            .recv_audio([AudioCodec::Opus, AudioCodec::PCM]);

        let run = |peer_key: &str,
                   chinese: bool,
                   peer: Option<PeerSummary<'_>>,
                   events: Vec<egui::Event>| {
            let mut closed = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(680.0, 520.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    closed = show_modal(
                        root.ctx(),
                        peer_key,
                        chinese,
                        peer,
                        if chinese {
                            "设备已离开"
                        } else {
                            "Device unavailable"
                        },
                    );
                },
            );
            out.textures_delta.clear();
            (out, closed)
        };

        let texts = |out: &egui::FullOutput| -> Vec<(String, egui::Rect, egui::Rect)> {
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_owned(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                        s.clip_rect,
                    )),
                    _ => None,
                })
                .collect()
        };

        let summary = PeerSummary {
            name: "附近设备 · 0A9C45",
            id: Some("ab8b4b03620a9c45"),
            status: "已连接",
            tone: StatusTone::Active,
            notice: Some(PeerNotice {
                tone: StatusTone::Warning,
                text: "设备不再可发现",
            }),
            capabilities: Some(caps),
            send_bps: Some(11_480_000),
            recv_bps: Some(23_140_000),
        };
        for _ in 0..2 {
            run("ab8b4b03620a9c45", true, Some(summary), vec![]);
        }
        let (out, closed) = run("ab8b4b03620a9c45", true, Some(summary), vec![]);
        assert!(!closed);
        let items = texts(&out);
        let find = |needle: &str| {
            items
                .iter()
                .find(|(t, _, _)| t == needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        assert!(find("ab8b4b03620a9c45").1.bottom() < find("音视频能力").1.top());
        assert!(find("音视频能力").1.bottom() < find("本机发送").1.top());
        assert!(find("11.48 Mbps").2.contains_rect(find("11.48 Mbps").1));
        assert!(find("23.14 Mbps").2.contains_rect(find("23.14 Mbps").1));
        assert!(items.iter().any(|(t, _, _)| t == "设备不再可发现"));

        let (gone_out, esc_closed) = run(
            "peer-gone",
            false,
            None,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(esc_closed);
        let gone_items = texts(&gone_out);
        assert!(gone_items.iter().any(|(t, _, _)| t == "Device unavailable"));
        assert!(gone_items.iter().any(|(t, _, _)| t == "peer-gone"));
        assert!(!gone_items.iter().any(|(t, _, _)| t == "Media capabilities"));
    }
}
