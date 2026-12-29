//! Opt-in S2 presentation primitives; existing platform components keep their theme.

use egui::{Color32, Context, Frame, Margin, Response, RichText, Stroke, Ui, Vec2};

pub mod codecs;
mod form;
pub mod peer_details;
mod qr;
pub use form::{
    TextField, disclosure, disclosure_with_badge, home_header, search_field, segmented, select,
    select_with_width, switch, switch_with_label,
};
pub use peer_details::{
    BandwidthEstimates, CapabilityCell, PeerCapabilities, PeerDetails, PeerDetailsModal,
    PeerDetailsState, PeerNotice, peer_details_modal,
};
pub use qr::{QrCode, qr_button};

/// Decimal Mbps for sender and receiver details. Reserve zero for a measured idle interval.
pub fn payload_mbps_text(value: f64) -> String {
    if value > 0.0 && value < 0.001 {
        "<0.001".into()
    } else {
        format!("{value:.3}")
    }
}

/// Semantic colors for the S2 desktop shell.
#[derive(Clone, Copy)]
pub struct Palette {
    /// Main window background.
    pub canvas: Color32,
    /// Card background.
    pub surface: Color32,
    /// Primary text.
    pub text: Color32,
    /// Supporting text.
    pub muted: Color32,
    /// Card and control outline.
    pub border: Color32,
    /// Primary action color.
    pub accent: Color32,
    /// Indicator for a healthy service, not proof of a remote connection.
    pub success: Color32,
    /// Attention needed while part of a task remains usable.
    pub warning: Color32,
    /// Foreground for stopping media or disconnecting services.
    pub danger: Color32,
    /// Background for stopping media or disconnecting services.
    pub danger_soft: Color32,
    /// Tinted identity background.
    pub soft: Color32,
    /// Hovered control background.
    pub hover: Color32,
}

impl Palette {
    /// Resolves the palette from the active native theme.
    pub fn for_ui(ui: &Ui) -> Self {
        Self::new(ui.visuals().dark_mode)
    }

    /// Returns the light or dark S2 palette.
    pub fn new(dark: bool) -> Self {
        let rgb = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
        if dark {
            Self {
                canvas: rgb(0x17191a),
                surface: rgb(0x222526),
                text: rgb(0xe5e8e8),
                muted: rgb(0xa4adaf),
                border: rgb(0x343b3d),
                accent: rgb(0x9ec7be),
                success: rgb(0x68c990),
                warning: rgb(0xe8ba69),
                danger: rgb(0xffb0a9),
                danger_soft: rgb(0x3e2827),
                soft: rgb(0x293e3a),
                hover: rgb(0x2b3334),
            }
        } else {
            Self {
                canvas: rgb(0xeff5f8),
                surface: Color32::WHITE,
                text: rgb(0x17232d),
                muted: rgb(0x52626d),
                border: rgb(0xdce5e9),
                accent: rgb(0x1d7670),
                success: rgb(0x1f7a4d),
                warning: rgb(0x8b5b12),
                danger: rgb(0xae2b24),
                danger_soft: rgb(0xfce8e6),
                soft: rgb(0xe8f7f7),
                hover: rgb(0xf0f7f8),
            }
        }
    }

    /// Builds a dialog with consistent space around its body and actions.
    pub fn dialog(self) -> Frame {
        self.card().corner_radius(14).inner_margin(24)
    }

    /// Builds a rounded content card.
    pub fn card(self) -> Frame {
        Frame::new()
            .fill(self.surface)
            .stroke(Stroke::new(1.0, self.border))
            .corner_radius(12)
            .inner_margin(Margin::symmetric(24, 18))
    }

    /// Returns the volume-slider fill color matched to this palette's brightness.
    pub fn player_volume_fill(self) -> Color32 {
        if self.canvas.r() < 128 {
            Color32::from_rgb(0x56, 0xC2, 0xB9)
        } else {
            self.accent
        }
    }

    /// Returns the resting outline color for neutral buttons, one step crisper than card borders.
    pub fn neutral_border(self) -> Color32 {
        if self.canvas.r() < 128 {
            Color32::from_rgb(0x4a, 0x54, 0x57)
        } else {
            Color32::from_rgb(0xbf, 0xcb, 0xd2)
        }
    }

    /// Returns the LIVE status dot and label color matched to this palette's brightness.
    /// Limited to active LIVE media indicators; danger actions keep [`Self::danger`].
    pub fn live(self) -> Color32 {
        if self.canvas.r() < 128 {
            Color32::from_rgb(0xf2, 0x55, 0x48)
        } else {
            Color32::from_rgb(0xd9, 0x2d, 0x20)
        }
    }
}

/// Installs both palettes without changing the user's theme preference.
pub fn install(context: &Context) {
    for (theme, dark) in [(egui::Theme::Light, false), (egui::Theme::Dark, true)] {
        let p = Palette::new(dark);
        context.style_mut_of(theme, |style| {
            style.visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            style.visuals.override_text_color = Some(p.text);
            style.visuals.panel_fill = p.canvas;
            style.visuals.window_fill = p.surface;
            style.visuals.window_stroke = Stroke::new(1.0, p.border);
            style.visuals.window_corner_radius = 12.into();
            style.visuals.selection.bg_fill = p.soft;
            style.visuals.selection.stroke = Stroke::new(1.0, p.accent);
            style.visuals.hyperlink_color = p.accent;
            style.visuals.faint_bg_color = p.soft;
            style.visuals.extreme_bg_color = p.surface;
            style.visuals.widgets.inactive.weak_bg_fill = p.surface;
            style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
            style.visuals.widgets.hovered.weak_bg_fill = p.surface.lerp_to_gamma(p.accent, 0.18);
            style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.5, p.accent);
            style.visuals.widgets.hovered.expansion = 0.0;
            style.visuals.widgets.active.weak_bg_fill = p.surface.lerp_to_gamma(p.accent, 0.28);
            style.visuals.widgets.active.bg_stroke = Stroke::new(2.0, p.accent);
            style.visuals.widgets.active.expansion = 0.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
            style.spacing.item_spacing = egui::vec2(12.0, 12.0);
            style.spacing.button_padding = egui::vec2(16.0, 10.0);
            style.spacing.interact_size.y = 40.0;
        });
    }
}

fn action_width(ui: &Ui, label: &str, minimum: f32) -> f32 {
    let galley = egui::WidgetText::from(action_text(label, Palette::for_ui(ui).accent))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::FontSelection::Default,
        );
    minimum.max(galley.size().x + 2.0 * ui.spacing().button_padding.x)
}

fn action_text(label: &str, color: Color32) -> RichText {
    RichText::new(label)
        .size(14.0)
        .line_height(Some(20.0))
        .variation(b"wght", 500.0)
        .color(color)
}

/// Paints the bundled MoQCast PNG without theme tinting.
pub fn brand_mark(ui: &mut Ui) {
    let id = egui::Id::new("v2-moqcast-brand");
    let texture = ui
        .ctx()
        .data_mut(|data| data.get_temp::<egui::TextureHandle>(id))
        .unwrap_or_else(|| {
            let texture = ui.ctx().load_texture(
                "MoQCast logo",
                egui::ColorImage::from_rgba_unmultiplied(
                    [128, 128],
                    include_bytes!("../assets/brand/moqcast.rgba"),
                ),
                egui::TextureOptions::LINEAR,
            );
            ui.ctx()
                .data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
    ui.add(egui::Image::new((texture.id(), egui::vec2(32.0, 32.0))).alt_text("MoQCast"));
}

/// Display-only meaning of a status supplied by the platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusTone {
    /// No active operation or special attention required.
    #[default]
    Neutral,
    /// Media is active or available.
    Active,
    /// An operation is awaiting completion.
    Busy,
    /// A service is functioning normally.
    Success,
    /// Some capability requires attention.
    Warning,
    /// The requested operation failed.
    Error,
}

impl StatusTone {
    /// Returns a theme-aware foreground for this meaning.
    pub fn color(self, palette: Palette) -> Color32 {
        match self {
            Self::Neutral => palette.muted,
            Self::Active | Self::Busy => palette.accent,
            Self::Success => palette.success,
            Self::Warning => palette.warning,
            Self::Error => palette.danger,
        }
    }

    /// Draws a compact indicator beside an accompanying status label.
    pub fn indicator(self, ui: &mut Ui) {
        let color = self.color(Palette::for_ui(ui));
        if self == Self::Busy {
            ui.add(egui::Spinner::new().size(12.0).color(color));
        } else if matches!(self, Self::Warning | Self::Error) {
            let (_, rect) = ui.allocate_space(egui::vec2(16.0, 20.0));
            let icon = if self == Self::Warning {
                Icon::AlertTriangle
            } else {
                Icon::AlertCircle
            };
            icon.paint(
                ui,
                egui::Rect::from_center_size(rect.center(), egui::vec2(16.0, 16.0)),
                color,
            );
        } else {
            let (_, rect) = ui.allocate_space(egui::vec2(12.0, 12.0));
            ui.painter().circle_filled(rect.center(), 4.0, color);
        }
    }
}

/// Shows a wrapping status message with a semantic indicator.
pub fn notice(ui: &mut Ui, tone: StatusTone, message: &str) {
    let p = Palette::for_ui(ui);
    Frame::new()
        .fill(p.hover)
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                tone.indicator(ui);
                ui.add(egui::Label::new(RichText::new(message).color(tone.color(p))).wrap());
            });
        });
}

/// Visual meaning of an action, independent of its enabled state.
#[derive(Clone, Copy, Default)]
pub enum ActionTone {
    /// Opens or starts the next step.
    #[default]
    Accent,
    /// Starts the primary task on this surface.
    Primary,
    /// Dismisses an informational surface without stopping work.
    Neutral,
    /// Stops active work or disconnects a service.
    Danger,
}

/// A labeled action with a minimum forty-point hit area.
pub struct Action<'a> {
    /// User-visible action and accessibility label.
    pub label: &'a str,
    /// Minimum requested size; text may require more width.
    pub size: Vec2,
    /// Whether the action may be activated.
    pub enabled: bool,
    /// Visual meaning of the operation.
    pub tone: ActionTone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionPlacement {
    Standard,
    RelayConnect,
    NearbyWatch,
}

