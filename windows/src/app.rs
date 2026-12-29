mod desktop;
#[cfg(target_os = "windows")]
#[path = "../../shared/ui/nearby_invite_dialog.rs"]
mod invite;

#[cfg(any(target_os = "windows", test))]
use crate::nearby_quality::playback as nearby_playback;
#[cfg(not(any(target_os = "windows", test)))]
#[path = "../../shared/nearby-playback.rs"]
pub(crate) mod nearby_playback;

impl nearby_playback::Picture for crate::playback::PlaybackFrame {
    fn view(&self) -> u64 {
        self.identity.view_generation
    }
    fn decoder(&self) -> u64 {
        self.identity.decoder_generation
    }
    fn pts_us(&self) -> Option<u128> {
        self.source_timed.then_some(self.timestamp_us)
    }
}

#[path = "../../shared/diagnostics/native_ui.rs"]
pub(crate) mod media_diagnostics;
#[path = "../../shared/diagnostics/media_intent.rs"]
mod media_intent;
use media_intent::{Destination, MediaIntent};
type IntentSource = CaptureSourceChoice;
type IntentSnapshot = RuntimeSnapshot;
use crate::relay::Generation as RelayGeneration;
// Native state and platform commands; visual composition lives in desktop.

#[cfg(test)]
use crate::remote::ScreenAvailability;
use eframe::egui::{self, Align, Color32, Frame, Layout};
use moqcast_ui::install_ui_font;

use crate::{
    audio::AudioPhase,
    diagnostics::DiagnosticsUi,
    media::{
        CaptureSourceCatalogPhase, CaptureSourceChoice, CaptureSourceKind, MediaPhase,
        VideoEncodingPolicy,
    },
    playback::{PlaybackFrameIdentity, ViewPhase},
    player::{LivePlayer, PlayerAction},
    runtime::{DiscoveryState, PeerView, RuntimeCommand, RuntimeOwner, RuntimeSnapshot},
};

const STORAGE_DETAILED_DIAGNOSTICS: &str = "moqcast.detailed-diagnostics";
const STORAGE_DEVELOPER_MODE: &str = "moqcast.developer-mode";
const STORAGE_LOCALE: &str = "moqcast.locale";

fn parse_stored_bool(value: Option<String>) -> bool {
    value.as_deref() == Some("true")
}

fn parse_stored_locale(value: Option<String>) -> Locale {
    match value.as_deref() {
        Some("en") => Locale::English,
        _ => Locale::Chinese,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Nearby,
    ScreenShare,
    /// Manual relay and its native sharing settings.
    Relay,
    /// Share a native source on the connected relay.
    RelayShare,
    Watch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchProjection {
    Empty,
    Failed,
    Player,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Locale {
    #[default]
    Chinese,
    English,
}

impl Locale {
    fn nearby(self) -> &'static str {
        match self {
            Self::Chinese => "附近设备",
            Self::English => "Nearby",
        }
    }

    fn settings(self) -> &'static str {
        match self {
            Self::Chinese => "设置",
            Self::English => "Settings",
        }
    }

    fn watch(self) -> &'static str {
        match self {
            Self::Chinese => "观看",
            Self::English => "Watch",
        }
    }
}

pub(crate) struct MoqCastApp {
    page: Page,
    format: media_diagnostics::FormatDraft,
    relay_ui: crate::relay::controls::Ui,
    nearby_system_audio: bool,
    /// The editable Relay request for which the user opted into system audio.
    relay_audio_opt_in: Option<(crate::relay::Generation, u64)>,
    locale: Locale,
    developer_mode: bool,
    settings_open: bool,
    #[cfg(target_os = "windows")]
    invite: invite::Dialog,
    theme_preference: egui::ThemePreference,
    capture_kind: CaptureSourceKind,
    selected_peer: Option<String>,
    confirm_turn_off_nearby: bool,
    nearby_turn_off_pending: bool,
    diagnostics: DiagnosticsUi,
    runtime: RuntimeOwner,
    snapshot: RuntimeSnapshot,
    command_error: Option<String>,
    playback_texture: Option<egui::TextureHandle>,
    playback_identity: Option<PlaybackFrameIdentity>,
    lower: nearby_playback::Display<
        crate::playback::PlaybackFrame,
        (egui::TextureHandle, PlaybackFrameIdentity),
    >,
    playback_timestamp_us: Option<u128>,
    playback_high_water_timestamp_us: Option<u128>,
    viewport_fullscreen: bool,
    player: LivePlayer,
    slide_view: crate::slide_watch::View,
}

