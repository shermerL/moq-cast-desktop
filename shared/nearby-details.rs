//! Read-only media declarations from the selected Nearby peer.

use eframe::egui::{self, RichText, Ui};
use mdns_avcaps::{Capabilities, Media, Source, VideoCodec};

pub(crate) fn show(ui: &mut Ui, capabilities: Option<Capabilities>, chinese: bool) {
    let text = |zh, en| if chinese { zh } else { en };
    ui.separator();
    ui.label(text("音视频能力", "Media capabilities"));
    let Some(caps) = capabilities.filter(|caps| !caps.is_empty()) else {
        ui.label(text(
            "暂无设备能力信息",
            "No device capability information available",
        ));
        return;
    };

    ui.label(text(
        "对方的 MoQCast 声明了以下能力。实际共享内容以本场为准。",
        "Reported by the other device’s MoQCast app. The current stream may differ.",
    ));
    let format = |declared: bool, labels: Vec<String>| {
        if !declared {
            text("未提供", "Not reported").to_owned()
        } else if labels.is_empty() {
            text("支持，格式未列出", "Supported, formats not listed").to_owned()
        } else {
            labels.join(" · ")
        }
    };

    let label_width = if chinese { 36.0 } else { 46.0 };
    let column = (ui.available_width() - label_width - 2.0 * ui.spacing().item_spacing.x) / 2.0;
    let mut row = |medium: &str, send: &str, receive: &str| {
        ui.horizontal_top(|ui| {
            for (width, value) in [(label_width, medium), (column, send), (column, receive)] {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let label = RichText::new(value);
                        let label = if medium.is_empty() {
                            label.strong()
                        } else {
                            label
                        };
                        ui.add(egui::Label::new(label).wrap());
                    },
                );
            }
        });
    };
    row(
        "",
        text("对方可发送", "Can send"),
        text("对方可接收", "Can receive"),
    );
    row(
        text("视频", "Video"),
        &format(
            caps.can_send(Media::Video),
            video_labels(|codec| caps.can_send_video(codec)),
        ),
        &format(
            caps.can_recv(Media::Video),
            video_labels(|codec| caps.can_recv_video(codec)),
        ),
    );
    row(
        text("音频", "Audio"),
        &format(
            caps.can_send(Media::Audio),
            caps.send_audio_codecs().map(|c| c.to_string()).collect(),
        ),
        &format(
            caps.can_recv(Media::Audio),
            caps.recv_audio_codecs().map(|c| c.to_string()).collect(),
        ),
    );

    let sources: Vec<_> = caps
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
    if !sources.is_empty() {
        ui.label(format!(
            "{}  {}",
            text("共享来源", "Sources"),
            sources.join(" · ")
        ));
    }
}

fn video_labels(available: impl Fn(VideoCodec) -> bool) -> Vec<String> {
    [
        (VideoCodec::H264, "H.264"),
        (VideoCodec::H265, "H.265"),
        (VideoCodec::AV1, "AV1"),
        (VideoCodec::VP8, "VP8"),
        (VideoCodec::VP9, "VP9"),
    ]
    .into_iter()
    .filter(|(codec, _)| available(*codec))
    .map(|(_, label)| label.to_owned())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdns_avcaps::AudioCodec;

    fn labels(caps: Option<Capabilities>, chinese: bool, width: f32) -> Vec<String> {
        let ctx = egui::Context::default();
        moqcast_ui::install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        moqcast_ui::v2::install(&ctx);
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(width);
            let left = ui.cursor().left();
            show(ui, caps, chinese);
            assert!(ui.min_rect().right() <= left + width + 1.0);
        });
        frame.textures_delta.clear();
        frame
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    Some(t.galley.text().to_owned())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn absent_and_empty_hints_keep_a_title_without_a_table() {
        for caps in [None, Some(Capabilities::new())] {
            let text = labels(caps, true, 240.0);
            assert_eq!(text, ["音视频能力", "暂无设备能力信息"]);
            let text = labels(caps, false, 412.0);
            assert_eq!(
                text,
                [
                    "Media capabilities",
                    "No device capability information available"
                ]
            );
        }
    }

    #[test]
    fn directions_are_the_peers_and_missing_codecs_are_not_inferred() {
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
        for width in [240.0, 412.0] {
            let zh = labels(Some(caps), true, width);
            assert!(
                zh.ends_with(
                    &[
                        "对方可发送",
                        "对方可接收",
                        "视频",
                        "H.264 · H.265 · AV1 · VP8 · VP9",
                        "支持，格式未列出",
                        "音频",
                        "未提供",
                        "Opus · PCM",
                        "共享来源  屏幕或窗口",
                    ]
                    .map(String::from)
                ),
                "{zh:?}"
            );
            let en = labels(Some(caps), false, width);
            assert!(
                en.ends_with(
                    &[
                        "Can send",
                        "Can receive",
                        "Video",
                        "H.264 · H.265 · AV1 · VP8 · VP9",
                        "Supported, formats not listed",
                        "Audio",
                        "Not reported",
                        "Opus · PCM",
                        "Sources  Screen or window",
                    ]
                    .map(String::from)
                ),
                "{en:?}"
            );
        }
    }
}
