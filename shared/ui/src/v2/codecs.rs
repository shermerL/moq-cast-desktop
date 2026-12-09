//! Video codec capabilities, default sharing format, and session format controls (D1–D4).
//!
//! This module provides business-neutral `egui` presentation primitives shared by the
//! macOS, Windows, and Linux desktop shells. Platform crates retain ownership of
//! persisted storage, probe subprocesses, active media sessions, and navigation state.

use crate::PlayerInfoLocale;
use egui::{
    Align, Color32, ComboBox, Context, Frame, Id, Key, Layout, Margin, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2, vec2,
};

use super::{
    Action, ActionTone, Icon, Palette, StatusTone, icon_button, notice, select_with_width,
    settings_row,
};

/// Video formats supported by Desktop v0.9.0 in fixed product order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CodecFormat {
    /// H.264 / AVC (default compatible format).
    #[default]
    H264,
    /// H.265 / HEVC.
    H265,
    /// AV1.
    Av1,
    /// VP8.
    Vp8,
    /// VP9.
    Vp9,
}

impl CodecFormat {
    /// Fixed five-row product display order: H.264, H.265, AV1, VP8, VP9.
    pub const ALL: [Self; 5] = [Self::H264, Self::H265, Self::Av1, Self::Vp8, Self::Vp9];

    /// Canonical user-facing format name used identically in Chinese and English.
    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265",
            Self::Av1 => "AV1",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
        }
    }

    /// Parses a canonical format label (for example from persisted preferences).
    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim() {
            "H.264" => Some(Self::H264),
            "H.265" => Some(Self::H265),
            "AV1" => Some(Self::Av1),
            "VP8" => Some(Self::Vp8),
            "VP9" => Some(Self::Vp9),
            _ => None,
        }
    }
}

/// Direction column in the 5×2 local device capability matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodecDirection {
    /// Local screen-share encoding capability.
    ShareEncode,
    /// Local playback decoding capability.
    WatchDecode,
}

impl CodecDirection {
    /// Localized column label.
    pub const fn label(self, locale: PlayerInfoLocale) -> &'static str {
        match (self, locale) {
            (Self::ShareEncode, PlayerInfoLocale::Chinese) => "共享编码",
            (Self::ShareEncode, PlayerInfoLocale::English) => "Share encode",
            (Self::WatchDecode, PlayerInfoLocale::Chinese) => "观看解码",
            (Self::WatchDecode, PlayerInfoLocale::English) => "Watch decode",
        }
    }
}

/// Coordinates of one read-only cell in the 5×2 capability matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CodecCellId {
    /// Video format row.
    pub format: CodecFormat,
    /// Encode or decode column.
    pub direction: CodecDirection,
}

/// Observed capability state for one `(format, direction)` cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CodecCapabilityStatus {
    /// Never tested on this machine, or only system-reported as a candidate.
    #[default]
    Untested,
    /// Currently running a local probe for this cell.
    Running,
    /// Produced valid frames and met the target specification.
    Passed,
    /// Produced valid frames but did not meet the target specification (for example below 30 fps).
    BelowTarget,
    /// Confirmed no usable local path for this format and direction.
    Unavailable,
    /// Temporarily contended by an active session or external resource lock.
    Busy,
    /// Probe was cancelled or timed out before finishing this cell.
    Incomplete,
    /// Cached result invalidated by a reliable environment change; manual recheck advised.
    Recheck,
}

impl CodecCapabilityStatus {
    /// Concise cell status text for the given locale and optional target FPS.
    pub fn short_label(self, locale: PlayerInfoLocale, target_fps: Option<u32>) -> String {
        match (self, locale) {
            (Self::Untested, PlayerInfoLocale::Chinese) => "未检测".to_owned(),
            (Self::Untested, PlayerInfoLocale::English) => "Not checked".to_owned(),
            (Self::Running, PlayerInfoLocale::Chinese) => "检测中".to_owned(),
            (Self::Running, PlayerInfoLocale::English) => "Checking".to_owned(),
            (Self::Passed, PlayerInfoLocale::Chinese) => "可用".to_owned(),
            (Self::Passed, PlayerInfoLocale::English) => "Available".to_owned(),
            (Self::BelowTarget, PlayerInfoLocale::Chinese) => match target_fps {
                Some(fps) if fps > 0 => format!("未达 {fps} fps"),
                _ => "未达标".to_owned(),
            },
            (Self::BelowTarget, PlayerInfoLocale::English) => match target_fps {
                Some(fps) if fps > 0 => format!("Below {fps} fps"),
                _ => "Below target".to_owned(),
            },
            (Self::Unavailable, PlayerInfoLocale::Chinese) => "不可用".to_owned(),
            (Self::Unavailable, PlayerInfoLocale::English) => "Unavailable".to_owned(),
            (Self::Busy, PlayerInfoLocale::Chinese) => "使用中".to_owned(),
            (Self::Busy, PlayerInfoLocale::English) => "In use".to_owned(),
            (Self::Incomplete, PlayerInfoLocale::Chinese) => "检测未完成".to_owned(),
            (Self::Incomplete, PlayerInfoLocale::English) => "Incomplete".to_owned(),
            (Self::Recheck, PlayerInfoLocale::Chinese) => "待复测".to_owned(),
            (Self::Recheck, PlayerInfoLocale::English) => "Recheck".to_owned(),
        }
    }

    /// Semantic tone used to tint the indicator and status text.
    pub const fn tone(self) -> StatusTone {
        match self {
            Self::Untested | Self::Incomplete => StatusTone::Neutral,
            Self::Running => StatusTone::Busy,
            Self::Passed => StatusTone::Success,
            Self::BelowTarget | Self::Busy | Self::Recheck => StatusTone::Warning,
            Self::Unavailable => StatusTone::Error,
        }
    }
}

/// Preserved last valid observation, kept separate from running or interrupted states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecLastValid<'a> {
    /// Last verified status (for example `Passed`, `BelowTarget`, or `Unavailable`).
    pub status: CodecCapabilityStatus,
    /// Specification tested for that valid result (for example `"1080p · 30 fps"`).
    pub spec: &'a str,
}

/// Technical probe telemetry shown only when `developer_mode` is enabled.
///
/// Ordinary mode never reads or paints any field from this struct.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CodecDeveloperDetails<'a> {
    /// Actual backend observed by the probe (for example `"VideoToolbox"`, `"libaom"`).
    pub backend: Option<&'a str>,
    /// Evidenced execution class supplied by the caller; the UI never guesses hardware status.
    pub execution: Option<&'a str>,
    /// Graphics adapter or device name when reported.
    pub adapter: Option<&'a str>,
    /// Driver version reported for the media adapter.
    pub driver: Option<&'a str>,
    /// Codec profile / bit-depth summary when reported.
    pub profile: Option<&'a str>,
    /// Measured specification string (for example `"1920×1080 · 30 fps"`).
    pub spec: Option<&'a str>,
    /// Actual frames encoded or decoded during the probe.
    pub frames: Option<u32>,
    /// Probe elapsed duration in milliseconds.
    pub elapsed_ms: Option<u64>,
    /// Measured throughput in frames per second, if computed by the probe.
    pub measured_fps: Option<f32>,
    /// Encoded or decoded payload size in bytes, when available.
    pub payload_bytes: Option<u64>,
    /// Measured bitrate in kbps, when available.
    pub bitrate_kbps: Option<u32>,
    /// Optional raw error or diagnostic note for developers.
    pub detail: Option<&'a str>,
}

/// Result for one explicitly requested execution path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodecPathView<'a> {
    /// State of the independently tested path.
    pub status: CodecCapabilityStatus,
    /// Measurement and evidence returned for that path.
    pub developer: CodecDeveloperDetails<'a>,
}

/// Read-only view model for one cell in the 5×2 capability matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CodecCellView<'a> {
    /// Current observed status.
    pub status: CodecCapabilityStatus,
    /// Target or measured specification label (for example `"1080p · 30 fps"`).
    pub spec: &'a str,
    /// Short user-facing reason shown in the detail panel (no backend names or hardware claims).
    pub reason: &'a str,
    /// Preserved last valid result kept separate from running, busy, cancelled, or stale states.
    pub last_valid: Option<CodecLastValid<'a>>,
    /// Developer-only technical telemetry, ignored unless `developer_mode == true`.
    pub developer: Option<CodecDeveloperDetails<'a>>,
    /// Separate hardware and software results, in that order.
    pub paths: Option<[CodecPathView<'a>; 2]>,
}

