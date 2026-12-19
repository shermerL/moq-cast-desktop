//! Read-only Nearby device details modal, media capabilities table, and bandwidth tiles.

use std::time::Duration;

use egui::{
    Align, Context, CornerRadius, FontSelection, Frame, Id, Label, Layout, Margin, Modal, Rect,
    Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextWrapMode, Ui, UiBuilder,
    WidgetText, pos2, scroll_area::ScrollBarVisibility, style::ScrollStyle, text::LayoutJob, vec2,
};

use super::{Icon, Palette, StatusTone, dialog_header};
use crate::PlayerInfoLocale;

const DIALOG_MIN_WIDTH: f32 = 240.0;
const DIALOG_MAX_WIDTH: f32 = 480.0;
const DIALOG_VIEWPORT_MARGIN_X: f32 = 96.0;
const DIALOG_VIEWPORT_MARGIN_Y: f32 = 36.0;
const TABLE_CELL_PAD_X: f32 = 12.0;
const TABLE_CELL_PAD_Y: f32 = 8.0;
const BANDWIDTH_SIDE_BY_SIDE_MIN_WIDTH: f32 = 280.0;

/// Display-only media capability value for one direction of video or audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityCell<'a> {
    /// The peer did not report support for this media direction.
    NotReported,
    /// The peer reported support for this media direction without listing formats.
    FormatsNotListed,
    /// The peer reported specific format tokens such as `["H.264", "AV1", "VP8", "VP9"]`.
    Formats(&'a [&'a str]),
}

/// Display-only media capabilities reported by a Nearby peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerCapabilities<'a> {
    /// Video formats the peer reports it can send.
    pub send_video: CapabilityCell<'a>,
    /// Video formats the peer reports it can receive.
    pub recv_video: CapabilityCell<'a>,
    /// Audio formats the peer reports it can send.
    pub send_audio: CapabilityCell<'a>,
    /// Audio formats the peer reports it can receive.
    pub recv_audio: CapabilityCell<'a>,
    /// Optional declared sharing sources.
    pub sources: &'a [&'a str],
}

/// Optional secondary notice pinned inside the fixed identity strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerNotice<'a> {
    /// Semantic tone for the notice indicator and copy.
    pub tone: StatusTone,
    /// Localized notice text (for example, discovery lost).
    pub text: &'a str,
}

/// Display-only connection bandwidth estimates in bits per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BandwidthEstimates {
    /// Local congestion controller's send estimate, if available.
    pub send_bps: Option<u64>,
    /// Peer-reported receive-direction estimate, if available.
    pub recv_bps: Option<u64>,
}

/// Complete read-only details for an available Nearby peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerDetails<'a> {
    /// User-facing device name; never treated as an authenticated identity.
    pub name: &'a str,
    /// Optional full unmodified peer identifier for this run (selectable when present).
    pub id: Option<&'a str>,
    /// Current platform-projected status label.
    pub status: &'a str,
    /// Semantic meaning of `status`.
    pub tone: StatusTone,
    /// Optional secondary status notice pinned inside the fixed identity section.
    pub notice: Option<PeerNotice<'a>>,
    /// Declared peer media capabilities; `None` renders the empty state while keeping the title.
    pub capabilities: Option<PeerCapabilities<'a>>,
    /// Live connection bandwidth estimates.
    pub bandwidth: BandwidthEstimates,
}

/// Content state rendered inside the Nearby device details modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerDetailsState<'a> {
    /// Peer is present in the current platform snapshot.
    Available(PeerDetails<'a>),
    /// Peer is no longer available in the current platform snapshot.
    Unavailable {
        /// Optional full peer ID associated with the open modal.
        id: Option<&'a str>,
        /// Localized unavailable message.
        message: &'a str,
    },
}

/// Parameters for the shared Nearby device details modal across Windows, Linux, and macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerDetailsModal<'a> {
    /// Stable key used to isolate scroll position per device.
    pub peer_key: &'a str,
    /// Active UI language.
    pub locale: PlayerInfoLocale,
    /// Current peer details or unavailable state.
    pub state: PeerDetailsState<'a>,
}

/// Renders the shared Nearby device details modal.
///
/// Returns `true` when the user closes the modal via the close button, `Esc`, or outside click.
pub fn peer_details_modal(ctx: &Context, spec: PeerDetailsModal<'_>) -> bool {
    let chinese = matches!(spec.locale, PlayerInfoLocale::Chinese);
    let viewport = ctx.content_rect();
    let p = Palette::new(ctx.global_style().visuals.dark_mode);
    let frame = p.dialog();
    let content_width =
        (viewport.width() - DIALOG_VIEWPORT_MARGIN_X).clamp(DIALOG_MIN_WIDTH, DIALOG_MAX_WIDTH);
    let modal_max_height =
        (viewport.height() - DIALOG_VIEWPORT_MARGIN_Y - frame.total_margin().sum().y).max(160.0);

    let response = Modal::new(Id::new("v2-peer-details"))
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(content_width);
            ui.set_max_height(modal_max_height);
            ui.spacing_mut().scroll = ScrollStyle::solid();
            ui.spacing_mut().item_spacing.y = 0.0;

            let content_top = ui.cursor().top();
            let close_clicked = dialog_header(
                ui,
                text(chinese, "设备详情", "Device details"),
                text(chinese, "关闭设备详情", "Close device details"),
            )
            .clicked();
            ui.add_space(12.0);

            match spec.state {
                PeerDetailsState::Available(details) => {
                    show_identity_card(ui, p, details, chinese);
                    ui.add_space(14.0);

                    let used_top = (ui.cursor().top() - content_top).max(0.0);
                    let body_max_height = (modal_max_height - used_top).max(64.0);

                    ScrollArea::vertical()
                        .id_salt(("v2-peer-details-body", spec.peer_key))
                        .scroll_bar_visibility(ScrollBarVisibility::VisibleWhenNeeded)
                        .auto_shrink([false, true])
                        .max_height(body_max_height)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            show_capabilities(ui, details.capabilities, spec.locale);
                            ui.add_space(14.0);
                            show_bandwidth(ui, details.bandwidth, spec.locale);
                        });
                }
                PeerDetailsState::Unavailable { id, message } => {
                    show_unavailable_card(ui, p, id, message, chinese);
                }
            }

            close_clicked
        });

    response.should_close() || response.inner
}