impl Action<'_> {
    /// Renders an action using the active S2 theme.
    pub fn show(self, ui: &mut Ui) -> Response {
        self.paint(ui, ActionPlacement::Standard)
    }

    /// Renders the Relay Connect button with a 36pt outer frame inside a 40pt hit target.
    pub fn show_relay_connect(self, ui: &mut Ui) -> Response {
        self.paint(ui, ActionPlacement::RelayConnect)
    }

    fn paint(self, ui: &mut Ui, placement: ActionPlacement) -> Response {
        let p = Palette::for_ui(ui);
        let enabled = self.enabled && ui.is_enabled();
        let watch = placement == ActionPlacement::NearbyWatch;
        let (foreground, fill, border, focus_ring) = match self.tone {
            _ if watch && !enabled => (
                p.muted,
                p.surface.lerp_to_gamma(p.muted, 0.09),
                p.border,
                p.accent,
            ),
            ActionTone::Accent => (p.accent, p.surface, p.accent, p.accent),
            ActionTone::Primary => (p.accent, p.soft, p.accent, p.accent),
            ActionTone::Neutral => (p.text, p.hover, p.neutral_border(), p.accent),
            ActionTone::Danger => (p.danger, p.danger_soft, p.danger, p.danger),
        };
        let hit_size = egui::vec2(
            action_width(ui, self.label, self.size.x.max(40.0)),
            self.size.y.max(40.0),
        );
        if watch && !enabled {
            ui.visuals_mut().disabled_alpha = 1.0;
        }
        ui.add_enabled_ui(self.enabled, |ui| {
            let sense = if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            };
            let (hit_rect, response) = ui.allocate_exact_size(hit_size, sense);
            let visual_rect = if placement == ActionPlacement::RelayConnect {
                hit_rect.shrink2(egui::vec2(0.0, (hit_rect.height() - 36.0) * 0.5))
            } else {
                hit_rect
            };
            let hovered = enabled && response.hovered();
            let pressed = enabled && response.is_pointer_button_down_on();
            let (bg_fill, stroke) = if pressed {
                (
                    fill.lerp_to_gamma(foreground, 0.28),
                    Stroke::new(1.5, foreground),
                )
            } else if hovered {
                (
                    fill.lerp_to_gamma(foreground, 0.18),
                    Stroke::new(1.5, foreground),
                )
            } else {
                (fill, Stroke::new(1.0, border))
            };
            ui.painter()
                .rect(visual_rect, 6, bg_fill, stroke, egui::StrokeKind::Inside);
            if enabled && response.has_focus() {
                ui.painter().rect_stroke(
                    visual_rect.expand(2.0),
                    8,
                    Stroke::new(2.0, focus_ring),
                    egui::StrokeKind::Outside,
                );
            }
            let foreground = if watch && (hovered || pressed) {
                p.text
            } else {
                foreground
            };
            let max_text_width =
                (visual_rect.width() - 2.0 * ui.spacing().button_padding.x).max(1.0);
            let galley = egui::WidgetText::from(action_text(self.label, foreground)).into_galley(
                ui,
                Some(egui::TextWrapMode::Wrap),
                max_text_width,
                egui::FontSelection::Default,
            );
            let text_pos = visual_rect.center() - galley.size() * 0.5;
            ui.painter().galley(text_pos, galley, foreground);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, self.label)
            });
            if enabled {
                response.on_hover_cursor(egui::CursorIcon::PointingHand)
            } else {
                response
            }
        })
        .inner
    }
}

/// Renders an accent action for opening or starting a task.
pub fn action(ui: &mut Ui, label: &str, size: Vec2, enabled: bool) -> Response {
    Action {
        label,
        size,
        enabled,
        tone: ActionTone::Accent,
    }
    .show(ui)
}

/// Shows settings with room for newly enabled rows and a separate scrollbar when needed.
pub fn settings_dialog<R>(
    ctx: &Context,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::ModalResponse<R> {
    let viewport = ctx.content_rect();
    let frame = Palette::new(ctx.global_style().visuals.dark_mode).dialog();
    let id = egui::Id::new("v2-settings");
    let mut area = egui::Modal::default_area(id);
    let opening = ctx.data(|d| d.get_temp::<(Vec2, f32)>(id));
    // Center on open or resize. Let rows expand downwards while there is room.
    let anchor = opening.filter(|(size, _)| {
        *size == viewport.size() && ctx.memory(|m| m.areas().visible_last_frame(&area.layer()))
    });
    if let Some((_, opening_height)) = anchor
        && let Some(rect) = ctx.memory(|m| m.area_rect(id))
    {
        let top = (viewport.height() - opening_height) * 0.5;
        let available = viewport.height() - rect.height() - 18.0;
        area = area.anchor(
            egui::Align2::CENTER_TOP,
            egui::vec2(0.0, top.min(available).max(0.0)),
        );
    }
    let response = egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width((viewport.width() - 96.0).clamp(240.0, 480.0));
            // The area remembers its last size, but an open settings dialog can gain rows.
            ui.set_max_height((viewport.height() - 36.0 - frame.total_margin().sum().y).max(0.0));
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            add_contents(ui)
        });
    if anchor.is_none() {
        ctx.data_mut(|d| d.insert_temp(id, (viewport.size(), response.response.rect.height())));
    }
    response
}

/// Renders a dialog title and a right-aligned close button without stopping work.
pub fn dialog_header(ui: &mut Ui, title: &str, close_label: &str) -> Response {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(20.0).variation(b"wght", 600.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            icon_button(ui, Icon::Close, close_label)
        })
        .inner
    })
    .inner
}

/// Paints a neutral display identity glyph in an already allocated rectangle.
pub fn monitor(ui: &Ui, rect: egui::Rect, color: Color32) {
    let side = (rect.width().min(rect.height()) * 0.78).clamp(20.0, 36.0);
    Icon::Monitor.paint(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::vec2(side, side)),
        color,
    );
}

/// Window-wide layout metrics, resolved before applying page insets.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// Whether secondary row status should move under the device name.
    pub compact: bool,
    /// Horizontal workspace padding.
    pub inset: i8,
    /// Header height including its contents.
    pub header: f32,
    /// Footer height including its controls.
    pub footer: f32,
    /// Minimum height of the local-device card including padding.
    pub local_card: f32,
    /// Vertical gap between workspace cards.
    pub gap: f32,
}

impl Metrics {
    /// Resolves the S2 breakpoint from the full content width, not a nested card.
    pub fn for_width(width: f32) -> Self {
        let compact = width < 920.0;
        Self {
            compact,
            inset: if compact { 16 } else { 24 },
            header: 56.0,
            footer: 62.0,
            local_card: 112.0,
            gap: if compact { 12.0 } else { 16.0 },
        }
    }
}

/// Display-only content for a Nearby row with separate details and watch actions.
pub struct NearbyRow<'a> {
    /// Stable device key supplied by the platform.
    pub id: egui::Id,
    /// User-facing device name, never an authenticated identity.
    pub name: &'a str,
    /// Supporting identity text shown in the wide layout.
    pub subtitle: &'a str,
    /// Current platform-projected availability.
    pub status: &'a str,
    /// Meaning of the platform-projected status.
    pub tone: StatusTone,
    /// This row owns the currently active playback.
    pub current: bool,
    /// Label of the watch or return action.
    pub watch_label: &'a str,
    /// Whether the platform currently permits the watch action.
    pub watch_enabled: bool,
    /// Accessible label for opening device details.
    pub details_label: &'a str,
    /// Uses the compact window layout.
    pub compact: bool,
}

/// Independent actions emitted by one Nearby row.
#[derive(Default)]
pub struct RowResponse {
    /// Open the device details without starting playback.
    pub details: bool,
    /// Start or return to playback using the platform's current snapshot.
    pub watch: bool,
}

struct RowRects {
    identity: egui::Rect,
    status: egui::Rect,
    watch: egui::Rect,
    details: egui::Rect,
}

fn row_rects(row: egui::Rect, compact: bool, action_width: f32) -> RowRects {
    let gap = if compact { 12.0 } else { 16.0 };
    let row = row.shrink2(egui::vec2(f32::from(row_padding(compact)), 0.0));
    let details = egui::Rect::from_center_size(
        egui::pos2(row.right() - 20.0, row.center().y),
        egui::vec2(40.0, 40.0),
    );
    let width = action_width.max(if compact { 108.0 } else { 128.0 });
    let watch = egui::Rect::from_min_size(
        egui::pos2(details.left() - gap - width, row.center().y - 21.0),
        egui::vec2(width, 42.0),
    );
    let status = egui::Rect::from_min_max(
        egui::pos2(
            watch.left() - gap - if compact { 0.0 } else { 176.0 },
            row.top(),
        ),
        egui::pos2(watch.left() - gap, row.bottom()),
    );
    let identity = egui::Rect::from_min_max(
        row.min,
        egui::pos2(
            if compact {
                watch.left() - gap
            } else {
                status.left() - gap
            },
            row.bottom(),
        ),
    );
    RowRects {
        identity,
        status,
        watch,
        details,
    }
}

fn label_at(ui: &mut Ui, rect: egui::Rect, label: egui::Label) -> Response {
    // Ui::place centers the galley even when the label's own text alignment is left.
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| ui.add(label),
    )
    .inner
}

fn row_padding(compact: bool) -> i8 {
    if compact { 12 } else { 16 }
}

/// Draws a single device outside a list.
pub fn nearby_row(ui: &mut Ui, spec: NearbyRow<'_>) -> RowResponse {
    NearbyList::default().row(ui, spec)
}

/// Per-pass layout for the visible rows of one Nearby list.
#[derive(Default)]
pub struct NearbyList {
    previous_plain_bottom: Option<f32>,
}

impl NearbyList {
    /// Height of one device, including its vertical padding.
    pub const ROW_HEIGHT: f32 = 74.0;

    /// The card and row padding together match the local device card horizontally.
    pub fn margin(compact: bool) -> Margin {
        let inset = if compact { 18 } else { 24 };
        Margin::symmetric(inset - row_padding(compact), 8)
    }