impl<'a> CodecCellView<'a> {
    /// Creates a default untested cell view for the given specification.
    pub const fn untested(spec: &'a str) -> Self {
        Self {
            status: CodecCapabilityStatus::Untested,
            spec,
            reason: "",
            last_valid: None,
            developer: None,
            paths: None,
        }
    }
}

/// One row (one format, both encode and decode cells) of the 5×2 capability matrix.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodecRowView<'a> {
    /// Video format represented by this row.
    pub format: CodecFormat,
    /// Share encode column cell.
    pub encode: CodecCellView<'a>,
    /// Watch decode column cell.
    pub decode: CodecCellView<'a>,
}

impl<'a> CodecRowView<'a> {
    /// Creates an untested row for one format.
    pub const fn untested(format: CodecFormat, spec: &'a str) -> Self {
        Self {
            format,
            encode: CodecCellView::untested(spec),
            decode: CodecCellView::untested(spec),
        }
    }

    /// Creates the canonical five untested rows in fixed product order.
    pub const fn all_untested(spec: &'a str) -> [Self; 5] {
        [
            Self::untested(CodecFormat::H264, spec),
            Self::untested(CodecFormat::H265, spec),
            Self::untested(CodecFormat::Av1, spec),
            Self::untested(CodecFormat::Vp8, spec),
            Self::untested(CodecFormat::Vp9, spec),
        ]
    }

    /// Returns the cell for the requested direction.
    pub const fn cell(&self, direction: CodecDirection) -> &CodecCellView<'a> {
        match direction {
            CodecDirection::ShareEncode => &self.encode,
            CodecDirection::WatchDecode => &self.decode,
        }
    }
}

/// Progress snapshot while a local capability probe is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecProbeProgress {
    /// Cell currently being probed.
    pub current: CodecCellId,
    /// Completed step count in `0..=total`.
    pub completed: u8,
    /// Total number of steps (typically 10 for 5 formats × 2 directions).
    pub total: u8,
}

/// Overall lifecycle state of the local capability probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodecProbeState {
    /// No probe has run yet and no completed cache is loaded.
    #[default]
    Idle,
    /// A probe is actively running in the background.
    Running(CodecProbeProgress),
    /// A probe completed all cells (or cached results exist; primary action is retest).
    Completed,
    /// A probe was cancelled or ended early while preserving completed/last-valid results.
    Cancelled,
}

/// Single-container drill-down subpage inside `v2::settings_dialog` (D1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSubpage {
    /// Settings home page.
    #[default]
    Home,
    /// Video codecs and local capability check detail page.
    VideoCodecs,
}

/// Lightweight UI-only selection state for the capability detail view.
///
/// Holds no media, probe subprocess, or network ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecPanelState {
    /// Currently selected cell in the 5×2 capability table.
    pub selected: CodecCellId,
}

impl Default for CodecPanelState {
    fn default() -> Self {
        Self {
            selected: CodecCellId {
                format: CodecFormat::H264,
                direction: CodecDirection::ShareEncode,
            },
        }
    }
}

/// Read-only view model for the Settings → Video Codecs detail view.
#[derive(Clone, Copy, Debug)]
pub struct CodecCapabilitiesView<'a> {
    /// Active UI language.
    pub locale: PlayerInfoLocale,
    /// Saved default sharing format (persisted by platform `FormatDraft`).
    pub default_format: CodecFormat,
    /// Formats selectable as the default sharing format.
    ///
    /// Pass `&CodecFormat::ALL` when all five formats are selectable; an empty slice
    /// means no formats are currently selectable and disables the selector.
    pub selectable_formats: &'a [CodecFormat],
    /// Target specification label displayed beside the table header (for example `"1080p · 30 fps"`).
    pub target_spec: &'a str,
    /// Optional target FPS used for concise below-target cell labels (for example `Some(30)`).
    pub target_fps: Option<u32>,
    /// Current local probe lifecycle state.
    pub probe: CodecProbeState,
    /// Fixed five-format rows in product order: `[H.264, H.265, AV1, VP8, VP9]`.
    pub rows: [CodecRowView<'a>; 5],
    /// True when the application currently owns an active share or watch session.
    ///
    /// Prevents starting a probe that could contend with or interrupt the active session.
    pub session_busy: bool,
    /// Mirrors the application's existing Developer Mode switch.
    ///
    /// Controls visibility of technical details only; never exposes a watch decoder selector.
    pub developer_mode: bool,
}

/// Explicit user actions emitted by the Settings → Video Codecs view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecAction {
    /// Navigate back to Settings home inside the same dialog container.
    Back,
    /// Dismiss the settings dialog without interrupting media or discovery.
    CloseDialog,
    /// Save a new default sharing format (applies to the next session).
    SelectDefault(CodecFormat),
    /// Start an initial local capability check.
    Start,
    /// Re-run local capability check after completion, cancellation, or stale cache.
    Retest,
    /// Cancel an in-progress local capability check.
    Cancel,
}

/// Actions emitted by [`settings_detail_header`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetailHeaderResponse {
    /// Return to Settings home.
    pub back: bool,
    /// Dismiss the settings dialog without interrupting media.
    pub close: bool,
}

/// Optional start-failure recovery banner shown inside [`share_format_picker`] (D3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareFormatRecovery<'a> {
    /// Selected encoder could not start while H.264 fallback is confirmed available.
    FallbackToH264 {
        /// Short user-facing reason while preserving the current draft.
        reason: &'a str,
    },
    /// Encoder is temporarily occupied; user can retry without losing the draft.
    Busy {
        /// Short user-facing reason.
        reason: &'a str,
    },
    /// No encoder opened for this format during an ordinary media session.
    CannotStart {
        /// Localized explanation, without diagnostic actions.
        reason: &'a str,
    },
    /// No usable encoder path; user can open Settings → Video Codecs.
    NoEncoder {
        /// Short user-facing reason.
        reason: &'a str,
    },
}

/// Read-only view model for the pre-share video format selector (D3).
#[derive(Clone, Copy, Debug)]
pub struct ShareFormatView<'a> {
    /// Active UI language.
    pub locale: PlayerInfoLocale,
    /// Persisted default sharing format.
    pub default_format: CodecFormat,
    /// Current draft format for this session (`FormatDraft::selected()`).
    pub session_format: CodecFormat,
    /// Formats selectable on this build.
    ///
    /// Pass `&CodecFormat::ALL` when all five formats are selectable; an empty slice
    /// means no formats are currently selectable and disables the selector.
    pub selectable_formats: &'a [CodecFormat],
    /// Whether changing format is currently permitted (false while sharing is active).
    pub enabled: bool,
    /// Whether the current source and destination permit starting this share.
    pub can_retry: bool,
    /// Optional start-failure recovery notice while preserving the share draft.
    pub recovery: Option<ShareFormatRecovery<'a>>,
}

/// Explicit user actions emitted by [`share_format_picker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareFormatAction {
    /// Override video format for this session only (does not overwrite default).
    SelectSession(CodecFormat),
    /// Switch the current draft to H.264 so the user can confirm starting share.
    UseH264ForSession,
    /// Retry starting share with the preserved draft.
    RetryStart,
    /// Open Settings → Video Codecs to inspect local capabilities.
    OpenDeviceCheck,
}

/// Origin surface for watch incompatible return action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchReturnOrigin {
    /// Return to Nearby devices list.
    Nearby,
    /// Return to Relay broadcasts list.
    Relay,
}

/// Normalizes raw codec identifiers (for example `avc3.42e01e`, `hvc1.1.6.L93`, `av01.0.04M.08`)
/// to canonical user-facing format labels (`H.264`, `H.265`, `AV1`, `VP8`, `VP9`).
pub fn canonical_format_label(raw_codec: &str) -> &str {
    let codec = raw_codec.trim();
    let prefix = codec.split('.').next().unwrap_or("");
    if prefix.eq_ignore_ascii_case("avc1")
        || prefix.eq_ignore_ascii_case("avc3")
        || prefix.eq_ignore_ascii_case("h264")
        || codec.eq_ignore_ascii_case("h.264")
    {
        "H.264"
    } else if prefix.eq_ignore_ascii_case("hev1")
        || prefix.eq_ignore_ascii_case("hvc1")
        || prefix.eq_ignore_ascii_case("h265")
        || codec.eq_ignore_ascii_case("h.265")
        || prefix.eq_ignore_ascii_case("hevc")
    {
        "H.265"
    } else if prefix.eq_ignore_ascii_case("av01") || prefix.eq_ignore_ascii_case("av1") {
        "AV1"
    } else if prefix.eq_ignore_ascii_case("vp08") || prefix.eq_ignore_ascii_case("vp8") {
        "VP8"
    } else if prefix.eq_ignore_ascii_case("vp09") || prefix.eq_ignore_ascii_case("vp9") {
        "VP9"
    } else {
        raw_codec
    }
}

