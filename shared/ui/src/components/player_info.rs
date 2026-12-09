//! Shared playback information control and session-scoped sampling state.

use std::time::Duration;

use egui::{Color32, CornerRadius, Label, Margin, Popup, RectAlign, Stroke, Ui, vec2};

use crate::{COLORS, Radius, Spacing, TypographyRole, typography};

use super::button::{IconButtonSpec, player_icon_button};

const PANEL_WIDTH: f32 = 300.0;
#[cfg(test)]
const PANEL_MIN_WIDTH: f32 = 180.0;
const STAGE_GAP: f32 = 8.0;
const SAMPLE_INTERVAL: f64 = 1.0;

/// Locale used by the shared playback information control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerInfoLocale {
    /// Simplified Chinese labels.
    Chinese,
    /// English labels.
    English,
}

/// Audio availability shown by the playback information panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerAudioState {
    /// The current catalog or audio pipeline has not resolved yet.
    #[default]
    Pending,
    /// The selected broadcast has no playable audio track.
    NoAudio,
    /// A playable audio track is active.
    Ready,
    /// A playable audio track is active but locally muted.
    Muted,
    /// The audio path failed while video playback continued.
    Failed,
}

/// Identity of one unique video frame accepted by the player UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerFrameSample {
    /// Playback generation that owns the frame.
    pub view_generation: u64,
    /// Decoder generation that produced the frame.
    pub decoder_generation: u64,
    /// Sequence assigned by the active decoder pipeline.
    pub sequence: u64,
}

impl PlayerFrameSample {
    fn stream_key(self) -> (u64, u64) {
        (self.view_generation, self.decoder_generation)
    }
}

/// Truthful playback fields available to the shared information panel.
#[derive(Clone, Copy, Debug)]
pub struct PlayerInfoSnapshot<'a> {
    /// Show technical fields when the application developer mode is enabled.
    pub developer_mode: bool,
    /// Statistics owned by the current playback session.
    pub stats: Option<&'a moqcast_playback_stats::PlaybackStats>,
    /// Playback generation used to reset panel-local state.
    pub generation: u64,
    /// User-facing name of the selected playback source, when available.
    pub source: Option<&'a str>,
    /// Latest unique frame accepted by the UI.
    pub frame: Option<PlayerFrameSample>,
    /// Actual decoded display dimensions.
    pub resolution: Option<(u32, u32)>,
    /// Codec of the currently selected video track.
    pub video_codec: Option<&'a str>,
    /// Backend that decoded the current video frame.
    pub decoder: Option<&'a str>,
    /// Requested strategy latched when this watch started.
    pub requested_policy: Option<&'a str>,
    /// Execution class established by the opened backend.
    pub execution: Option<&'a str>,
    /// The active watch has not opened a decoder yet.
    pub awaiting_backend: bool,
    /// Texture path observed after this viewer accepted a frame.
    pub presentation: Option<&'static str>,
    /// Hardware candidates explicitly refused this decoder open.
    pub hardware_refused: bool,
    /// Current remote-audio availability.
    pub audio_state: PlayerAudioState,
    /// Codec of the currently selected audio track.
    pub audio_codec: Option<&'a str>,
    /// Sample rate selected for the current audio track, in samples per second.
    pub audio_sample_rate: Option<u32>,
    /// Channel count selected for the current audio track.
    pub audio_channels: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default)]
struct FrameUpdateMeter {
    stream_key: Option<(u64, u64)>,
    last_frame: Option<PlayerFrameSample>,
    window_started_at: Option<f64>,
    accepted_frames: u64,
    updates_per_second: Option<f64>,
}

impl FrameUpdateMeter {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn begin(&mut self, now: f64, frame: Option<PlayerFrameSample>) {
        self.stream_key = frame.map(PlayerFrameSample::stream_key);
        self.last_frame = frame;
        self.window_started_at = Some(now);
        self.accepted_frames = 0;
        self.updates_per_second = None;
    }

    fn observe(&mut self, now: f64, frame: Option<PlayerFrameSample>) {
        let Some(frame) = frame else {
            self.reset();
            return;
        };
        if self.stream_key != Some(frame.stream_key()) || self.window_started_at.is_none() {
            self.begin(now, Some(frame));
            return;
        }
        if self.last_frame != Some(frame) {
            self.last_frame = Some(frame);
            self.accepted_frames = self.accepted_frames.saturating_add(1);
        }
        let started = self.window_started_at.unwrap_or(now);
        let elapsed = now - started;
        if elapsed < 0.0 {
            self.begin(now, Some(frame));
        } else if elapsed >= SAMPLE_INTERVAL {
            self.updates_per_second = Some(self.accepted_frames as f64 / elapsed.max(f64::EPSILON));
            self.window_started_at = Some(now);
            self.accepted_frames = 0;
        }
    }