/// Renders the read-only media capabilities section (title + table or empty card).
pub fn show_capabilities(
    ui: &mut Ui,
    capabilities: Option<PeerCapabilities<'_>>,
    locale: PlayerInfoLocale,
) {
    let chinese = matches!(locale, PlayerInfoLocale::Chinese);
    let p = Palette::for_ui(ui);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add(
            Label::new(
                RichText::new(text(chinese, "音视频能力", "Media capabilities"))
                    .size(14.0)
                    .line_height(Some(20.0))
                    .variation(b"wght", 600.0)
                    .color(p.text),
            )
            .selectable(false)
            .wrap(),
        );
        ui.add_space(8.0);

        let Some(caps) = capabilities else {
            Frame::new()
                .fill(p.hover)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        Label::new(
                            RichText::new(text(
                                chinese,
                                "暂无设备能力信息",
                                "No device capability information available",
                            ))
                            .size(13.0)
                            .line_height(Some(18.0))
                            .color(p.muted),
                        )
                        .selectable(false)
                        .wrap(),
                    );
                });
            return;
        };

        paint_capabilities_table(ui, p, caps, chinese);

        if !caps.sources.is_empty() {
            ui.add_space(8.0);
            show_sources_row(ui, p, caps.sources, chinese);
        }

        ui.add_space(6.0);
        ui.add(
            Label::new(
                RichText::new(text(
                    chinese,
                    "由对方 MoQCast 声明，实际共享内容以本场为准。",
                    "The other device reports these capabilities. The current stream may differ.",
                ))
                .size(12.0)
                .line_height(Some(17.0))
                .color(p.muted),
            )
            .selectable(false)
            .wrap(),
        );
    });
}

/// Renders the compact side-by-side connection bandwidth estimate section.
pub fn show_bandwidth(ui: &mut Ui, bandwidth: BandwidthEstimates, locale: PlayerInfoLocale) {
    let chinese = matches!(locale, PlayerInfoLocale::Chinese);
    let p = Palette::for_ui(ui);
    let tooltip = text(
        chinese,
        "发送由本机估计，接收由对方报告其发送估计。数值仅供参考，不能代表实际网速或剩余带宽；未关联的入站连接不显示。",
        "Send is estimated locally; receive is reported by the peer from its send estimate. Values are estimates only and do not represent actual link speed or spare capacity; unattributed inbound connections are not shown.",
    );

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add(
            Label::new(
                RichText::new(text(
                    chinese,
                    "连接带宽估计",
                    "Connection bandwidth estimate",
                ))
                .size(14.0)
                .line_height(Some(20.0))
                .variation(b"wght", 600.0)
                .color(p.text),
            )
            .selectable(false)
            .wrap(),
        )
        .on_hover_text(tooltip);
        ui.add_space(8.0);

        let avail_w = ui.available_width().max(160.0);
        let send_label = text(chinese, "本机发送", "Local send");
        let recv_label = text(chinese, "本机接收", "Local receive");

        if avail_w >= BANDWIDTH_SIDE_BY_SIDE_MIN_WIDTH {
            let gap = 10.0;
            let card_w = ((avail_w - gap) * 0.5).max(80.0);
            let card_h = measure_bandwidth_tile_height(ui, p, card_w, send_label, recv_label);
            let (row_rect, _) = ui.allocate_exact_size(vec2(avail_w, card_h), Sense::hover());
            let left_rect = Rect::from_min_size(row_rect.min, vec2(card_w, card_h));
            let right_rect = Rect::from_min_size(
                pos2(row_rect.left() + card_w + gap, row_rect.top()),
                vec2(avail_w - card_w - gap, card_h),
            );
            paint_bandwidth_tile(
                ui,
                left_rect,
                p,
                send_label,
                bandwidth.send_bps,
                chinese,
                tooltip,
            );
            paint_bandwidth_tile(
                ui,
                right_rect,
                p,
                recv_label,
                bandwidth.recv_bps,
                chinese,
                tooltip,
            );
        } else {
            let card_h = measure_bandwidth_tile_height(ui, p, avail_w, send_label, recv_label);
            let (top_rect, _) = ui.allocate_exact_size(vec2(avail_w, card_h), Sense::hover());
            paint_bandwidth_tile(
                ui,
                top_rect,
                p,
                send_label,
                bandwidth.send_bps,
                chinese,
                tooltip,
            );
            ui.add_space(8.0);
            let (bottom_rect, _) = ui.allocate_exact_size(vec2(avail_w, card_h), Sense::hover());
            paint_bandwidth_tile(
                ui,
                bottom_rect,
                p,
                recv_label,
                bandwidth.recv_bps,
                chinese,
                tooltip,
            );
        }
    });

    ui.ctx().request_repaint_after(Duration::from_secs(1));
}

