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

pub(crate) enum ShareAudience {
    Nearby(Option<String>),
    Relay,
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

    fn resolutions(&self, nearby: bool) -> &'static [ResolutionLimit] {
        use ResolutionLimit::*;
        if cfg!(target_os = "macos")
            && !(nearby && crate::relay::PublishTarget::dual_requested(self.selected()))
        {
            &[Original, P1080, P720]
        } else {
            &[P1080, P720]
        }
    }

    fn selected_limit(&self, choices: &[ResolutionLimit]) -> ResolutionLimit {
        if choices.contains(&self.limit) {
            self.limit
        } else {
            choices[0]
        }
    }

    pub(crate) fn video(&self, nearby: bool) -> ShareVideo {
        ShareVideo {
            format: self.selected(),
            limit: self.selected_limit(self.resolutions(nearby)),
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
            #[cfg(target_os = "macos")]
            Some(crate::video_format::EncoderFailure::OriginalSize) => {
                let reason = if self.selected() == VideoFormat::H264 {
                    text(
                        "无法按原始尺寸开播。请尝试 H.265、1080p 或 720p。",
                        "Could not share at original size. Try H.265, 1080p or 720p.",
                    )
                } else {
                    text(
                        "无法按原始尺寸开播。请尝试 1080p 或 720p。",
                        "Could not share at original size. Try 1080p or 720p.",
                    )
                };
                Some(ShareFormatRecovery::CannotStart { reason })
            }
            None => None,
        }
    }

    fn resolution_picker(&mut self, ui: &mut egui::Ui, chinese: bool, nearby: bool) {
        use moqcast_ui::v2::{Palette, select_with_width, settings_row};
        let p = Palette::for_ui(ui);
        let title = if chinese {
            "最大分辨率"
        } else {
            "Max resolution"
        };
        let choices = self.resolutions(nearby);
        let before = self.selected_limit(choices);
        let mut selected = before;
        settings_row(ui, title, |ui| {
            let picker = select_with_width(
                ui,
                egui::ComboBox::from_id_salt("share-resolution")
                    .selected_text(selected.label(chinese)),
                108.0,
                |ui| {
                    for &limit in choices {
                        ui.selectable_value(&mut selected, limit, limit.label(chinese));
                    }
                },
            )
            .response;
            picker.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, ui.is_enabled(), title)
            });
            let hint = match (selected, chinese) {
                (ResolutionLimit::Original, true) => "按屏幕或窗口的实际像素发送。",
                (ResolutionLimit::Original, false) => {
                    "Use the display or window’s pixel dimensions."
                }
                (_, true) => "保持画面比例，小窗口不放大。",
                (_, false) => "Keep the aspect ratio without upscaling smaller windows.",
            };
            picker.on_hover_text(hint);
            let fps = match (selected == choices[0], chinese) {
                (true, _) => "30 fps",
                (false, true) => "仅本场 · 30 fps",
                (false, false) => "This share · 30 fps",
            };
            ui.label(egui::RichText::new(fps).size(13.0).color(p.muted));
            if ui.available_width() >= if chinese { 180.0 } else { 350.0 } {
                ui.label(egui::RichText::new(hint).size(12.5).color(p.muted));
            }
        });
        if selected != before {
            self.limit = selected;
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
        audience: ShareAudience,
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
        let nearby = matches!(audience, ShareAudience::Nearby(_));
        let action = match audience {
            ShareAudience::Nearby(hint) => {
                share_format_picker_with_hint(ui, &view, hint.as_deref())
            }
            ShareAudience::Relay => share_format_picker(ui, &view),
        };
        if compatible_mode {
            self.resolution_picker(ui, chinese, nearby);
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

pub(crate) fn watch_health(generation: u64) -> Option<moqcast_ui::WatchHealthView> {
    let record = media::watch_record(generation)?;
    let health = record.health();
    let mut view = moqcast_ui::WatchHealthView {
        debounced: map_verdict(health.debounced),
        ..Default::default()
    };
    if let Some(latest) = health.latest {
        view.connection_attributed = latest.transport.attributed;
        view.rtt_ms = latest
            .transport
            .rtt_ms
            .map(|ms| ms.round().clamp(0.0, u32::MAX as f64) as u32);
        view.rtt_verdict = map_verdict(latest.transport.rtt_verdict);
        view.video_gaps_delta = latest.media.video_gaps;
        view.video_gaps_total = latest.media.video_gaps_total;
        view.audio_gaps_delta = latest.media.audio_gaps;
        view.audio_gaps_total = latest.media.audio_gaps_total;
        view.audio_underruns_delta = latest.media.audio_underruns;
        view.audio_underruns_total = latest.media.audio_underruns_total;
        view.video_errors_delta = latest.media.decode_errors;
        view.audio_errors_delta = 0;
        view.video_late_delta = latest.media.late_frames;
        view.decoded_fps = latest.media.decoded_fps;
        view.ui_fps = latest.media.ui_fps;
        view.render_evidence = match latest.media.render_evidence {
            moqcast_diagnostics::health::RenderEvidence::Unavailable => {
                moqcast_ui::RenderEvidenceState::Unavailable
            }
            moqcast_diagnostics::health::RenderEvidence::Background => {
                moqcast_ui::RenderEvidenceState::Background
            }
            moqcast_diagnostics::health::RenderEvidence::Available => {
                moqcast_ui::RenderEvidenceState::Available
            }
        };
        let mut len = 0usize;
        for signal in latest.signals {
            if len >= view.signals.len() {
                break;
            }
            view.signals[len] = map_signal(signal);
            len += 1;
        }
        view.signals_len = len;
    }
    Some(view)
}

fn map_verdict(verdict: moqcast_diagnostics::health::Verdict) -> moqcast_ui::HealthVerdict {
    use moqcast_diagnostics::health::Verdict;
    match verdict {
        Verdict::Unknown => moqcast_ui::HealthVerdict::Unknown,
        Verdict::Healthy => moqcast_ui::HealthVerdict::Healthy,
        Verdict::Degraded => moqcast_ui::HealthVerdict::Degraded,
        Verdict::Unhealthy => moqcast_ui::HealthVerdict::Unhealthy,
    }
}

fn map_signal(signal: moqcast_diagnostics::health::AnomalySignal) -> moqcast_ui::HealthSignal {
    use moqcast_diagnostics::health::AnomalySignal;
    match signal {
        AnomalySignal::HighRtt => moqcast_ui::HealthSignal::HighRtt,
        AnomalySignal::UplinkLoss => moqcast_ui::HealthSignal::UplinkLoss,
        AnomalySignal::LowHeadroom => moqcast_ui::HealthSignal::LowHeadroom,
        AnomalySignal::CreditStall => moqcast_ui::HealthSignal::CreditStall,
        AnomalySignal::StreamsEvicted => moqcast_ui::HealthSignal::StreamsEvicted,
        AnomalySignal::EncoderSkipped => moqcast_ui::HealthSignal::EncoderSkipped,
        AnomalySignal::EncoderOverloaded => moqcast_ui::HealthSignal::EncoderOverloaded,
        AnomalySignal::VideoGap => moqcast_ui::HealthSignal::VideoGap,
        AnomalySignal::AudioGap => moqcast_ui::HealthSignal::AudioGap,
        AnomalySignal::AudioUnderrun => moqcast_ui::HealthSignal::AudioUnderrun,
        AnomalySignal::DecodeError => moqcast_ui::HealthSignal::DecodeError,
        AnomalySignal::LateFrames => moqcast_ui::HealthSignal::LateFrames,
        AnomalySignal::PlayoutStall => moqcast_ui::HealthSignal::PlayoutStall,
        AnomalySignal::VideoPayloadWithoutDecode => {
            moqcast_ui::HealthSignal::VideoPayloadWithoutDecode
        }
        AnomalySignal::VideoDecodedWithoutUi => moqcast_ui::HealthSignal::VideoDecodedWithoutUi,
    }
}

fn health_verdict_text(
    verdict: moqcast_diagnostics::health::Verdict,
    chinese: bool,
) -> &'static str {
    use moqcast_diagnostics::health::Verdict;
    match (chinese, verdict) {
        (true, Verdict::Unknown) => "未知",
        (true, Verdict::Healthy) => "正常",
        (true, Verdict::Degraded) => "降级",
        (true, Verdict::Unhealthy) => "异常",
        (false, Verdict::Unknown) => "Unknown",
        (false, Verdict::Healthy) => "Healthy",
        (false, Verdict::Degraded) => "Degraded",
        (false, Verdict::Unhealthy) => "Unhealthy",
    }
}

fn health_signal_text(
    signal: moqcast_diagnostics::health::AnomalySignal,
    chinese: bool,
) -> &'static str {
    use moqcast_diagnostics::health::AnomalySignal;
    match (chinese, signal) {
        (true, AnomalySignal::HighRtt) => "高往返延迟",
        (true, AnomalySignal::UplinkLoss) => "上行丢包",
        (true, AnomalySignal::LowHeadroom) => "连接余量偏低",
        (true, AnomalySignal::CreditStall) => "发送流控阻塞",
        (true, AnomalySignal::StreamsEvicted) => "接收流被驱逐",
        (true, AnomalySignal::EncoderSkipped) => "编码跳帧",
        (true, AnomalySignal::EncoderOverloaded) => "本机编码过载",
        (true, AnomalySignal::VideoGap) => "视频流缺口",
        (true, AnomalySignal::AudioGap) => "音频流缺口",
        (true, AnomalySignal::AudioUnderrun) => "音频欠载",
        (true, AnomalySignal::DecodeError) => "解码错误",
        (true, AnomalySignal::LateFrames) => "帧迟到丢弃",
        (true, AnomalySignal::PlayoutStall) => "播放停滞",
        (true, AnomalySignal::VideoPayloadWithoutDecode) => "有入流无解码",
        (true, AnomalySignal::VideoDecodedWithoutUi) => "已解码无界面接收",
        (false, AnomalySignal::HighRtt) => "High RTT",
        (false, AnomalySignal::UplinkLoss) => "Uplink loss",
        (false, AnomalySignal::LowHeadroom) => "Low headroom",
        (false, AnomalySignal::CreditStall) => "Credit stall",
        (false, AnomalySignal::StreamsEvicted) => "Streams evicted",
        (false, AnomalySignal::EncoderSkipped) => "Encoder skipped",
        (false, AnomalySignal::EncoderOverloaded) => "Encoder overloaded",
        (false, AnomalySignal::VideoGap) => "Video gap",
        (false, AnomalySignal::AudioGap) => "Audio gap",
        (false, AnomalySignal::AudioUnderrun) => "Audio underrun",
        (false, AnomalySignal::DecodeError) => "Decode error",
        (false, AnomalySignal::LateFrames) => "Late frames",
        (false, AnomalySignal::PlayoutStall) => "Playout stall",
        (false, AnomalySignal::VideoPayloadWithoutDecode) => "Payload without decode",
        (false, AnomalySignal::VideoDecodedWithoutUi) => "Decoded without UI",
    }
}