    fn repaint_after(self, now: f64) -> Duration {
        let elapsed = self
            .window_started_at
            .map_or(0.0, |started| (now - started).max(0.0));
        Duration::from_secs_f64((SAMPLE_INTERVAL - elapsed).max(0.01))
    }
}

/// Session-scoped state for the playback information popup.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerInfoState {
    generation: Option<u64>,
    open: bool,
    meter: FrameUpdateMeter,
}

impl PlayerInfoState {
    /// Closes and clears the panel when a different playback generation appears.
    pub fn sync_generation(&mut self, generation: u64) -> bool {
        if self.generation == Some(generation) {
            return false;
        }
        self.generation = Some(generation);
        self.open = false;
        self.meter.reset();
        true
    }

    /// Returns whether the information popup is currently open.
    pub fn open(self) -> bool {
        self.open
    }

    fn toggle(&mut self, now: f64, frame: Option<PlayerFrameSample>) {
        self.open = !self.open;
        if self.open {
            self.meter.begin(now, frame);
        } else {
            self.meter.reset();
        }
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.meter.reset();
    }
}

/// Interaction result from one playback information control render.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub struct PlayerInfoResponse {
    active: bool,
    #[cfg(test)]
    button_rect: egui::Rect,
}

impl PlayerInfoResponse {
    /// Returns whether the toolbar button is hovered, focused, or pressed.
    pub fn active(self) -> bool {
        self.active
    }
}

/// Renders a toolbar information button and a non-resizing playback details popup.
pub fn player_info_control(
    ui: &mut Ui,
    state: &mut PlayerInfoState,
    locale: PlayerInfoLocale,
    now: f64,
    snapshot: PlayerInfoSnapshot<'_>,
    enabled: bool,
) -> PlayerInfoResponse {
    let button = player_icon_button(
        ui,
        IconButtonSpec::player("ⓘ", info_button_label(locale)).enabled(enabled),
    );
    player_info_from_button(state, locale, now, snapshot, button, None, None)
}

