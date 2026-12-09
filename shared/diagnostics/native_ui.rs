//! Controls shared by the three native application shells.
use eframe::egui;
use moqcast_diagnostics::media;

use crate::video_format::VideoFormat;

/// Owns only the requested media action while its optional diagnostic dialog is open.
#[derive(Default)]
pub(crate) enum FirstUse<T> {
    #[default]
    Idle,
    Prompt(T),
    Checking(T),
}

impl<T> FirstUse<T> {
    pub(crate) fn pending(&self) -> Option<&T> {
        match self {
            Self::Idle => None,
            Self::Prompt(action) | Self::Checking(action) => Some(action),
        }
    }

    pub(crate) fn offer(&mut self, action: T, missing: bool) -> Option<T> {
        if !matches!(self, Self::Idle) {
            return None;
        }
        if missing {
            *self = Self::Prompt(action);
            None
        } else {
            Some(action)
        }
    }

    pub(crate) fn poll(
        &mut self,
        ctx: &egui::Context,
        chinese: bool,
        developer: bool,
        check: &mut crate::codec_probe::Check,
        valid: impl FnOnce(&T) -> bool,
    ) -> Option<T> {
        use moqcast_ui::v2::{Action, ActionTone, Palette, dialog_header};
        let (action, checking) = match self {
            Self::Idle => return None,
            Self::Prompt(action) => (action, false),
            Self::Checking(action) => (action, true),
        };
        if !developer || !valid(action) {
            if checking {
                check.cancel("Original media request ended");
            }
            *self = Self::Idle;
            return None;
        }
        if checking && !check.running() {
            let Self::Checking(action) = std::mem::take(self) else {
                unreachable!()
            };
            return check.finished().then_some(action);
        }

        enum Choice {
            Wait,
            Start,
            Skip,
            Cancel,
        }
        let text = |zh, en| if chinese { zh } else { en };
        let modal = egui::Modal::new(egui::Id::new("first-local-codec-check"))
            .frame(Palette::new(ctx.global_style().visuals.dark_mode).dialog())
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 64.0).clamp(240.0, 440.0));
                if dialog_header(ui, text("检测本机视频能力", "Check local video codecs"), text("关闭", "Close")).clicked() {
                    return Choice::Cancel;
                }
                ui.label(if checking {
                    text("正在检测本机编解码能力…", "Checking local video codecs…")
                } else {
                    text("检测这台电脑可用的硬件和软件编解码器，结果会保存在本机。", "Check the hardware and software codecs available on this computer. Results are saved locally.")
                });
                ui.add_space(12.0);
                let mut choice = Choice::Wait;
                ui.horizontal_wrapped(|ui| {
                    let button = |ui: &mut egui::Ui, label, tone| Action {
                        label, tone, enabled: true, size: egui::vec2(130.0, 40.0)
                    }.show(ui).clicked();
                    if checking {
                        if button(ui, text("取消检测", "Cancel check"), ActionTone::Neutral) {
                            choice = Choice::Cancel;
                        }
                    } else if button(ui, text("开始检测", "Start check"), ActionTone::Primary) {
                        choice = Choice::Start;
                    } else if button(ui, text("本次跳过", "Skip this time"), ActionTone::Neutral) {
                        choice = Choice::Skip;
                    }
                });
                choice
            });
        match if modal.should_close() {
            Choice::Cancel
        } else {
            modal.inner
        } {
            Choice::Wait => None,
            Choice::Cancel => {
                if checking {
                    check.cancel("Cancelled");
                }
                *self = Self::Idle;
                None
            }
            Choice::Skip => {
                let Self::Prompt(action) = std::mem::take(self) else {
                    unreachable!()
                };
                Some(action)
            }
            Choice::Start => {
                let Self::Prompt(action) = std::mem::take(self) else {
                    unreachable!()
                };
                check.start();
                if check.running() {
                    *self = Self::Checking(action);
                }
                ctx.request_repaint();
                None
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct FormatDraft {
    default: VideoFormat,
    preference_dirty: bool,
    developer: bool,
    adapter: String,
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

    pub(crate) fn load(ctx: &eframe::CreationContext<'_>, developer: bool) -> Self {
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
        let mut draft = Self {
            default,
            adapter,
            ..Default::default()
        };
        draft.sync_mode(developer, storage);
        draft
    }

    pub(crate) fn sync_mode(&mut self, developer: bool, storage: Option<&dyn eframe::Storage>) {
        if developer == self.developer {
            return;
        }
        self.developer = developer;
        if developer {
            self.check = crate::codec_probe::Check::load(storage, self.adapter.clone());
        } else {
            // Dropping the check reaps its probe child; the active media owner is independent.
            self.check = Default::default();
        }
    }

    pub(crate) fn needs_save(&self) -> bool {
        self.preference_dirty || (self.developer && self.check.dirty)
    }

    pub(crate) fn mark_saved(&mut self) {
        self.preference_dirty = false;
        self.check.dirty = false;
    }

    pub(crate) fn save(&self, storage: &mut dyn eframe::Storage, developer: bool) {
        if developer && self.developer && self.check.dirty {
            self.check.save(storage);
        }
        storage.set_string(Self::KEY, self.default.label().into());
    }

    pub(crate) fn needs_share_check(&self, format: VideoFormat) -> bool {
        self.developer
            && !self
                .check
                .has_result(format, crate::codec_probe::Direction::Share)
    }

    pub(crate) fn needs_watch_check(&self, known_format: Option<VideoFormat>) -> bool {
        use crate::codec_probe::Direction;
        self.developer
            && match known_format {
                Some(format) => !self.check.has_result(format, Direction::Watch),
                // Before catalog arrival any advertised format may be selected. A partial
                // decode check cannot establish coverage of this broadcast.
                None => VideoFormat::FORMATS
                    .iter()
                    .any(|f| !self.check.has_result(*f, Direction::Watch)),
            }
    }

    fn selectable(&self) -> Vec<moqcast_ui::v2::codecs::CodecFormat> {
        if self.developer {
            self.check.selectable()
        } else {
            VideoFormat::FORMATS
                .iter()
                .copied()
                .map(crate::codec_probe::panel::ui_format)
                .collect()
        }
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
        let selectable = self.selectable();
        let view = self
            .check
            .view(chinese, developer, self.default, &selectable);
        let action = settings_detail_view(ui, &view, &mut self.panel);
        match action {
            Some(CodecAction::Start | CodecAction::Retest) if developer => self.check.start(),
            Some(CodecAction::Cancel) => self.check.cancel("Cancelled"),
            Some(CodecAction::SelectDefault(f)) => {
                if let Some(v) = crate::codec_probe::panel::app_format(f) {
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
        use crate::codec_probe::Direction;
        use moqcast_ui::v2::codecs::ShareFormatRecovery;
        let checked_unavailable =
            self.developer && self.check.unavailable(self.selected(), Direction::Share);
        let text = |zh, en| if chinese { zh } else { en };
        let unavailable = |reason| {
            if compatible_mode
                && self.selected() != VideoFormat::H264
                && (!self.developer || !self.check.unavailable(VideoFormat::H264, Direction::Share))
            {
                ShareFormatRecovery::FallbackToH264 { reason }
            } else if self.developer {
                ShareFormatRecovery::NoEncoder { reason }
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
        let selectable = self.selectable();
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

    #[derive(Default)]
    struct TestStorage(std::collections::HashMap<String, String>);

    impl eframe::Storage for TestStorage {
        fn get_string(&self, key: &str) -> Option<String> {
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
    fn ordinary_session_ignores_detection_storage_and_keeps_user_preference() {
        let mut storage = TestStorage::default();
        let key = "moqcast.local-codec-check.v2";
        storage.0.insert(key.into(), "broken profile".into());
        let mut draft = FormatDraft {
            default: VideoFormat::H265,
            ..Default::default()
        };
        draft.sync_mode(false, Some(&storage));
        assert!(!draft.needs_share_check(VideoFormat::H265));
        assert!(!draft.needs_watch_check(None));
        draft.save(&mut storage, false);
        assert_eq!(storage.0[key], "broken profile");
        assert_eq!(storage.0[FormatDraft::KEY], "H.265");
        draft.sync_mode(true, Some(&storage));
        assert!(draft.needs_share_check(VideoFormat::H265));
        assert!(draft.needs_watch_check(Some(VideoFormat::H265)));
        assert!(!draft.check.running());
        draft.sync_mode(false, Some(&storage));
        assert!(!draft.needs_watch_check(Some(VideoFormat::H265)));
        assert_eq!(storage.0[key], "broken profile");
    }

    #[test]
    fn first_use_preserves_the_original_target_and_discards_withdrawn_requests() {
        let mut gate = FirstUse::default();
        assert_eq!(gate.offer("ordinary", false), Some("ordinary"));
        assert!(gate.offer("original", true).is_none());
        assert!(gate.offer("second", true).is_none());
        assert_eq!(gate.pending(), Some(&"original"));
        let result = gate.poll(
            &egui::Context::default(),
            false,
            true,
            &mut Default::default(),
            |_| false,
        );
        assert_eq!(result, None);
        assert!(gate.pending().is_none());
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
        assert!(!draft.needs_share_check(VideoFormat::H265));
        assert!(!draft.needs_watch_check(None));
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