    /// Draws a device, separating adjacent plain rows without outlining highlights.
    pub fn row(&mut self, ui: &mut Ui, spec: NearbyRow<'_>) -> RowResponse {
        let p = Palette::for_ui(ui);
        let mut actions = RowResponse::default();
        let subtitle = if spec.compact {
            spec.status
        } else {
            spec.subtitle
        };
        ui.push_id(spec.id, |ui| {
            let (row, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), Self::ROW_HEIGHT),
                egui::Sense::hover(),
            );
            let rects = row_rects(row, spec.compact, action_width(ui, spec.watch_label, 0.0));
            let response = ui.interact(
                rects.identity,
                ui.id().with("identity"),
                egui::Sense::click(),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("{}: {}", spec.details_label, spec.name),
                )
            });
            let name_left = rects.identity.left() + if spec.compact { 52.0 } else { 58.0 };
            let hovered = ui.is_enabled()
                && ui.rect_contains_pointer(row)
                && (spec.watch_enabled || !ui.rect_contains_pointer(rects.watch));
            let fill = if response.is_pointer_button_down_on() {
                Some(p.surface.lerp_to_gamma(p.accent, 0.14))
            } else if spec.current && hovered {
                Some(p.soft.lerp_to_gamma(p.accent, 0.06))
            } else if spec.current {
                Some(p.soft)
            } else if hovered {
                Some(p.hover)
            } else {
                None
            };
            if let Some(fill) = fill {
                ui.painter()
                    .rect_filled(row.shrink2(egui::vec2(0.0, 2.0)), 8, fill);
            } else if let Some(bottom) = self.previous_plain_bottom {
                ui.painter().hline(
                    name_left..=rects.details.right(),
                    (bottom + row.top()) * 0.5,
                    Stroke::new(1.0, p.border),
                );
            }
            self.previous_plain_bottom = fill.is_none().then_some(row.bottom());
            if response.has_focus() {
                ui.painter().rect_stroke(
                    rects.identity.expand2(egui::vec2(4.0, -5.0)),
                    6,
                    Stroke::new(2.0, p.accent),
                    egui::StrokeKind::Inside,
                );
            }
            actions.details = response.clicked();
            if response.has_focus() {
                response.scroll_to_me(None);
            }
            monitor(
                ui,
                egui::Rect::from_center_size(
                    egui::pos2(rects.identity.left() + 20.0, row.center().y),
                    egui::vec2(36.0, 44.0),
                ),
                p.muted,
            );
            let name_rect = egui::Rect::from_min_max(
                egui::pos2(name_left, row.center().y - 25.0),
                egui::pos2(rects.identity.right() - 4.0, row.center().y + 2.0),
            );
            label_at(
                ui,
                name_rect,
                egui::Label::new(
                    RichText::new(spec.name)
                        .size(17.0)
                        .variation(b"wght", 600.0),
                )
                .selectable(false)
                .truncate()
                .halign(egui::Align::Min),
            );
            let subtitle_rect = egui::Rect::from_min_max(
                egui::pos2(name_rect.left(), row.center().y + 5.0),
                egui::pos2(name_rect.right(), row.center().y + 25.0),
            );
            label_at(
                ui,
                subtitle_rect,
                egui::Label::new(RichText::new(subtitle).size(13.0).color(if spec.compact {
                    spec.tone.color(p)
                } else {
                    p.muted
                }))
                .selectable(false)
                .truncate()
                .halign(egui::Align::Min),
            );
            response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{}\n{}", spec.name, subtitle));
            if !spec.compact {
                let busy = spec.tone == StatusTone::Busy;
                let mut status_rect = rects.status;
                if busy {
                    status_rect.min.x += 18.0;
                }
                let status = ui
                    .scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(status_rect)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(spec.status)
                                        .size(15.0)
                                        .color(spec.tone.color(p)),
                                )
                                .selectable(false)
                                .truncate()
                                .halign(egui::Align::Max),
                            )
                        },
                    )
                    .inner;
                if busy {
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                            egui::pos2(status.rect.left() - 18.0, row.center().y - 6.0),
                            egui::vec2(12.0, 12.0),
                        )),
                        |ui| spec.tone.indicator(ui),
                    );
                }
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(rects.watch), |ui| {
                let response = Action {
                    label: spec.watch_label,
                    size: rects.watch.size(),
                    enabled: spec.watch_enabled,
                    tone: ActionTone::Primary,
                }
                .paint(ui, ActionPlacement::NearbyWatch);
                if response.has_focus() {
                    response.scroll_to_me(None);
                }
                actions.watch = response.clicked();
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(rects.details), |ui| {
                let response = toolbar_icon_button(
                    ui,
                    Icon::Information,
                    spec.details_label,
                    rects.details.width(),
                    Palette {
                        hover: p.surface.lerp_to_gamma(p.accent, 0.14),
                        ..p
                    },
                    false,
                );
                if response.has_focus() {
                    response.scroll_to_me(None);
                }
                actions.details |= response.clicked();
            });
        });
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_card_fits_short_details_and_keeps_its_action_reachable() {
        for detail in [
            "This broadcast ended.".to_owned(),
            "A long failure explanation. ".repeat(100),
        ] {
            let ctx = egui::Context::default();
            install(&ctx);
            let render = |events| {
                let mut action = None;
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(680.0, 320.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let button = canvas_message(
                            ui,
                            CanvasMessage {
                                title: "Playback ended",
                                detail: &detail,
                                action: "Return to Relay",
                            },
                        );
                        action = Some((button.rect, button.clicked()));
                    },
                );
                out.textures_delta.clear();
                (out, action.unwrap())
            };
            let (out, (button, _)) = render(vec![]);
            let (glyphs, clip) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == detail => {
                        Some((t.visual_bounding_rect(), s.clip_rect))
                    }
                    _ => None,
                })
                .expect("detail is painted");
            if detail.starts_with("This") {
                assert!(clip.contains_rect(glyphs));
                assert!(
                    (0.0..22.0).contains(&(button.top() - glyphs.bottom())),
                    "short detail and action should be adjacent: {glyphs:?} {button:?}"
                );
            } else {
                assert!(glyphs.bottom() > clip.bottom() && clip.bottom() < button.top());
                render(vec![
                    egui::Event::PointerMoved(clip.intersect(glyphs).center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        phase: egui::TouchPhase::Move,
                        delta: egui::vec2(0.0, -600.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                let (scrolled, (after, _)) = render(vec![]);
                assert_eq!(after, button);
                assert!(scrolled.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text() == detail && t.visual_bounding_rect().top() < glyphs.top())));
            }
            let pos = button.center();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![egui::Event::PointerMoved(pos), click(true)]);
            assert!(render(vec![click(false)]).1.1);
        }
    }

    #[test]
    fn player_workspace_fills_width_and_reserves_controls() {
        for size in [egui::vec2(420.0, 400.0), egui::vec2(1000.0, 700.0)] {
            let area = egui::Rect::from_min_size(egui::pos2(16.0, 56.0), size);
            let rects = player_rects(area, false);
            assert_eq!(rects.stage.left_top(), area.left_top());
            assert_eq!(rects.stage.width(), area.width());
            assert_eq!(rects.toolbar.width(), area.width());
            assert_eq!(rects.toolbar.height(), PLAYER_TOOLBAR_HEIGHT);
            assert_eq!(rects.stage.bottom(), rects.toolbar.top());
            assert_eq!(rects.toolbar.right_bottom(), area.right_bottom());
        }
    }

    #[test]
    fn fullscreen_controls_overlay_the_full_stage() {
        let area = egui::Rect::from_min_size(egui::pos2(12.0, 34.0), egui::vec2(800.0, 600.0));
        let rects = player_rects(area, true);
        assert_eq!(rects.stage, area);
        assert_eq!(rects.toolbar.height(), 48.0);
        assert_eq!(rects.toolbar.center().x, area.center().x);
        assert_eq!(area.bottom() - rects.toolbar.bottom(), 16.0);
    }

    #[test]
    fn small_player_workspace_never_inverts_rectangles() {
        for height in [0.0, 1.0, 32.0, PLAYER_TOOLBAR_HEIGHT] {
            let area = egui::Rect::from_min_size(egui::pos2(12.0, 34.0), egui::vec2(320.0, height));
            for fullscreen in [false, true] {
                let rects = player_rects(area, fullscreen);
                for rect in [rects.stage, rects.toolbar] {
                    assert!(rect.height() >= 0.0);
                    assert!(area.contains_rect(rect));
                }
            }
        }
    }

    #[test]
    fn identity_text_starts_at_its_inset_instead_of_centering_in_the_column() {
        let ctx = Context::default();
        install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |root| {
            egui::CentralPanel::default().show(root, |ui| {
                let rect =
                    egui::Rect::from_min_size(egui::pos2(100.0, 60.0), egui::vec2(300.0, 30.0));
                label_at(
                    ui,
                    rect,
                    egui::Label::new("Device name")
                        .truncate()
                        .halign(egui::Align::Min),
                );
            });
        });
        let text_left = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == "Device name" => {
                    Some(text.pos.x)
                }
                _ => None,
            })
            .expect("the label must paint its text");
        output.textures_delta.clear();
        assert!(
            (text_left - 100.0).abs() < 1.0,
            "painted text starts at {text_left}, expected 100"
        );
    }

    #[test]
    fn context_card_padding_does_not_accumulate_with_parent_spacing() {
        for width in [680.0, 920.0, 1040.0] {
            let ctx = Context::default();
            install(&ctx);
            crate::install_ui_font(&ctx, std::borrow::Cow::Borrowed(crate::NOTO_SANS_SC));
            let m = Metrics::for_width(width);
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 520.0),
                    )),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |root| {
                    egui::CentralPanel::default()
                        .frame(Frame::new().inner_margin(m.inset))
                        .show(root, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let top = ui.cursor().top();
                            let bound = ui.available_rect_before_wrap();
                            let response = context_card(
                                ui,
                                ContextCard {
                                    heading: "本机",
                                    name: "很长的设备名称，用于检查小窗口的边界",
                                    identity: "Current run ID 0123456789abcdef",
                                    status: "Idle",
                                    tone: StatusTone::Neutral,
                                    action: "共享屏幕 / 窗口",
                                },
                                m,
                            );
                            assert!(bound.contains_rect(response.rect));
                            let height = ui.cursor().top() - top;
                            assert!(
                                height <= m.local_card + 4.0,
                                "height {height} at width {width}"
                            );
                        });
                });
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn nearby_status_remains_visible_without_metadata_in_both_layouts() {
        for compact in [true, false] {
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                let ctx = Context::default();
                ctx.set_theme(theme);
                install(&ctx);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(740.0, 100.0),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            nearby_row(
                                ui,
                                NearbyRow {
                                    id: egui::Id::new("peer"),
                                    name: "Device",
                                    subtitle: "",
                                    status: "Not sharing",
                                    tone: StatusTone::Neutral,
                                    current: false,
                                    watch_label: "Watch",
                                    watch_enabled: false,
                                    details_label: "Details",
                                    compact,
                                },
                            );
                        });
                    },
                );
                let status_count = output
                    .shapes
                    .iter()
                    .filter(|clipped| {
                        matches!(&clipped.shape, egui::epaint::Shape::Text(text)
                        if text.galley.job.text == "Not sharing")
                    })
                    .count();
                output.textures_delta.clear();
                assert_eq!(status_count, 1, "compact={compact}, theme={theme:?}");
            }
        }
    }

    #[test]
    fn nearby_actions_fit_small_and_large_workspaces_without_overlap() {
        for width in [680.0, 919.0, 920.0, 1040.0, 1440.0] {
            let m = Metrics::for_width(width);
            let card_padding = 48.0;
            let row = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(
                    width.min(1240.0) - 2.0 * f32::from(m.inset) - card_padding,
                    NearbyList::ROW_HEIGHT,
                ),
            );
            let r = row_rects(row, m.compact, 128.0);
            assert!(r.identity.width() >= 120.0);
            assert!(r.identity.right() < r.watch.left());
            assert!(r.watch.right() < r.details.left());
            assert!(row.contains_rect(r.watch));
            assert!(row.contains_rect(r.details));
            assert!(r.details.height() >= 40.0);
        }
    }

    #[test]
    fn nearby_highlights_span_the_row_and_separators_only_join_plain_rows() {
        for dark in [false, true] {
            let ctx = Context::default();
            install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let palette = Palette::new(dark);
            let render = |events| {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(740.0, 400.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default()
                            .frame(Frame::NONE)
                            .show(root, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let mut list = NearbyList::default();
                                for row in 0..4 {
                                    list.row(
                                        ui,
                                        NearbyRow {
                                            id: egui::Id::new(row),
                                            name: "Device",
                                            subtitle: "Device ID",
                                            status: if row == 2 {
                                                "Watching"
                                            } else {
                                                "Not sharing"
                                            },
                                            tone: StatusTone::Neutral,
                                            current: row == 2,
                                            watch_label: "Watch",
                                            watch_enabled: false,
                                            details_label: "Details",
                                            compact: false,
                                        },
                                    );
                                }
                            });
                    },
                );
                output.textures_delta.clear();
                output
            };
            let rest = render(vec![]);
            let watch_center = row_rects(
                egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740.0, NearbyList::ROW_HEIGHT),
                ),
                false,
                128.0,
            )
            .watch
            .center();
            let disabled_text = rest
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Watch" => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap();
            assert!(disabled_text.distance(watch_center) <= 1.0);
            let dividers = |out: &egui::FullOutput| {
                out.shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::LineSegment { points, .. }
                            if points[1].x - points[0].x > 500.0 =>
                        {
                            Some(*points)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                dividers(&rest),
                [[egui::pos2(74.0, 74.0), egui::pos2(724.0, 74.0)]]
            );
            let highlighted = |out: &egui::FullOutput, color| {
                out.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Rect(r) if r.fill == color && r.rect.width() == 740.0)
            })
            };
            assert!(highlighted(&rest, palette.soft));
            let disabled = render(vec![egui::Event::PointerMoved(watch_center)]);
            assert!(!highlighted(&disabled, palette.hover));
            assert_eq!(dividers(&disabled), dividers(&rest));
            for x in [110.0, 705.0] {
                let hover = render(vec![egui::Event::PointerMoved(egui::pos2(x, 44.0))]);
                assert!(highlighted(&hover, palette.hover));
                assert!(highlighted(&hover, palette.soft));
                assert!(dividers(&hover).is_empty());
                assert_eq!(
                    hover.platform_output.cursor_icon,
                    egui::CursorIcon::PointingHand
                );
            }
        }
    }

    #[test]
    fn device_details_never_emit_watch_and_disabled_watch_does_not_activate() {
        for dark in [false, true] {
            for current in [false, true] {
                for (point, enabled, expect_details, expect_watch) in [
                    (egui::pos2(100.0, 44.0), true, true, false),
                    (egui::pos2(612.0, 44.0), true, false, true),
                    (egui::pos2(720.0, 44.0), true, true, false),
                    (egui::pos2(612.0, 44.0), false, false, false),
                ] {
                    let ctx = Context::default();
                    install(&ctx);
                    ctx.set_theme(if dark {
                        egui::Theme::Dark
                    } else {
                        egui::Theme::Light
                    });
                    let mut result = RowResponse::default();
                    for events in [
                        vec![],
                        vec![
                            egui::Event::PointerMoved(point),
                            egui::Event::PointerButton {
                                pos: point,
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: Default::default(),
                            },
                        ],
                        vec![egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        }],
                    ] {
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(740.0, 100.0),
                            )),
                            events,
                            ..Default::default()
                        };
                        let mut output = ctx.run_ui(input, |root| {
                            egui::CentralPanel::default()
                                .frame(Frame::NONE)
                                .show(root, |ui| {
                                    result = nearby_row(
                                        ui,
                                        NearbyRow {
                                            id: egui::Id::new("peer"),
                                            name: "Long device name",
                                            subtitle: "Current run ID",
                                            status: "Available",
                                            tone: StatusTone::Active,
                                            current,
                                            watch_label: "Watch",
                                            watch_enabled: enabled,
                                            details_label: "Details",
                                            compact: false,
                                        },
                                    );
                                });
                        });
                        output.textures_delta.clear();
                    }
                    assert_eq!(
                        result.details, expect_details,
                        "details at {point:?}, enabled={enabled}"
                    );
                    assert_eq!(
                        result.watch, expect_watch,
                        "watch at {point:?}, enabled={enabled}"
                    );
                }
            }
        }
    }
}