impl MoqCastApp {
    pub(crate) fn new(
        context: &eframe::CreationContext<'_>,
        mut runtime: RuntimeOwner,
        diagnostics: moqcast_diagnostics::Handle,
    ) -> Self {
        install_ui_font(
            &context.egui_ctx,
            std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC),
        );
        moqcast_ui::v2::install(&context.egui_ctx);
        let theme_preference = match context
            .storage
            .and_then(|storage| storage.get_string("moqcast.theme"))
            .as_deref()
        {
            Some("light") => egui::ThemePreference::Light,
            Some("dark") => egui::ThemePreference::Dark,
            _ => egui::ThemePreference::System,
        };
        context.egui_ctx.set_theme(theme_preference);
        let detailed_diagnostics = parse_stored_bool(
            context
                .storage
                .and_then(|storage| storage.get_string(STORAGE_DETAILED_DIAGNOSTICS)),
        );
        let developer_mode = parse_stored_bool(
            context
                .storage
                .and_then(|storage| storage.get_string(STORAGE_DEVELOPER_MODE)),
        );
        let locale = parse_stored_locale(
            context
                .storage
                .and_then(|storage| storage.get_string(STORAGE_LOCALE)),
        );
        let snapshot = runtime.snapshot();
        Self {
            page: Page::Nearby,
            format: media_diagnostics::FormatDraft::load(context),
            relay_ui: crate::relay::controls::Ui::from_storage(context.storage),
            nearby_system_audio: true,
            relay_audio_opt_in: None,
            locale,
            developer_mode,
            settings_open: false,
            #[cfg(target_os = "windows")]
            invite: Default::default(),
            theme_preference,
            capture_kind: snapshot
                .media
                .capture_sources
                .selected
                .as_ref()
                .map_or(CaptureSourceKind::Display, |c| c.kind),
            selected_peer: None,
            confirm_turn_off_nearby: false,
            nearby_turn_off_pending: false,
            diagnostics: DiagnosticsUi::new(diagnostics, detailed_diagnostics),
            runtime,
            snapshot,
            command_error: None,
            playback_texture: None,
            playback_identity: None,
            lower: Default::default(),
            playback_timestamp_us: None,
            playback_high_water_timestamp_us: None,
            viewport_fullscreen: false,
            player: LivePlayer::default(),
            slide_view: Default::default(),
        }
    }

    fn send(&mut self, command: RuntimeCommand) -> bool {
        match self.runtime.try_send(command) {
            Ok(()) => {
                self.command_error = None;
                true
            }
            Err(error) => {
                self.command_error = Some(match self.locale {
                    Locale::Chinese => format!("命令未发送：{error}"),
                    Locale::English => format!("Command was not sent: {error}"),
                });
                false
            }
        }
    }

    fn watch_source(&self) -> Option<String> {
        let path = self.snapshot.view.path.as_deref()?;
        if self.snapshot.route.is_relay() {
            return Some(path.to_owned());
        }
        let display_ids = moqcast_ui::v2::NearbyDisplayIds::resolve(
            self.snapshot.local_id.as_deref(),
            visible_peer_views(&self.snapshot).map(|peer| peer.id.as_str()),
        );
        self.snapshot
            .peers
            .values()
            .find(|p| crate::screen_path::for_peer(&p.id) == path)
            .map(|peer| peer_display_name(self.locale, &peer.id, &display_ids))
    }

    fn show_player(&mut self, ui: &mut egui::Ui) {
        if let Some(slides) = &self.snapshot.view.slides {
            use crate::slide_watch::Action;
            if self.viewport_fullscreen
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            let page = slides.current();
            match self
                .slide_view
                .show(ui, &page, self.locale == Locale::Chinese)
            {
                Action::Stop => {
                    self.send(RuntimeCommand::StopWatching(self.snapshot.view.generation));
                }
                Action::Fullscreen => {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                            !self.viewport_fullscreen,
                        ));
                }
                Action::None => {}
            }
            return;
        }
        #[cfg(target_os = "windows")]
        let picture = self.runtime.playback_frame();
        #[cfg(target_os = "windows")]
        let choices = picture
            .as_ref()
            .filter(|f| f.identity.view_generation == self.snapshot.view.generation)
            .and_then(|f| f.nearby.as_ref());
        #[cfg(target_os = "windows")]
        self.player.chrome.set_quality(
            self.snapshot.view.generation,
            crate::nearby_controls::action(choices, &self.lower, self.snapshot.view.generation),
        );
        let source = self.watch_source();
        let lower = self.lower.output();
        let mut info = crate::player::player_info_snapshot(
            &self.snapshot.view,
            self.playback_identity,
            lower,
            source.as_deref(),
            &self.runtime.playback_stats,
        );
        info.developer_mode = self.developer_mode;
        let action = self.player.show(
            ui,
            self.locale,
            &self.snapshot.view,
            lower
                .map(|(texture, _)| texture)
                .or(self.playback_texture.as_ref()),
            info,
        );

        match action {
            Some(PlayerAction::Quality(requested)) => {
                #[cfg(target_os = "windows")]
                {
                    let context = ui.ctx().clone();
                    crate::nearby_controls::apply(
                        choices,
                        &mut self.lower,
                        self.snapshot.view.generation,
                        requested,
                        move || context.request_repaint(),
                    );
                }
                #[cfg(not(target_os = "windows"))]
                let _ = requested;
            }
            Some(PlayerAction::Stop) => {
                self.send(if self.snapshot.route.is_relay() {
                    RuntimeCommand::Relay(crate::relay::Command::Stop(self.snapshot.route.clone()))
                } else {
                    RuntimeCommand::StopWatching(self.snapshot.view.generation)
                });
            }
            Some(PlayerAction::SetVolume {
                generation,
                percent,
            }) => {
                self.send(RuntimeCommand::SetPlaybackVolume {
                    generation,
                    percent,
                });
            }
            None => {}
        }
    }

    fn request_turn_off_nearby(&mut self) {
        if self.nearby_turn_off_pending || self.snapshot.discovery == DiscoveryState::Stopping {
            return;
        }
        if self.send(RuntimeCommand::StopScan) {
            self.nearby_turn_off_pending = true;
        }
    }

    fn update_playback_texture(&mut self, context: &egui::Context) {
        if matches!(
            self.snapshot.view.phase,
            crate::playback::ViewPhase::Preparing | crate::playback::ViewPhase::Viewing
        ) {
            let render_state = context.input(|i| {
                let vp = i.viewport();
                if vp.minimized == Some(true) || vp.occluded == Some(true) {
                    moqcast_playback_stats::RenderState::Background
                } else if vp.minimized == Some(false)
                    && (vp.occluded == Some(false) || vp.focused == Some(true))
                {
                    moqcast_playback_stats::RenderState::Available
                } else {
                    moqcast_playback_stats::RenderState::Unavailable
                }
            });
            self.runtime
                .playback_stats
                .report_render_state(self.snapshot.view.generation, render_state);
        }
        let current_frame = self.runtime.playback_frame();
        let empty = current_frame.is_none();
        let active = matches!(
            self.snapshot.view.phase,
            ViewPhase::Preparing | ViewPhase::Viewing
        );
        self.lower
            .sync((active && !empty).then_some(self.snapshot.view.generation));
        self.lower.poll(current_frame.as_deref(), |frame, output| {
            let pixels = frame
                .width
                .checked_mul(frame.height)
                .and_then(|n| n.checked_mul(4));
            if pixels != Some(frame.rgba.len()) || frame.rgba.is_empty() {
                return false;
            }
            let image =
                egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
            if let Some((texture, identity)) = output {
                texture.set(image, egui::TextureOptions::LINEAR);
                *identity = frame.identity;
            } else {
                *output = Some((
                    context.load_texture("nearby-lower", image, egui::TextureOptions::LINEAR),
                    frame.identity,
                ));
            }
            true
        });
        if let Some(frame) = current_frame
            && self.lower.accepts(&frame)
        {
            if should_commit_playback_frame(
                self.snapshot.view.generation,
                self.playback_identity,
                frame.identity,
            ) {
                let same_view = self.playback_identity.is_some_and(|identity| {
                    identity.view_generation == frame.identity.view_generation
                });
                if !same_view {
                    self.playback_timestamp_us = None;
                    self.playback_high_water_timestamp_us = None;
                }
                let previous_timestamp_us = self.playback_timestamp_us;
                let high_water_timestamp_us = self.playback_high_water_timestamp_us;
                let regressed =
                    previous_timestamp_us.is_some_and(|previous| frame.timestamp_us < previous);
                let behind_high_water_us = high_water_timestamp_us
                    .map(|high_water| high_water.saturating_sub(frame.timestamp_us))
                    .unwrap_or(0);
                if same_view
                    && behind_high_water_us > 0
                    && (regressed
                        || frame.identity.sequence == 1
                        || frame.identity.sequence.is_multiple_of(30))
                {
                    tracing::warn!(
                        view_generation = frame.identity.view_generation,
                        decoder_generation = frame.identity.decoder_generation,
                        sequence = frame.identity.sequence,
                        previous_identity = ?self.playback_identity,
                        previous_pts_us = %previous_timestamp_us.unwrap_or_default(),
                        frame_pts_us = %frame.timestamp_us,
                        texture_high_water_pts_us = %high_water_timestamp_us.unwrap_or_default(),
                        behind_high_water_us = %behind_high_water_us,
                        fullscreen = self.viewport_fullscreen,
                        "remote video texture commit is behind the displayed PTS high-water mark"
                    );
                }
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width, frame.height],
                    &frame.rgba,
                );
                if let Some(texture) = &mut self.playback_texture {
                    texture.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.playback_texture = Some(context.load_texture(
                        "remote-screen",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                self.playback_identity = Some(frame.identity);
                self.lower.committed(&frame);
                self.runtime.playback_stats.accepted(
                    frame.identity.view_generation,
                    frame.identity.decoder_generation,
                    frame.identity.sequence,
                );
                self.playback_timestamp_us = Some(frame.timestamp_us);
                self.playback_high_water_timestamp_us = Some(
                    high_water_timestamp_us.map_or(frame.timestamp_us, |high_water| {
                        high_water.max(frame.timestamp_us)
                    }),
                );
                if frame.identity.sequence == 1 || frame.identity.sequence.is_multiple_of(300) {
                    tracing::info!(
                        view_generation = frame.identity.view_generation,
                        decoder_generation = frame.identity.decoder_generation,
                        sequence = frame.identity.sequence,
                        frame_pts_us = %frame.timestamp_us,
                        fullscreen = self.viewport_fullscreen,
                        "remote video texture committed"
                    );
                }
            } else if Some(frame.identity) != self.playback_identity {
                tracing::warn!(
                    current_view_generation = self.snapshot.view.generation,
                    incoming_view_generation = frame.identity.view_generation,
                    incoming_decoder_generation = frame.identity.decoder_generation,
                    incoming_sequence = frame.identity.sequence,
                    previous_identity = ?self.playback_identity,
                    frame_pts_us = %frame.timestamp_us,
                    "stale remote video frame rejected before texture commit"
                );
            }
        }
        if empty
            || matches!(
                self.snapshot.view.phase,
                ViewPhase::Idle | ViewPhase::Ended | ViewPhase::Unavailable | ViewPhase::Failed
            )
            || self
                .playback_identity
                .is_some_and(|id| id.view_generation != self.snapshot.view.generation)
        {
            self.playback_texture = None;
            self.playback_identity = None;
            self.playback_timestamp_us = None;
            self.playback_high_water_timestamp_us = None;
        }
    }
}