fn show_identity_card(ui: &mut Ui, p: Palette, details: PeerDetails<'_>, chinese: bool) {
    Frame::new()
        .fill(p.hover)
        .stroke(Stroke::new(1.0, p.border.gamma_multiply(0.85)))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;

            let total_w = ui.available_width().max(120.0);
            let icon_slot = 24.0;
            let icon_gap = 10.0;
            let body_w = (total_w - icon_slot - icon_gap).max(80.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = icon_gap;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(icon_slot, 22.0), Sense::hover());
                Icon::Monitor.paint(
                    ui,
                    Rect::from_center_size(icon_rect.center(), vec2(18.0, 18.0)),
                    p.muted,
                );

                ui.allocate_ui_with_layout(vec2(body_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(body_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    show_name_and_status_row(
                        ui,
                        p,
                        body_w,
                        details.name,
                        details.status,
                        details.tone,
                    );

                    if let Some(id) = details.id.filter(|id| !id.is_empty()) {
                        ui.add_space(4.0);
                        show_selectable_id_row(ui, p, id, chinese);
                    }
                });
            });

            if let Some(notice) = details.notice {
                ui.add_space(8.0);
                let (sep_rect, _) = ui.allocate_exact_size(vec2(total_w, 1.0), Sense::hover());
                ui.painter().line_segment(
                    [sep_rect.left_center(), sep_rect.right_center()],
                    Stroke::new(1.0, p.border.gamma_multiply(0.75)),
                );
                ui.add_space(7.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    notice.tone.indicator(ui);
                    ui.add(
                        Label::new(
                            RichText::new(notice.text)
                                .size(12.5)
                                .line_height(Some(17.0))
                                .color(notice.tone.color(p)),
                        )
                        .selectable(false)
                        .wrap(),
                    );
                });
            }
        });
}

fn show_unavailable_card(ui: &mut Ui, p: Palette, id: Option<&str>, message: &str, chinese: bool) {
    Frame::new()
        .fill(p.hover)
        .stroke(Stroke::new(1.0, p.border.gamma_multiply(0.85)))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;

            let total_w = ui.available_width().max(120.0);
            let icon_slot = 24.0;
            let icon_gap = 10.0;
            let body_w = (total_w - icon_slot - icon_gap).max(80.0);

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = icon_gap;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(icon_slot, 22.0), Sense::hover());
                Icon::Monitor.paint(
                    ui,
                    Rect::from_center_size(icon_rect.center(), vec2(18.0, 18.0)),
                    p.muted,
                );

                ui.allocate_ui_with_layout(vec2(body_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(body_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(
                        Label::new(
                            RichText::new(message)
                                .size(14.0)
                                .line_height(Some(20.0))
                                .variation(b"wght", 500.0)
                                .color(p.text),
                        )
                        .selectable(false)
                        .wrap(),
                    );
                    if let Some(id) = id.filter(|id| !id.is_empty()) {
                        ui.add_space(4.0);
                        show_selectable_id_row(ui, p, id, chinese);
                    }
                });
            });
        });
}

fn show_name_and_status_row(
    ui: &mut Ui,
    p: Palette,
    width: f32,
    name: &str,
    status: &str,
    tone: StatusTone,
) {
    let status_rich = RichText::new(status)
        .size(13.0)
        .line_height(Some(18.0))
        .variation(b"wght", 500.0)
        .color(tone.color(p));
    let status_text_w = measure_single_line(ui, status_rich.clone()).x;
    let indicator_w = if matches!(tone, StatusTone::Warning | StatusTone::Error) {
        16.0
    } else {
        12.0
    };
    let status_gap = 6.0;
    let status_total_w = indicator_w + status_gap + status_text_w + 2.0;
    let gutter = 12.0;

    if !status.is_empty() && width - status_total_w - gutter >= 120.0 {
        let name_w = (width - status_total_w - gutter).max(80.0);
        let row_h = 22.0;
        let (row_rect, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());

        let name_rect = Rect::from_min_size(row_rect.min, vec2(name_w, row_h));
        let name_resp = label_in_rect(
            ui,
            name_rect,
            Layout::left_to_right(Align::Center),
            Label::new(
                RichText::new(name)
                    .size(15.0)
                    .line_height(Some(20.0))
                    .variation(b"wght", 600.0)
                    .color(p.text),
            )
            .selectable(false)
            .truncate()
            .halign(Align::Min),
        );
        name_resp.on_hover_text(name);

        let status_rect = Rect::from_min_size(
            pos2(row_rect.right() - status_total_w, row_rect.top()),
            vec2(status_total_w, row_h),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(status_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = status_gap;
                tone.indicator(ui);
                ui.add(Label::new(status_rich).selectable(false).extend());
            },
        );
    } else {
        let name_resp = ui.add(
            Label::new(
                RichText::new(name)
                    .size(15.0)
                    .line_height(Some(20.0))
                    .variation(b"wght", 600.0)
                    .color(p.text),
            )
            .selectable(false)
            .truncate(),
        );
        name_resp.on_hover_text(name);

        if !status.is_empty() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = status_gap;
                tone.indicator(ui);
                ui.add(Label::new(status_rich).selectable(false).wrap());
            });
        }
    }
}