pub(crate) fn player_info_from_button(
    state: &mut PlayerInfoState,
    locale: PlayerInfoLocale,
    now: f64,
    snapshot: PlayerInfoSnapshot<'_>,
    button: egui::Response,
    palette: Option<crate::v2::Palette>,
    stage_above_toolbar: Option<egui::Rect>,
) -> PlayerInfoResponse {
    state.sync_generation(snapshot.generation);
    if !button.enabled() && state.open {
        state.close();
    }
    let button_active =
        button.contains_pointer() || button.has_focus() || button.is_pointer_button_down_on();
    if button.clicked() {
        state.toggle(now, snapshot.frame);
    }

    if state.open {
        state.meter.observe(now, snapshot.frame);
        button
            .ctx
            .request_repaint_after(state.meter.repaint_after(now));
    }

    let was_open = state.open;
    let viewport = button.ctx.content_rect();
    let bounds = stage_above_toolbar.unwrap_or(viewport);
    let width = (bounds.width() - 2.0 * STAGE_GAP).clamp(1.0, PANEL_WIDTH);
    let frame = egui::Frame::popup(&button.ctx.global_style())
        .fill(palette.map_or(COLORS.player_bar.into(), |p| p.surface))
        .stroke(Stroke::new(
            1.0,
            palette.map_or(
                Color32::from(COLORS.player_muted).gamma_multiply(0.45),
                |p| p.border,
            ),
        ))
        .corner_radius(CornerRadius::same(Radius::MD as u8))
        .inner_margin(Margin::symmetric(12, 8));
    let margins = frame.total_margin().sum();
    let mut popup = Popup::from_response(&button)
        .id(button.id.with("playback-information"))
        .open_bool(&mut state.open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::TOP_END)
        .width(width)
        .frame(frame);
    if let Some(stage) = stage_above_toolbar {
        let right = if stage.width() <= 680.0 {
            stage.right() - Spacing::MD
        } else {
            button.rect.right()
        };
        popup = popup
            .anchor(egui::pos2(right, stage.bottom()))
            .gap(STAGE_GAP)
            .align_alternatives(&[]);
    }
    let panel = popup.show(|ui| {
        ui.set_width((width - margins.x).max(1.0));
        ui.set_max_height((bounds.height() - 2.0 * STAGE_GAP - margins.y).max(0.0));
        ui.visuals_mut().override_text_color =
            Some(palette.map_or(COLORS.player_text.into(), |p| p.text));
        ui.visuals_mut().weak_text_color =
            Some(palette.map_or(COLORS.player_muted.into(), |p| p.muted));
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.horizontal(|ui| {
            ui.label(typography(
                panel_title(locale),
                TypographyRole::Section,
                ui.visuals().text_color(),
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let palette = palette.unwrap_or_else(|| crate::v2::Palette::for_ui(ui));
                let close = crate::v2::toolbar_icon_button(
                    ui,
                    crate::v2::Icon::Close,
                    if locale == PlayerInfoLocale::Chinese {
                        "关闭"
                    } else {
                        "Close"
                    },
                    26.0,
                    palette,
                    false,
                );
                if close.clicked() {
                    ui.close();
                }
            });
        });
        ui.add_space(3.0);
        ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
        egui::ScrollArea::vertical()
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                show_player_info(ui, locale, snapshot, state.meter.updates_per_second);
            });
        frame.widget_rect(ui.min_rect())
    });
    // Area pivots use the previous measured size. Reposition changed content before painting.
    if let (Some(stage), Some(panel)) = (stage_above_toolbar, panel)
        && (stage.bottom() - STAGE_GAP - panel.inner.bottom()).abs() > 0.51
    {
        button
            .ctx
            .request_discard("playback information changed size");
    }
    if was_open && !state.open {
        state.meter.reset();
    }

    PlayerInfoResponse {
        active: button_active,
        #[cfg(test)]
        button_rect: button.rect,
    }
}

fn show_player_info(
    ui: &mut Ui,
    locale: PlayerInfoLocale,
    snapshot: PlayerInfoSnapshot<'_>,
    updates_per_second: Option<f64>,
) {
    ui.spacing_mut().interact_size.y = 20.0;
    ui.spacing_mut().item_spacing.y = 0.0;
    if let Some(source) = snapshot.source {
        info_row(ui, source_label(locale), source.to_owned());
        ui.add(egui::Separator::default().spacing(6.0));
    }
    info_section(ui, video_section_label(locale));
    info_row(
        ui,
        resolution_label(locale),
        snapshot
            .resolution
            .map(|(width, height)| format!("{width} × {height}"))
            .unwrap_or_else(|| unavailable_label(locale).to_owned()),
    );
    info_row(
        ui,
        codec_label(locale),
        snapshot
            .frame
            .and(snapshot.video_codec)
            .map(crate::v2::codecs::canonical_format_label)
            .unwrap_or_else(|| unavailable_label(locale))
            .to_owned(),
    );
    if snapshot.developer_mode {
        let chinese = locale == PlayerInfoLocale::Chinese;
        let text = |zh, en| if chinese { zh } else { en };
        let missing = if snapshot.awaiting_backend {
            text("等待中", "Waiting")
        } else {
            text("未提供", "Unavailable")
        };
        info_row(
            ui,
            text("请求策略", "Requested policy"),
            match snapshot.requested_policy {
                Some("auto") => text("自动", "Auto"),
                Some("software") => text("仅软件", "Software only"),
                _ => text("未提供", "Unavailable"),
            }
            .to_owned(),
        );
        info_row(
            ui,
            text("执行方式", "Decode execution"),
            match snapshot.execution {
                Some("hardware") => text("硬件解码", "Hardware decoding"),
                Some("software") => text("软件解码", "Software decoding"),
                _ => missing,
            }
            .to_owned(),
        );
        info_row(
            ui,
            decoder_label(locale),
            snapshot.decoder.unwrap_or(missing).to_owned(),
        );
        info_row(
            ui,
            text("呈现路径", "Presentation"),
            snapshot
                .presentation
                .unwrap_or(text("未提供", "Unavailable"))
                .to_owned(),
        );
        if snapshot.hardware_refused {
            info_row(
                ui,
                text("回退原因", "Fallback reason"),
                text("硬件候选不可用", "Hardware candidates refused").to_owned(),
            );
        }
    }
    let update_rate = updates_per_second
        .map(|rate| frame_rate_value(locale, rate))
        .unwrap_or_else(|| {
            if snapshot.frame.is_some() {
                measuring_label(locale).to_owned()
            } else {
                unavailable_label(locale).to_owned()
            }
        });
    info_row(ui, frame_rate_label(locale), update_rate);

    ui.add(egui::Separator::default().spacing(6.0));
    info_section(ui, audio_section_label(locale));
    info_row(
        ui,
        status_label(locale),
        audio_state_label(locale, snapshot.audio_state).to_owned(),
    );
    info_row(
        ui,
        codec_label(locale),
        snapshot
            .audio_codec
            .unwrap_or_else(|| unavailable_label(locale))
            .to_owned(),
    );
    info_row(
        ui,
        format_label(locale),
        audio_format(locale, snapshot.audio_sample_rate, snapshot.audio_channels),
    );
}