impl eframe::App for MoqCastApp {
    #[cfg(target_os = "windows")]
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.invite.dismiss_if_hidden(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, app_frame: &mut eframe::Frame) {
        let next = self.runtime.snapshot();
        if tracing::enabled!(tracing::Level::DEBUG)
            && (next.discovery != self.snapshot.discovery
                || next.peers.len() != self.snapshot.peers.len()
                || next.present_peer_count() != self.snapshot.present_peer_count()
                || next.inbound_sessions != self.snapshot.inbound_sessions
                || visible_peer_views(&next).count() != visible_peer_views(&self.snapshot).count())
        {
            tracing::debug!(
                discovery = ?next.discovery,
                known_peers = next.peers.len(),
                present_peers = next.present_peer_count(),
                visible_peers = visible_peer_views(&next).count(),
                inbound_sessions = next.inbound_sessions,
                "Nearby UI snapshot changed"
            );
        }
        if self.snapshot.view.slides != next.view.slides {
            self.slide_view.release();
        }
        self.snapshot = next;
        match self.snapshot.discovery {
            DiscoveryState::Stopping => self.nearby_turn_off_pending = true,
            DiscoveryState::Stopped | DiscoveryState::Failed => {
                self.nearby_turn_off_pending = false;
                self.confirm_turn_off_nearby = false;
            }
            DiscoveryState::Starting | DiscoveryState::Ready | DiscoveryState::Empty => {}
        }
        let context = ui.ctx().clone();
        self.update_playback_texture(&context);
        let viewing = matches!(
            self.snapshot.view.phase,
            ViewPhase::Preparing | ViewPhase::Viewing | ViewPhase::Stopping
        );
        let viewport_fullscreen = self
            .player
            .reconcile_fullscreen(&context, viewing && self.page == Page::Watch);
        if viewport_fullscreen != self.viewport_fullscreen {
            tracing::info!(
                fullscreen = viewport_fullscreen,
                view_generation = self.snapshot.view.generation,
                decoder_generation = self
                    .playback_identity
                    .map(|identity| identity.decoder_generation),
                sequence = self.playback_identity.map(|identity| identity.sequence),
                "playback fullscreen changed"
            );
            self.viewport_fullscreen = viewport_fullscreen;
        }
        let fullscreen = viewing && self.page == Page::Watch && viewport_fullscreen;

        if fullscreen {
            #[cfg(target_os = "windows")]
            self.invite.close();
            egui::CentralPanel::default()
                .frame(Frame::new().fill(Color32::BLACK))
                .show(ui, |ui| {
                    self.show_player(ui);
                });
            self.diagnostics.show_window(&context, self.locale);
            context.request_repaint_after(std::time::Duration::from_millis(33));
            return;
        }

        self.format.reconcile(
            matches!(self.page, Page::RelayShare | Page::ScreenShare),
            matches!(
                self.snapshot.media.phase,
                MediaPhase::Preparing | MediaPhase::Sharing | MediaPhase::Stopping
            ),
            self.snapshot.media.failed_encoder,
        );
        self.desktop_shell(ui);
        if self.format.needs_save()
            && let Some(storage) = app_frame.storage_mut()
        {
            self.format.save(storage);
            storage.flush();
            self.format.mark_saved();
        }
        self.relay_ui.memory.flush(app_frame.storage_mut());
        let logs_visible = self.diagnostics.visible();
        self.diagnostics.show_window(&context, self.locale);
        if logs_visible && !self.diagnostics.visible() {
            self.settings_open = true;
        }
        context.request_repaint_after(std::time::Duration::from_millis(if viewing {
            33
        } else {
            100
        }));
    }
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.format.save(storage);
        storage.set_string(
            "moqcast.theme",
            match self.theme_preference {
                egui::ThemePreference::Light => "light",
                egui::ThemePreference::Dark => "dark",
                egui::ThemePreference::System => "system",
            }
            .to_owned(),
        );
        storage.set_string(
            STORAGE_LOCALE,
            match self.locale {
                Locale::Chinese => "zh",
                Locale::English => "en",
            }
            .to_owned(),
        );
        storage.set_string(
            STORAGE_DEVELOPER_MODE,
            if self.developer_mode { "true" } else { "false" }.to_owned(),
        );
        storage.set_string(
            STORAGE_DETAILED_DIAGNOSTICS,
            if self.diagnostics.detailed() {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        );
    }
}