fn show_selectable_id_row(ui: &mut Ui, p: Palette, id: &str, chinese: bool) {
    let prefix = text(chinese, "设备 ID:", "Device ID:");
    let hint = text(chinese, "标识属于本次运行。", "Identifier for this run.");
    let prefix_rich = RichText::new(prefix)
        .size(12.0)
        .line_height(Some(16.0))
        .color(p.muted);
    let prefix_w = measure_single_line(ui, prefix_rich.clone()).x;
    let avail_w = ui.available_width();
    let gap = if chinese { 2.0 } else { 4.0 };

    if avail_w > prefix_w + gap + 64.0 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add(Label::new(prefix_rich).selectable(false));
            ui.add(
                Label::new(
                    RichText::new(id)
                        .size(12.0)
                        .line_height(Some(16.0))
                        .color(p.muted),
                )
                .selectable(true)
                .wrap(),
            )
            .on_hover_text(hint);
        });
    } else {
        ui.add(Label::new(prefix_rich).selectable(false));
        ui.add_space(2.0);
        ui.add(
            Label::new(
                RichText::new(id)
                    .size(12.0)
                    .line_height(Some(16.0))
                    .color(p.muted),
            )
            .selectable(true)
            .wrap(),
        )
        .on_hover_text(hint);
    }
}

fn paint_capabilities_table(ui: &mut Ui, p: Palette, caps: PeerCapabilities<'_>, chinese: bool) {
    let header_fill = p.canvas.lerp_to_gamma(p.surface, 0.42);
    let row_divider = p.border.gamma_multiply(0.8);
    let col_divider = p.border.gamma_multiply(0.75);

    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let total_w = ui.available_width().max(180.0);

            let video_label = text(chinese, "视频", "Video");
            let audio_label = text(chinese, "音频", "Audio");
            let mut label_col_w: f32 = if chinese { 56.0 } else { 62.0 };
            for sample in [video_label, audio_label] {
                let measured = measure_single_line(
                    ui,
                    RichText::new(sample)
                        .size(13.0)
                        .line_height(Some(18.0))
                        .variation(b"wght", 500.0)
                        .color(p.muted),
                )
                .x + 2.0 * TABLE_CELL_PAD_X;
                label_col_w = label_col_w.max(measured);
            }
            label_col_w = label_col_w.min(total_w * 0.28);
            let data_col_w = ((total_w - label_col_w) * 0.5).max(56.0);
            let col1_x = label_col_w;
            let col2_x = label_col_w + data_col_w;
            let col2_w = (total_w - col2_x).max(56.0);
            let cell_text_w = (data_col_w - 2.0 * TABLE_CELL_PAD_X).max(24.0);
            let cell2_text_w = (col2_w - 2.0 * TABLE_CELL_PAD_X).max(24.0);

            // Header row
            let send_header = text(chinese, "对方可发送", "Peer can send");
            let recv_header = text(chinese, "对方可接收", "Peer can receive");
            let send_header_galley = layout_header_galley(ui, p, send_header, cell_text_w);
            let recv_header_galley = layout_header_galley(ui, p, recv_header, cell2_text_w);
            let header_h = send_header_galley
                .size()
                .y
                .max(recv_header_galley.size().y)
                .max(16.0)
                + 14.0;
            let header_h = header_h.max(30.0);

            let (header_rect, _) = ui.allocate_exact_size(vec2(total_w, header_h), Sense::hover());
            ui.painter().rect_filled(
                header_rect,
                CornerRadius {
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
            ui.painter().line_segment(
                [
                    pos2(header_rect.left() + col2_x, header_rect.top()),
                    pos2(header_rect.left() + col2_x, header_rect.bottom()),
                ],
                Stroke::new(1.0, col_divider),
            );

            let send_header_y = header_rect.top() + (header_h - send_header_galley.size().y) * 0.5;
            let recv_header_y = header_rect.top() + (header_h - recv_header_galley.size().y) * 0.5;
            ui.painter().galley(
                pos2(
                    header_rect.left() + col1_x + TABLE_CELL_PAD_X,
                    send_header_y,
                ),
                send_header_galley,
                p.muted,
            );
            ui.painter().galley(
                pos2(
                    header_rect.left() + col2_x + TABLE_CELL_PAD_X,
                    recv_header_y,
                ),
                recv_header_galley,
                p.muted,
            );

            // Data rows
            let rows = [
                (video_label, caps.send_video, caps.recv_video, true),
                (audio_label, caps.send_audio, caps.recv_audio, false),
            ];
            for (medium, send_cell, recv_cell, draw_bottom_divider) in rows {
                let label_galley = layout_row_label_galley(
                    ui,
                    p,
                    medium,
                    (label_col_w - 2.0 * TABLE_CELL_PAD_X).max(16.0),
                );
                let send_galley = layout_cell_galley(ui, p, send_cell, cell_text_w, chinese);
                let recv_galley = layout_cell_galley(ui, p, recv_cell, cell2_text_w, chinese);
                let row_h = label_galley
                    .size()
                    .y
                    .max(send_galley.size().y)
                    .max(recv_galley.size().y)
                    + 2.0 * TABLE_CELL_PAD_Y;
                let row_h = row_h.max(34.0);

                let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, row_h), Sense::hover());

                ui.painter().line_segment(
                    [
                        pos2(row_rect.left() + col2_x, row_rect.top()),
                        pos2(row_rect.left() + col2_x, row_rect.bottom()),
                    ],
                    Stroke::new(1.0, col_divider),
                );
                if draw_bottom_divider {
                    ui.painter().line_segment(
                        [row_rect.left_bottom(), row_rect.right_bottom()],
                        Stroke::new(1.0, row_divider),
                    );
                }

                let text_y = row_rect.top() + TABLE_CELL_PAD_Y;
                ui.painter().galley(
                    pos2(row_rect.left() + TABLE_CELL_PAD_X, text_y),
                    label_galley,
                    p.muted,
                );
                ui.painter().galley(
                    pos2(row_rect.left() + col1_x + TABLE_CELL_PAD_X, text_y),
                    send_galley,
                    p.text,
                );
                ui.painter().galley(
                    pos2(row_rect.left() + col2_x + TABLE_CELL_PAD_X, text_y),
                    recv_galley,
                    p.text,
                );
            }
        });
}