/// Builds concise bilingual title and single return action text for an incompatible watch stream,
/// ready to pass directly into [`super::canvas_message`].
pub fn incompatible_watch_copy(
    locale: PlayerInfoLocale,
    remote_formats: &[CodecFormat],
    origin: WatchReturnOrigin,
) -> (String, &'static str) {
    let title = match (remote_formats, locale) {
        ([single], PlayerInfoLocale::Chinese) => {
            format!("本机无法播放此 {} 共享。", single.label())
        }
        ([single], PlayerInfoLocale::English) => {
            format!("This device can’t play this {} stream.", single.label())
        }
        (_, PlayerInfoLocale::Chinese) => "本机无法播放此共享的视频格式。".to_owned(),
        (_, PlayerInfoLocale::English) => {
            "This device can’t play the video formats in this stream.".to_owned()
        }
    };
    let action = match (origin, locale) {
        (WatchReturnOrigin::Nearby, PlayerInfoLocale::Chinese) => "返回附近设备",
        (WatchReturnOrigin::Nearby, PlayerInfoLocale::English) => "Back to Nearby",
        (WatchReturnOrigin::Relay, PlayerInfoLocale::Chinese) => "返回 Relay",
        (WatchReturnOrigin::Relay, PlayerInfoLocale::English) => "Back to Relay",
    };
    (title, action)
}

/// Single-line entry row placed on the Settings home page (D1).
///
/// Displays the saved default sharing format summary (for example `共享格式 · H.264`)
/// and returns `true` when activated to open the Video Codecs subpage inside the same dialog.
pub fn settings_entry_row(
    ui: &mut Ui,
    locale: PlayerInfoLocale,
    default_format: CodecFormat,
) -> bool {
    let p = Palette::for_ui(ui);
    let title_str = text(locale, "视频编解码", "Video codecs");
    let summary_str = match locale {
        PlayerInfoLocale::Chinese => format!("共享格式 · {}", default_format.label()),
        PlayerInfoLocale::English => format!("Sharing format · {}", default_format.label()),
    };

    let width = ui.available_width().max(1.0);
    let title_galley = WidgetText::from(
        RichText::new(title_str)
            .size(14.0)
            .variation(b"wght", 500.0)
            .color(p.text),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    );
    let summary_galley = WidgetText::from(RichText::new(&summary_str).size(13.0).color(p.muted))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::FontSelection::Default,
        );

    let chevron_size = 16.0;
    let inline_needed =
        title_galley.size().x + 16.0 + summary_galley.size().x + 6.0 + chevron_size + 12.0;
    let stacked = width < inline_needed;
    let height = if stacked {
        (title_galley.size().y + summary_galley.size().y + 24.0).max(68.0)
    } else {
        (title_galley.size().y.max(summary_galley.size().y) + 28.0).max(56.0)
    };

    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let response = ui.interact(rect, settings_entry_id(), Sense::click());
    let highlight_rect = rect.shrink2(vec2(0.0, 4.0));
    if response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(highlight_rect, 8, p.surface.lerp_to_gamma(p.accent, 0.14));
    } else if response.hovered() {
        ui.painter().rect_filled(highlight_rect, 8, p.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            highlight_rect.shrink(1.0),
            8,
            Stroke::new(2.0, p.accent),
            StrokeKind::Inside,
        );
    }

    let chevron_rect = Rect::from_center_size(
        pos2(rect.right() - 6.0 - chevron_size * 0.5, rect.center().y),
        vec2(chevron_size, chevron_size),
    );
    let chevron_tint = if response.hovered() || response.has_focus() {
        p.text
    } else {
        p.muted
    };
    Icon::ChevronRight.paint(ui, chevron_rect, chevron_tint);

    if stacked {
        let content_top =
            rect.center().y - (title_galley.size().y + 4.0 + summary_galley.size().y) * 0.5;
        ui.painter().galley(
            pos2(rect.left() + 4.0, content_top),
            title_galley.clone(),
            p.text,
        );
        ui.painter().galley(
            pos2(rect.left() + 4.0, content_top + title_galley.size().y + 4.0),
            summary_galley,
            p.muted,
        );
    } else {
        let title_pos = pos2(
            rect.left() + 4.0,
            rect.center().y - title_galley.size().y * 0.5,
        );
        ui.painter().galley(title_pos, title_galley, p.text);
        let summary_pos = pos2(
            chevron_rect.left() - 6.0 - summary_galley.size().x,
            rect.center().y - summary_galley.size().y * 0.5,
        );
        ui.painter().galley(summary_pos, summary_galley, p.muted);
    }

    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, p.border),
    );

    let a11y = format!("{title_str}: {summary_str}");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &a11y));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Fixed header for the Video Codecs subpage inside `v2::settings_dialog` (D1).
///
/// Renders `← Settings / Video codecs` on the left and a neutral `×` close button on the right.
pub fn settings_detail_header(ui: &mut Ui, locale: PlayerInfoLocale) -> DetailHeaderResponse {
    let p = Palette::for_ui(ui);
    let back_label = text(locale, "设置", "Settings");
    let title_label = text(locale, "视频编解码", "Video codecs");
    let close_label = text(locale, "关闭设置", "Close settings");

    let mut out = DetailHeaderResponse::default();
    let header_width = ui.available_width().max(120.0);
    let row_resp = ui.allocate_ui_with_layout(
        vec2(header_width, 40.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            out.back = dialog_back_button(ui, back_label, p).clicked();
            ui.label(RichText::new("/").size(14.0).color(p.border));
            let title_max = (ui.available_width() - 48.0).max(40.0);
            ui.allocate_ui_with_layout(
                vec2(title_max, 40.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(title_label)
                                .size(16.0)
                                .variation(b"wght", 600.0)
                                .color(p.text),
                        )
                        .truncate(),
                    )
                    .on_hover_text(title_label);
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                out.close = icon_button(ui, Icon::Close, close_label).clicked();
            });
        },
    );

    ui.add_space(6.0);
    let divider_y = row_resp.response.rect.bottom() + 4.0;
    ui.painter().line_segment(
        [
            pos2(row_resp.response.rect.left(), divider_y),
            pos2(row_resp.response.rect.right(), divider_y),
        ],
        Stroke::new(1.0, p.border),
    );
    ui.add_space(6.0);
    out
}