/// Derives the display code for one Nearby instance ID without altering its real peer key.
/// Standard 16-character hexadecimal IDs use their last 6 characters in uppercase;
/// non-standard identities are kept verbatim.
pub fn nearby_short_id(id: &str) -> String {
    if id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        id[10..16].to_ascii_uppercase()
    } else {
        id.to_owned()
    }
}

/// Resolves on-screen Nearby display codes across the local device and visible peers.
/// Colliding short codes fall back to their full IDs on the affected entries only.
pub struct NearbyDisplayIds {
    collisions: std::collections::HashSet<String>,
}

impl NearbyDisplayIds {
    /// Computes short-code collisions across the optional local run ID and visible peer IDs.
    pub fn resolve<'a>(
        local_id: Option<&'a str>,
        peer_ids: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut seen: std::collections::HashMap<String, &'a str> = std::collections::HashMap::new();
        let mut collisions = std::collections::HashSet::new();
        for id in local_id
            .into_iter()
            .chain(peer_ids)
            .filter(|id| !id.is_empty())
        {
            let key = nearby_short_id(id).to_ascii_uppercase();
            if let Some(first) = seen.get(&key) {
                if *first != id {
                    collisions.insert(key);
                }
            } else {
                seen.insert(key, id);
            }
        }
        Self { collisions }
    }

    /// Returns the short display code for `id`, or the full `id` when colliding on screen.
    pub fn code(&self, id: &str) -> String {
        let short = nearby_short_id(id);
        if self.collisions.contains(&short.to_ascii_uppercase()) {
            id.to_owned()
        } else {
            short
        }
    }

    /// Formats a fallback device title when no remote friendly name is available.
    pub fn fallback_peer_name(&self, id: &str, chinese: bool) -> String {
        let code = self.code(id);
        let base = if chinese {
            "附近设备"
        } else {
            "Nearby device"
        };
        if code.is_empty() {
            base.to_owned()
        } else {
            format!("{base} · {code}")
        }
    }
}

/// Extracts a safe Relay server summary (`scheme://host[:port]`) without userinfo, path, query,
/// or fragment so credentials and private scopes never enter the status bar or clipboard.
pub fn relay_server_summary(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
        format!("{scheme}://{host_port}")
    } else {
        let authority = trimmed.split(['/', '?', '#']).next().unwrap_or("");
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, hp)| hp)
            .to_owned()
    }
}

/// Elides the middle of a long Relay server summary to fit `max_width` on a single line,
/// preserving the scheme/start and the trailing host suffix + `:port`.
pub fn middle_elide_relay_address(
    ui: &Ui,
    summary: &str,
    font: egui::FontId,
    max_width: f32,
) -> String {
    let measure = |text: &str| {
        egui::WidgetText::from(RichText::new(text).font(font.clone()))
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::FontSelection::Default,
            )
            .size()
            .x
    };
    if summary.is_empty() || measure(summary) <= max_width {
        return summary.to_owned();
    }
    let chars: Vec<char> = summary.chars().collect();
    if chars.len() <= 3 {
        return summary.to_owned();
    }
    let scheme_len = summary
        .find("://")
        .map_or(0, |byte_pos| summary[..byte_pos].chars().count() + 3);
    let port_len = {
        let after_scheme = &chars[scheme_len.min(chars.len())..];
        let bracket_end = after_scheme
            .iter()
            .rposition(|&c| c == ']')
            .map_or(0, |i| i + 1);
        after_scheme[bracket_end..]
            .iter()
            .rposition(|&c| c == ':')
            .and_then(|rel_colon| {
                let digits = &after_scheme[bracket_end + rel_colon + 1..];
                (!digits.is_empty() && digits.iter().all(|c| c.is_ascii_digit()))
                    .then_some(digits.len() + 1)
            })
            .unwrap_or(0)
    };
    let build = |head_len: usize, tail_len: usize| -> String {
        let mut s = String::with_capacity(head_len + tail_len + 3);
        for &c in &chars[..head_len] {
            s.push(c);
        }
        s.push('…');
        for &c in &chars[chars.len() - tail_len..] {
            s.push(c);
        }
        s
    };

    let min_tail = if port_len > 0 {
        port_len.min(chars.len().saturating_sub(2))
    } else {
        4.min(chars.len() / 3).max(1)
    };
    let mut tail_len = min_tail;
    let mut head_len = scheme_len
        .max(1)
        .min(chars.len().saturating_sub(tail_len + 1));

    // If even `scheme…:port` exceeds max_width, shrink head first so `:port` stays visible.
    while head_len > 1 && measure(&build(head_len, tail_len)) > max_width {
        head_len -= 1;
    }
    while tail_len > 1 && measure(&build(head_len, tail_len)) > max_width {
        tail_len -= 1;
    }
    if measure(&build(head_len, tail_len)) > max_width {
        return build(head_len, tail_len);
    }

    // Greedily grow head (~60%) and tail (~40%) while staying within max_width.
    loop {
        if head_len + tail_len + 1 >= chars.len() {
            break;
        }
        let head_extra = head_len.saturating_sub(scheme_len);
        let tail_extra = tail_len.saturating_sub(port_len);
        let prefer_head = head_extra * 2 <= tail_extra * 3;
        let (first, second) = if prefer_head {
            ((head_len + 1, tail_len), (head_len, tail_len + 1))
        } else {
            ((head_len, tail_len + 1), (head_len + 1, tail_len))
        };
        if measure(&build(first.0, first.1)) <= max_width {
            (head_len, tail_len) = first;
        } else if measure(&build(second.0, second.1)) <= max_width {
            (head_len, tail_len) = second;
        } else {
            break;
        }
    }
    build(head_len, tail_len)
}

/// Content for the connected Relay status bar with middle-elided address and click/keyboard copy.
pub struct RelayConnectedBar<'a> {
    /// Stable ID for the unified address + copy-icon focus target and copy-feedback timer.
    pub id: egui::Id,
    /// Status text on the top line (e.g. `"已连接"` / `"Connected"` or `"正在断开"`).
    pub status_label: &'a str,
    /// Raw or summarized Relay server string; sanitized to `scheme://host[:port]` before display/copy.
    pub server: &'a str,
    /// Localized copy-success feedback (e.g. `"✓ 已复制到粘贴板"` / `"✓ Copied to clipboard"`).
    pub copied_feedback: &'a str,
    /// Localized hover hint shown under the full server summary.
    pub copy_hint: &'a str,
    /// Localized accessible button prefix (e.g. `"复制 Relay 服务器地址"`).
    pub copy_a11y_label: &'a str,
}

fn paint_copy_icon(ui: &Ui, rect: egui::Rect, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let front = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 4.5, rect.top() + 4.0),
        egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    );
    ui.painter()
        .rect_stroke(front, 2.0, stroke, egui::StrokeKind::Inside);
    // Back sheet outline (top and left edges peeking behind `front`).
    let back_left = rect.left() + 1.0;
    let back_top = rect.top() + 1.0;
    let back_right = front.right() - 3.5;
    let back_bottom = front.bottom() - 3.5;
    ui.painter().line_segment(
        [
            egui::pos2(back_left, back_top),
            egui::pos2(back_right, back_top),
        ],
        stroke,
    );
    ui.painter().line_segment(
        [
            egui::pos2(back_left, back_top),
            egui::pos2(back_left, back_bottom),
        ],
        stroke,
    );
    ui.painter().line_segment(
        [
            egui::pos2(back_right, back_top),
            egui::pos2(back_right, front.top()),
        ],
        stroke,
    );
    ui.painter().line_segment(
        [
            egui::pos2(back_left, back_bottom),
            egui::pos2(front.left(), back_bottom),
        ],
        stroke,
    );
}