fn has_active_media(snapshot: &RuntimeSnapshot) -> bool {
    matches!(
        snapshot.media.phase,
        MediaPhase::Preparing | MediaPhase::Sharing | MediaPhase::Stopping
    ) || matches!(
        snapshot.view.phase,
        ViewPhase::Preparing | ViewPhase::Viewing | ViewPhase::Stopping
    )
}

fn visible_peer_views(snapshot: &RuntimeSnapshot) -> impl Iterator<Item = &PeerView> {
    snapshot
        .peers
        .values()
        .filter(|peer| peer.facts().visible())
}

fn visible_peers(snapshot: &RuntimeSnapshot) -> Vec<PeerView> {
    visible_peer_views(snapshot).cloned().collect()
}

fn peer_display_name(
    locale: Locale,
    peer_id: &str,
    display_ids: &moqcast_ui::v2::NearbyDisplayIds,
) -> String {
    display_ids.fallback_peer_name(peer_id, locale == Locale::Chinese)
}

#[cfg(test)]
fn local_device_id_label(locale: Locale) -> &'static str {
    match locale {
        Locale::Chinese => "本机 ID",
        Locale::English => "This device ID",
    }
}

fn remote_device_id_label(locale: Locale) -> &'static str {
    match locale {
        Locale::Chinese => "设备 ID",
        Locale::English => "Device ID",
    }
}