/// Applies Esc drill-up and modal-close transitions for a single-container settings dialog (D1).
///
/// - Pressing `Esc` on `VideoCodecs` returns to `Home` without closing Settings or touching media.
/// - Clicking `Back` returns to `Home`.
/// - Clicking `×` or clicking outside the modal closes Settings and resets `subpage` to `Home`.
pub fn apply_modal_navigation(
    ctx: &Context,
    modal_should_close: bool,
    action: Option<CodecAction>,
    settings_open: &mut bool,
    subpage: &mut SettingsSubpage,
) {
    if action == Some(CodecAction::Back) {
        *subpage = SettingsSubpage::Home;
        return;
    }
    if action == Some(CodecAction::CloseDialog) {
        *settings_open = false;
        *subpage = SettingsSubpage::Home;
        return;
    }
    if modal_should_close {
        let escape_pressed = ctx.input(|i| i.key_pressed(Key::Escape));
        if *subpage == SettingsSubpage::VideoCodecs && escape_pressed {
            *subpage = SettingsSubpage::Home;
        } else {
            *settings_open = false;
            *subpage = SettingsSubpage::Home;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DetailJumpState {
    show_bar: bool,
    pending_scroll_y: Option<f32>,
}

/// Complete Video Codecs subpage designed to live directly inside [`super::settings_dialog`].
///
/// Keeps the back/close header pinned while the body scrolls independently with a reserved gutter.
pub fn settings_detail_view(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    state: &mut CodecPanelState,
) -> Option<CodecAction> {
    let header = settings_detail_header(ui, view.locale);
    let mut action = if header.close {
        Some(CodecAction::CloseDialog)
    } else if header.back {
        Some(CodecAction::Back)
    } else {
        None
    };

    // Consume Escape while on the VideoCodecs subpage (unless a ComboBox popup is open)
    // so pressing Esc drills up to Settings Home instead of dismissing the entire dialog.
    if action.is_none()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
    {
        action = Some(CodecAction::Back);
    }

    let jump_id = ui.make_persistent_id("v2-codecs-detail-jump-state");
    let mut jump = ui.ctx().data(|data| {
        data.get_temp::<DetailJumpState>(jump_id)
            .unwrap_or_default()
    });
    if action.is_some() {
        jump = DetailJumpState::default();
    }

    let full_body_top = ui.cursor().top();
    let full_body_height = ui.available_height().max(0.0);
    let full_body_bottom = full_body_top + full_body_height;
    let bar_height = 50.0;
    let scroll_max_height = if jump.show_bar {
        (full_body_height - bar_height).max(80.0)
    } else {
        full_body_height.max(80.0)
    };

    let mut detail_rect = Rect::NOTHING;
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("v2-codecs-detail-scroll")
        .auto_shrink([false, true])
        .max_height(scroll_max_height);
    if let Some(target_y) = jump.pending_scroll_y.take() {
        scroll = scroll.vertical_scroll_offset(target_y);
    }
    let scroll_output = scroll.show(ui, |ui| {
        let (body_action, card_rect) = capabilities_body_with_detail_rect(ui, view, state);
        detail_rect = card_rect;
        if action.is_none() {
            action = body_action;
        }
    });

    let viewport_top = scroll_output.inner_rect.top();
    let detail_content_y =
        (detail_rect.top() - viewport_top + scroll_output.state.offset.y).max(0.0);
    let detail_fully_visible = detail_rect.is_positive()
        && detail_rect.top() >= viewport_top - 1.0
        && detail_rect.bottom() <= full_body_bottom + 1.0;
    let detail_starts_below_top = detail_rect.top() > viewport_top + 4.0;
    let can_scroll_further =
        scroll_output.state.offset.y + full_body_height < scroll_output.content_size.y - 1.0;
    let needs_bar = action.is_none()
        && detail_rect.is_positive()
        && !detail_fully_visible
        && detail_starts_below_top
        && can_scroll_further;

    if view.developer_mode && jump.show_bar && action.is_none() {
        let p = Palette::for_ui(ui);
        let sep_rect = ui.available_rect_before_wrap();
        ui.painter().line_segment(
            [sep_rect.left_top(), pos2(sep_rect.right(), sep_rect.top())],
            Stroke::new(1.0, p.border),
        );
        ui.add_space(8.0);
        let selected_summary = format!(
            "{} · {}",
            state.selected.format.label(),
            state.selected.direction.label(view.locale)
        );
        let jump_label = text(view.locale, "查看说明 ↓", "View details ↓");
        let row_w = ui.available_width().max(120.0);
        ui.allocate_ui_with_layout(
            vec2(row_w, 40.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                let resp = (Action {
                    label: jump_label,
                    size: vec2(120.0, 40.0),
                    enabled: true,
                    tone: ActionTone::Neutral,
                })
                .show(ui);
                if resp.clicked() {
                    jump.pending_scroll_y = Some(detail_content_y);
                    ui.ctx().request_repaint();
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&selected_summary).size(12.5).color(p.muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&selected_summary);
                });
            },
        );
    }

    let next_state = DetailJumpState {
        show_bar: needs_bar,
        pending_scroll_y: jump.pending_scroll_y,
    };
    if next_state.show_bar != jump.show_bar || next_state.pending_scroll_y.is_some() {
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|data| {
        data.insert_temp(jump_id, next_state);
    });

    action
}

/// Renders the scrollable body of Settings → Video Codecs:
/// 1. Default sharing format selector (D3, auto-saved for next session)
/// 2. Device capabilities header (`1080p · 30 fps` + Start/Cancel/Retest)
/// 3. Active-session contention guard notice (when `session_busy == true`)
/// 4. Read-only clickable 5×2 capability matrix (`H.264`, `H.265`, `AV1`, `VP8`, `VP9`)
/// 5. Selected cell detail card (ordinary reason + last valid + developer-only telemetry)
pub fn capabilities_body(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    state: &mut CodecPanelState,
) -> Option<CodecAction> {
    capabilities_body_with_detail_rect(ui, view, state).0
}

fn capabilities_body_with_detail_rect(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    state: &mut CodecPanelState,
) -> (Option<CodecAction>, Rect) {
    let p = Palette::for_ui(ui);
    let locale = view.locale;
    let mut action = None;

    ui.spacing_mut().item_spacing.y = 8.0;

    // 1. Default sharing format (D3 + Item 31 B)
    let selectable = view.selectable_formats;
    let mut chosen_default = view.default_format;
    let empty_label = text(locale, "无可用格式", "No available format");
    settings_row(
        ui,
        text(locale, "默认共享格式", "Default sharing format"),
        |ui| {
            let can_select = !selectable.is_empty();
            let selected_text = if can_select {
                chosen_default.label()
            } else {
                empty_label
            };
            let combo_w = codec_select_width(ui, selectable, empty_label);
            ui.add_enabled_ui(can_select, |ui| {
                select_with_width(
                    ui,
                    ComboBox::from_id_salt("v2-default-share-codec").selected_text(selected_text),
                    combo_w,
                    |ui| {
                        for &fmt in selectable {
                            ui.selectable_value(&mut chosen_default, fmt, fmt.label());
                        }
                    },
                );
            });
        },
    );
    if !selectable.is_empty() && chosen_default != view.default_format {
        action = Some(CodecAction::SelectDefault(chosen_default));
    }

    ui.add(
        egui::Label::new(
            RichText::new(text(
                locale,
                "自动保存，下一场 Nearby 与 Relay 共享生效。开播前可临时改为仅本场。",
                "Saved automatically for the next Nearby or Relay share. Can be overridden per session.",
            ))
            .size(12.5)
            .color(p.muted),
        )
        .wrap(),
    );

    if !view.developer_mode {
        return (action, Rect::NOTHING);
    }

    if let Some(default_row) = view.rows.iter().find(|r| r.format == view.default_format)
        && matches!(
            default_row.encode.status,
            CodecCapabilityStatus::Unavailable | CodecCapabilityStatus::Recheck
        )
    {
        let keep_note = match locale {
            PlayerInfoLocale::Chinese => format!(
                "已保留所选格式 {}；下次开播前将按当前本机能力核验。",
                view.default_format.label()
            ),
            PlayerInfoLocale::English => format!(
                "{} is kept and will be verified against current device capability before sharing.",
                view.default_format.label()
            ),
        };
        ui.add(egui::Label::new(RichText::new(keep_note).size(12.5).color(p.warning)).wrap());
    }

    ui.add_space(2.0);

    // 2. Device capabilities header & probe action (D2)
    let probe_action = paint_capabilities_header(ui, view, p);
    if action.is_none() {
        action = probe_action;
    }

    // Active-session contention warning: never interrupts active share/watch
    if view.session_busy {
        notice(
            ui,
            StatusTone::Warning,
            text(
                locale,
                "当前正在共享或观看，可能争用编解码资源；请结束本场后再检测。",
                "An active share or watch session may contend for codec resources. Stop the session before checking.",
            ),
        );
    }

    // 3. 5×2 read-only clickable capability grid (D2)
    paint_capability_table(ui, view, state, p);

    // 4. Selected cell detail card (D2 + D4)
    let detail_rect = paint_cell_detail_card(ui, view, state.selected, p);

    (action, detail_rect)
}

/// Reusable pre-share video format selector for Nearby and Relay share setup pages (D3).
///
/// Displays the session format dropdown, a `"仅本场 / This session only"` badge when
/// overridden from the saved default, a concise H.264 compatibility note for non-H.264
/// formats, and optional start-failure recovery notices without discarding the draft.
pub fn share_format_picker(ui: &mut Ui, view: &ShareFormatView<'_>) -> Option<ShareFormatAction> {
    let p = Palette::for_ui(ui);
    let locale = view.locale;
    let mut action = None;

    if let Some(recovery) = view.recovery {
        let recovery_action = paint_share_recovery_notice(ui, locale, recovery, view.can_retry, p);
        if action.is_none() {
            action = recovery_action;
        }
        ui.add_space(4.0);
    }

    let selectable = view.selectable_formats;
    let can_select = view.enabled && !selectable.is_empty();
    let mut selected = view.session_format;
    let empty_label = text(locale, "无可用格式", "No available format");
    let selected_text = if selectable.is_empty() {
        empty_label
    } else {
        selected.label()
    };
    settings_row(ui, text(locale, "视频格式", "Video format"), |ui| {
        let combo_w = codec_select_width(ui, selectable, empty_label);
        ui.add_enabled_ui(can_select, |ui| {
            select_with_width(
                ui,
                ComboBox::from_id_salt("v2-session-share-codec").selected_text(selected_text),
                combo_w,
                |ui| {
                    for &fmt in selectable {
                        ui.selectable_value(&mut selected, fmt, fmt.label());
                    }
                },
            );
        });
    });
    if can_select && selected != view.session_format {
        action = Some(ShareFormatAction::SelectSession(selected));
    }

    let is_override = view.session_format != view.default_format;
    if is_override {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            paint_pill_badge(
                ui,
                text(locale, "仅本场", "This session only"),
                p.accent,
                p.soft,
                p.accent.gamma_multiply(0.45),
            );
            let desc = match locale {
                PlayerInfoLocale::Chinese => format!(
                    "默认格式为 {}；取消或结束本场后恢复默认。",
                    view.default_format.label()
                ),
                PlayerInfoLocale::English => format!(
                    "Default is {}; reverts after cancel or stop.",
                    view.default_format.label()
                ),
            };
            ui.add(egui::Label::new(RichText::new(desc).size(12.5).color(p.muted)).wrap());
        });
    } else {
        let desc = match locale {
            PlayerInfoLocale::Chinese => {
                format!(
                    "当前沿用设置中的默认格式（{}）。",
                    view.default_format.label()
                )
            }
            PlayerInfoLocale::English => format!(
                "Using your default format from Settings ({}).",
                view.default_format.label()
            ),
        };
        ui.add(egui::Label::new(RichText::new(desc).size(12.5).color(p.muted)).wrap());
    }

    if view.session_format != CodecFormat::H264 {
        notice(
            ui,
            StatusTone::Neutral,
            text(
                locale,
                "旧版观看端需使用 H.264。",
                "Older viewers require H.264.",
            ),
        );
    }

    action
}

