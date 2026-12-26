mod button;
mod common;
mod dialog;
mod form;
mod header;
mod layout;
mod navigation;
pub(crate) mod player;
pub(crate) mod player_info;
mod row;
mod state_panel;

pub use button::{
    ButtonSpec, IconButtonSpec, control_button, danger_button, icon_button, player_button,
    player_icon_button, primary_button, secondary_button,
};
pub use dialog::{DialogClosePolicy, DialogResponse, DialogSpec, dialog};
pub use form::{CheckboxSpec, SelectError, SelectSpec, SwitchSpec, checkbox, select, switch};
pub use header::{major_section_break, page_header, section_header};
pub use layout::{
    PageWidth, app_bar_content_rect, page_actions, page_content_rect, page_horizontal_inset,
    page_shell,
};
pub use navigation::{NavItemSpec, nav_item};
pub use player::{
    DEFAULT_PLAYER_VOLUME_PERCENT, PLAYER_VOLUME_CONTROL_WIDTH, PlayerRects, PlayerSurfaceResponse,
    PlayerVolumeResponse, PlayerVolumeState, player_rects, player_stage, player_stage_at,
    player_surface, player_toolbar, player_toolbar_at, player_volume_control,
};
pub use player_info::{
    HealthSignal, HealthVerdict, PlayerAudioState, PlayerFrameSample, PlayerInfoLocale,
    PlayerInfoResponse, PlayerInfoSnapshot, PlayerInfoState, RenderEvidenceState, WatchHealthView,
    player_info_control,
};
pub use row::{
    DetailRowSpec, DeviceBadgeSpec, DeviceListItemSpec, DeviceListSpec, DeviceRowSpec,
    SettingRowSpec, detail_row, device_list, device_row, setting_row,
};
pub use state_panel::{
    BadgeTone, StatePanelKind, StatePanelSpec, state_panel, status_badge, status_strip,
};
