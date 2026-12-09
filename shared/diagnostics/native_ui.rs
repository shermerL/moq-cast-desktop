//! Controls shared by the three native application shells.
use eframe::egui;
use moqcast_diagnostics::media;

use crate::video_format::VideoFormat;

#[derive(Default)]
pub(crate) struct FormatDraft {
    default: VideoFormat,
    session: Option<VideoFormat>,
    // The terminal receipt visible before submitting this draft belongs to an older attempt.
    submitted: Option<(VideoFormat, Option<u64>)>,
    sharing_active: bool,
    pub(crate) check: crate::codec_probe::Check,
    pub(crate) page: moqcast_ui::v2::codecs::SettingsSubpage,
    panel: moqcast_ui::v2::codecs::CodecPanelState,
    pub(crate) open_requested: bool,
}

impl FormatDraft {
    const KEY: &str = "moqcast.default-share-format";

    pub(crate) fn load(ctx: &eframe::CreationContext<'_>) -> Self {
        let storage = ctx.storage;
        let adapter = ctx
            .wgpu_render_state
            .as_ref()
            .map(|s| format!("{:?}", s.adapter.get_info()))
            .unwrap_or_default();
        let saved = storage.and_then(|store| store.get_string(Self::KEY));
        let default = VideoFormat::FORMATS
            .iter()
            .copied()
            .find(|format| Some(format.label()) == saved.as_deref())
            .unwrap_or_default();
        Self {
            default,
            session: None,
            submitted: None,
            sharing_active: false,
            check: crate::codec_probe::Check::load(storage, adapter),
            page: Default::default(),
            panel: Default::default(),
            open_requested: false,
        }
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage) {
        self.check.save(storage);
        storage.set_string(Self::KEY, self.default.label().into());
    }

    pub(crate) fn selected(&self) -> VideoFormat {
        self.session.unwrap_or(self.default)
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
            self.submitted = None;
        }
        self.sharing_active = active;
    }

    pub(crate) fn settings(&mut self, ui: &mut egui::Ui, chinese: bool) {
        use crate::codec_probe::panel::{locale, ui_format};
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
        developer: bool,
    ) -> Option<moqcast_ui::v2::codecs::CodecAction> {
        use moqcast_ui::v2::codecs::*;
        let selectable = self.check.selectable();
        let view = self
            .check
            .view(chinese, developer, self.default, &selectable);
        let action = settings_detail_view(ui, &view, &mut self.panel);
        match action {
            Some(CodecAction::Start | CodecAction::Retest) => self.check.start(),
            Some(CodecAction::Cancel) => self.check.cancel("Cancelled"),
            Some(CodecAction::SelectDefault(f)) => {
                if let Some(v) = crate::codec_probe::panel::app_format(f) {
                    self.default = v;
                    self.check.dirty = true;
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
        let cell = &self.check.cells[VideoFormat::FORMATS
            .iter()
            .position(|f| *f == self.selected())
            .unwrap()
            * 2];
        let checked_unavailable =
            !cell.stale && matches!(cell.last, Some(crate::codec_probe::Outcome::Unavailable(_)));
        let text = |zh, en| if chinese { zh } else { en };
        let unavailable = |reason| {
            if compatible_mode
                && self.selected() != VideoFormat::H264
                && !self.check.cells[0].stale
                && matches!(&self.check.cells[0].last, Some(crate::codec_probe::Outcome::Measured(m)) if m.passed())
            {
                ShareFormatRecovery::FallbackToH264 { reason }
            } else {
                ShareFormatRecovery::NoEncoder { reason }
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
            None if self.submitted.is_none() && checked_unavailable => {
                Some(ShareFormatRecovery::NoEncoder {
                    reason: text(
                        "本机检测时未能打开所选编码器。",
                        "The local check could not open this encoder.",
                    ),
                })
            }
            None => None,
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
        use crate::codec_probe::panel::{app_format, locale, ui_format};
        use moqcast_ui::v2::codecs::*;
        let selectable = self.check.selectable();
        let view = ShareFormatView {
            locale: locale(chinese),
            default_format: ui_format(self.default),
            session_format: ui_format(self.selected()),
            selectable_formats: &selectable,
            enabled: true,
            can_retry,
            recovery: self.recovery(chinese, receipt, compatible_mode),
        };
        match share_format_picker(ui, &view) {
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
            Some(ShareFormatAction::OpenDeviceCheck) => {
                self.page = SettingsSubpage::VideoCodecs;
                self.open_requested = true;
            }
            _ => {}
        }
        false
    }
}

pub(crate) fn sharing(ui: &mut egui::Ui, chinese: bool, include_role: bool, developer: bool) {
    let Some(record) = media::publication() else {
        return;
    };
    let text = |zh, en| if chinese { zh } else { en };
    let render = |ui: &mut egui::Ui| {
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
                        (
                            text("发送尺寸", "Sent size"),
                            size.as_deref().unwrap_or(unavailable),
                        ),
                    ])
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
        crate::codec_probe::panel::locale(chinese),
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
    fn fallback_requires_current_refusal_and_verified_compatible_encoder() {
        use crate::codec_probe::{Measurement, Outcome};
        use moqcast_ui::v2::codecs::ShareFormatRecovery::*;
        let mut draft = FormatDraft {
            default: VideoFormat::H265,
            ..Default::default()
        };
        let refusal = Some((8, Unavailable));
        draft.submitted(None);
        assert!(matches!(
            draft.recovery(false, refusal, true),
            Some(NoEncoder { .. })
        ));
        draft.check.cells[0].last = Some(Outcome::Measured(Measurement::new(
            "encoder".into(),
            "profile".into(),
            30,
            std::time::Duration::from_millis(750),
            1000,
            Some(2000),
        )));
        assert!(matches!(
            draft.recovery(false, refusal, true),
            Some(FallbackToH264 { .. })
        ));
        assert!(matches!(
            draft.recovery(
                false,
                Some((8, crate::video_format::EncoderFailure::Busy)),
                true
            ),
            Some(Busy { .. })
        ));
        assert!(matches!(
            draft.recovery(false, refusal, false),
            Some(NoEncoder { .. })
        ));
        draft.check.cells[0].stale = true;
        assert!(matches!(
            draft.recovery(false, refusal, true),
            Some(NoEncoder { .. })
        ));
        assert_eq!(draft.default, VideoFormat::H265);
        assert_eq!(draft.selected(), VideoFormat::H265);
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