fn paint_share_recovery_notice(
    ui: &mut Ui,
    locale: PlayerInfoLocale,
    recovery: ShareFormatRecovery<'_>,
    can_retry: bool,
    p: Palette,
) -> Option<ShareFormatAction> {
    let (tone, reason, cta_label, cta_tone, cta_action) = match recovery {
        ShareFormatRecovery::CannotStart { reason } => {
            notice(ui, StatusTone::Error, reason);
            return None;
        }
        ShareFormatRecovery::FallbackToH264 { reason } => (
            StatusTone::Error,
            reason,
            text(locale, "本场改用 H.264", "Use H.264 for this session"),
            ActionTone::Primary,
            ShareFormatAction::UseH264ForSession,
        ),
        ShareFormatRecovery::Busy { reason } => (
            StatusTone::Warning,
            reason,
            text(locale, "重试", "Retry"),
            ActionTone::Neutral,
            ShareFormatAction::RetryStart,
        ),
        ShareFormatRecovery::NoEncoder { reason } => (
            StatusTone::Error,
            reason,
            text(locale, "查看本机检测", "View device check"),
            ActionTone::Neutral,
            ShareFormatAction::OpenDeviceCheck,
        ),
    };

    let mut emitted = None;
    let fill = match tone {
        StatusTone::Error => p.danger_soft,
        StatusTone::Warning => p.hover,
        _ => p.hover,
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, tone.color(p).gamma_multiply(0.4)))
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 20.0;
                ui.horizontal_top(|ui| {
                    tone.indicator(ui);
                    ui.add(
                        egui::Label::new(RichText::new(reason).size(13.0).color(tone.color(p)))
                            .wrap(),
                    );
                });
            });
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 40.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if (Action {
                        label: cta_label,
                        size: vec2(116.0, 40.0),
                        enabled: cta_action != ShareFormatAction::RetryStart || can_retry,
                        tone: cta_tone,
                    })
                    .show(ui)
                    .clicked()
                    {
                        emitted = Some(cta_action);
                    }
                },
            );
        });
    emitted
}

fn paint_capabilities_header(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    p: Palette,
) -> Option<CodecAction> {
    let locale = view.locale;
    let mut action = None;

    let heading = text(locale, "本机能力", "Device capabilities");
    let spec_text = view.target_spec.trim();

    let (btn_label, btn_tone, btn_enabled, btn_action, progress_text) = match view.probe {
        CodecProbeState::Running(prog) => {
            let step = prog.completed.min(prog.total);
            let prog_str = format!(
                "{} {} ({}/{})",
                prog.current.format.label(),
                prog.current.direction.label(locale),
                step,
                prog.total.max(1)
            );
            (
                text(locale, "取消", "Cancel"),
                ActionTone::Neutral,
                true,
                CodecAction::Cancel,
                Some(prog_str),
            )
        }
        CodecProbeState::Idle => (
            text(locale, "检测本机", "Check this device"),
            ActionTone::Primary,
            !view.session_busy,
            CodecAction::Start,
            None,
        ),
        CodecProbeState::Completed | CodecProbeState::Cancelled => (
            text(locale, "重新检测", "Check again"),
            ActionTone::Primary,
            !view.session_busy,
            CodecAction::Retest,
            None,
        ),
    };

    let heading_galley = WidgetText::from(
        RichText::new(heading)
            .size(15.0)
            .variation(b"wght", 600.0)
            .color(p.text),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    );
    let spec_w = if spec_text.is_empty() {
        0.0
    } else {
        WidgetText::from(RichText::new(spec_text).size(12.5).color(p.muted))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::FontSelection::Default,
            )
            .size()
            .x
            + 8.0
    };
    let btn_min_w = WidgetText::from(
        RichText::new(btn_label)
            .size(14.0)
            .variation(b"wght", 500.0)
            .color(p.accent),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    )
    .size()
    .x
    .max(64.0)
        + 2.0 * ui.spacing().button_padding.x;

    let stacked = ui.available_width() < heading_galley.size().x + spec_w + btn_min_w + 24.0;
    let busy_tip = text(
        locale,
        "当前正在共享或观看，请结束本场后再检测。",
        "Stop the active share or watch session before checking.",
    );

    if stacked {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            ui.label(
                RichText::new(heading)
                    .size(15.0)
                    .variation(b"wght", 600.0)
                    .color(p.text),
            );
            if !spec_text.is_empty() {
                // Item 30 B: video test specification uses plain text without pill background.
                ui.label(RichText::new(spec_text).size(12.5).color(p.muted));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            if let Some(prog) = &progress_text {
                ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                ui.label(RichText::new(prog).size(12.5).color(p.accent));
            }
            let resp = (Action {
                label: btn_label,
                size: vec2(96.0, 40.0),
                enabled: btn_enabled,
                tone: btn_tone,
            })
            .show(ui)
            .on_disabled_hover_text(busy_tip);
            if resp.clicked() {
                action = Some(btn_action);
            }
        });
    } else {
        let row_w = ui.available_width().max(120.0);
        ui.allocate_ui_with_layout(
            vec2(row_w, 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(heading)
                        .size(15.0)
                        .variation(b"wght", 600.0)
                        .color(p.text),
                );
                if !spec_text.is_empty() {
                    // Item 30 B: video test specification uses plain text without pill background.
                    ui.label(RichText::new(spec_text).size(12.5).color(p.muted));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let resp = (Action {
                        label: btn_label,
                        size: vec2(96.0, 40.0),
                        enabled: btn_enabled,
                        tone: btn_tone,
                    })
                    .show(ui)
                    .on_disabled_hover_text(busy_tip);
                    if resp.clicked() {
                        action = Some(btn_action);
                    }
                });
            },
        );
        if let Some(prog) = &progress_text {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 18.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                    ui.add(egui::Label::new(RichText::new(prog).size(12.5).color(p.accent)).wrap());
                });
            });
        }
    }

    action
}