#[cfg(test)]
fn local_device_description(
    locale: Locale,
    device_name: &str,
    status: &str,
    peer_id: Option<&str>,
) -> String {
    let identity = match (locale, peer_id) {
        (Locale::Chinese, Some(peer_id)) => format!("本次运行：{peer_id}"),
        (Locale::English, Some(peer_id)) => format!("Current run: {peer_id}"),
        (Locale::Chinese, None) => "本次运行尚未生成 ID".to_owned(),
        (Locale::English, None) => "No ID for the current run yet".to_owned(),
    };
    format!("{device_name} · {status} · {identity}")
}

#[cfg(test)]
fn peer_list_subtitle(locale: Locale, peer: &PeerView) -> String {
    format!(
        "{} · {}: {}",
        peer_status(locale, peer),
        remote_device_id_label(locale),
        peer.id
    )
}

fn peer_status(locale: Locale, peer: &PeerView) -> &'static str {
    peer.facts().status().label(locale == Locale::Chinese)
}

fn discovery_summary(locale: Locale, snapshot: &RuntimeSnapshot) -> String {
    match (locale, snapshot.discovery) {
        (_, DiscoveryState::Ready | DiscoveryState::Empty) => {
            let count = visible_peer_views(snapshot).count();
            match (locale, count) {
                (Locale::Chinese, 0) => "附近设备已开启".to_owned(),
                (Locale::English, 0) => "Nearby is on".to_owned(),
                (Locale::Chinese, _) => format!("{count} 台附近设备"),
                (Locale::English, _) => format!("{count} nearby"),
            }
        }
        (Locale::Chinese, DiscoveryState::Starting) => "正在开启".to_owned(),
        (Locale::English, DiscoveryState::Starting) => "Turning on".to_owned(),
        (Locale::Chinese, DiscoveryState::Stopping) => "正在关闭".to_owned(),
        (Locale::English, DiscoveryState::Stopping) => "Turning off".to_owned(),
        (Locale::Chinese, DiscoveryState::Failed) => "附近服务不可用".to_owned(),
        (Locale::English, DiscoveryState::Failed) => "Nearby unavailable".to_owned(),
        (Locale::Chinese, DiscoveryState::Stopped) => "附近设备已关闭".to_owned(),
        (Locale::English, DiscoveryState::Stopped) => "Nearby is off".to_owned(),
    }
}

