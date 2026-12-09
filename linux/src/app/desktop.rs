//! Visual shell; platform runtime remains the owner of all media and network work.
use super::*;
use egui::{Align, Layout, RichText, UiBuilder, vec2};
use moqcast_ui::v2::{self, Action, ActionTone, Metrics, Palette, StatusTone};

impl MoqCastApp {
    pub(super) fn nearby_pending(&self) -> bool {
        self.nearby_turn_off_pending
    }
    pub(super) fn nearby_session(s: &AppSnapshot, _peer: Option<&str>) -> (Option<String>, u64) {
        (s.local_peer_id.clone(), s.view_generation)
    }
    pub(super) fn can_watch_target(&self, s: &AppSnapshot, peer: &str, path: &str) -> bool {
        s.remote_screens
            .get(path)
            .is_some_and(|screen| screen.peer_id == peer)
            && s.can_watch(path)
    }
    pub(super) fn intent_source(&self, s: &AppSnapshot) -> Option<(IntentSource, bool)> {
        Some((
            s.sources.selected(self.selected_source.as_ref())?,
            self.system_audio,
        ))
    }
    pub(super) fn request_media(&mut self, intent: MediaIntent, state: &AppSnapshot) {
        if let Some(intent) = self.offer_media(intent) {
            self.dispatch_media(intent, state);
        }
    }
    pub(super) fn dispatch_media(&mut self, intent: MediaIntent, state: &AppSnapshot) {
        match intent {
            MediaIntent::Share {
                destination,
                source,
                audio: system_audio,
                format,
            } => {
                match destination {
                    Destination::Nearby(..) => self.send(UserCommand::StartScreenShare {
                        source,
                        system_audio,
                        format,
                    }),
                    Destination::Relay(connection, prefix, request) => {
                        self.send(UserCommand::StartRelayShare {
                            connection,
                            prefix,
                            source,
                            system_audio,
                            format,
                        });
                        if self.command_error.is_none() {
                            self.relay_ui.publish_pending = Some((connection, request));
                        }
                    }
                };
                if self.command_error.is_none() {
                    self.format.submitted(state.failed_encoder);
                }
            }
            MediaIntent::WatchNearby { path, revision, .. } => {
                self.send(UserCommand::StartWatching { path, revision });
                if self.command_error.is_none() {
                    self.page = Page::Watch;
                }
            }
            MediaIntent::WatchRelay(selection) => {
                let cmd = crate::relay::Command::Watch(selection);
                self.send(UserCommand::Relay(cmd.clone()));
                if self.command_error.is_none() {
                    self.relay_ui.queued(&cmd, &state.relay);
                }
            }
        }
    }

