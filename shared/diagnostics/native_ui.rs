//! Controls shared by the three native application shells.
use eframe::egui;
use moqcast_diagnostics::media;

use crate::video_format::{ResolutionLimit, ShareVideo, VideoFormat};

fn locale(chinese: bool) -> moqcast_ui::PlayerInfoLocale {
    if chinese {
        moqcast_ui::PlayerInfoLocale::Chinese
    } else {
        moqcast_ui::PlayerInfoLocale::English
    }
}

fn ui_format(format: VideoFormat) -> moqcast_ui::v2::codecs::CodecFormat {
    moqcast_ui::v2::codecs::CodecFormat::from_label(format.label()).expect("canonical format")
}

fn app_format(format: moqcast_ui::v2::codecs::CodecFormat) -> Option<VideoFormat> {
    VideoFormat::FORMATS
        .iter()
        .copied()
        .find(|candidate| candidate.label() == format.label())
}

#[derive(Default)]
pub(crate) struct FormatDraft {
    default: VideoFormat,
    preference_dirty: bool,
    session: Option<VideoFormat>,
    limit: ResolutionLimit,
    // The terminal receipt visible before submitting this draft belongs to an older attempt.
    submitted: Option<(VideoFormat, Option<u64>)>,
    sharing_active: bool,
    pub(crate) page: moqcast_ui::v2::codecs::SettingsSubpage,
}

impl FormatDraft {
    const KEY: &str = "moqcast.default-share-format";

    pub(crate) fn load(ctx: &eframe::CreationContext<'_>) -> Self {
        Self::from_storage(ctx.storage)
    }

    fn from_storage(storage: Option<&dyn eframe::Storage>) -> Self {
        let saved = storage.and_then(|store| store.get_string(Self::KEY));
        let default = VideoFormat::FORMATS
            .iter()
            .copied()
            .find(|format| Some(format.label()) == saved.as_deref())
            .unwrap_or_default();
        Self {
            default,
            ..Default::default()
        }
    }

    pub(crate) fn needs_save(&self) -> bool {
        self.preference_dirty
    }

    pub(crate) fn mark_saved(&mut self) {
        self.preference_dirty = false;
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string(Self::KEY, self.default.label().into());
    }

    fn selectable() -> Vec<moqcast_ui::v2::codecs::CodecFormat> {
        VideoFormat::FORMATS
            .iter()
            .copied()
            .map(ui_format)
            .collect()
    }

    pub(crate) fn selected(&self) -> VideoFormat {
        self.session.unwrap_or(self.default)
    }

    pub(crate) fn video(&self) -> ShareVideo {
        ShareVideo {
            format: self.selected(),
            limit: self.limit,
        }
    }

    pub(crate) fn submitted(&mut self, previous: Option<crate::video_format::FailedEncoder>) {
        let format = self.selected();
        self.session = Some(format);
        self.submitted = Some((format, previous.map(|(generation, _)| generation)));
    }

    pub(crate) fn failure(
        &self,
        receipt: Option<crate::video_format::FailedEncoder>,
    ) -> Option<crate::video_format::EncoderFailure> {
        let (generation, reason) = receipt?;
        let (format, previous) = self.submitted?;
        (format == self.selected() && Some(generation) != previous).then_some(reason)
    }

    pub(crate) fn reconcile(
        &mut self,
        in_form: bool,
        active: bool,
        receipt: Option<crate::video_format::FailedEncoder>,
    ) {
        if !in_form || (self.sharing_active && !active && self.failure(receipt).is_none()) {
            self.session = None;
            self.limit = ResolutionLimit::default();
            self.submitted = None;
        }
        self.sharing_active = active;
    }