/// Renders the connected Relay status bar (Items 16, 24, 27, 28):
/// soft cyan bar, top row with status dot + label + 2s copy feedback, bottom row with a single
/// focusable middle-elided address + copy icon target, and a stable right-aligned disconnect slot.
pub fn relay_connected_bar(
    ui: &mut Ui,
    bar: RelayConnectedBar<'_>,
    disconnect_action: impl FnOnce(&mut Ui),
) {
    const COPY_FEEDBACK_SECS: f64 = 2.0;
    let p = Palette::for_ui(ui);
    let clean_summary = relay_server_summary(bar.server);
    let state_id = bar.id.with("copied-at");
    let now = ui.ctx().input(|i| i.time);
    let mut copied_state = ui
        .ctx()
        .data(|data| data.get_temp::<(String, f64)>(state_id));
    if copied_state
        .as_ref()
        .is_some_and(|(saved, _)| saved != &clean_summary)
    {
        copied_state = None;
    }

    Frame::new()
        .fill(p.soft)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    disconnect_action(ui);
                    ui.add_space(12.0);
                    let left_w = ui.available_width().max(80.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_w, 50.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            // Row 1: status dot + status label + reserved right space for 2s feedback
                            let (status_row, _) = ui.allocate_exact_size(
                                egui::vec2(left_w, 22.0),
                                egui::Sense::hover(),
                            );
                            let dot_center =
                                egui::pos2(status_row.left() + 4.0, status_row.center().y);
                            ui.painter().circle_filled(dot_center, 4.0, p.success);
                            let status_galley = egui::WidgetText::from(
                                RichText::new(bar.status_label)
                                    .size(14.5)
                                    .variation(b"wght", 600.0)
                                    .color(p.text),
                            )
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Extend),
                                f32::INFINITY,
                                egui::FontSelection::Default,
                            );
                            let status_x = status_row.left() + 15.0;
                            let feedback_left_x = status_x + status_galley.size().x + 10.0;
                            ui.painter().galley(
                                egui::pos2(
                                    status_x,
                                    status_row.center().y - status_galley.size().y * 0.5,
                                ),
                                status_galley,
                                p.text,
                            );

                            // Row 2: single focusable clickable target containing middle-elided address + copy icon
                            let pad_x = 4.0;
                            let icon_size = 14.0;
                            let icon_gap = 7.0;
                            let max_text_w =
                                (left_w - pad_x * 2.0 - icon_gap - icon_size).max(40.0);
                            let font = egui::FontId::monospace(13.5);
                            let display = middle_elide_relay_address(
                                ui,
                                &clean_summary,
                                font.clone(),
                                max_text_w,
                            );
                            let text_color = p.muted;
                            let addr_galley = egui::WidgetText::from(
                                RichText::new(&display).font(font).color(text_color),
                            )
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Extend),
                                f32::INFINITY,
                                egui::FontSelection::Default,
                            );
                            let btn_w = (addr_galley.size().x + pad_x * 2.0 + icon_gap + icon_size)
                                .min(left_w)
                                .max(40.0);
                            let (btn_rect, _) = ui
                                .allocate_exact_size(egui::vec2(btn_w, 26.0), egui::Sense::hover());
                            let mut resp = ui.interact(btn_rect, bar.id, egui::Sense::click());
                            let hovered = resp.hovered();
                            let pressed = resp.is_pointer_button_down_on();
                            if pressed {
                                ui.painter().rect_filled(
                                    btn_rect,
                                    4,
                                    p.soft.lerp_to_gamma(p.accent, 0.22),
                                );
                            } else if hovered {
                                ui.painter().rect_filled(
                                    btn_rect,
                                    4,
                                    p.soft.lerp_to_gamma(p.accent, 0.14),
                                );
                            }
                            if resp.has_focus() {
                                ui.painter().rect_stroke(
                                    btn_rect.expand(1.0),
                                    5,
                                    Stroke::new(2.0, p.accent),
                                    egui::StrokeKind::Outside,
                                );
                            }
                            let fg = if hovered || pressed {
                                p.text
                            } else {
                                text_color
                            };
                            ui.painter().galley(
                                egui::pos2(
                                    btn_rect.left() + pad_x,
                                    btn_rect.center().y - addr_galley.size().y * 0.5,
                                ),
                                addr_galley,
                                fg,
                            );
                            let icon_rect = egui::Rect::from_min_size(
                                egui::pos2(
                                    btn_rect.right() - pad_x - icon_size,
                                    btn_rect.center().y - icon_size * 0.5,
                                ),
                                egui::vec2(icon_size, icon_size),
                            );
                            paint_copy_icon(ui, icon_rect, fg);

                            let a11y = format!("{} · {}", bar.copy_a11y_label, clean_summary);
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &a11y)
                            });
                            let tooltip = if bar.copy_hint.is_empty() {
                                clean_summary.clone()
                            } else {
                                format!("{clean_summary}\n{}", bar.copy_hint)
                            };
                            resp = resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(tooltip);

                            let activated = resp.clicked()
                                || (resp.has_focus()
                                    && ui.input_mut(|i| {
                                        i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                            || i.consume_key(
                                                egui::Modifiers::NONE,
                                                egui::Key::Space,
                                            )
                                    }));
                            if activated && !clean_summary.is_empty() {
                                ui.ctx().copy_text(clean_summary.clone());
                                copied_state = Some((clean_summary.clone(), now));
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_secs(2));
                            }

                            // Paint 2s copy feedback in Row 1 (0-frame lag, zero layout shift)
                            if let Some((_, ts)) = &copied_state {
                                let elapsed = now - *ts;
                                if (0.0..COPY_FEEDBACK_SECS).contains(&elapsed) {
                                    let max_fb_w = (status_row.right() - feedback_left_x).max(0.0);
                                    if max_fb_w > 16.0 {
                                        let fb_galley = egui::WidgetText::from(
                                            RichText::new(bar.copied_feedback)
                                                .size(13.0)
                                                .color(p.success),
                                        )
                                        .into_galley(
                                            ui,
                                            Some(egui::TextWrapMode::Truncate),
                                            max_fb_w,
                                            egui::FontSelection::Default,
                                        );
                                        ui.painter().galley(
                                            egui::pos2(
                                                feedback_left_x,
                                                status_row.center().y - fb_galley.size().y * 0.5,
                                            ),
                                            fb_galley,
                                            p.success,
                                        );
                                    }
                                    ui.ctx().request_repaint_after(
                                        std::time::Duration::from_secs_f64(
                                            (COPY_FEEDBACK_SECS - elapsed).max(0.01),
                                        ),
                                    );
                                } else if elapsed >= COPY_FEEDBACK_SECS {
                                    copied_state = None;
                                }
                            }
                        },
                    );
                });
            });
        });

    ui.ctx().data_mut(|data| {
        if let Some(state) = copied_state {
            data.insert_temp(state_id, state);
        } else {
            data.remove_temp::<(String, f64)>(state_id);
        }
    });
}

/// Local-device content projected by a platform without media ownership in the UI library.
pub struct ContextCard<'a> {
    /// Local-device section label; empty omits the separate heading row.
    pub heading: &'a str,
    /// Local device name.
    pub name: &'a str,
    /// Current-run identifier text displayed beside status when non-empty.
    pub identity: &'a str,
    /// Actual media task state.
    pub status: &'a str,
    /// Meaning of the platform-projected status.
    pub tone: StatusTone,
    /// Open sharing setup or return to playback.
    pub action: &'a str,
}

/// Renders the local-device context with one bounded primary action.
pub fn context_card(ui: &mut Ui, content: ContextCard<'_>, metrics: Metrics) -> Response {
    context_card_with_action(ui, content, metrics, true)
}

/// Renders the local device while keeping an unavailable action visible.
pub fn context_card_with_action(
    ui: &mut Ui,
    content: ContextCard<'_>,
    metrics: Metrics,
    enabled: bool,
) -> Response {
    let hover_identity = content.identity;
    context_card_with_hover(ui, content, hover_identity, metrics, enabled)
}

/// Renders the local device with a visible display identity and an explicit full-ID tooltip.
pub fn context_card_with_hover(
    ui: &mut Ui,
    content: ContextCard<'_>,
    hover_identity: &str,
    metrics: Metrics,
    enabled: bool,
) -> Response {
    let p = Palette::for_ui(ui);
    let mut response = None;
    let has_heading = !content.heading.is_empty();
    p.card()
        .inner_margin(Margin::symmetric(
            if metrics.compact { 18 } else { 24 },
            if has_heading { 12 } else { 10 },
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if has_heading {
                ui.set_min_height(metrics.local_card - if metrics.compact { 32.0 } else { 38.0 });
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            if has_heading {
                ui.label(RichText::new(content.heading).size(14.0).color(p.muted));
                ui.add_space(6.0);
            }
            let row_height = if has_heading { 64.0 } else { 52.0 };
            let (row, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), row_height),
                egui::Sense::hover(),
            );
            let badge = egui::Rect::from_center_size(
                egui::pos2(row.left() + 20.0, row.center().y),
                egui::vec2(36.0, 44.0),
            );

            monitor(ui, badge, p.accent);
            let action_width = action_width(
                ui,
                content.action,
                if metrics.compact { 148.0 } else { 174.0 },
            );
            let action_rect = egui::Rect::from_center_size(
                egui::pos2(row.right() - action_width / 2.0, row.center().y),
                egui::vec2(action_width, 40.0),
            );
            let name_left = badge.right() + if metrics.compact { 14.0 } else { 20.0 };
            let name_right = action_rect.left() - 16.0;
            let name = egui::Rect::from_min_max(
                egui::pos2(name_left, row.center().y - 24.0),
                egui::pos2(name_right, row.center().y + 2.0),
            );
            let name_response = label_at(
                ui,
                name,
                egui::Label::new(
                    RichText::new(content.name)
                        .size(16.0)
                        .variation(b"wght", 600.0),
                )
                .truncate()
                .halign(egui::Align::Min),
            );
            if hover_identity.is_empty() {
                name_response.on_hover_text(content.name);
            } else {
                name_response.on_hover_text(format!("{} · {}", content.name, hover_identity));
            }
            let meta = egui::Rect::from_min_max(
                egui::pos2(name_left, row.center().y + 4.0),
                egui::pos2(name_right, row.center().y + 24.0),
            );
            let meta_response = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(meta)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            content.status,
                            0.0,
                            egui::TextFormat {
                                font_id: egui::FontId::proportional(13.0),
                                color: content.tone.color(p),
                                ..Default::default()
                            },
                        );
                        if !content.identity.is_empty() {
                            job.append(
                                &format!(" · {}", content.identity),
                                0.0,
                                egui::TextFormat {
                                    font_id: egui::FontId::proportional(13.0),
                                    color: p.muted,
                                    ..Default::default()
                                },
                            );
                        }
                        ui.add(egui::Label::new(job).truncate().halign(egui::Align::Min))
                    },
                )
                .inner;
            if !hover_identity.is_empty() {
                meta_response.on_hover_text(hover_identity);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(action_rect), |ui| {
                response = Some(action(ui, content.action, action_rect.size(), enabled));
            });
        });
    response.expect("the context card always renders its action")
}

/// Small native line icons used by the desktop shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// Dismisses the current dialog.
    Close,
    /// Opens application preferences.
    Settings,
    /// Opens read-only device details.
    Information,
    /// Changes the native window fullscreen state.
    Fullscreen,
    /// Return from fullscreen playback.
    ExitFullscreen,
    /// Navigates back to the parent view (first-party MoQCast Sample C icon).
    Back,
    /// Collapsed disclosure chevron.
    ChevronRight,
    /// Expanded disclosure or dropdown chevron.
    ChevronDown,
    /// Audio active above fifty percent.
    VolumeHigh,
    /// Audio active from one through fifty percent.
    VolumeLow,
    /// Audio active but locally muted.
    VolumeMuted,
    /// No playable audio track available.
    VolumeOff,
    /// Warning indicator in status notices.
    AlertTriangle,
    /// Error indicator in status notices.
    AlertCircle,
    /// Display or desktop device identity.
    Monitor,
}