fn show_sources_row(ui: &mut Ui, p: Palette, sources: &[&str], chinese: bool) {
    let label = text(chinese, "共享来源", "Sources");
    let label_rich = RichText::new(label)
        .size(12.5)
        .line_height(Some(18.0))
        .variation(b"wght", 500.0)
        .color(p.muted);
    let label_w = measure_single_line(ui, label_rich.clone()).x;
    let gap = 10.0;
    let avail_w = ui.available_width().max(120.0);

    if avail_w > label_w + gap + 80.0 {
        let value_w = (avail_w - label_w - gap).max(40.0);
        let value_job = build_token_job(ui, p, sources, value_w, 12.5, 400.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add(Label::new(label_rich).selectable(false));
            ui.add(Label::new(value_job).selectable(false));
        });
    } else {
        ui.add(Label::new(label_rich).selectable(false));
        ui.add_space(2.0);
        let value_job = build_token_job(ui, p, sources, avail_w, 12.5, 400.0);
        ui.add(Label::new(value_job).selectable(false));
    }
}

fn measure_bandwidth_tile_height(
    ui: &Ui,
    p: Palette,
    tile_w: f32,
    send_label: &str,
    recv_label: &str,
) -> f32 {
    let inner_w = (tile_w - 24.0).max(40.0);
    let label_h = [send_label, recv_label]
        .into_iter()
        .map(|label| {
            WidgetText::from(
                RichText::new(label)
                    .size(12.0)
                    .line_height(Some(16.0))
                    .color(p.muted),
            )
            .into_galley(
                ui,
                Some(TextWrapMode::Wrap),
                inner_w,
                FontSelection::Default,
            )
            .size()
            .y
        })
        .fold(16.0_f32, f32::max);
    // Top pad (8) + label + gap (4) + value line (20) + bottom pad (8)
    (8.0 + label_h + 4.0 + 20.0 + 8.0).max(56.0)
}

fn paint_bandwidth_tile(
    ui: &mut Ui,
    rect: Rect,
    p: Palette,
    direction_label: &str,
    rate_bps: Option<u64>,
    chinese: bool,
    tooltip: &str,
) {
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        p.hover,
        Stroke::new(1.0, p.border.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
    let inner = rect.shrink2(vec2(12.0, 8.0));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(inner.width().max(1.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(
                Label::new(
                    RichText::new(direction_label)
                        .size(12.0)
                        .line_height(Some(16.0))
                        .color(p.muted),
                )
                .selectable(false)
                .wrap(),
            );
            ui.add_space(4.0);
            let value_text = match rate_bps {
                Some(rate) => RichText::new(format!("{:.2} Mbps", rate as f64 / 1_000_000.0))
                    .size(14.0)
                    .line_height(Some(20.0))
                    .variation(b"wght", 600.0)
                    .color(p.text),
                None => RichText::new(text(chinese, "不可用", "Unavailable"))
                    .size(13.0)
                    .line_height(Some(20.0))
                    .color(p.muted),
            };
            ui.add(Label::new(value_text).selectable(false).truncate());
        },
    );
    ui.interact(rect, ui.id().with(direction_label), Sense::hover())
        .on_hover_text(tooltip);
}

fn layout_header_galley(
    ui: &Ui,
    p: Palette,
    label: &str,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    WidgetText::from(
        RichText::new(label)
            .size(12.5)
            .line_height(Some(16.0))
            .variation(b"wght", 600.0)
            .color(p.muted),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        max_width,
        FontSelection::Default,
    )
}

fn layout_row_label_galley(
    ui: &Ui,
    p: Palette,
    label: &str,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    WidgetText::from(
        RichText::new(label)
            .size(13.0)
            .line_height(Some(18.0))
            .variation(b"wght", 500.0)
            .color(p.muted),
    )
    .into_galley(
        ui,
        Some(TextWrapMode::Wrap),
        max_width,
        FontSelection::Default,
    )
}

fn layout_cell_galley(
    ui: &Ui,
    p: Palette,
    cell: CapabilityCell<'_>,
    max_width: f32,
    chinese: bool,
) -> std::sync::Arc<egui::Galley> {
    match cell {
        CapabilityCell::NotReported => WidgetText::from(
            RichText::new(text(chinese, "未提供", "Not reported"))
                .size(13.0)
                .line_height(Some(18.0))
                .color(p.muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Wrap),
            max_width,
            FontSelection::Default,
        ),
        CapabilityCell::FormatsNotListed => WidgetText::from(
            RichText::new(text(
                chinese,
                "支持，格式未列出",
                "Supported, formats not listed",
            ))
            .size(13.0)
            .line_height(Some(18.0))
            .color(p.muted),
        )
        .into_galley(
            ui,
            Some(TextWrapMode::Wrap),
            max_width,
            FontSelection::Default,
        ),
        CapabilityCell::Formats(tokens) => {
            let job = build_token_job(ui, p, tokens, max_width, 13.0, 500.0);
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        }
    }
}

/// Packs tokens separated by muted middots onto explicit lines so tokens like `H.264` are never
/// split and a middot only separates tokens on the same line.
fn build_token_job(
    ui: &Ui,
    p: Palette,
    tokens: &[&str],
    max_width: f32,
    size: f32,
    token_weight: f32,
) -> LayoutJob {
    let style = ui.style();
    let tok_rich = |s: &str| {
        RichText::new(s)
            .size(size)
            .line_height(Some(18.0))
            .variation(b"wght", token_weight)
            .color(p.text)
    };
    let sep_rich = |s: &str| {
        RichText::new(s)
            .size(size)
            .line_height(Some(18.0))
            .color(p.muted)
    };

    let separator = sep_rich(" · ");
    let gap = measure_single_line(ui, separator.clone()).x;
    let mut job = LayoutJob::default();
    let mut line_width = 0.0;
    let mut any_single_token_overflows = false;
    for (index, token) in tokens.iter().enumerate() {
        let text = tok_rich(token);
        let width = measure_single_line(ui, text.clone()).x;
        any_single_token_overflows |= width > max_width;
        if index > 0 {
            if line_width + gap + width <= max_width {
                separator
                    .clone()
                    .append_to(&mut job, style, FontSelection::Default, Align::Min);
                line_width += gap;
            } else {
                sep_rich("\n").append_to(&mut job, style, FontSelection::Default, Align::Min);
                line_width = 0.0;
            }
        }
        text.append_to(&mut job, style, FontSelection::Default, Align::Min);
        line_width += width;
    }

    job.wrap.max_width = if any_single_token_overflows {
        max_width
    } else {
        f32::INFINITY
    };
    job
}

fn measure_single_line(ui: &Ui, text: RichText) -> egui::Vec2 {
    WidgetText::from(text)
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            FontSelection::Default,
        )
        .size()
}