    pub(crate) fn settings(&mut self, ui: &mut egui::Ui, chinese: bool) {
        if moqcast_ui::v2::codecs::settings_entry_row(ui, locale(chinese), ui_format(self.default))
        {
            self.page = moqcast_ui::v2::codecs::SettingsSubpage::VideoCodecs;
        }
    }
    pub(crate) fn detail_open(&self) -> bool {
        self.page == moqcast_ui::v2::codecs::SettingsSubpage::VideoCodecs
    }
    pub(crate) fn detail(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
    ) -> Option<moqcast_ui::v2::codecs::CodecAction> {
        use moqcast_ui::v2::codecs::*;
        let action = settings_detail_view(
            ui,
            locale(chinese),
            ui_format(self.default),
            &Self::selectable(),
        );
        match action {
            Some(CodecAction::SelectDefault(f)) => {
                if let Some(v) = app_format(f) {
                    self.default = v;
                    self.preference_dirty = true;
                }
            }
            navigation => return navigation,
        }
        None
    }
    fn recovery(
        &self,
        chinese: bool,
        receipt: Option<crate::video_format::FailedEncoder>,
        compatible_mode: bool,
    ) -> Option<moqcast_ui::v2::codecs::ShareFormatRecovery<'static>> {
        use moqcast_ui::v2::codecs::ShareFormatRecovery;
        let text = |zh, en| if chinese { zh } else { en };
        let unavailable = |reason| {
            if compatible_mode && self.selected() != VideoFormat::H264 {
                ShareFormatRecovery::FallbackToH264 { reason }
            } else {
                ShareFormatRecovery::CannotStart { reason }
            }
        };
        match self.failure(receipt) {
            Some(crate::video_format::EncoderFailure::Busy) => Some(ShareFormatRecovery::Busy {
                reason: text(
                    "本次开播时编码器暂不可用，可以重试。",
                    "The encoder was temporarily busy. You can retry this share.",
                ),
            }),
            Some(crate::video_format::EncoderFailure::Unavailable) => Some(unavailable(text(
                "本次开播未能打开所选格式的编码器。",
                "The encoder for this format could not open for this share.",
            ))),
            None => None,
        }
    }

    fn resolution_picker(&mut self, ui: &mut egui::Ui, chinese: bool) {
        use moqcast_ui::v2::{Palette, select_with_width, settings_row};
        let p = Palette::for_ui(ui);
        let title = if chinese {
            "最大分辨率"
        } else {
            "Max resolution"
        };
        let before = self.limit;
        settings_row(ui, title, |ui| {
            let picker = select_with_width(
                ui,
                egui::ComboBox::from_id_salt("share-resolution").selected_text(self.limit.label()),
                108.0,
                |ui| {
                    for limit in [ResolutionLimit::P1080, ResolutionLimit::P720] {
                        ui.selectable_value(&mut self.limit, limit, limit.label());
                    }
                },
            )
            .response;
            picker.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, ui.is_enabled(), title)
            });
            let hint = if chinese {
                "保持画面比例，小窗口不放大。"
            } else {
                "Keep the aspect ratio without upscaling smaller windows."
            };
            picker.on_hover_text(hint);
            let fps = match (self.limit, chinese) {
                (ResolutionLimit::P1080, _) => "30 fps",
                (ResolutionLimit::P720, true) => "仅本场 · 30 fps",
                (ResolutionLimit::P720, false) => "This share · 30 fps",
            };
            ui.label(egui::RichText::new(fps).size(13.0).color(p.muted));
            if ui.available_width() >= if chinese { 180.0 } else { 350.0 } {
                ui.label(egui::RichText::new(hint).size(12.5).color(p.muted));
            }
        });
        if self.limit != before {
            self.submitted = None;
        }
    }

    /// Returns true only for the user's explicit retry of this draft.
    pub(crate) fn sharing(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
        receipt: Option<crate::video_format::FailedEncoder>,
        compatible_mode: bool,
        can_retry: bool,
    ) -> bool {
        use moqcast_ui::v2::codecs::*;
        let selectable = Self::selectable();
        let view = ShareFormatView {
            locale: locale(chinese),
            default_format: ui_format(self.default),
            session_format: ui_format(self.selected()),
            selectable_formats: &selectable,
            enabled: true,
            can_retry,
            recovery: self.recovery(chinese, receipt, compatible_mode),
        };
        let action = share_format_picker(ui, &view);
        if compatible_mode {
            self.resolution_picker(ui, chinese);
        } else {
            let title = if chinese {
                "原生分辨率"
            } else {
                "Native resolution"
            };
            moqcast_ui::v2::settings_row(ui, title, |ui| {
                ui.label("2560 × 1440 · 30 fps");
            });
        }
        match action {
            Some(ShareFormatAction::SelectSession(f)) => {
                if let Some(v) = app_format(f) {
                    self.submitted = None;
                    self.session = (v != self.default).then_some(v);
                }
            }
            Some(ShareFormatAction::UseH264ForSession) => {
                self.submitted = None;
                self.session = Some(VideoFormat::H264);
            }
            Some(ShareFormatAction::RetryStart) => return true,
            _ => {}
        }
        false
    }
}