fn info_section(ui: &mut Ui, label: &str) {
    ui.label(typography(
        label,
        TypographyRole::Meta,
        ui.visuals().text_color(),
    ));
    ui.add_space(3.0);
}

fn info_row(ui: &mut Ui, label: &str, value: String) {
    let (row, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 20.0), egui::Sense::hover());
    let label_width = (row.width() * 0.38).min(104.0);
    let label_rect = egui::Rect::from_min_max(
        row.min,
        egui::pos2((row.left() + label_width).min(row.right()), row.bottom()),
    );
    let value_rect = egui::Rect::from_min_max(
        egui::pos2((label_rect.right() + 8.0).min(row.right()), row.top()),
        row.max,
    );
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
    .add(
        Label::new(typography(
            label,
            TypographyRole::Meta,
            ui.visuals().weak_text_color(),
        ))
        .halign(egui::Align::Min)
        .truncate(),
    );
    let mut text = typography(
        value.as_str(),
        TypographyRole::Meta,
        ui.visuals().text_color(),
    );
    if matches!(value.as_bytes().first(), Some(b'0'..=b'9')) {
        text = text.monospace();
    }
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(value_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    )
    .add(Label::new(text).halign(egui::Align::Max).truncate());
    response.on_hover_text(value);
}

fn audio_format(
    locale: PlayerInfoLocale,
    sample_rate: Option<u32>,
    channels: Option<u32>,
) -> String {
    let sample_rate = sample_rate.map(|rate| {
        if rate.is_multiple_of(1_000) {
            format!("{} kHz", rate / 1_000)
        } else {
            format!("{rate} Hz")
        }
    });
    let channels = channels.map(|channels| match locale {
        PlayerInfoLocale::Chinese => format!("{channels} 声道"),
        PlayerInfoLocale::English => format!("{channels} channels"),
    });
    match (sample_rate, channels) {
        (Some(sample_rate), Some(channels)) => format!("{sample_rate} · {channels}"),
        (Some(sample_rate), None) => sample_rate,
        (None, Some(channels)) => channels,
        (None, None) => unavailable_label(locale).to_owned(),
    }
}

fn frame_rate_value(locale: PlayerInfoLocale, rate: f64) -> String {
    match locale {
        PlayerInfoLocale::Chinese => format!("{rate:.1} 帧/秒"),
        PlayerInfoLocale::English => format!("{rate:.1} frames/s"),
    }
}

fn info_button_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "播放信息",
        PlayerInfoLocale::English => "Playback information",
    }
}

fn panel_title(locale: PlayerInfoLocale) -> &'static str {
    info_button_label(locale)
}

fn video_section_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "视频",
        PlayerInfoLocale::English => "Video",
    }
}

fn source_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "来源",
        PlayerInfoLocale::English => "Source",
    }
}

fn audio_section_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "音频",
        PlayerInfoLocale::English => "Audio",
    }
}

fn resolution_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "分辨率",
        PlayerInfoLocale::English => "Resolution",
    }
}

fn codec_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "编解码器",
        PlayerInfoLocale::English => "Codec",
    }
}

fn decoder_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "解码后端",
        PlayerInfoLocale::English => "Decoder backend",
    }
}

fn frame_rate_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "画面更新率",
        PlayerInfoLocale::English => "Frame update rate",
    }
}

fn status_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "状态",
        PlayerInfoLocale::English => "Status",
    }
}

fn format_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "格式",
        PlayerInfoLocale::English => "Format",
    }
}