fn label_in_rect(ui: &mut Ui, rect: Rect, layout: Layout, label: Label) -> Response {
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        ui.add(label)
    })
    .inner
}

fn text<'a>(chinese: bool, zh: &'a str, en: &'a str) -> &'a str {
    if chinese { zh } else { en }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use egui::{
        Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Shape, Theme,
    };

    use super::*;
    use crate::{NOTO_SANS_SC, install_ui_font, v2};

    fn setup_ctx(dark: bool) -> Context {
        let ctx = Context::default();
        install_ui_font(&ctx, Cow::Borrowed(NOTO_SANS_SC));
        v2::install(&ctx);
        ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        ctx
    }

    struct PaintedText {
        text: String,
        rect: Rect,
        clip: Rect,
        rows: Vec<String>,
        sections: Vec<(String, egui::Color32)>,
    }

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<PaintedText> {
        let mut out = Vec::new();
        fn visit(shape: &Shape, clip: Rect, out: &mut Vec<PaintedText>) {
            match shape {
                Shape::Text(t) => {
                    let sections = t
                        .galley
                        .job
                        .sections
                        .iter()
                        .map(|s| {
                            let start = usize::from(s.byte_range.start);
                            let end = usize::from(s.byte_range.end);
                            (t.galley.job.text[start..end].to_owned(), s.format.color)
                        })
                        .collect();
                    out.push(PaintedText {
                        text: t.galley.text().to_owned(),
                        rect: t.galley.rect.translate(t.pos.to_vec2()),
                        clip,
                        rows: t.galley.rows.iter().map(|r| r.text().to_owned()).collect(),
                        sections,
                    });
                }
                Shape::Vec(v) => {
                    for s in v {
                        visit(s, clip, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in shapes {
            visit(&clipped.shape, clipped.clip_rect, &mut out);
        }
        out
    }

    fn run_modal_at(
        ctx: &Context,
        viewport: egui::Vec2,
        time: f64,
        spec: PeerDetailsModal<'_>,
        events: Vec<Event>,
    ) -> (egui::FullOutput, bool) {
        let mut closed = false;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, viewport)),
                time: Some(time),
                events,
                ..Default::default()
            },
            |root| {
                closed = peer_details_modal(root.ctx(), spec);
            },
        );
        out.textures_delta.clear();
        (out, closed)
    }

    fn run_modal(
        ctx: &Context,
        viewport: egui::Vec2,
        spec: PeerDetailsModal<'_>,
        events: Vec<Event>,
    ) -> (egui::FullOutput, bool) {
        run_modal_at(ctx, viewport, 0.0, spec, events)
    }

    fn four_codec_caps() -> PeerCapabilities<'static> {
        PeerCapabilities {
            send_video: CapabilityCell::Formats(&["H.264", "AV1", "VP8", "VP9"]),
            recv_video: CapabilityCell::Formats(&["H.264", "AV1", "VP8", "VP9"]),
            send_audio: CapabilityCell::Formats(&["Opus"]),
            recv_audio: CapabilityCell::Formats(&["Opus", "PCM"]),
            sources: &[],
        }
    }

    #[test]
    fn wrapped_formats_have_no_dangling_separators() {
        let ctx = setup_ctx(false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let tokens = ["H.264", "H.265", "AV1", "VP8", "VP9"];
            let job = build_token_job(ui, Palette::new(false), &tokens, 110.0, 14.0, 500.0);
            assert!(job.text.contains('\n'));
            for line in job.text.lines() {
                assert!(!line.trim().starts_with('·') && !line.trim().ends_with('·'));
            }
            assert_eq!(job.text.replace('\n', " · "), tokens.join(" · "));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn standard_680x520_fits_single_screen_with_order_alignment_and_muted_middots() {
        for dark in [false, true] {
            let p = Palette::new(dark);
            for locale in [PlayerInfoLocale::Chinese, PlayerInfoLocale::English] {
                let zh = matches!(locale, PlayerInfoLocale::Chinese);
                let ctx = setup_ctx(dark);
                let spec = PeerDetailsModal {
                    peer_key: "ab8b4b03620a9c45",
                    locale,
                    state: PeerDetailsState::Available(PeerDetails {
                        name: if zh {
                            "附近设备 · 0A9C45"
                        } else {
                            "Nearby device · 0A9C45"
                        },
                        id: Some("ab8b4b03620a9c45"),
                        status: if zh { "已连接" } else { "Connected" },
                        tone: StatusTone::Active,
                        notice: None,
                        capabilities: Some(four_codec_caps()),
                        bandwidth: BandwidthEstimates {
                            send_bps: Some(11_480_000),
                            recv_bps: Some(23_140_000),
                        },
                    }),
                };
                for _ in 0..2 {
                    run_modal(&ctx, vec2(680.0, 520.0), spec, vec![]);
                }
                let (out, closed) = run_modal(&ctx, vec2(680.0, 520.0), spec, vec![]);
                assert!(!closed);

                let items = collect_texts(&out.shapes);
                let find = |needle: &str| {
                    items
                        .iter()
                        .find(|t| t.text == needle)
                        .unwrap_or_else(|| panic!("missing {needle} (zh={zh}, dark={dark})"))
                };

                let id_item = find("ab8b4b03620a9c45");
                let caps_title = find(text(zh, "音视频能力", "Media capabilities"));
                let bw_title = find(text(zh, "连接带宽估计", "Connection bandwidth estimate"));
                let send_bw = find(text(zh, "本机发送", "Local send"));
                let recv_bw = find(text(zh, "本机接收", "Local receive"));
                let send_val = find("11.48 Mbps");
                let recv_val = find("23.14 Mbps");

                // Order: fixed identity above capabilities above compact side-by-side bandwidth.
                assert!(id_item.rect.bottom() < caps_title.rect.top());
                assert!(caps_title.rect.bottom() < bw_title.rect.top());
                assert!((send_bw.rect.top() - recv_bw.rect.top()).abs() <= 0.5);
                assert!(send_bw.rect.left() < recv_bw.rect.left());
                assert!(send_val.clip.contains_rect(send_val.rect));
                assert!(recv_val.clip.contains_rect(recv_val.rect));

                // 4 video formats fit on a single line at 680x520 with muted middots.
                let video_cells: Vec<_> = items
                    .iter()
                    .filter(|t| t.text == "H.264 · AV1 · VP8 · VP9")
                    .collect();
                assert_eq!(video_cells.len(), 2);
                for cell in &video_cells {
                    assert_eq!(
                        cell.rows.len(),
                        1,
                        "4 formats must fit on 1 line: {:?}",
                        cell.rows
                    );
                    assert!(
                        cell.sections
                            .iter()
                            .any(|(s, c)| s == " · " && *c == p.muted)
                    );
                    assert!(
                        cell.sections
                            .iter()
                            .any(|(s, c)| s == "H.264" && *c == p.text)
                    );
                }

                // Live bandwidth keeps 1s repaint cadence.
                let repaint_delay = out
                    .viewport_output
                    .values()
                    .next()
                    .map(|v| v.repaint_delay)
                    .unwrap();
                assert!(repaint_delay <= Duration::from_secs(1));
            }
        }
    }

    #[test]
    fn low_height_scrolls_body_only_keeps_identity_fixed_and_isolates_per_device() {
        let ctx = setup_ctx(false);
        let viewport = vec2(680.0, 300.0);
        let make_spec = |peer_key: &'static str, name: &'static str| PeerDetailsModal {
            peer_key,
            locale: PlayerInfoLocale::Chinese,
            state: PeerDetailsState::Available(PeerDetails {
                name,
                id: Some(peer_key),
                status: "已连接",
                tone: StatusTone::Active,
                notice: Some(PeerNotice {
                    tone: StatusTone::Warning,
                    text: "设备不再可发现",
                }),
                capabilities: Some(PeerCapabilities {
                    send_video: CapabilityCell::Formats(&["H.264", "H.265", "AV1", "VP8", "VP9"]),
                    recv_video: CapabilityCell::Formats(&["H.264", "H.265", "AV1", "VP8", "VP9"]),
                    send_audio: CapabilityCell::Formats(&["Opus", "PCM"]),
                    recv_audio: CapabilityCell::Formats(&["Opus", "PCM"]),
                    sources: &["屏幕或窗口", "摄像头", "麦克风", "系统声音"],
                }),
                bandwidth: BandwidthEstimates {
                    send_bps: Some(11_480_000),
                    recv_bps: Some(23_140_000),
                },
            }),
        };

        let spec_a = make_spec("peer-aaaa00000001", "设备甲");
        let spec_b = make_spec("peer-bbbb00000002", "设备乙");

        let mut t = 0.0;
        let mut step = |dt: f64, spec: PeerDetailsModal<'_>, events: Vec<Event>| {
            t += dt;
            run_modal_at(&ctx, viewport, t, spec, events)
        };

        for _ in 0..3 {
            step(0.016, spec_a, vec![]);
        }
        let (before, _) = step(0.016, spec_a, vec![]);
        let before_items = collect_texts(&before.shapes);
        fn find<'a>(items: &'a [PaintedText], needle: &str) -> &'a PaintedText {
            items
                .iter()
                .find(|t| t.text == needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        }

        let name_y_before = find(&before_items, "设备甲").rect.top();
        let notice_y_before = find(&before_items, "设备不再可发现").rect.top();
        let caps_before = find(&before_items, "音视频能力");
        let caps_y_before = caps_before.rect.top();

        // Scroll inside the body scroll area and settle smooth-scroll residual with deterministic time.
        let scroll_point = caps_before.clip.center();
        step(
            0.016,
            spec_a,
            vec![
                Event::PointerMoved(scroll_point),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    delta: vec2(0.0, -40.0),
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        for _ in 0..8 {
            step(0.1, spec_a, vec![]);
        }
        let (after, _) = step(0.1, spec_a, vec![Event::PointerMoved(Pos2::ZERO)]);
        let after_items = collect_texts(&after.shapes);

        // Fixed identity and notice stay stationary while body content scrolls up.
        assert!((find(&after_items, "设备甲").rect.top() - name_y_before).abs() <= 0.5);
        assert!((find(&after_items, "设备不再可发现").rect.top() - notice_y_before).abs() <= 0.5);
        let caps_scrolled_up = after_items
            .iter()
            .find(|t| t.text == "音视频能力")
            .is_none_or(|t| t.rect.top() < caps_y_before - 10.0);
        assert!(caps_scrolled_up);

        // Switching to another peer starts strictly at the top of the body scroll area.
        for _ in 0..2 {
            step(0.016, spec_b, vec![]);
        }
        let (peer_b_out, _) = step(0.016, spec_b, vec![]);
        let peer_b_items = collect_texts(&peer_b_out.shapes);
        let peer_b_caps = find(&peer_b_items, "音视频能力");
        assert!(
            (peer_b_caps.rect.top() - peer_b_caps.clip.top()).abs() <= 0.5,
            "peer B must start at top: rect={:?} clip={:?}",
            peer_b_caps.rect,
            peer_b_caps.clip
        );

        // Switching back to peer A preserves its isolated scroll offset.
        let (peer_a_again, _) = step(0.016, spec_a, vec![]);
        let peer_a_items = collect_texts(&peer_a_again.shapes);
        let peer_a_still_scrolled = peer_a_items
            .iter()
            .find(|t| t.text == "音视频能力")
            .is_none_or(|t| t.rect.top() < t.clip.top() - 10.0);
        assert!(peer_a_still_scrolled);
    }

    #[test]
    fn long_device_name_never_collides_with_status_and_esc_or_close_dismisses() {
        let long_name = "超长无空格设备名称_SuperLongUnbrokenWorkstationDisplayName_20261216";
        for width in [680.0, 360.0] {
            let ctx = setup_ctx(false);
            let spec = PeerDetailsModal {
                peer_key: "peer-long",
                locale: PlayerInfoLocale::Chinese,
                state: PeerDetailsState::Available(PeerDetails {
                    name: long_name,
                    id: Some("ab8b4b03620a9c45"),
                    status: "正在连接",
                    tone: StatusTone::Busy,
                    notice: None,
                    capabilities: None,
                    bandwidth: BandwidthEstimates::default(),
                }),
            };
            for _ in 0..2 {
                run_modal(&ctx, vec2(width, 520.0), spec, vec![]);
            }
            let (out, _) = run_modal(&ctx, vec2(width, 520.0), spec, vec![]);
            let items = collect_texts(&out.shapes);
            let name_rect = items
                .iter()
                .find(|t| t.text.starts_with("超长无空格设备名称"))
                .expect("name painted")
                .rect;
            let status_rect = items
                .iter()
                .find(|t| t.text == "正在连接")
                .expect("status painted")
                .rect;
            assert!(
                !name_rect.intersects(status_rect),
                "name {name_rect:?} collided with status {status_rect:?} at width={width}"
            );

            // Esc closes the modal.
            let (_, esc_closed) = run_modal(
                &ctx,
                vec2(width, 520.0),
                spec,
                vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert!(esc_closed, "Esc must close peer details modal");
        }

        // Clicking the close icon button closes the modal; unavailable state renders without table.
        let ctx = setup_ctx(true);
        let spec = PeerDetailsModal {
            peer_key: "peer-gone",
            locale: PlayerInfoLocale::English,
            state: PeerDetailsState::Unavailable {
                id: Some("peer-gone"),
                message: "Device unavailable",
            },
        };
        for _ in 0..2 {
            run_modal(&ctx, vec2(680.0, 520.0), spec, vec![]);
        }
        let (out, _) = run_modal(&ctx, vec2(680.0, 520.0), spec, vec![]);
        let items = collect_texts(&out.shapes);
        assert!(items.iter().any(|t| t.text == "Device unavailable"));
        assert!(items.iter().any(|t| t.text == "peer-gone"));
        assert!(!items.iter().any(|t| t.text == "Media capabilities"));

        let close_tex = ctx
            .data(|d| d.get_temp::<egui::TextureHandle>(Id::new("v2-icon-close")))
            .expect("close icon texture")
            .id();
        let close_rect = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(m) if m.texture_id == close_tex => Some(m.calc_bounds()),
                _ => None,
            })
            .expect("close icon bounds");
        run_modal(
            &ctx,
            vec2(680.0, 520.0),
            spec,
            vec![
                Event::PointerMoved(close_rect.center()),
                Event::PointerButton {
                    pos: close_rect.center(),
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (_, click_closed) = run_modal(
            &ctx,
            vec2(680.0, 520.0),
            spec,
            vec![Event::PointerButton {
                pos: close_rect.center(),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(click_closed, "Close button must dismiss peer details modal");
    }
}