fn capture_source_subtitle(locale: Locale, source: &CaptureSourceChoice) -> String {
    let dimensions = format!("{} × {}", source.width, source.height);
    match source.kind {
        CaptureSourceKind::Display => match locale {
            Locale::Chinese => format!("屏幕 · {dimensions}"),
            Locale::English => format!("Display · {dimensions}"),
        },
        CaptureSourceKind::Window => {
            let kind = match locale {
                Locale::Chinese => "窗口",
                Locale::English => "Window",
            };
            match source.application.as_deref().filter(|app| !app.is_empty()) {
                Some(app) => format!("{kind} · {app} · {dimensions}"),
                None => format!("{kind} · {dimensions}"),
            }
        }
    }
}

fn watch_projection(phase: ViewPhase) -> WatchProjection {
    match phase {
        ViewPhase::Idle | ViewPhase::Ended | ViewPhase::Unavailable => WatchProjection::Empty,
        ViewPhase::Failed => WatchProjection::Failed,
        ViewPhase::Preparing | ViewPhase::Viewing | ViewPhase::Stopping => WatchProjection::Player,
    }
}

fn should_commit_playback_frame(
    current_view_generation: u64,
    previous: Option<PlaybackFrameIdentity>,
    incoming: PlaybackFrameIdentity,
) -> bool {
    incoming.view_generation == current_view_generation
        && previous.is_none_or(|previous| incoming > previous)
}