pub(crate) fn sharing(ui: &mut egui::Ui, chinese: bool, include_role: bool, developer: bool) {
    if media::publication().is_none() {
        return;
    }
    let text = |zh, en| if chinese { zh } else { en };
    let render = |ui: &mut egui::Ui| {
        let ctx = ui.ctx().clone();
        let Some(record) = media::publication_on_change(move || ctx.request_repaint()) else {
            return;
        };
        let p = moqcast_ui::v2::Palette::for_ui(ui);
        let unavailable = text("未提供", "Unavailable");
        let source = if record.source() == "window" {
            text("窗口", "Window")
        } else {
            text("屏幕", "Display")
        };
        let policy = if record.policy == "hardware" {
            text("仅硬件", "Hardware only")
        } else {
            text("自动", "Auto")
        };
        let missing = if record.awaiting_backend() {
            text("等待中", "Waiting")
        } else {
            unavailable
        };
        let execution = match record.execution() {
            Some("hardware") => text("硬件编码", "Hardware encoding"),
            Some("software") => text("软件编码", "Software encoding"),
            _ => missing,
        };
        let limit = record.send_limit.map(|(_, h)| format!("{h}p"));
        let size = record.published_size.map(|(w, h)| format!("{w} × {h}"));
        egui::Grid::new("publication-observations")
            .num_columns(2)
            .min_row_height(18.0)
            .spacing([16.0, 3.0])
            .show(ui, |ui| {
                let role = include_role.then(|| (text("角色", "Role"), text("发布", "Publisher")));
                for (label, value) in role
                    .into_iter()
                    .chain([
                        (text("来源类型", "Source type"), source),
                        (
                            text("编码格式", "Codec"),
                            record.published_codec.unwrap_or(missing),
                        ),
                    ])
                    .chain(
                        limit
                            .as_deref()
                            .map(|v| (text("最大分辨率", "Max resolution"), v)),
                    )
                    .chain([(
                        text("发送尺寸", "Sent size"),
                        size.as_deref().unwrap_or(missing),
                    )])
                    .chain(
                        developer
                            .then_some([
                                (text("请求策略", "Requested policy"), policy),
                                (
                                    text("实际编码器", "Actual encoder"),
                                    record.backend.unwrap_or(missing),
                                ),
                                (text("执行方式", "Execution"), execution),
                            ])
                            .into_iter()
                            .flatten(),
                    )
                {
                    ui.label(egui::RichText::new(label).size(13.0).color(p.muted));
                    ui.label(egui::RichText::new(value).size(13.0).color(p.text));
                    ui.end_row();
                }
                if developer {
                    let (video, audio) = record.payload_mbps();
                    for (label, rate) in [
                        (text("视频负载码率", "Video payload bitrate"), video),
                        (text("音频负载码率", "Audio payload bitrate"), audio),
                    ] {
                        ui.label(egui::RichText::new(label).size(13.0).color(p.muted));
                        let value = rate
                            .map(|v| format!("{} Mbps", moqcast_ui::v2::payload_mbps_text(v)))
                            .unwrap_or_else(|| "—".into());
                        ui.label(egui::RichText::new(value).size(13.0).color(p.text))
                            .on_hover_text(text(
                                "本机生成的媒体负载，不含传输开销。多个观看者只计一次。",
                                "Media produced here, excluding transport overhead. Counted once across all viewers.",
                            ));
                        ui.end_row();
                    }
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
            });
    };
    let label = text("共享信息", "Sharing information");
    moqcast_ui::v2::disclosure(
        ui,
        egui::Id::new("publication-information"),
        label,
        false,
        render,
    );
}

pub(crate) fn watch_failure_detail(error: Option<&str>, chinese: bool, developer: bool) -> &str {
    if developer && let Some(detail) = error {
        return detail;
    }
    if chinese {
        "请返回后重新选择共享。"
    } else {
        "Go back and select the share again."
    }
}

/// The playback owner only emits this failure after exhausting the enabled renditions.
pub(crate) fn incompatible_watch(
    error: Option<&str>,
    chinese: bool,
    relay: bool,
) -> Option<(String, &'static str)> {
    use moqcast_ui::v2::codecs::*;
    let codecs = error?
        .strip_prefix("No playable local video rendition (")?
        .strip_suffix(')')?;
    let mut formats = Vec::new();
    for raw in codecs.split(", ") {
        let Some(codec) = CodecFormat::from_label(canonical_format_label(raw)) else {
            formats.clear();
            break;
        };
        if !formats.contains(&codec) {
            formats.push(codec);
        }
    }
    Some(incompatible_watch_copy(
        locale(chinese),
        &formats,
        if relay {
            WatchReturnOrigin::Relay
        } else {
            WatchReturnOrigin::Nearby
        },
    ))
}

#[cfg(test)]
mod format_recovery_tests {
    use super::*;
    use crate::video_format::EncoderFailure::{Busy, Unavailable};

    #[derive(Default)]
    struct TestStorage(std::collections::HashMap<String, String>);

    impl eframe::Storage for TestStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            assert_eq!(
                key,
                FormatDraft::KEY,
                "the desktop only reads its sharing preference"
            );
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn remove_string(&mut self, key: &str) {
            self.0.remove(key);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn sharing_preferences_ignore_legacy_diagnostics() {
        let mut storage = TestStorage::default();
        let probe_key = "moqcast.local-codec-check.v2";
        storage.0.insert(probe_key.into(), "broken profile".into());
        assert_eq!(
            FormatDraft::from_storage(Some(&storage)).selected(),
            VideoFormat::H264
        );
        storage.0.insert(FormatDraft::KEY.into(), "H.265".into());
        let draft = FormatDraft::from_storage(Some(&storage));
        assert_eq!(draft.selected(), VideoFormat::H265);
        assert!(draft.recovery(false, None, true).is_none());
        assert_eq!(FormatDraft::selectable().len(), VideoFormat::FORMATS.len());
        draft.save(&mut storage);
        assert_eq!(storage.0[probe_key], "broken profile");
        assert_eq!(storage.0[FormatDraft::KEY], "H.265");
    }

    #[test]
    fn watch_failure_uses_localized_copy_and_preserves_developer_detail() {
        let raw = "invalid bitstream from backend";
        assert!(incompatible_watch(Some(raw), true, true).is_none());
        assert_eq!(
            watch_failure_detail(Some(raw), true, false),
            "请返回后重新选择共享。"
        );
        assert_eq!(watch_failure_detail(Some(raw), false, true), raw);
        let reason = Some("No playable local video rendition (av01.0.04M.08)");
        assert_eq!(
            incompatible_watch(reason, true, false),
            Some(("本机无法播放此 AV1 共享。".into(), "返回附近设备"))
        );
        assert_eq!(
            incompatible_watch(reason, false, true).unwrap().1,
            "Back to Relay"
        );
    }

    #[test]
    fn ordinary_mode_can_retry_h264_without_a_probe_record() {
        use moqcast_ui::v2::codecs::ShareFormatRecovery::*;
        let mut draft = FormatDraft {
            default: VideoFormat::H265,
            ..Default::default()
        };
        draft.submitted(None);
        let refusal = Some((8, Unavailable));
        assert!(matches!(
            draft.recovery(false, refusal, true),
            Some(FallbackToH264 { .. })
        ));
        assert!(matches!(
            draft.recovery(false, refusal, false),
            Some(CannotStart { .. })
        ));
        assert!(matches!(
            draft.recovery(false, Some((8, Busy)), true),
            Some(Busy { .. })
        ));
        assert_eq!(draft.selected(), VideoFormat::H265);
    }

    #[test]
    fn resolution_is_local_to_the_share_and_survives_retry() {
        let mut draft = FormatDraft::default();
        assert_eq!(draft.video().limit.bounds(), (1920, 1080));
        draft.limit = ResolutionLimit::P720;
        draft.reconcile(true, false, None);
        draft.submitted(None);
        draft.reconcile(true, true, None);
        draft.reconcile(true, false, Some((1, Busy)));
        assert_eq!(draft.video().limit.bounds(), (1280, 720));
        draft.submitted(Some((1, Busy)));
        draft.reconcile(true, true, None);
        draft.reconcile(true, false, None);
        assert_eq!(draft.video(), ShareVideo::default());
        draft.limit = ResolutionLimit::P720;
        draft.reconcile(false, false, None);
        assert_eq!(draft.video(), ShareVideo::default());
        assert!(!draft.needs_save());
    }

    #[test]
    fn recovery_only_applies_to_the_submitted_format_and_current_draft() {
        let previous = Some((3, Busy));
        let mut draft = FormatDraft {
            default: VideoFormat::H264,
            session: Some(VideoFormat::H265),
            ..Default::default()
        };
        assert_eq!(draft.failure(previous), None);
        draft.submitted(previous);
        assert_eq!(draft.failure(previous), None);
        draft.reconcile(true, true, None);
        let refusal = Some((4, Unavailable));
        draft.reconcile(true, false, refusal);
        assert_eq!(draft.selected(), VideoFormat::H265);
        assert_eq!(draft.failure(refusal), Some(Unavailable));
        draft.submitted(refusal);
        assert_eq!(draft.failure(refusal), None);
        draft.reconcile(true, true, None);
        draft.reconcile(true, false, None);
        assert_eq!(draft.selected(), VideoFormat::H264);
        assert_eq!(draft.failure(refusal), None);
    }
}