    pub(super) fn desktop_shell(&mut self, root: &mut egui::Ui, snapshot: &AppSnapshot) {
        // Keep local shutdown intent until the resource owner has finished releasing LAN state.
        if !snapshot.lan_stopping
            && !snapshot.discovery.is_active()
            && snapshot.local_peer_id.is_none()
        {
            self.nearby_turn_off_pending = false;
        }
        let p = Palette::for_ui(root);
        let metrics = Metrics::for_width(root.ctx().content_rect().width());
        egui::Panel::top("v2-header")
            .exact_size(if self.page == Page::Watch {
                48.0
            } else {
                metrics.header
            })
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
            )
            .show(root, |ui| {
                if matches!(self.page, Page::Nearby | Page::Relay) {
                    let tabs = [(Page::Nearby, self.locale.nearby()), (Page::Relay, "Relay")];
                    if v2::home_header(ui, &mut self.page, &tabs, self.locale.settings()) {
                        self.settings_open = !self.settings_open;
                    }
                    return;
                }
                let title = match self.page {
                    Page::Nearby | Page::Relay => None,
                    Page::Watch => Some(
                        match &snapshot.media {
                            MediaState::PreparingView { path }
                            | MediaState::Viewing { path }
                            | MediaState::EndedView { path, .. }
                            | MediaState::FailedView { path }
                            | MediaState::StoppingView { path } => {
                                pages::watch::device_name(snapshot, path, self.locale)
                            }
                            _ => self.text("播放器", "Player"),
                        }
                        .to_owned(),
                    ),
                    _ => Some(self.text("共享设置", "Sharing settings").to_owned()),
                };
                let response = moqcast_ui::v2::header(
                    ui,
                    moqcast_ui::v2::Header {
                        title: title.as_deref(),
                        back: if self.page == Page::RelayShare
                            || self.page == Page::Watch && snapshot.route.is_relay()
                        {
                            "Relay"
                        } else if self.page == Page::Watch
                            && ui.ctx().content_rect().width() < 680.0
                        {
                            self.text("返回", "Back")
                        } else {
                            self.text("附近设备", "Nearby")
                        },
                        settings: self.text("设置", "Settings"),
                    },
                );
                if response.back {
                    self.page = if self.page == Page::RelayShare
                        || self.page == Page::Watch && snapshot.route.is_relay()
                    {
                        Page::Relay
                    } else {
                        Page::Nearby
                    };
                }
                if response.settings {
                    self.settings_open = !self.settings_open;
                }
            });