fn unavailable_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "不可用",
        PlayerInfoLocale::English => "Unavailable",
    }
}

fn measuring_label(locale: PlayerInfoLocale) -> &'static str {
    match locale {
        PlayerInfoLocale::Chinese => "测量中",
        PlayerInfoLocale::English => "Measuring",
    }
}

pub(crate) fn audio_state_label(locale: PlayerInfoLocale, state: PlayerAudioState) -> &'static str {
    match (locale, state) {
        (PlayerInfoLocale::Chinese, PlayerAudioState::Pending) => "正在准备",
        (PlayerInfoLocale::Chinese, PlayerAudioState::NoAudio) => "无音轨",
        (PlayerInfoLocale::Chinese, PlayerAudioState::Ready) => "可用",
        (PlayerInfoLocale::Chinese, PlayerAudioState::Muted) => "已静音",
        (PlayerInfoLocale::Chinese, PlayerAudioState::Failed) => "不可用",
        (PlayerInfoLocale::English, PlayerAudioState::Pending) => "Preparing",
        (PlayerInfoLocale::English, PlayerAudioState::NoAudio) => "No audio track",
        (PlayerInfoLocale::English, PlayerAudioState::Ready) => "Available",
        (PlayerInfoLocale::English, PlayerAudioState::Muted) => "Muted",
        (PlayerInfoLocale::English, PlayerAudioState::Failed) => "Unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        }
    }

    fn render_info_fixture(
        context: &egui::Context,
        input: egui::RawInput,
        state: &mut PlayerInfoState,
        decoder: Option<&str>,
    ) -> PlayerInfoResponse {
        let mut output = None;
        let frame = context.run_ui(input, |ui| {
            output = Some(player_info_control(
                ui,
                state,
                PlayerInfoLocale::English,
                1.0,
                snapshot(None, decoder),
                true,
            ));
        });
        frame.drop_without_applying_deltas();
        output.expect("information fixture renders")
    }

    fn snapshot<'a>(
        frame: Option<PlayerFrameSample>,
        decoder: Option<&'a str>,
    ) -> PlayerInfoSnapshot<'a> {
        PlayerInfoSnapshot {
            developer_mode: false,
            stats: None,
            generation: 1,
            source: Some("Studio Mac"),
            frame,
            resolution: Some((1920, 1080)),
            video_codec: Some("avc1.640028"),
            decoder,
            requested_policy: None,
            execution: None,
            awaiting_backend: false,
            presentation: None,
            hardware_refused: false,
            audio_state: PlayerAudioState::Ready,
            audio_codec: Some("opus"),
            audio_sample_rate: Some(48_000),
            audio_channels: Some(2),
        }
    }

    #[test]
    fn playback_information_resets_when_the_view_generation_changes() {
        let mut info = PlayerInfoState::default();
        let first = PlayerFrameSample {
            view_generation: 4,
            decoder_generation: 1,
            sequence: 1,
        };
        assert!(info.sync_generation(4));
        info.toggle(1.0, Some(first));
        assert!(info.open());

        assert!(info.sync_generation(5));
        assert!(!info.open());
        assert_eq!(info.meter.updates_per_second, None);
        assert_eq!(info.meter.last_frame, None);
    }

    #[test]
    fn playback_information_counts_unique_ui_frames_without_filling_sequence_gaps() {
        let mut info = PlayerInfoState::default();
        let first = PlayerFrameSample {
            view_generation: 7,
            decoder_generation: 2,
            sequence: 10,
        };
        info.sync_generation(7);
        info.toggle(1.0, Some(first));

        info.meter.observe(1.2, Some(first));
        info.meter.observe(
            1.6,
            Some(PlayerFrameSample {
                sequence: 40,
                ..first
            }),
        );
        info.meter.observe(
            2.0,
            Some(PlayerFrameSample {
                sequence: 40,
                ..first
            }),
        );

        assert_eq!(info.meter.updates_per_second, Some(1.0));
    }

    #[test]
    fn a_static_frame_reports_zero_after_a_complete_window() {
        let mut info = PlayerInfoState::default();
        let frame = PlayerFrameSample {
            view_generation: 7,
            decoder_generation: 2,
            sequence: 10,
        };
        info.sync_generation(7);
        info.toggle(1.0, Some(frame));
        info.meter.observe(2.0, Some(frame));

        assert_eq!(info.meter.updates_per_second, Some(0.0));
    }

    #[test]
    fn playback_information_starts_a_fresh_window_for_a_replaced_decoder() {
        let mut info = PlayerInfoState::default();
        let first = PlayerFrameSample {
            view_generation: 9,
            decoder_generation: 1,
            sequence: 1,
        };
        info.sync_generation(9);
        info.toggle(1.0, Some(first));
        info.meter.observe(
            1.5,
            Some(PlayerFrameSample {
                sequence: 2,
                ..first
            }),
        );
        info.meter.observe(
            1.6,
            Some(PlayerFrameSample {
                decoder_generation: 2,
                sequence: 1,
                ..first
            }),
        );

        assert_eq!(info.meter.updates_per_second, None);
        assert_eq!(info.meter.accepted_frames, 0);
        assert_eq!(info.meter.window_started_at, Some(1.6));
    }

    #[test]
    fn closing_playback_information_discards_the_sampling_window() {
        let mut info = PlayerInfoState::default();
        let frame = PlayerFrameSample {
            view_generation: 3,
            decoder_generation: 1,
            sequence: 1,
        };
        info.sync_generation(3);
        info.toggle(1.0, Some(frame));
        info.toggle(1.5, Some(frame));

        assert!(!info.open());
        assert_eq!(info.meter.window_started_at, None);
        assert_eq!(info.meter.last_frame, None);
    }

    #[test]
    fn popup_opens_and_closes_from_the_toolbar_button() {
        let context = egui::Context::default();
        let mut state = PlayerInfoState::default();
        let initial = render_info_fixture(&context, egui::RawInput::default(), &mut state, None);
        assert!(!state.open());

        let _ = render_info_fixture(
            &context,
            click_input(initial.button_rect.center()),
            &mut state,
            None,
        );
        assert!(state.open());

        let _ = render_info_fixture(
            &context,
            click_input(initial.button_rect.center()),
            &mut state,
            None,
        );
        assert!(!state.open());
    }

    #[test]
    fn long_backend_names_render_at_narrow_width_without_expanding_the_ui() {
        egui::__run_test_ui(|ui| {
            ui.set_width(PANEL_MIN_WIDTH);
            show_player_info(
                ui,
                PlayerInfoLocale::English,
                snapshot(
                    None,
                    Some("An intentionally long decoder backend name that must truncate"),
                ),
                Some(0.0),
            );
            assert!(ui.min_rect().width() <= PANEL_MIN_WIDTH);
        });
    }

    #[test]
    fn playback_source_label_is_localized() {
        assert_eq!(source_label(PlayerInfoLocale::Chinese), "来源");
        assert_eq!(source_label(PlayerInfoLocale::English), "Source");
    }

    #[test]
    fn ordinary_playback_info_shows_codec_families_for_live_frames() {
        for (codec, family) in [
            ("avc3.640015", "H.264"),
            ("hev1.1.6.L60.90", "H.265"),
            ("av01.0.04M.08", "AV1"),
            ("vp8", "VP8"),
            ("vp09.00.20.08", "VP9"),
        ] {
            let frame = PlayerFrameSample {
                view_generation: 1,
                decoder_generation: 1,
                sequence: 1,
            };
            let mut info = snapshot(Some(frame), None);
            info.video_codec = Some(codec);
            let mut result = egui::Context::default().run_ui(Default::default(), |root| {
                show_player_info(root, PlayerInfoLocale::English, info, None);
            });
            let labels: Vec<_> = result
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(labels.contains(&family), "{codec}: {labels:?}");
            assert!(!labels.contains(&codec));
            result.textures_delta.clear();
        }
    }

    #[test]
    fn playback_info_rows_align_labels_left_and_values_right() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(300.0, 400.0),
                )),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(root, |ui| {
                        ui.set_width(300.0);
                        show_player_info(
                            ui,
                            PlayerInfoLocale::English,
                            snapshot(None, Some("videotoolbox")),
                            Some(30.0),
                        );
                    });
            },
        );
        let find = |text: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == text => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {text}"))
        };
        let label = find("Resolution");
        let value = find("1920 × 1080");
        assert!(
            label.left() < 2.0,
            "label should align to left edge, got {}",
            label.left()
        );
        assert!(
            (300.0 - value.right()).abs() < 4.0,
            "value should align to right edge, got right={}",
            value.right()
        );
        out.textures_delta.clear();
    }
}