impl Icon {
    fn asset(self) -> (&'static str, &'static [u8]) {
        match self {
            Self::Close => ("v2-icon-close", include_bytes!("../assets/icons/x.rgba")),
            Self::Settings => (
                "v2-icon-settings",
                include_bytes!("../assets/icons/settings.rgba"),
            ),
            Self::Information => (
                "v2-icon-info-circle",
                include_bytes!("../assets/icons/info-circle.rgba"),
            ),
            Self::Fullscreen => (
                "v2-icon-maximize",
                include_bytes!("../assets/icons/maximize.rgba"),
            ),
            Self::ExitFullscreen => (
                "v2-icon-minimize",
                include_bytes!("../assets/icons/minimize.rgba"),
            ),
            Self::Back => (
                "v2-icon-moqcast-back",
                include_bytes!("../assets/icons/back.rgba"),
            ),
            Self::ChevronRight => (
                "v2-icon-chevron-right",
                include_bytes!("../assets/icons/chevron-right.rgba"),
            ),
            Self::ChevronDown => (
                "v2-icon-chevron-down",
                include_bytes!("../assets/icons/chevron-down.rgba"),
            ),
            Self::VolumeHigh => (
                "v2-icon-volume-high",
                include_bytes!("../assets/icons/volume-high.rgba"),
            ),
            Self::VolumeLow => (
                "v2-icon-volume-low",
                include_bytes!("../assets/icons/volume-low.rgba"),
            ),
            Self::VolumeMuted => (
                "v2-icon-volume-muted",
                include_bytes!("../assets/icons/volume-muted.rgba"),
            ),
            Self::VolumeOff => (
                "v2-icon-volume-off",
                include_bytes!("../assets/icons/volume-off.rgba"),
            ),
            Self::AlertTriangle => (
                "v2-icon-alert-triangle",
                include_bytes!("../assets/icons/alert-triangle.rgba"),
            ),
            Self::AlertCircle => (
                "v2-icon-alert-circle",
                include_bytes!("../assets/icons/alert-circle.rgba"),
            ),
            Self::Monitor => (
                "v2-icon-device-desktop",
                include_bytes!("../assets/icons/device-desktop.rgba"),
            ),
        }
    }

    /// Paints this 2px rounded outline icon tinted with the requested semantic color.
    pub(crate) fn paint(self, ui: &Ui, rect: egui::Rect, tint: Color32) {
        let (key, bytes) = self.asset();
        let id = egui::Id::new(key);
        let texture = ui
            .ctx()
            .data_mut(|data| data.get_temp::<egui::TextureHandle>(id))
            .unwrap_or_else(|| {
                let texture = ui.ctx().load_texture(
                    key,
                    egui::ColorImage::from_rgba_unmultiplied([72, 72], bytes),
                    egui::TextureOptions::LINEAR,
                );
                ui.ctx()
                    .data_mut(|data| data.insert_temp(id, texture.clone()));
                texture
            });
        ui.painter().image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            tint,
        );
    }
}

/// Renders a frameless icon button for headers and toolbars using explicit palette colors.
pub fn toolbar_icon_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    size: f32,
    palette: Palette,
    selected: bool,
) -> Response {
    let enabled = ui.is_enabled();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), sense);
    let interacting = enabled
        && (response.hovered() || response.is_pointer_button_down_on() || response.has_focus());
    if selected {
        ui.painter().rect_filled(rect, 8, palette.soft);
    } else if enabled && response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(rect, 8, palette.surface.lerp_to_gamma(palette.accent, 0.22));
    } else if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 8, palette.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            8,
            Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    let ink = if !enabled {
        palette.muted.gamma_multiply(0.6)
    } else if selected {
        palette.accent
    } else if interacting {
        palette.text
    } else {
        palette.muted
    };
    let glyph = if matches!(icon, Icon::Close) {
        20.0
    } else {
        18.0
    };
    icon.paint(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::vec2(glyph, glyph)),
        ink,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, selected, label)
    });
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
    } else {
        response.on_disabled_hover_text(label)
    }
}

/// Renders a line icon with a forty-point target and a descriptive accessibility label.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let p = Palette::for_ui(ui);
    let enabled = ui.is_enabled();
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(40.0, 40.0), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let (bg_fill, stroke) = if pressed {
        (
            p.surface.lerp_to_gamma(p.accent, 0.28),
            Stroke::new(1.5, p.accent),
        )
    } else if hovered {
        (
            p.surface.lerp_to_gamma(p.accent, 0.18),
            Stroke::new(1.5, p.accent),
        )
    } else {
        (p.surface, Stroke::new(1.0, p.neutral_border()))
    };
    ui.painter()
        .rect(rect, 6, bg_fill, stroke, egui::StrokeKind::Inside);
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            8,
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    let pointer_active = hovered || pressed;
    let ink = if matches!(icon, Icon::Close) {
        if pointer_active { p.accent } else { p.text }
    } else if pointer_active {
        p.accent
    } else {
        p.muted
    };
    let glyph = if matches!(icon, Icon::Close) {
        20.0
    } else {
        18.0
    };
    icon.paint(
        ui,
        egui::Rect::from_center_size(rect.center(), egui::vec2(glyph, glyph)),
        ink,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
    } else {
        response.on_disabled_hover_text(label)
    }
}

/// Height of the attached windowed player controls.
pub const PLAYER_TOOLBAR_HEIGHT: f32 = 52.0;

/// Divides the full video workspace into a stage and attached or overlaid controls.
pub fn player_rects(available: egui::Rect, fullscreen: bool) -> crate::PlayerRects {
    let mut stage = available;
    if !fullscreen {
        stage.max.y = (available.bottom() - PLAYER_TOOLBAR_HEIGHT).max(available.top());
    }
    let toolbar = if fullscreen {
        let size = egui::vec2(
            (available.width() - 32.0).clamp(0.0, 560.0),
            48.0_f32.min(available.height()),
        );
        let bottom = (available.bottom() - 16.0).max(available.top() + size.y);
        egui::Rect::from_center_size(
            egui::pos2(available.center().x, bottom - size.y * 0.5),
            size,
        )
    } else {
        egui::Rect::from_min_max(
            egui::pos2(available.left(), stage.bottom()),
            available.right_bottom(),
        )
    };
    crate::PlayerRects { stage, toolbar }
}

/// Draws themed controls below an edge-to-edge black video canvas.
pub fn player_toolbar<R>(ui: &mut Ui, rect: egui::Rect, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let p = Palette::for_ui(ui);
    ui.painter().rect_filled(rect, 0, p.surface);
    ui.painter().line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(1.0, p.border),
    );
    let inset = if rect.width() < 750.0 { 14.0 } else { 22.0 };
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(inset, 12.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        contents,
    )
    .inner
}

/// Width of the v2 mute button, gap, and volume slider.
pub const PLAYER_VOLUME_CONTROL_WIDTH: f32 = 148.0;

/// Localized labels and availability for the watched stream's audio control.
pub struct VolumeLabels<'a> {
    /// Label when sound can be muted.
    pub mute: &'a str,
    /// Label when the previous volume can be restored.
    pub unmute: &'a str,
    /// Accessible slider name.
    pub volume: &'a str,
    /// Reason sound cannot be controlled.
    pub unavailable: &'a str,
    /// Whether this session has playable audio.
    pub enabled: bool,
}

/// Uses the shared session-scoped mute state with the v2 theme.
pub fn volume_control(
    ui: &mut Ui,
    state: &mut crate::PlayerVolumeState,
    labels: VolumeLabels<'_>,
) -> Option<u8> {
    let mut changed = None;
    ui.add_enabled_ui(labels.enabled, |ui| {
        let p = Palette::for_ui(ui);
        let label = if !labels.enabled {
            labels.unavailable
        } else if state.muted() {
            labels.unmute
        } else {
            labels.mute
        };
        let response = ui.add(
            egui::Button::new("")
                .min_size(egui::vec2(40.0, 40.0))
                .frame(true)
                .frame_when_inactive(false),
        );
        let interacting = response.enabled()
            && (response.hovered() || response.is_pointer_button_down_on() || response.has_focus());
        crate::components::player::paint_volume_icon(
            ui,
            egui::Rect::from_center_size(response.rect.center(), egui::vec2(20.0, 20.0)),
            labels.enabled.then_some(state.percent()),
            if interacting { p.accent } else { p.muted },
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Button,
                labels.enabled,
                state.muted(),
                label,
            )
        });
        if response
            .clone()
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(label)
            .on_disabled_hover_text(label)
            .clicked()
        {
            changed = Some(state.toggle_mute());
        }
        let mut percent = state.percent();
        let response = ui
            .scope(|ui| {
                // Keep the audio hit area independent of the shell's 40px buttons.
                ui.spacing_mut().slider_width = 100.0;
                ui.spacing_mut().slider_rail_height = 4.0;
                ui.spacing_mut().interact_size.y = 24.0;
                ui.visuals_mut().selection.bg_fill = p.accent;
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.bg_fill = p.border;
                widgets.inactive.fg_stroke = Stroke::new(1.0, p.muted);
                widgets.inactive.expansion = 0.0;
                widgets.hovered.bg_fill = p.accent;
                widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
                widgets.hovered.expansion = 1.0;
                widgets.active.bg_fill = p.accent;
                widgets.active.fg_stroke = Stroke::new(2.0, p.text);
                widgets.active.expansion = 1.0;
                ui.add(
                    egui::Slider::new(&mut percent, 0..=100)
                        .show_value(false)
                        .trailing_fill(true)
                        .handle_shape(egui::style::HandleShape::Circle),
                )
            })
            .inner;
        response.widget_info(|| {
            egui::WidgetInfo::slider(labels.enabled, percent as f64, labels.volume)
        });
        if response.changed() && state.set_percent(percent) {
            changed = Some(percent);
        }
        response
            .on_hover_text(format!("{}: {}%", labels.volume, percent))
            .on_disabled_hover_text(labels.unavailable);
    });
    changed
}

/// Reuses playback information measurement with a theme-aware button and popup.
pub fn player_info_control(
    ui: &mut Ui,
    state: &mut crate::PlayerInfoState,
    locale: crate::PlayerInfoLocale,
    now: f64,
    snapshot: crate::PlayerInfoSnapshot<'_>,
    enabled: bool,
) -> crate::PlayerInfoResponse {
    let button = ui
        .add_enabled_ui(enabled, |ui| {
            icon_button(
                ui,
                Icon::Information,
                match locale {
                    crate::PlayerInfoLocale::Chinese => "播放信息",
                    crate::PlayerInfoLocale::English => "Playback information",
                },
            )
        })
        .inner;
    crate::components::player_info::player_info_from_button(
        state,
        locale,
        now,
        snapshot,
        button,
        Some(Palette::for_ui(ui)),
        None,
    )
}

/// Actions emitted by a destructive confirmation dialog footer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConfirmDialogActions {
    /// Dismissed without applying the destructive action.
    pub cancelled: bool,
    /// Explicitly confirmed the destructive action.
    pub confirmed: bool,
}