        let active = snapshot.media != MediaState::Idle;
        if self
            .relay_ui
            .reconcile(&snapshot.relay, &snapshot.route, active)
        {
            self.page = Page::Watch;
        }
        let watching = matches!(
            snapshot.media,
            MediaState::PreparingView { .. }
                | MediaState::Viewing { .. }
                | MediaState::StoppingView { .. }
                | MediaState::FailedView { .. }
                | MediaState::EndedView { .. }
        );
        let (tone, status) = self.media_status(snapshot);
        let share_controls_on_page = !watching
            && matches!(
                (&snapshot.route, self.page),
                (crate::relay::MediaRoute::Publishing { .. }, Page::Relay)
                    | (crate::relay::MediaRoute::Nearby, Page::Nearby)
            );
        if active && matches!(self.page, Page::Nearby | Page::Relay) && !share_controls_on_page {
            egui::Panel::top("active-media")
                .exact_size(48.0)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
                )
                .show(root, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if (Action {
                                label: self.text("停止", "Stop"),
                                size: vec2(72.0, 40.0),
                                enabled: !matches!(
                                    snapshot.media,
                                    MediaState::StoppingView { .. } | MediaState::StoppingPublish
                                ),
                                tone: ActionTone::Danger,
                            })
                            .show(ui)
                            .clicked()
                            {
                                self.send(if snapshot.route.is_relay() {
                                    UserCommand::Relay(crate::relay::Command::Stop(
                                        snapshot.route.clone(),
                                    ))
                                } else if watching {
                                    UserCommand::StopWatching {
                                        generation: snapshot.view_generation,
                                    }
                                } else {
                                    UserCommand::StopScreenShare
                                });
                            }
                            let label = if watching {
                                self.text("返回播放器", "Return to player")
                            } else {
                                self.text("管理共享", "Manage sharing")
                            };
                            let return_in_directory = self.page == Page::Relay
                                && matches!(&snapshot.route, crate::relay::MediaRoute::Watching(selection, _) if snapshot.relay.contains(selection));
                            if !return_in_directory && v2::action(ui, label, vec2(128.0, 40.0), true).clicked() {
                                self.page = if watching {
                                    Page::Watch
                                } else if snapshot.route.is_relay() {
                                    Page::RelayShare
                                } else {
                                    Page::ScreenShare
                                };
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                tone.indicator(ui);
                                ui.strong(if snapshot.route.is_relay() {
                                    "Relay"
                                } else {
                                    self.locale.nearby()
                                });
                                ui.add(egui::Label::new(status).truncate());
                            });
                        })
                    })
                });
        }
        if self.page == Page::Nearby {
            egui::Panel::bottom("v2-nearby-footer")
                .exact_size(metrics.footer)
                .frame(
                    Frame::new()
                        .fill(p.canvas)
                        .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
                )
                .show(root, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let active = snapshot.discovery.is_active();
                            let stops_nearby_media = !snapshot.route.is_relay()
                                && matches!(
                                    snapshot.media,
                                    MediaState::PreparingPublish
                                        | MediaState::Publishing
                                        | MediaState::StoppingPublish
                                        | MediaState::PreparingView { .. }
                                        | MediaState::Viewing { .. }
                                        | MediaState::StoppingView { .. }
                                );
                            if (Action {
                                label: if snapshot.lan_stopping || self.nearby_turn_off_pending {
                                    self.text("正在关闭", "Turning off")
                                } else if active {
                                    self.text("关闭附近设备", "Turn off Nearby")
                                } else {
                                    self.text("开启附近设备", "Turn on Nearby")
                                },
                                size: vec2(148.0, 40.0),
                                enabled: !snapshot.lan_stopping && !self.nearby_turn_off_pending,
                                tone: if active {
                                    if stops_nearby_media {
                                        ActionTone::Danger
                                    } else {
                                        ActionTone::Neutral
                                    }
                                } else {
                                    ActionTone::Accent
                                },
                            })
                            .show(ui)
                            .clicked()
                            {
                                if active
                                    && !snapshot.route.is_relay()
                                    && snapshot.media != MediaState::Idle
                                {
                                    self.confirm_nearby_off = true;
                                } else {
                                    self.send(if active {
                                        UserCommand::StopDiscovery
                                    } else {
                                        if snapshot.discovery == DiscoveryState::Error {
                                            UserCommand::RetryDiscovery
                                        } else {
                                            UserCommand::StartDiscovery
                                        }
                                    });
                                }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let (tone, status) = if self.nearby_turn_off_pending {
                                    (
                                        StatusTone::Busy,
                                        self.text("正在关闭附近设备", "Turning off Nearby"),
                                    )
                                } else {
                                    discovery_status(snapshot, self.locale)
                                };
                                tone.indicator(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status).size(12.0).color(p.muted),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.canvas)
                    .inner_margin(if self.page == Page::Watch {
                        egui::Margin::ZERO
                    } else {
                        egui::Margin::symmetric(metrics.inset, 18)
                    }),
            )
            .show(root, |ui| {
                if self.page == Page::Watch {
                    self.watch(ui, snapshot);
                    return;
                }
                if self.page == Page::Relay {
                    use crate::relay::controls::ActionRequest;
                    match self.relay_ui.page(
                        ui,
                        self.locale == Locale::Chinese,
                        &snapshot.relay,
                        &snapshot.route,
                        crate::relay::controls::LocalDevice {
                            name: &self.local_device_name,
                            active,
                            status: (tone, status),
                        },
                    ) {
                        Some(ActionRequest::Command(crate::relay::Command::Watch(selection))) => {
                            self.request_media(MediaIntent::WatchRelay(selection), snapshot);
                        }
                        Some(ActionRequest::Command(command)) => {
                            self.send(UserCommand::Relay(command.clone()));
                            if self.command_error.is_none() {
                                self.relay_ui.queued(&command, &snapshot.relay);
                            }
                        }
                        Some(ActionRequest::Player) => self.page = Page::Watch,
                        Some(ActionRequest::Share) => {
                            self.page = Page::RelayShare;
                            if !active {
                                self.send(UserCommand::RefreshCaptureSources);
                            }
                        }
                        None => {}
                    }
                    return;
                }
                let width = ui.available_width().min(if self.page == Page::Nearby {
                    1240.0
                } else {
                    792.0
                });
                let area = egui::Rect::from_min_size(
                    egui::pos2(ui.max_rect().center().x - width / 2.0, ui.cursor().top()),
                    vec2(width, ui.available_height()),
                );
                ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
                    if self.page == Page::Nearby {
                        if area.width() < 580.0 || area.height() < 260.0 {
                            egui::ScrollArea::vertical()
                                .id_salt("nearby-small-workspace")
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| self.nearby(ui, snapshot, metrics));
                        } else {
                            self.nearby(ui, snapshot, metrics);
                        }
                    } else {
                        let relay = self.page == Page::RelayShare;
                        let enabled = if relay {
                            self.relay_ui.publish_pending.is_none()
                                && snapshot.relay.lifecycle.phase()
                                    == crate::relay::Phase::Connected
                        } else {
                            !self.nearby_turn_off_pending && !(active && snapshot.route.is_relay())
                        };
                        let relay_draft = relay && snapshot.media == MediaState::Idle;
                        let prefix = (relay && !relay_draft).then(|| {
                            self.relay_ui
                                .prefix_input(ui, self.locale == Locale::Chinese, !active)
                        });
                        if relay
                            && snapshot.media == MediaState::Publishing
                            && matches!(snapshot.route, crate::relay::MediaRoute::Publishing { .. })
                        {
                            ui.label(self.text(
                                "本机正在共享 · Relay 可见性未确认",
                                "Sharing locally · Relay visibility unconfirmed",
                            ));
                        }
                        let locale = self.locale;
                        let command = ui
                            .add_enabled_ui(enabled, |ui| {
                                if relay_draft {
                                    let mut prefix_ui = |ui: &mut egui::Ui, editable: bool| {
                                        self.relay_ui.prefix_input(
                                            ui,
                                            locale == Locale::Chinese,
                                            editable,
                                        )
                                    };
                                    pages::screen_share::show_with_prefix_ui(
                                        ui,
                                        locale,
                                        snapshot,
                                        &mut self.system_audio,
                                        self.developer_mode,
                                        &mut self.format,
                                        &mut self.selected_source,
                                        Some(&mut prefix_ui),
                                    )
                                } else {
                                    pages::screen_share::show(
                                        ui,
                                        locale,
                                        snapshot,
                                        &mut self.system_audio,
                                        self.developer_mode,
                                        &mut self.format,
                                        &mut self.selected_source,
                                        prefix,
                                    )
                                }
                            })
                            .inner;
                        if enabled && let Some(command) = command {
                            match command {
                                UserCommand::StartRelayShare { .. }
                                | UserCommand::StartScreenShare { .. } => {
                                    if let Some(intent) = self.share_intent(snapshot) {
                                        self.request_media(intent, snapshot);
                                    }
                                }
                                command => self.send(command),
                            }
                        }
                    }
                });
            });
        if self.command_error.is_some() && self.page != Page::Nearby {
            egui::Area::new(egui::Id::new("command-error"))
                .anchor(egui::Align2::CENTER_TOP, vec2(0.0, metrics.header + 4.0))
                .show(root.ctx(), |ui| {
                    p.card().show(ui, |ui| {
                        v2::notice(ui, StatusTone::Error, self.locale.operation_failed());
                    });
                });
        }
        if self.settings_open {
            let result = v2::settings_dialog(root.ctx(), |ui| {
                if self.format.detail_open() {
                    return self.format.detail(
                        ui,
                        self.locale == Locale::Chinese,
                        self.developer_mode,
                    );
                }

                let close = v2::dialog_header(
                    ui,
                    self.locale.settings(),
                    self.text("关闭设置", "Close settings"),
                )
                .clicked();
                if let Some(locale) = pages::settings::show(
                    ui,
                    self.locale,
                    &mut self.theme_preference,
                    &mut self.developer_mode,
                    &mut self.diagnostics,
                    &mut self.format,
                ) {
                    self.locale = locale;
                }
                (close || self.diagnostics.visible())
                    .then_some(moqcast_ui::v2::codecs::CodecAction::CloseDialog)
            });
            moqcast_ui::v2::codecs::apply_modal_navigation(
                root.ctx(),
                result.should_close(),
                result.inner,
                &mut self.settings_open,
                &mut self.format.page,
            );
        }
        if let Some(id) = self.selected_peer.clone() {
            let result = egui::Modal::new(egui::Id::new("v2-peer-details"))
                .frame(p.dialog())
                .show(root.ctx(), |ui| {
                    ui.set_width((root.ctx().content_rect().width() - 96.0).clamp(240.0, 412.0));
                    let close = v2::dialog_header(
                        ui,
                        self.locale.device_details(),
                        self.text("关闭设备详情", "Close device details"),
                    )
                    .clicked();
                    egui::ScrollArea::vertical()
                        .max_height((root.ctx().content_rect().height() - 220.0).max(80.0))
                        .show(ui, |ui| {
                            if let Some(peer) = snapshot.peers.get(&id) {
                                let display_ids = nearby_display_ids(snapshot);
                                let title = if peer.name.trim().is_empty() || peer.name == id {
                                    display_ids
                                        .fallback_peer_name(&id, self.locale == Locale::Chinese)
                                } else {
                                    peer.name.clone()
                                };
                                ui.label(&title);
                                ui.label(RichText::new(&id).small().color(p.muted));
                                let (_, status) =
                                    pages::nearby::peer_status(snapshot, &id, peer, self.locale);
                                ui.label(status);
                                let estimate = peer.bandwidth.sample();
                                v2::connection_estimates(
                                    ui,
                                    estimate.send_bps,
                                    estimate.recv_bps,
                                    match self.locale {
                                        Locale::Chinese => moqcast_ui::PlayerInfoLocale::Chinese,
                                        Locale::English => moqcast_ui::PlayerInfoLocale::English,
                                    },
                                );
                                ui.label(match peer.discovery {
                                    PeerDiscoveryState::Found => self.locale.discovery_found(),
                                    PeerDiscoveryState::Lost => self.locale.discovery_lost(),
                                });
                            } else {
                                ui.label(self.text("设备已离开", "Device unavailable"));
                            }
                        });
                    close
                });
            if result.should_close() || result.inner {
                self.selected_peer = None;
            }
        }
        if self.confirm_nearby_off {
            let result = egui::Modal::new(egui::Id::new("v2-nearby-off"))
                .frame(p.dialog())
                .show(root.ctx(), |ui| {
                    ui.set_width((root.ctx().content_rect().width() - 96.0).clamp(240.0, 412.0));
                    let close = v2::dialog_header(
                        ui,
                        self.text("关闭附近设备？", "Turn off Nearby?"),
                        self.text("取消", "Cancel"),
                    )
                    .clicked();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(self.text(
                                "关闭会停止当前观看或共享，并断开附近连接。",
                                "Turning off Nearby stops the current watch or share and closes nearby connections.",
                            ))
                            .size(14.0)
                            .color(p.muted),
                        )
                        .wrap(),
                    );
                    let actions = v2::confirm_dialog_actions(
                        ui,
                        self.text("取消", "Cancel"),
                        self.text("关闭附近设备", "Turn off Nearby"),
                        156.0,
                    );
                    (close || actions.cancelled, actions.confirmed)
                });
            if result.inner.1 {
                self.send(UserCommand::StopDiscovery);
            }
            if result.should_close() || result.inner.0 || result.inner.1 {
                self.confirm_nearby_off = false;
            }
        }
    }

    fn media_status(&self, snapshot: &AppSnapshot) -> (StatusTone, &'static str) {
        match snapshot.media {
            MediaState::Publishing => (StatusTone::Active, self.locale.sharing_screen()),
            MediaState::PreparingPublish => (StatusTone::Busy, self.locale.preparing_share()),
            MediaState::StoppingPublish => (StatusTone::Busy, self.locale.stopping_share()),
            MediaState::Viewing { .. } => (StatusTone::Active, self.locale.viewing_screen()),
            MediaState::PreparingView { .. } => (StatusTone::Busy, self.locale.preparing_view()),
            MediaState::StoppingView { .. } => (StatusTone::Busy, self.locale.stopping_view()),
            MediaState::EndedView {
                reason: RemoteViewEnd::CatalogEof,
                ..
            } => (
                StatusTone::Neutral,
                self.text("共享已结束", "Sharing ended"),
            ),
            MediaState::EndedView { .. } => (
                StatusTone::Neutral,
                self.text("共享已不可用", "Sharing is no longer available"),
            ),
            MediaState::FailedView { .. } => {
                (StatusTone::Error, self.text("播放失败", "Playback failed"))
            }
            MediaState::Idle => (StatusTone::Neutral, self.locale.media_idle()),
        }
    }

    fn nearby(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot, metrics: Metrics) {
        let (tone, status) = self.media_status(snapshot);
        let lan_share = !snapshot.route.is_relay()
            && matches!(
                snapshot.media,
                MediaState::PreparingPublish | MediaState::Publishing | MediaState::StoppingPublish
            );
        let display_ids = nearby_display_ids(snapshot);
        let local_code = snapshot
            .local_peer_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(|id| display_ids.code(id))
            .unwrap_or_default();
        let local_full = snapshot.local_peer_id.as_deref().unwrap_or("");
        let card = v2::ContextCard {
            heading: "",
            name: &self.local_device_name,
            identity: &local_code,
            status,
            tone,
            action: if lan_share {
                self.text("管理共享", "Manage sharing")
            } else {
                self.text("开始共享…", "Start sharing…")
            },
        };
        let available = snapshot.media == MediaState::Idle
            && self.relay_ui.publish_pending.is_none()
            && self.relay_ui.watch_pending.is_none();
        if v2::context_card_with_hover(ui, card, local_full, metrics, lan_share || available)
            .clicked()
        {
            self.page = Page::ScreenShare;
        }
        ui.add_space(metrics.gap);
        if self.command_error.is_some() || snapshot.last_error.is_some() {
            v2::notice(ui, StatusTone::Error, self.locale.operation_failed());
        }
        if let Some(action) = pages::nearby::show(
            ui,
            self.locale,
            snapshot,
            &display_ids,
            metrics.compact,
            self.nearby_turn_off_pending,
        ) {
            match action {
                pages::nearby::NearbyAction::Details(id) => self.selected_peer = Some(id),
                pages::nearby::NearbyAction::Watch(peer) => {
                    let path = crate::screen_path::for_peer(&peer);
                    if let Some(intent) = self.nearby_watch_intent(snapshot, peer, path) {
                        self.request_media(intent, snapshot);
                    }
                }
            }
        }
    }
}

fn nearby_display_ids(snapshot: &AppSnapshot) -> v2::NearbyDisplayIds {
    v2::NearbyDisplayIds::resolve(
        snapshot.local_peer_id.as_deref(),
        snapshot
            .peers
            .iter()
            .filter(|(_, peer)| peer.facts().visible())
            .map(|(id, _)| id.as_str()),
    )
}
fn discovery_status(snapshot: &AppSnapshot, locale: Locale) -> (StatusTone, &'static str) {
    if snapshot.lan_stopping {
        return (
            StatusTone::Busy,
            locale.text("正在关闭附近设备", "Turning off Nearby"),
        );
    }
    match snapshot.discovery {
        DiscoveryState::Idle => (
            StatusTone::Neutral,
            locale.text("附近设备已关闭", "Nearby is off"),
        ),
        DiscoveryState::Error => (StatusTone::Error, locale.discovery_error()),
        DiscoveryState::Scanning | DiscoveryState::Ready | DiscoveryState::Empty => (
            StatusTone::Success,
            locale.text(
                "附近设备已开启，正在自动查找",
                "Nearby is on. Discovering devices",
            ),
        ),
    }
}