fn paint_capability_table(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    state: &mut CodecPanelState,
    p: Palette,
) {
    let locale = view.locale;
    let table_fill = p.surface;
    let header_fill = p.canvas.lerp_to_gamma(p.surface, 0.42);
    let divider_color = p.border.gamma_multiply(0.8);

    Frame::new()
        .fill(table_fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let total_w = ui.available_width().max(180.0);

            // Compute format column width from real font measurements so H.264/H.265/Format never clip.
            let fmt_header = text(locale, "格式", "Format");
            let mut format_col_w: f32 = 64.0;
            for sample in [fmt_header, "H.264", "H.265"] {
                let w = WidgetText::from(
                    RichText::new(sample)
                        .size(13.0)
                        .variation(b"wght", 600.0)
                        .color(p.text),
                )
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::FontSelection::Default,
                )
                .size()
                .x + 22.0;
                format_col_w = format_col_w.max(w);
            }
            format_col_w = format_col_w.min(total_w * 0.34);
            let dir_col_w = ((total_w - format_col_w) * 0.5).max(60.0);

            // Header row
            let header_h = (ui.text_style_height(&egui::TextStyle::Body) + 10.0).max(28.0);
            let (header_rect, _) = ui.allocate_exact_size(vec2(total_w, header_h), Sense::hover());
            ui.painter().rect_filled(
                header_rect,
                egui::CornerRadius {
                    nw: 9,
                    ne: 9,
                    sw: 0,
                    se: 0,
                },
                header_fill,
            );
            ui.painter().line_segment(
                [header_rect.left_bottom(), header_rect.right_bottom()],
                Stroke::new(1.0, p.border),
            );

            paint_header_cell(
                ui,
                Rect::from_min_size(header_rect.min, vec2(format_col_w, header_h)),
                fmt_header,
                p.muted,
            );
            paint_header_cell(
                ui,
                Rect::from_min_size(
                    pos2(header_rect.left() + format_col_w, header_rect.top()),
                    vec2(dir_col_w, header_h),
                ),
                CodecDirection::ShareEncode.label(locale),
                p.muted,
            );
            paint_header_cell(
                ui,
                Rect::from_min_size(
                    pos2(
                        header_rect.left() + format_col_w + dir_col_w,
                        header_rect.top(),
                    ),
                    vec2(total_w - format_col_w - dir_col_w, header_h),
                ),
                CodecDirection::WatchDecode.label(locale),
                p.muted,
            );

            // Five format rows
            let row_h = (ui.text_style_height(&egui::TextStyle::Body) + 16.0).max(36.0);

            // Item 26 B: The 5×2 codec matrix acts as a single Tab stop group.
            // Tab/Shift+Tab enter and leave the group as a unit; Arrow keys move visible focus
            // within the 5×2 cells; Enter/Space selects the focused cell and updates details.
            let grid_id = ui.make_persistent_id("v2-codec-matrix-focus");
            let grid_rect = Rect::from_min_size(
                header_rect.left_bottom(),
                vec2(total_w, row_h * view.rows.len() as f32),
            );
            let grid_resp = ui.interact(grid_rect, grid_id, Sense::focusable_noninteractive());
            let mut focused_cell = ui
                .ctx()
                .data(|data| data.get_temp::<CodecCellId>(grid_id))
                .unwrap_or(state.selected);
            if grid_resp.gained_focus() {
                focused_cell = state.selected;
            }
            let grid_focused = grid_resp.has_focus();
            if grid_focused {
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        grid_id,
                        egui::EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            tab: false,
                            escape: false,
                        },
                    );
                });
                if !egui::Popup::is_any_open(ui.ctx()) {
                    let row_idx = view
                        .rows
                        .iter()
                        .position(|r| r.format == focused_cell.format)
                        .unwrap_or(0);
                    let mut next_row = row_idx;
                    let mut next_dir = focused_cell.direction;
                    let mut activate = false;
                    ui.input_mut(|i| {
                        if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                            next_row = next_row.saturating_sub(1);
                        }
                        if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)
                            && next_row + 1 < view.rows.len()
                        {
                            next_row += 1;
                        }
                        if i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                            next_dir = CodecDirection::ShareEncode;
                        }
                        if i.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                            next_dir = CodecDirection::WatchDecode;
                        }
                        if i.consume_key(egui::Modifiers::NONE, Key::Enter)
                            || i.consume_key(egui::Modifiers::NONE, Key::Space)
                        {
                            activate = true;
                        }
                    });
                    if let Some(row) = view.rows.get(next_row) {
                        focused_cell = CodecCellId {
                            format: row.format,
                            direction: next_dir,
                        };
                    }
                    if activate {
                        state.selected = focused_cell;
                    }
                }
            }
            let focused_row = view
                .rows
                .iter()
                .find(|r| r.format == focused_cell.format)
                .unwrap_or(&view.rows[0]);
            let focused_status = focused_row
                .cell(focused_cell.direction)
                .status
                .short_label(locale, view.target_fps);
            let grid_a11y = format!(
                "{} {}: {}",
                focused_cell.format.label(),
                focused_cell.direction.label(locale),
                focused_status
            );
            grid_resp.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::Button,
                    true,
                    state.selected == focused_cell,
                    &grid_a11y,
                )
            });

            for (idx, row) in view.rows.iter().enumerate() {
                let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());
                if idx > 0 {
                    ui.painter().line_segment(
                        [row_rect.left_top(), row_rect.right_top()],
                        Stroke::new(1.0, divider_color),
                    );
                }

                // Column 0: Format name
                let name_galley = WidgetText::from(
                    RichText::new(row.format.label())
                        .size(13.0)
                        .variation(b"wght", 600.0)
                        .color(p.text),
                )
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    (format_col_w - 16.0).max(20.0),
                    egui::FontSelection::Default,
                );
                let name_pos = pos2(
                    row_rect.left() + 12.0,
                    row_rect.center().y - name_galley.size().y * 0.5,
                );
                ui.painter().galley(name_pos, name_galley, p.text);

                // Column 1: Share encode cell (full cell hit area, inset visual pill)
                let encode_rect = Rect::from_min_size(
                    pos2(row_rect.left() + format_col_w, row_rect.top()),
                    vec2(dir_col_w, row_h),
                );
                let encode_id = CodecCellId {
                    format: row.format,
                    direction: CodecDirection::ShareEncode,
                };
                if paint_capability_cell(
                    ui,
                    encode_rect,
                    encode_id,
                    &row.encode,
                    state.selected == encode_id,
                    grid_focused && focused_cell == encode_id,
                    locale,
                    view.target_fps,
                    p,
                ) {
                    state.selected = encode_id;
                    focused_cell = encode_id;
                }

                // Column 2: Watch decode cell (full cell hit area, inset visual pill)
                let decode_rect = Rect::from_min_size(
                    pos2(row_rect.left() + format_col_w + dir_col_w, row_rect.top()),
                    vec2(total_w - format_col_w - dir_col_w, row_h),
                );
                let decode_id = CodecCellId {
                    format: row.format,
                    direction: CodecDirection::WatchDecode,
                };
                if paint_capability_cell(
                    ui,
                    decode_rect,
                    decode_id,
                    &row.decode,
                    state.selected == decode_id,
                    grid_focused && focused_cell == decode_id,
                    locale,
                    view.target_fps,
                    p,
                ) {
                    state.selected = decode_id;
                    focused_cell = decode_id;
                }
            }
            ui.ctx()
                .data_mut(|data| data.insert_temp(grid_id, focused_cell));
        });
}

fn paint_header_cell(ui: &Ui, rect: Rect, label: &str, color: Color32) {
    let galley = WidgetText::from(
        RichText::new(label)
            .size(12.0)
            .variation(b"wght", 600.0)
            .color(color),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 16.0).max(20.0),
        egui::FontSelection::Default,
    );
    let pos = pos2(rect.left() + 12.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, color);
}

#[allow(clippy::too_many_arguments)]
fn paint_capability_cell(
    ui: &mut Ui,
    hit_rect: Rect,
    cell_id: CodecCellId,
    cell: &CodecCellView<'_>,
    selected: bool,
    focused: bool,
    locale: PlayerInfoLocale,
    target_fps: Option<u32>,
    p: Palette,
) -> bool {
    let id = ui.make_persistent_id(("v2-codec-cell", cell_id.format.label(), cell_id.direction));
    // Pointer click/hover only; keyboard Tab focus belongs to the composite table stop (Item 26 B).
    let response = ui.interact(hit_rect, id, Sense::CLICK);
    let rect = hit_rect.shrink2(vec2(4.0, 3.0));
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let dark = ui.visuals().dark_mode;
    let (sel_bg, sel_hover, sel_press, sel_border) = if dark {
        (
            Color32::from_rgb(0x2b, 0x31, 0x33),
            Color32::from_rgb(0x33, 0x3b, 0x3e),
            Color32::from_rgb(0x3c, 0x46, 0x4a),
            Color32::from_rgb(0x7f, 0x96, 0x9c),
        )
    } else {
        (
            Color32::from_rgb(0xee, 0xf3, 0xf6),
            Color32::from_rgb(0xe3, 0xec, 0xf1),
            Color32::from_rgb(0xd7, 0xe3, 0xea),
            Color32::from_rgb(0x4c, 0x62, 0x6e),
        )
    };

    if selected {
        let fill = if pressed {
            sel_press
        } else if hovered {
            sel_hover
        } else {
            sel_bg
        };
        let stroke = if focused {
            Stroke::new(2.0, p.accent)
        } else {
            Stroke::new(1.5, sel_border)
        };
        ui.painter().rect(rect, 7, fill, stroke, StrokeKind::Inside);
    } else if pressed {
        ui.painter().rect(
            rect,
            7,
            p.surface.lerp_to_gamma(p.accent, 0.16),
            Stroke::new(1.0, p.accent),
            StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter().rect(
            rect,
            7,
            p.hover,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
    }

    if !selected && focused {
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            7,
            Stroke::new(2.0, p.accent),
            StrokeKind::Inside,
        );
    }

    let status_color = cell.status.tone().color(p);
    let indicator_center = pos2(rect.left() + 14.0, rect.center().y);
    if cell.status == CodecCapabilityStatus::Running {
        let spin_rect = Rect::from_center_size(indicator_center, vec2(12.0, 12.0));
        ui.scope_builder(UiBuilder::new().max_rect(spin_rect), |ui| {
            ui.add(egui::Spinner::new().size(12.0).color(status_color));
        });
    } else {
        ui.painter()
            .circle_filled(indicator_center, 4.0, status_color);
    }

    let status_text = cell.status.short_label(locale, target_fps);
    let text_left = rect.left() + 25.0;
    let max_text_w = (rect.right() - text_left - 8.0).max(16.0);
    let galley = WidgetText::from(
        RichText::new(&status_text)
            .size(12.5)
            .variation(b"wght", 500.0)
            .color(status_color),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        max_text_w,
        egui::FontSelection::Default,
    );
    let elided = galley.elided;
    let text_pos = pos2(text_left, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, status_color);

    let a11y = format!(
        "{} {}: {}",
        cell_id.format.label(),
        cell_id.direction.label(locale),
        status_text
    );
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, &a11y));
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let response = if elided {
        response.on_hover_text(a11y)
    } else {
        response
    };
    response.clicked()
}