pub(crate) fn overload_advice_copy(chinese: bool) -> &'static str {
    if chinese {
        "本机编码负载持续偏高。下次共享前，可尝试将「最大分辨率」设为 720p。"
    } else {
        "Encoding load remains high. Try setting Max resolution to 720p before your next share."
    }
}

fn render_overload_advice(
    ui: &mut egui::Ui,
    chinese: bool,
    health: &moqcast_diagnostics::health::HealthView,
) {
    // Ordinary-mode advice is strictly passive: never offer an encoder-restarting
    // downgrade button or auto-switch resolution.
    if health.suggest_720p_next_share {
        moqcast_ui::v2::notice(
            ui,
            moqcast_ui::v2::StatusTone::Warning,
            overload_advice_copy(chinese),
        );
        ui.add_space(6.0);
    }
}

pub(crate) fn sharing(ui: &mut egui::Ui, chinese: bool, include_role: bool, developer: bool) {
    let ctx = ui.ctx().clone();
    let Some(record) = media::publication_on_change(move || ctx.request_repaint()) else {
        return;
    };
    let text = |zh, en| if chinese { zh } else { en };
    let health = record.health();
    render_overload_advice(ui, chinese, &health);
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
        let limit = match record.send_limit {
            Some((_, h)) => Some(format!("{h}p")),
            None if cfg!(target_os = "macos") => {
                Some(ResolutionLimit::Original.label(chinese).to_owned())
            }
            None => None,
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
                    ui.label(
                        egui::RichText::new(text("本地健康状态", "Local health"))
                            .size(13.0)
                            .color(p.muted),
                    );
                    ui.label(
                        egui::RichText::new(health_verdict_text(health.debounced, chinese))
                            .size(13.0)
                            .color(p.text),
                    );
                    ui.end_row();

                    let (conn_value, skipped_value, signals_value) =
                        if let Some(latest) = health.latest.as_ref() {
                            let conn = if !latest.transport.attributed {
                                text("未归属", "Unattributed").to_owned()
                            } else {
                                let mut parts = Vec::new();
                                if let Some(h) = latest.transport.headroom {
                                    parts.push(format!(
                                        "{} {:.2}x ({})",
                                        text("余量", "Headroom"),
                                        h,
                                        health_verdict_text(
                                            latest.transport.headroom_verdict,
                                            chinese
                                        )
                                    ));
                                }
                                if let Some(ms) = latest.transport.rtt_ms {
                                    parts.push(format!("RTT {ms} ms"));
                                }
                                if let Some(loss) = latest.transport.loss_ratio {
                                    parts.push(format!(
                                        "{} {:.1}%",
                                        text("上行丢包", "Uplink loss"),
                                        loss * 100.0
                                    ));
                                }
                                if parts.is_empty() {
                                    health_verdict_text(latest.transport.verdict, chinese)
                                        .to_owned()
                                } else {
                                    parts.join(" · ")
                                }
                            };
                            let skipped = match (latest.media.skipped_frames, latest.media.frames) {
                                (Some(s), Some(f)) => format!(
                                    "{s} / {} ({})",
                                    f.saturating_add(s),
                                    health_verdict_text(latest.media.skipped_verdict, chinese)
                                ),
                                _ => "—".to_owned(),
                            };
                            let signals = if latest.signals.is_empty() {
                                text("无", "None").to_owned()
                            } else {
                                latest
                                    .signals
                                    .iter()
                                    .map(|s| health_signal_text(*s, chinese))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            (conn, skipped, signals)
                        } else {
                            let unknown = health_verdict_text(
                                moqcast_diagnostics::health::Verdict::Unknown,
                                chinese,
                            )
                            .to_owned();
                            (
                                unknown,
                                "—".to_owned(),
                                text("无", "None").to_owned(),
                            )
                        };
                    for (label, value) in [
                        (text("连接余量", "Connection headroom"), conn_value),
                        (text("编码跳帧", "Encoder skipped"), skipped_value),
                        (text("异常信号", "Anomaly signals"), signals_value),
                    ] {
                        ui.label(egui::RichText::new(label).size(13.0).color(p.muted));
                        ui.label(egui::RichText::new(value).size(13.0).color(p.text));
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
    fn single_track_resolution_choices_match_the_platform() {
        use ResolutionLimit::*;
        let draft = FormatDraft::default();
        if cfg!(target_os = "macos") {
            assert_eq!(draft.resolutions(false), &[Original, P1080, P720]);
            assert_eq!(draft.video(false).limit, Original);
            assert_eq!(Original.label(true), "原始尺寸");
            assert_eq!(Original.label(false), "Original");
        } else {
            assert_eq!(draft.resolutions(false), &[P1080, P720]);
            assert_eq!(draft.video(false).limit, P1080);
        }
        assert_eq!(draft.selected_limit(&[P1080, P720]), P1080);
    }

    #[test]
    fn resolution_is_local_to_the_share_and_survives_retry() {
        let mut draft = FormatDraft::default();
        assert_eq!(draft.video(false).limit, ResolutionLimit::default());
        draft.limit = ResolutionLimit::P720;
        draft.reconcile(true, false, None);
        draft.submitted(None);
        draft.reconcile(true, true, None);
        draft.reconcile(true, false, Some((1, Busy)));
        assert_eq!(draft.video(false).limit.bounds(), Some((1280, 720)));
        draft.submitted(Some((1, Busy)));
        draft.reconcile(true, true, None);
        draft.reconcile(true, false, None);
        assert_eq!(draft.video(false), ShareVideo::default());
        draft.limit = ResolutionLimit::P720;
        draft.reconcile(false, false, None);
        assert_eq!(draft.video(false), ShareVideo::default());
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

    #[test]
    fn ordinary_mode_overload_advice_is_passive_localized_and_hidden_at_720p() {
        use moqcast_diagnostics::health::{
            PublisherWindowInput, Role, SessionTracker, TransportAttribution, TransportSnapshot,
        };
        use std::time::Duration;

        let make_input =
            |sec: u64,
             frames: u64,
             skipped: u64,
             limit: (u32, u32),
             encode_time_overloaded: bool| PublisherWindowInput {
                start: Duration::from_secs(sec.saturating_sub(1)),
                end: Duration::from_secs(sec),
                age: Duration::ZERO,
                demand_active: true,
                track_key: Some("v0".into()),
                frames,
                bytes: frames * 20_000,
                keyframes: 1,
                skipped,
                target_bitrate_bps: Some(4_000_000),
                grant_bps: None,
                encode_stats: None,
                encode_time_overloaded,
                send_limit: Some(limit),
                published_size: Some(limit),
                transport: TransportSnapshot {
                    attribution: TransportAttribution::Unattributed,
                    ..Default::default()
                },
            };

        // Use a local SessionTracker rather than the process-global media::Session::publish
        // so parallel UI layout tests in the same crate never see transient publication banners.
        // Case 0: capture-only skipped replacements without confirmed encoder overload must NOT
        // surface ordinary-mode 720p advice.
        let mut tracker_capture_only = SessionTracker::new(Role::Publisher, 40);
        tracker_capture_only.observe_publisher(&make_input(1, 28, 0, (1920, 1080), false));
        tracker_capture_only.observe_publisher(&make_input(2, 56, 2, (1920, 1080), false));
        tracker_capture_only.observe_publisher(&make_input(3, 84, 4, (1920, 1080), false));
        let health_capture_only = tracker_capture_only.view();
        assert!(!health_capture_only.suggest_720p_next_share);

        // Case 1: 1080p publication with 2 consecutive confirmed encoder-overload windows triggers
        // passive 720p advice.
        let mut tracker_1080 = SessionTracker::new(Role::Publisher, 41);
        tracker_1080.observe_publisher(&make_input(1, 30, 0, (1920, 1080), false));
        tracker_1080.observe_publisher(&make_input(2, 50, 0, (1920, 1080), true));
        tracker_1080.observe_publisher(&make_input(3, 70, 0, (1920, 1080), true));
        let health_1080 = tracker_1080.view();
        assert!(health_1080.suggest_720p_next_share);

        for (chinese, expected) in [
            (true, "「最大分辨率」设为 720p"),
            (false, "Max resolution to 720p"),
        ] {
            let mut out = egui::Context::default().run_ui(Default::default(), |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    render_overload_advice(ui, chinese, &health_1080);
                });
            });
            let texts: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains(expected)),
                "missing passive 720p advice for chinese={chinese}: {texts:?}"
            );
            out.textures_delta.clear();
        }

        // Case 2: 720p publication must never repeat the 720p suggestion even under overload.
        let mut tracker_720 = SessionTracker::new(Role::Publisher, 42);
        tracker_720.observe_publisher(&make_input(1, 30, 0, (1280, 720), false));
        tracker_720.observe_publisher(&make_input(2, 50, 0, (1280, 720), true));
        tracker_720.observe_publisher(&make_input(3, 70, 0, (1280, 720), true));
        let health_720 = tracker_720.view();
        assert!(!health_720.suggest_720p_next_share);

        let mut out = egui::Context::default().run_ui(Default::default(), |root| {
            egui::CentralPanel::default().show(root, |ui| {
                render_overload_advice(ui, false, &health_720);
            });
        });
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !texts.iter().any(|t| t.contains("720p")),
            "720p share must not suggest 720p: {texts:?}"
        );
        out.textures_delta.clear();
    }
}
