//! Business-neutral egui visual primitives for MoQCast desktop applications.

#![warn(missing_docs)]

pub mod v2;

mod components;
mod interaction;
mod theme;
mod tokens;
mod typography;

pub use components::{
    BadgeTone, ButtonSpec, CheckboxSpec, DEFAULT_PLAYER_VOLUME_PERCENT, DetailRowSpec,
    DeviceBadgeSpec, DeviceListItemSpec, DeviceListSpec, DeviceRowSpec, DialogClosePolicy,
    DialogResponse, DialogSpec, HealthSignal, HealthVerdict, IconButtonSpec, NavItemSpec,
    PLAYER_VOLUME_CONTROL_WIDTH, PageWidth, PlayerAudioState, PlayerFrameSample, PlayerInfoLocale,
    PlayerInfoResponse, PlayerInfoSnapshot, PlayerInfoState, PlayerRects, PlayerSurfaceResponse,
    PlayerVolumeResponse, PlayerVolumeState, RenderEvidenceState, SelectError, SelectSpec,
    SettingRowSpec, StatePanelKind, StatePanelSpec, SwitchSpec, WatchHealthView,
    app_bar_content_rect, checkbox, control_button, danger_button, detail_row, device_list,
    device_row, dialog, icon_button, major_section_break, nav_item, page_actions,
    page_content_rect, page_header, page_horizontal_inset, page_shell, player_button,
    player_icon_button, player_info_control, player_rects, player_stage, player_stage_at,
    player_surface, player_toolbar, player_toolbar_at, player_volume_control, primary_button,
    secondary_button, section_header, select, setting_row, state_panel, status_badge, status_strip,
    switch,
};
pub use interaction::{ControlRole, Interaction, ResolvedVisual, resolve_control_visual};
pub use theme::{Theme, install_ui_font};
pub use tokens::{COLORS, Color, Colors, Radius, Size, Spacing};
pub use typography::{TypographyRole, TypographySpec, typography, typography_spec};

/// The embedded variable UI font used by the catalog and available to platform callers.
pub const NOTO_SANS_SC: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-VF.otf");