fn paint_cell_detail_card(
    ui: &mut Ui,
    view: &CodecCapabilitiesView<'_>,
    selected: CodecCellId,
    p: Palette,
) -> Rect {
    let locale = view.locale;
    let row = view
        .rows
        .iter()
        .find(|r| r.format == selected.format)
        .unwrap_or(&view.rows[0]);
    let cell = row.cell(selected.direction);
    let status_text = cell.status.short_label(locale, view.target_fps);
    let status_color = cell.status.tone().color(p);
    let spec = if cell.spec.trim().is_empty() {
        view.target_spec.trim()
    } else {
        cell.spec.trim()
    };

    let card_fill = p.canvas.lerp_to_gamma(p.surface, 0.5);
    Frame::new()
        .fill(card_fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        selected.format.label(),
                        selected.direction.label(locale)
                    ))
                    .size(13.5)
                    .variation(b"wght", 600.0)
                    .color(p.text),
                );
                ui.label(
                    RichText::new(&status_text)
                        .size(13.0)
                        .variation(b"wght", 500.0)
                        .color(status_color),
                );
            });
                if !spec.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            text(locale, "检测规格", "Test target"),
                            spec
                        ))
                        .size(12.0)
                        .color(p.muted),
                    );
                }


            // Ordinary user reason (caller-supplied or safe default, never backend names)
            let reason_text = if cell.reason.trim().is_empty() {
                default_reason(locale, cell.status, selected.direction)
            } else {
                cell.reason.trim()
            };
            ui.add(
                egui::Label::new(RichText::new(reason_text).size(13.0).color(p.text)).wrap(),
            );

            // Separated last-valid summary when present (e.g. during Running, Incomplete, Busy, Recheck)
            if let Some(last_valid) = cell.last_valid {
                let lv_status = last_valid.status.short_label(locale, view.target_fps);
                let lv_line = match (locale, last_valid.spec.trim().is_empty()) {
                    (PlayerInfoLocale::Chinese, false) => {
                        format!("上次有效结果：{lv_status}（{}）", last_valid.spec.trim())
                    }
                    (PlayerInfoLocale::Chinese, true) => format!("上次有效结果：{lv_status}"),
                    (PlayerInfoLocale::English, false) => {
                        format!("Last valid result: {lv_status} ({})", last_valid.spec.trim())
                    }
                    (PlayerInfoLocale::English, true) => format!("Last valid result: {lv_status}"),
                };
                ui.add(egui::Label::new(RichText::new(lv_line).size(12.0).color(p.muted)).wrap());
            }

            // Read-only reminder (explicitly reinforces automatic watch decode — no decoder picker)
            let footer_note = match selected.direction {
                CodecDirection::WatchDecode => text(
                    locale,
                    "查询结果只读；观看时应用会自动选择本机可解轨道，无需手动挑选解码器。",
                    "Read-only result; playback automatically selects a compatible track and decoder.",
                ),
                CodecDirection::ShareEncode => text(
                    locale,
                    "查询结果只读；若默认格式无法开播，会保留草稿并提示改用可用格式。",
                    "Read-only result; if the default format cannot start, your draft is preserved with recovery.",
                ),
            };
            ui.add(egui::Label::new(RichText::new(footer_note).size(12.0).color(p.muted)).wrap());

            // Developer-only telemetry block (strictly gated on view.developer_mode — D4)
            if view.developer_mode {
                ui.add_space(2.0);
                let sep_rect = ui.available_rect_before_wrap();
                ui.painter().line_segment(
                    [sep_rect.left_top(), pos2(sep_rect.right(), sep_rect.top())],
                    Stroke::new(1.0, p.border),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(text(locale, "开发者详情", "Developer details"))
                        .size(12.0)
                        .variation(b"wght", 600.0)
                        .color(p.accent),
                );
                if let Some(paths) = cell.paths {
                    let labels = [text(locale, "硬件", "Hardware"), text(locale, "软件", "Software")];
                    for (label, path) in labels.into_iter().zip(paths) {
                        let status = path.status.short_label(locale, view.target_fps);
                        ui.strong(format!("{label} · {status}"));
                        paint_developer_rows(ui, locale, Some(path.developer), p);
                    }
                } else {
                    paint_developer_rows(ui, locale, cell.developer, p);
                }
            }
        })
        .response
        .rect
}

fn paint_developer_rows(
    ui: &mut Ui,
    locale: PlayerInfoLocale,
    developer: Option<CodecDeveloperDetails<'_>>,
    p: Palette,
) {
    let mut rows: Vec<(&'static str, String, bool)> = Vec::new();
    if let Some(dev) = developer {
        if let Some(v) = dev.backend.filter(|s| !s.trim().is_empty()) {
            rows.push((text(locale, "后端", "Backend"), v.to_owned(), true));
        }
        if let Some(v) = dev.execution.filter(|s| !s.trim().is_empty()) {
            rows.push((text(locale, "执行方式", "Execution"), v.to_owned(), false));
        }
        if let Some(v) = dev.adapter.filter(|s| !s.trim().is_empty()) {
            rows.push((text(locale, "适配器", "Adapter"), v.to_owned(), false));
        }
        if let Some(v) = dev.driver.filter(|s| !s.trim().is_empty()) {
            rows.push((
                text(locale, "驱动版本", "Driver version"),
                v.to_owned(),
                false,
            ));
        }
        if let Some(v) = dev.profile.filter(|s| !s.trim().is_empty()) {
            rows.push((
                text(locale, "Profile / 位深", "Profile / bit depth"),
                v.to_owned(),
                false,
            ));
        }
        if let Some(v) = dev.spec.filter(|s| !s.trim().is_empty()) {
            rows.push((
                text(locale, "实测规格", "Measured spec"),
                v.to_owned(),
                true,
            ));
        }
        if let Some(frames) = dev.frames {
            rows.push((text(locale, "实测帧数", "Frames"), frames.to_string(), true));
        }
        if let Some(ms) = dev.elapsed_ms {
            let formatted = if ms >= 1000 {
                format!("{:.2} s ({ms} ms)", ms as f64 / 1000.0)
            } else {
                format!("{ms} ms")
            };
            rows.push((text(locale, "耗时", "Elapsed"), formatted, true));
        }
        if let Some(fps) = dev.measured_fps {
            rows.push((
                text(locale, "实测帧率", "Measured FPS"),
                format!("{fps:.1} fps"),
                true,
            ));
        }
        if let Some(bytes) = dev.payload_bytes {
            rows.push((text(locale, "数据量", "Payload"), format_bytes(bytes), true));
        }
        if let Some(kbps) = dev.bitrate_kbps {
            let formatted = if kbps >= 1000 {
                format!("{:.2} Mbps ({kbps} kbps)", f64::from(kbps) / 1000.0)
            } else {
                format!("{kbps} kbps")
            };
            rows.push((text(locale, "码率", "Bitrate"), formatted, true));
        }
        if let Some(v) = dev.detail.filter(|s| !s.trim().is_empty()) {
            rows.push((text(locale, "详情", "Detail"), v.to_owned(), true));
        }
    }

    if rows.is_empty() {
        ui.label(
            RichText::new(text(locale, "暂无技术数据", "No technical data yet"))
                .size(12.0)
                .color(p.muted),
        );
        return;
    }

    let width = ui.available_width().max(120.0);
    let key_w = (width * 0.30).clamp(84.0, 120.0);
    let val_w = (width - key_w - 10.0).max(60.0);

    for (key, value, mono) in rows {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.allocate_ui_with_layout(
                vec2(key_w, 18.0),
                Layout::left_to_right(Align::Min),
                |ui| {
                    ui.set_min_width(key_w);
                    ui.add(egui::Label::new(RichText::new(key).size(12.0).color(p.muted)).wrap());
                },
            );
            ui.allocate_ui_with_layout(
                vec2(val_w, 18.0),
                Layout::left_to_right(Align::Min),
                |ui| {
                    let mut rt = RichText::new(value).size(12.0).color(p.text);
                    if mono {
                        rt = rt.monospace();
                    } else {
                        rt = rt.variation(b"wght", 500.0);
                    }
                    ui.add(egui::Label::new(rt).wrap());
                },
            );
        });
    }
}