fn video_encoding_label(locale: Locale, policy: VideoEncodingPolicy) -> &'static str {
    match (locale, policy) {
        (Locale::Chinese, VideoEncodingPolicy::Compatible) => "兼容（自动选择编码器）",
        (Locale::English, VideoEncodingPolicy::Compatible) => "Compatible (automatic encoder)",
        (Locale::Chinese, VideoEncodingPolicy::NativeQhdHardware) => "原生横屏 QHD（仅硬件）",
        (Locale::English, VideoEncodingPolicy::NativeQhdHardware) => {
            "Native landscape QHD (hardware only)"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{TransportDirectionView, TransportPhaseView};

    #[test]
    fn shared_policy_route_survives_lost_in_ui() {
        let mut snapshot = RuntimeSnapshot::default();
        let mut route = peer("route");
        route.present = false;
        route.screen = ScreenAvailability::Available;
        snapshot.peers.insert(route.id.clone(), route);
        assert_eq!(visible_peers(&snapshot).len(), 1);
    }

    #[test]
    fn nearby_footer_counts_a_temporary_share_only_while_visible() {
        let mut snapshot = RuntimeSnapshot {
            discovery: DiscoveryState::Ready,
            ..Default::default()
        };
        let mut route = peer("route");
        route.present = false;
        route.screen = ScreenAvailability::Available;
        for peer in [peer("first"), peer("second"), route] {
            snapshot.peers.insert(peer.id.clone(), peer);
        }
        assert_eq!(snapshot.present_peer_count(), 2);
        assert_eq!(visible_peers(&snapshot).len(), 3);
        assert_eq!(
            discovery_summary(Locale::Chinese, &snapshot),
            "3 台附近设备"
        );

        snapshot.peers.get_mut("route").unwrap().screen = ScreenAvailability::Withdrawn;
        assert_eq!(visible_peers(&snapshot).len(), 2);
        assert_eq!(discovery_summary(Locale::English, &snapshot), "2 nearby");
    }

    #[test]
    fn configured_fonts_cover_core_simplified_chinese() {
        let context = egui::Context::default();
        install_ui_font(
            &context,
            std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC),
        );

        let mut output = context.run_ui(Default::default(), |ui| {
            for font_id in [
                egui::FontId::proportional(14.0),
                egui::FontId::monospace(14.0),
            ] {
                ui.fonts_mut(|fonts| {
                    assert!(fonts.has_glyphs(&font_id, "附近设备屏幕共享设置"));
                });
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn routing_and_language_are_independent() {
        let locale = Locale::English;
        assert_eq!(locale.settings(), "Settings");
        assert_eq!(locale.watch(), "Watch");
        assert_ne!(Page::Nearby, Page::ScreenShare);
        assert_ne!(Page::Watch, Page::Nearby);
    }

    #[test]
    fn nearby_projection_keeps_presence_and_healthy_outbound_sessions_separate() {
        let mut snapshot = RuntimeSnapshot {
            discovery: DiscoveryState::Ready,
            ..Default::default()
        };
        let present = peer("present");
        let mut connected = peer("connected");
        connected.present = false;
        connected.transport.direction = Some(TransportDirectionView::Outbound);
        connected.transport.phase = TransportPhaseView::Connected;
        let mut historical = peer("historical");
        historical.present = false;
        let mut inbound = peer("inbound");
        inbound.present = false;
        inbound.transport.direction = Some(TransportDirectionView::Inbound);
        inbound.transport.phase = TransportPhaseView::Connected;
        for peer in [present, connected, historical, inbound] {
            snapshot.peers.insert(peer.id.clone(), peer);
        }

        assert_eq!(snapshot.present_peer_count(), 1);
        let projected = visible_peers(&snapshot);
        assert_eq!(projected.len(), 2);
        assert_eq!(discovery_summary(Locale::English, &snapshot), "2 nearby");
        assert!(projected.iter().any(|peer| peer.id == "present"));
        let connected = projected
            .iter()
            .find(|peer| peer.id == "connected")
            .expect("healthy outbound session remains visible");
        assert_eq!(peer_status(Locale::English, connected), "Connected");
    }

    #[test]
    fn detailed_diagnostics_storage_is_opt_in() {
        assert!(!parse_stored_bool(None));
        assert!(!parse_stored_bool(Some("false".to_owned())));
        assert!(!parse_stored_bool(Some("unexpected".to_owned())));
        assert!(parse_stored_bool(Some("true".to_owned())));
        assert_eq!(parse_stored_locale(None), Locale::Chinese);
        assert_eq!(parse_stored_locale(Some("zh".to_owned())), Locale::Chinese);
        assert_eq!(parse_stored_locale(Some("en".to_owned())), Locale::English);
    }

    #[test]
    fn inactive_watch_states_do_not_project_a_player_or_live_toolbar() {
        assert_eq!(watch_projection(ViewPhase::Idle), WatchProjection::Empty);
        assert_eq!(watch_projection(ViewPhase::Failed), WatchProjection::Failed);
        for phase in [
            ViewPhase::Preparing,
            ViewPhase::Viewing,
            ViewPhase::Stopping,
        ] {
            assert_eq!(watch_projection(phase), WatchProjection::Player);
        }
    }

    #[test]
    fn nearby_turn_off_confirmation_tracks_active_media() {
        let mut snapshot = RuntimeSnapshot::default();
        assert!(!has_active_media(&snapshot));

        snapshot.media.phase = MediaPhase::Sharing;
        assert!(has_active_media(&snapshot));

        snapshot.media.phase = MediaPhase::Idle;
        snapshot.view.phase = ViewPhase::Viewing;
        assert!(has_active_media(&snapshot));
    }

    #[test]
    fn nearby_identity_copy_shows_peer_ids_without_transport_internals() {
        let mut visible = peer("0123-abcd");
        visible.candidates.push("192.0.2.1:4443".to_owned());
        visible.transport.phase = TransportPhaseView::Connecting;
        visible.transport.direction = Some(TransportDirectionView::Outbound);
        let display_ids = moqcast_ui::v2::NearbyDisplayIds::resolve(
            Some("00112233447c2a91"),
            ["abcdef01237c2a92", "0123-abcd"],
        );
        assert_eq!(
            peer_display_name(Locale::Chinese, "abcdef01237c2a92", &display_ids),
            "附近设备 · 7C2A92"
        );
        assert_eq!(
            peer_display_name(Locale::English, "abcdef01237c2a92", &display_ids),
            "Nearby device · 7C2A92"
        );
        assert_eq!(
            peer_display_name(Locale::English, "0123-abcd", &display_ids),
            "Nearby device · 0123-abcd"
        );
        assert_eq!(peer_status(Locale::English, &visible), "Connecting");
        assert_eq!(local_device_id_label(Locale::English), "This device ID");
        assert_eq!(remote_device_id_label(Locale::English), "Device ID");
        let local = local_device_description(
            Locale::English,
            "Workstation",
            "Nearby is on",
            Some("local-peer"),
        );
        let remote = peer_list_subtitle(Locale::English, &visible);
        assert!(local.contains("Current run: local-peer"));
        assert!(remote.contains("Device ID: 0123-abcd"));
        assert!(!remote.contains("192.0.2.1"));

        visible.screen = ScreenAvailability::Available;
        assert_eq!(peer_status(Locale::Chinese, &visible), "可观看");
    }

    #[test]
    fn capture_source_subtitles_distinguish_displays_and_windows() {
        let display = CaptureSourceChoice {
            kind: CaptureSourceKind::Display,
            id: "display:0".to_owned(),
            name: "Display 1".to_owned(),
            application: None,
            width: 1920,
            height: 1080,
        };
        let window = CaptureSourceChoice {
            kind: CaptureSourceKind::Window,
            id: "window:7".to_owned(),
            name: "Document".to_owned(),
            application: Some("Editor".to_owned()),
            width: 1280,
            height: 720,
        };

        assert_eq!(
            capture_source_subtitle(Locale::English, &display),
            "Display · 1920 × 1080"
        );
        assert_eq!(
            capture_source_subtitle(Locale::Chinese, &window),
            "窗口 · Editor · 1280 × 720"
        );
    }

    #[test]
    fn stale_view_decoder_and_sequence_cannot_replace_the_current_texture() {
        let current = PlaybackFrameIdentity {
            view_generation: 4,
            decoder_generation: 2,
            sequence: 10,
        };
        assert!(!should_commit_playback_frame(
            4,
            Some(current),
            PlaybackFrameIdentity {
                view_generation: 3,
                decoder_generation: 99,
                sequence: 99,
            },
        ));
        assert!(!should_commit_playback_frame(
            4,
            Some(current),
            PlaybackFrameIdentity {
                decoder_generation: 1,
                sequence: 99,
                ..current
            },
        ));
        assert!(!should_commit_playback_frame(
            4,
            Some(current),
            PlaybackFrameIdentity {
                sequence: 9,
                ..current
            },
        ));
        assert!(should_commit_playback_frame(
            4,
            Some(current),
            PlaybackFrameIdentity {
                sequence: 11,
                ..current
            },
        ));
        assert!(should_commit_playback_frame(
            4,
            Some(current),
            PlaybackFrameIdentity {
                decoder_generation: 3,
                sequence: 1,
                ..current
            },
        ));
    }

    fn peer(id: &str) -> PeerView {
        PeerView {
            capabilities: None,
            bandwidth: Default::default(),
            id: id.to_owned(),
            candidates: Vec::new(),
            should_dial: true,
            authenticated_discovery: false,
            tls_pinned: true,
            present: true,
            transport: Default::default(),
            screen: ScreenAvailability::Unavailable,
        }
    }
}