/// Renders a right-aligned dual-button confirmation footer (`Cancel` + primary `Danger`).
pub fn confirm_dialog_actions(
    ui: &mut Ui,
    cancel_label: &str,
    confirm_label: &str,
    confirm_width: f32,
) -> ConfirmDialogActions {
    ui.add_space(20.0);
    let mut result = ConfirmDialogActions::default();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        result.confirmed = Action {
            label: confirm_label,
            size: egui::vec2(confirm_width.max(144.0), 40.0),
            enabled: true,
            tone: ActionTone::Danger,
        }
        .show(ui)
        .clicked();
        result.cancelled = Action {
            label: cancel_label,
            size: egui::vec2(96.0, 40.0),
            enabled: true,
            tone: ActionTone::Neutral,
        }
        .show(ui)
        .clicked();
    });
    result
}

/// A compact settings row with a label and trailing controls.
pub fn settings_row<R>(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    const COLUMN_GAP: f32 = 12.0;
    const MIN_LABEL_WIDTH: f32 = 104.0;
    const MIN_CONTROL_WIDTH: f32 = 244.0;
    let p = Palette::for_ui(ui);
    let title = egui::WidgetText::from(RichText::new(label).size(14.0).variation(b"wght", 500.0));
    let width = ui.available_width();
    let stacked = width < MIN_LABEL_WIDTH + COLUMN_GAP + MIN_CONTROL_WIDTH;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, if stacked { 84.0 } else { 56.0 }),
        egui::Sense::hover(),
    );
    let control = if stacked {
        egui::Rect::from_min_max(
            rect.min + egui::vec2(0.0, 32.0),
            rect.right_bottom() - egui::vec2(0.0, 12.0),
        )
    } else {
        let natural_width = title
            .clone()
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::FontSelection::Default,
            )
            .size()
            .x
            .ceil();
        let label_width =
            natural_width.clamp(MIN_LABEL_WIDTH, width - MIN_CONTROL_WIDTH - COLUMN_GAP);
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + label_width + COLUMN_GAP, rect.top() + 8.0),
            rect.right_bottom() - egui::vec2(0.0, 8.0),
        )
    };
    let label_rect = if stacked {
        egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 24.0))
    } else {
        egui::Rect::from_min_max(
            rect.min,
            egui::pos2(control.left() - COLUMN_GAP, rect.bottom()),
        )
    };
    label_at(ui, label_rect, egui::Label::new(title).wrap());
    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, p.border),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(control)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        contents,
    )
    .inner
}

/// A recoverable state shown in the video canvas instead of a page card.
pub struct CanvasMessage<'a> {
    /// Short description of the current state.
    pub title: &'a str,
    /// Failure details, scrollable when longer than the canvas allows.
    pub detail: &'a str,
    /// A platform-owned recovery action.
    pub action: &'a str,
}

/// Centers the whole state while keeping its recovery action outside the detail scroll area.
pub fn canvas_message(ui: &mut Ui, message: CanvasMessage<'_>) -> Response {
    let available = ui.available_rect_before_wrap();
    let p = Palette::for_ui(ui);
    ui.painter().rect_filled(available, 0, Color32::BLACK);
    let width = (available.width() - 32.0).clamp(1.0, 420.0);
    let text_width = (width - 32.0).max(1.0);
    let title = egui::WidgetText::from(
        RichText::new(message.title)
            .size(18.0)
            .variation(b"wght", 600.0)
            .color(p.text),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        text_width,
        egui::FontSelection::Default,
    );
    let detail = egui::WidgetText::from(RichText::new(message.detail).size(13.0).color(p.muted));
    let details_height = if message.detail.is_empty() {
        0.0
    } else {
        8.0 + detail
            .clone()
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Wrap),
                text_width,
                egui::FontSelection::Default,
            )
            .size()
            .y
            .min(160.0)
    };
    let height = 32.0 + title.size().y + details_height + 12.0 + 44.0;
    let size = egui::vec2(width, height.min((available.height() - 24.0).max(1.0)));
    let card = egui::Rect::from_center_size(available.center(), size);
    ui.painter().rect(
        card,
        12,
        p.surface,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let inner = card.shrink(16.0);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(title);
            let footer = egui::Rect::from_min_max(
                egui::pos2(inner.left(), inner.bottom() - 44.0),
                inner.max,
            );
            if !message.detail.is_empty() {
                ui.add_space(8.0);
                ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
                egui::ScrollArea::vertical()
                    .id_salt("canvas-message-detail")
                    .min_scrolled_height(0.0)
                    .max_height((footer.top() - 12.0 - ui.cursor().top()).max(0.0))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(detail).wrap());
                    });
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(footer)
                    .layout(egui::Layout::top_down(egui::Align::Center)),
                |ui| {
                    Action {
                        label: message.action,
                        size: egui::vec2(180.0, 44.0),
                        enabled: true,
                        tone: ActionTone::Neutral,
                    }
                    .show(ui)
                },
            )
            .inner
        },
    )
    .inner
}

#[cfg(test)]
mod responsive_settings_tests {
    use super::*;

    #[test]
    fn english_settings_titles_remain_readable_beside_their_controls() {
        let ctx = Context::default();
        install(&ctx);
        for width in [360.0, 470.0, 480.0] {
            for label in [
                "Developer mode",
                "Next watch decoder",
                "Detailed diagnostics",
                "Show application logs",
            ] {
                let mut button = egui::Rect::NOTHING;
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    settings_row(ui, label, |ui| {
                        button = ui.button("Action").rect;
                    });
                });
                output.textures_delta.clear();
                let title = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => Some(t),
                        _ => None,
                    })
                    .expect("painted settings title");
                assert!(!title.galley.elided, "{label} at {width} pt");
                assert!(title.visual_bounding_rect().right() < button.left());
                if width >= 470.0 {
                    assert_eq!(title.galley.rows.len(), 1, "{label} at {width} pt");
                }
            }
        }
    }

    #[test]
    fn settings_expand_in_place_and_recenter_when_reopened_or_resized() {
        let ctx = Context::default();
        install(&ctx);
        let draw = |height, rows| {
            let mut rect = egui::Rect::NOTHING;
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(760.0, height),
                        )),
                        ..Default::default()
                    },
                    |_| {
                        if rows > 0 {
                            rect = settings_dialog(&ctx, |ui| {
                                dialog_header(ui, "Settings", "Close");
                                ui.add_space(56.0 * rows as f32);
                            })
                            .response
                            .rect;
                        }
                    },
                );
                output.textures_delta.clear();
            }
            rect
        };

        let initial = draw(700.0, 4);
        let expanded = draw(700.0, 5);
        assert!(expanded.height() > initial.height());
        assert_eq!(expanded.top(), initial.top());
        assert_eq!(draw(700.0, 4), initial);
        assert!((draw(520.0, 4).center().y - 260.0).abs() < 1.0);
        draw(520.0, 0);
        assert!((draw(520.0, 5).center().y - 260.0).abs() < 1.0);
    }

    #[test]
    fn settings_scrollbar_reserves_space_only_when_rows_overflow() {
        let ctx = Context::default();
        install(&ctx);
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        for rows in [5, 8, 5] {
            let mut gutter = 0.0;
            for _ in 0..4 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(680.0, 520.0),
                        )),
                        ..Default::default()
                    },
                    |_| {
                        settings_dialog(&ctx, |ui| {
                            dialog_header(ui, "Settings", "Close");
                            let right = ui.max_rect().right();
                            let body = egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for _ in 0..rows {
                                        settings_row(ui, "Setting", |ui| {
                                            let _ = ui.button("Action");
                                        });
                                    }
                                });
                            gutter = right - body.inner_rect.right();
                        });
                    },
                );
                output.textures_delta.clear();
            }
            if rows == 8 {
                assert!(gutter >= 8.0, "scrollbar overlaps row controls: {gutter}");
            } else {
                assert_eq!(gutter, 0.0, "fitting rows should use the whole width");
            }
        }
    }

    #[test]
    fn narrow_settings_stack_actions_below_the_label() {
        for width in [240.0, 359.0, 480.0] {
            egui::__run_test_ui(|ui| {
                ui.set_width(width);
                let top = ui.cursor().top();
                let mut buttons = Vec::new();
                settings_row(ui, "Logs", |ui| {
                    for label in ["Export logs", "Open folder"] {
                        buttons.push(
                            Action {
                                label,
                                size: egui::vec2(100.0, 40.0),
                                enabled: true,
                                tone: ActionTone::Neutral,
                            }
                            .show(ui)
                            .rect,
                        );
                    }
                });
                for rect in &buttons {
                    assert!(rect.left() >= ui.min_rect().left());
                    assert!(rect.right() <= ui.max_rect().right());
                    if width < 360.0 {
                        assert!(rect.top() >= top + 32.0);
                    } else {
                        assert!(rect.top() >= top + 8.0);
                    }
                }
                assert!(!buttons[0].intersects(buttons[1]));
            });
        }
    }
}

/// Labels and optional page title for the shared desktop header.
pub struct Header<'a> {
    /// None displays the home brand instead of a back action.
    pub title: Option<&'a str>,
    /// Accessible, localized back action.
    pub back: &'a str,
    /// Accessible, localized settings action.
    pub settings: &'a str,
}

/// Header actions for the platform to handle.
pub struct HeaderResponse {
    /// Navigate to Nearby without stopping media.
    pub back: bool,
    /// Open the settings panel.
    pub settings: bool,
}

/// Draws the common brand, navigation, page title, and settings entry.
pub fn header(ui: &mut Ui, spec: Header<'_>) -> HeaderResponse {
    let p = Palette::for_ui(ui);
    let row = ui.available_rect_before_wrap();
    let mut response = HeaderResponse {
        back: false,
        settings: false,
    };
    ui.horizontal_centered(|ui| {
        if spec.title.is_none() {
            brand_mark(ui);
            ui.label(
                RichText::new("MoQCast")
                    .size(16.0)
                    .variation(b"wght", 600.0)
                    .color(p.text),
            );
        } else {
            response.back = back_button(ui, spec.back, p).clicked();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            response.settings =
                toolbar_icon_button(ui, Icon::Settings, spec.settings, 40.0, p, false).clicked();
        });
    });
    if let Some(title) = spec.title {
        let center = egui::Rect::from_center_size(
            row.center(),
            egui::vec2((row.width() - 288.0).max(0.0), 40.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(center)
                .layout(egui::Layout::centered_and_justified(
                    egui::Direction::LeftToRight,
                )),
            |ui| {
                ui.add(egui::Label::new(RichText::new(title).size(15.0).color(p.text)).truncate())
                    .on_hover_text(title);
            },
        );
    }
    ui.painter().line_segment(
        [row.left_bottom(), row.right_bottom()],
        Stroke::new(1.0, p.border),
    );
    response
}

fn back_button(ui: &mut Ui, label: &str, palette: Palette) -> Response {
    let label = label.trim_start_matches(['‹', ' ']);
    let galley = egui::WidgetText::from(action_text(label, palette.text)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::FontSelection::Default,
    );
    let icon_size = 16.0;
    let pad_left = 8.0;
    let gap = 6.0;
    let pad_right = 12.0;
    let width = (pad_left + icon_size + gap + galley.size().x + pad_right).max(76.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 40.0), egui::Sense::click());
    let visual_rect = rect.shrink2(egui::vec2(0.0, 2.0));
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
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + pad_left + icon_size * 0.5, rect.center().y),
        egui::vec2(icon_size, icon_size),
    );
    let icon_tint = if response.hovered() || response.is_pointer_button_down_on() {
        palette.text
    } else {
        palette.muted
    };
    Icon::Back.paint(ui, icon_rect, icon_tint);
    let text_pos = egui::pos2(
        icon_rect.right() + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, palette.text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Scrolls only source rows with an auto-fading, draggable scrollbar.
pub fn source_list<R>(
    ui: &mut Ui,
    max_height: f32,
    contents: impl FnOnce(&mut Ui) -> R,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    ui.scope(|ui| {
        let scroll = &mut ui.style_mut().spacing.scroll;
        *scroll = egui::style::ScrollStyle::floating();
        // Reserve a stable gutter so the fading handle never covers source text.
        scroll.floating_allocated_width = 8.0;
        egui::ScrollArea::vertical()
            .id_salt("capture-source-list")
            .max_height(max_height)
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, contents)
    })
    .inner
}