fn default_reason(
    locale: PlayerInfoLocale,
    status: CodecCapabilityStatus,
    direction: CodecDirection,
) -> &'static str {
    match (status, direction, locale) {
        (CodecCapabilityStatus::Untested, _, PlayerInfoLocale::Chinese) => {
            "尚未实测本机能力。点击「检测本机」进行检测。"
        }
        (CodecCapabilityStatus::Untested, _, PlayerInfoLocale::English) => {
            "Not tested yet. Click \"Check this device\" to run a check."
        }
        (
            CodecCapabilityStatus::Running,
            CodecDirection::ShareEncode,
            PlayerInfoLocale::Chinese,
        ) => "正在使用测试画面检测共享编码…",
        (
            CodecCapabilityStatus::Running,
            CodecDirection::ShareEncode,
            PlayerInfoLocale::English,
        ) => "Testing share encode with local test frames…",
        (
            CodecCapabilityStatus::Running,
            CodecDirection::WatchDecode,
            PlayerInfoLocale::Chinese,
        ) => "正在使用本地样片检测观看解码…",
        (
            CodecCapabilityStatus::Running,
            CodecDirection::WatchDecode,
            PlayerInfoLocale::English,
        ) => "Testing watch decode with local test samples…",
        (CodecCapabilityStatus::Passed, CodecDirection::ShareEncode, PlayerInfoLocale::Chinese) => {
            "通过共享编码测试，可用于屏幕共享。"
        }
        (CodecCapabilityStatus::Passed, CodecDirection::ShareEncode, PlayerInfoLocale::English) => {
            "Passed share encode check and ready for screen sharing."
        }
        (CodecCapabilityStatus::Passed, CodecDirection::WatchDecode, PlayerInfoLocale::Chinese) => {
            "通过观看解码测试，本机可直接观看此格式共享。"
        }
        (CodecCapabilityStatus::Passed, CodecDirection::WatchDecode, PlayerInfoLocale::English) => {
            "Passed watch decode check. This device can play streams in this format."
        }
        (CodecCapabilityStatus::BelowTarget, _, PlayerInfoLocale::Chinese) => {
            "可以出帧，但未达到目标规格。动态画面可能掉帧。"
        }
        (CodecCapabilityStatus::BelowTarget, _, PlayerInfoLocale::English) => {
            "Produces frames, but did not meet the target specification. Motion may drop frames."
        }
        (
            CodecCapabilityStatus::Unavailable,
            CodecDirection::ShareEncode,
            PlayerInfoLocale::Chinese,
        ) => "本机没有可用的共享编码路径，可改用 H.264 或其他可用格式。",
        (
            CodecCapabilityStatus::Unavailable,
            CodecDirection::ShareEncode,
            PlayerInfoLocale::English,
        ) => "No usable share encode path on this device. Use H.264 or another available format.",
        (
            CodecCapabilityStatus::Unavailable,
            CodecDirection::WatchDecode,
            PlayerInfoLocale::Chinese,
        ) => "本机没有可用的观看解码路径。",
        (
            CodecCapabilityStatus::Unavailable,
            CodecDirection::WatchDecode,
            PlayerInfoLocale::English,
        ) => "No usable watch decode path on this device.",
        (CodecCapabilityStatus::Busy, _, PlayerInfoLocale::Chinese) => {
            "当前编解码资源被占用，请结束本场后再检测。"
        }
        (CodecCapabilityStatus::Busy, _, PlayerInfoLocale::English) => {
            "Codec resources are currently in use. Stop the active session before checking."
        }
        (CodecCapabilityStatus::Incomplete, _, PlayerInfoLocale::Chinese) => {
            "检测已中断，该项未完成。点击「重新检测」可重试。"
        }
        (CodecCapabilityStatus::Incomplete, _, PlayerInfoLocale::English) => {
            "Check stopped before completion. Click \"Check again\" to retry."
        }
        (CodecCapabilityStatus::Recheck, _, PlayerInfoLocale::Chinese) => {
            "本机环境可能已变化，建议重新检测。"
        }
        (CodecCapabilityStatus::Recheck, _, PlayerInfoLocale::English) => {
            "Device environment may have changed. Run Check again to verify."
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Computes a stable ComboBox width sized to the longest format option in `selectable`
/// (or the localized empty-state copy when `selectable` is empty) so switching options never jitters.
fn codec_select_width(ui: &Ui, selectable: &[CodecFormat], empty_label: &str) -> f32 {
    let measure = |label: &str| {
        WidgetText::from(label)
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::FontSelection::Style(egui::TextStyle::Button),
            )
            .size()
            .x
    };
    let max_text_w = if selectable.is_empty() {
        measure(empty_label)
    } else {
        selectable
            .iter()
            .map(|fmt| measure(fmt.label()))
            .fold(0.0_f32, f32::max)
    };
    // 24pt horizontal button_padding + ComboBox dropdown icon + item_spacing + breathing room.
    let desired =
        (max_text_w + 24.0 + ui.spacing().icon_width + ui.spacing().item_spacing.x + 12.0).ceil();
    desired.min(ui.available_width().max(80.0))
}

fn paint_pill_badge(ui: &mut Ui, label: &str, fg: Color32, fill: Color32, border: Color32) {
    let galley = WidgetText::from(
        RichText::new(label)
            .size(12.0)
            .variation(b"wght", 500.0)
            .color(fg),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    );
    let size = vec2(galley.size().x + 16.0, (galley.size().y + 6.0).max(22.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect(rect, 6, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    let text_pos = pos2(
        rect.center().x - galley.size().x * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, fg);
}

fn dialog_back_button(ui: &mut Ui, label: &str, palette: Palette) -> Response {
    let galley = WidgetText::from(
        RichText::new(label)
            .size(14.0)
            .line_height(Some(20.0))
            .variation(b"wght", 500.0)
            .color(palette.text),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    );
    let icon_size = 16.0;
    let pad_left = 8.0;
    let gap = 6.0;
    let pad_right = 10.0;
    let width = (pad_left + icon_size + gap + galley.size().x + pad_right).max(68.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 40.0), Sense::click());
    let visual_rect = rect.shrink2(vec2(0.0, 2.0));
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            visual_rect,
            8,
            palette.surface.lerp_to_gamma(palette.accent, 0.16),
        );
    } else if response.hovered() {
        ui.painter().rect_filled(visual_rect, 8, palette.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            visual_rect.shrink(1.0),
            8,
            Stroke::new(2.0, palette.accent),
            StrokeKind::Inside,
        );
    }
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + pad_left + icon_size * 0.5, rect.center().y),
        vec2(icon_size, icon_size),
    );
    let icon_tint = if response.hovered() || response.is_pointer_button_down_on() {
        palette.text
    } else {
        palette.muted
    };
    Icon::Back.paint(ui, icon_rect, icon_tint);
    let text_pos = pos2(
        icon_rect.right() + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, palette.text);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

const fn text<'a>(locale: PlayerInfoLocale, zh: &'a str, en: &'a str) -> &'a str {
    match locale {
        PlayerInfoLocale::Chinese => zh,
        PlayerInfoLocale::English => en,
    }
}

/// Optional standalone helper id for locating the settings entry row in integration tests.
pub fn settings_entry_id() -> Id {
    Id::new("v2-settings-codecs-entry")
}