/// A capture source row; the platform owns the selected source and its validation.
pub fn source_row(ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        egui::Button::selectable(
            selected,
            RichText::new(label).size(14.0).variation(b"wght", 500.0),
        )
        .min_size(egui::vec2(ui.available_width(), 48.0))
        .truncate(),
    )
    .on_hover_text(label)
}

#[cfg(test)]
mod controls_contract_tests {
    use super::*;
    #[test]
    fn volume_slider_stays_compact_under_global_control_style() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut state = crate::PlayerVolumeState::default();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 160.0),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        ui.horizontal(|ui| {
                            volume_control(
                                ui,
                                &mut state,
                                VolumeLabels {
                                    mute: "Mute",
                                    unmute: "Unmute",
                                    volume: "Volume",
                                    unavailable: "No audio",
                                    enabled: true,
                                },
                            );
                        });
                        assert_eq!(ui.spacing().interact_size.y, 40.0);
                    });
                },
            );
            out.textures_delta.clear();
            let handles: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Circle(c) => Some(c),
                    _ => None,
                })
                .collect();
            assert_eq!(handles.len(), 1);
            assert!(
                handles[0].radius <= 10.0,
                "oversized volume handle: {}",
                handles[0].radius
            );
            assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Rect(r) if r.rect.width() > 80.0 && (r.rect.height() - 4.0).abs() < 0.1)));
        }
    }

    #[test]
    fn volume_slider_preserves_endpoint_input_and_disabled_state() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut state = crate::PlayerVolumeState::default();
        let render = |state: &mut crate::PlayerVolumeState, enabled, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 160.0),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        ui.horizontal(|ui| {
                            volume_control(
                                ui,
                                state,
                                VolumeLabels {
                                    mute: "Mute",
                                    unmute: "Unmute",
                                    volume: "Volume",
                                    unavailable: "No audio",
                                    enabled,
                                },
                            );
                        });
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        render(&mut state, true, vec![]);
        let output = render(&mut state, true, vec![]);
        let rail = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.width() > 80.0 && (rect.rect.height() - 4.0).abs() < 0.1 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .unwrap();
        for (pos, expected) in [(rail.right_center(), 100), (rail.left_center(), 0)] {
            for pressed in [true, false] {
                render(
                    &mut state,
                    true,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(state.percent(), expected);
        }
        state.set_percent(60);
        render(&mut state, false, vec![]);
        for pressed in [true, false] {
            let pos = rail.left_center();
            render(
                &mut state,
                false,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(state.percent(), 60);
    }

    #[test]
    fn volume_width_matches_the_actual_controls() {
        egui::__run_test_ui(|ui| {
            install(ui.ctx());
            let mut state = crate::PlayerVolumeState::default();
            let output = ui.horizontal(|ui| {
                let start = ui.cursor().left();
                volume_control(
                    ui,
                    &mut state,
                    VolumeLabels {
                        mute: "Mute",
                        unmute: "Unmute",
                        volume: "Volume",
                        unavailable: "No audio",
                        enabled: true,
                    },
                );
                ui.min_rect().right() - start
            });
            assert!(
                (output.inner - PLAYER_VOLUME_CONTROL_WIDTH).abs() < 0.1,
                "{}",
                output.inner
            );
        });
    }

    #[test]
    fn header_back_button_paints_vector_chevron_and_clean_label() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(680.0, 56.0),
                )),
                ..Default::default()
            },
            |root| {
                egui::Panel::top("test-hdr")
                    .exact_size(48.0)
                    .show(root, |ui| {
                        header(
                            ui,
                            Header {
                                title: Some("Studio Mac"),
                                back: "Nearby",
                                settings: "Settings",
                            },
                        );
                    });
            },
        );
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.job.text.as_str(), t.pos.x)),
                _ => None,
            })
            .collect();
        assert!(texts.iter().all(|(text, _)| !text.contains('‹')));
        let nearby_x = texts
            .iter()
            .find_map(|(text, x)| (*text == "Nearby").then_some(*x))
            .expect("back button should paint clean Nearby text");
        assert!(
            nearby_x > 20.0,
            "chevron icon must sit left of back label, got x={nearby_x}"
        );
        let mesh_count = out
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::Shape::Mesh(_)))
            .count();
        assert!(
            mesh_count >= 2,
            "header should paint chevron and settings icon textures, got {mesh_count}"
        );
        out.textures_delta.clear();
    }

    #[test]
    fn warning_and_error_notices_paint_vector_icons_instead_of_bang_text() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 160.0),
                )),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    notice(ui, StatusTone::Warning, "Check settings");
                    notice(ui, StatusTone::Error, "Action failed");
                });
            },
        );
        let has_bang_text = out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "!"));
        assert!(!has_bang_text, "status notice must not paint raw '!' text");
        let mesh_count = out
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::Shape::Mesh(_)))
            .count();
        assert!(
            mesh_count >= 2,
            "warning and error notices should paint icon textures, got {mesh_count}"
        );
        out.textures_delta.clear();
    }

    #[test]
    fn all_fifteen_first_party_icons_are_pure_white_72x72_alpha_masks() {
        let all = [
            Icon::Close,
            Icon::Settings,
            Icon::Information,
            Icon::Fullscreen,
            Icon::ExitFullscreen,
            Icon::Back,
            Icon::ChevronRight,
            Icon::ChevronDown,
            Icon::VolumeHigh,
            Icon::VolumeLow,
            Icon::VolumeMuted,
            Icon::VolumeOff,
            Icon::AlertTriangle,
            Icon::AlertCircle,
            Icon::Monitor,
        ];
        assert_eq!(all.len(), 15);
        let mut seen_keys = std::collections::BTreeSet::new();
        let mut seen_masks = std::collections::BTreeSet::new();
        for icon in all {
            let (key, bytes) = icon.asset();
            assert!(seen_keys.insert(key), "duplicate icon texture key: {key}");
            let lower = key.to_ascii_lowercase();
            assert!(
                !lower.contains("lucide")
                    && !lower.contains("tabler")
                    && !lower.contains("feather"),
                "stale third-party icon key: {key}"
            );
            assert_eq!(bytes.len(), 72 * 72 * 4, "icon {key} must be 72x72 RGBA");
            let mut nonzero = 0usize;
            for pixel in bytes.chunks_exact(4) {
                if pixel[3] > 0 {
                    nonzero += 1;
                    assert_eq!(
                        &pixel[..3],
                        &[255, 255, 255],
                        "icon {key} must be pure white"
                    );
                } else {
                    assert_eq!(
                        &pixel[..3],
                        &[0, 0, 0],
                        "icon {key} transparent pixels must be zeroed"
                    );
                }
            }
            assert!(
                (200..4000).contains(&nonzero),
                "icon {key} nonzero stroke pixels out of range: {nonzero}"
            );
            assert!(
                seen_masks.insert(bytes),
                "icon {key} must have a distinct mask"
            );
        }
        assert_eq!(Icon::Back.asset().0, "v2-icon-moqcast-back");
        assert_ne!(Icon::VolumeMuted.asset().1, Icon::VolumeOff.asset().1);
    }

    #[test]
    fn volume_controls_map_all_four_audio_states_to_distinct_icons_in_light_and_dark() {
        let cases = [
            (false, 80u8, "v2-icon-volume-off"),
            (true, 0u8, "v2-icon-volume-muted"),
            (true, 35u8, "v2-icon-volume-low"),
            (true, 80u8, "v2-icon-volume-high"),
        ];
        for dark in [false, true] {
            for (enabled, percent, expected_key) in cases {
                let ctx = Context::default();
                install(&ctx);
                ctx.set_theme(if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                });
                let mut state = crate::PlayerVolumeState::default();
                state.set_percent(percent);
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(320.0, 120.0),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            ui.horizontal(|ui| {
                                let _ = crate::player_volume_control(
                                    ui, &mut state, enabled, "Mute", "Unmute", "Volume", "No audio",
                                );
                            });
                            ui.horizontal(|ui| {
                                let _ = volume_control(
                                    ui,
                                    &mut state,
                                    VolumeLabels {
                                        mute: "Mute",
                                        unmute: "Unmute",
                                        volume: "Volume",
                                        unavailable: "No audio",
                                        enabled,
                                    },
                                );
                            });
                        });
                    },
                );
                let expected_tex = ctx
                    .data(|d| d.get_temp::<egui::TextureHandle>(egui::Id::new(expected_key)))
                    .unwrap_or_else(|| {
                        panic!("expected texture {expected_key} for dark={dark}, enabled={enabled}, percent={percent}")
                    })
                    .id();
                let painted_matches = out
                    .shapes
                    .iter()
                    .filter(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.texture_id == expected_tex))
                    .count();
                assert_eq!(
                    painted_matches, 2,
                    "both player_volume_control and v2::volume_control must paint {expected_key}"
                );
                for other_key in [
                    "v2-icon-volume-off",
                    "v2-icon-volume-muted",
                    "v2-icon-volume-low",
                    "v2-icon-volume-high",
                ] {
                    if other_key != expected_key {
                        let loaded = ctx.data(|d| {
                            d.get_temp::<egui::TextureHandle>(egui::Id::new(other_key))
                                .is_some()
                        });
                        assert!(
                            !loaded,
                            "unexpected texture {other_key} loaded alongside {expected_key}"
                        );
                    }
                }
                out.textures_delta.clear();
            }
        }
    }

    #[test]
    fn confirm_dialog_actions_right_align_cancel_left_of_danger() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(412.0, 120.0),
                )),
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    confirm_dialog_actions(ui, "Cancel", "Disconnect Relay", 144.0);
                });
            },
        );
        let find_x = |label: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == label => Some(t.pos.x),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let cancel_x = find_x("Cancel");
        let confirm_x = find_x("Disconnect Relay");
        assert!(
            cancel_x < confirm_x,
            "Cancel ({cancel_x}) must sit left of primary Danger ({confirm_x})"
        );
        assert!(
            cancel_x > 100.0,
            "Dual-button bar must be right-aligned, got cancel_x={cancel_x}"
        );
        out.textures_delta.clear();
    }
}

/// Show connection estimates without suggesting a speed test or free capacity.
pub fn connection_estimates(
    ui: &mut Ui,
    send_bps: Option<u64>,
    recv_bps: Option<u64>,
    locale: crate::PlayerInfoLocale,
) {
    peer_details::show_bandwidth(ui, BandwidthEstimates { send_bps, recv_bps }, locale);
}

mod watch;
pub use watch::{WatchChrome, WatchCommand, WatchPhase, WatchQuality};
