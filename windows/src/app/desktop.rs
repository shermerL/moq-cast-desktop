//! Shared visual components with Windows-owned runtime commands and source validation.
use super::*;
use egui::{RichText, UiBuilder, vec2};
use moqcast_ui::v2::{self, Action, ActionTone, Metrics, Palette, StatusTone};
#[cfg(target_os = "windows")]
impl RuntimeSnapshot {
    fn invite_id(&self, pending: bool) -> Option<&str> {
        self.local_id.as_deref().filter(|id| {
            !id.is_empty()
                && !pending
                && self.access().ready
                && matches!(
                    self.discovery,
                    DiscoveryState::Ready | DiscoveryState::Empty
                )
        })
    }
}

impl MoqCastApp {
    pub(super) fn nearby_pending(&self) -> bool {
        self.nearby_turn_off_pending
    }
    pub(super) fn can_watch_target(&self, s: &RuntimeSnapshot, peer: &str, path: &str) -> bool {
        s.peers.contains_key(peer) && s.can_watch(path)
    }
    pub(super) fn intent_source(&self, s: &RuntimeSnapshot) -> Option<(IntentSource, bool)> {
        if !selected_source_ready(s, self.capture_kind) {
            return None;
        }
        let audio = if self.page == Page::RelayShare {
            self.relay_audio_opt_in
                == Some((s.relay.lifecycle.generation(), s.relay.publish_request))
        } else {
            self.nearby_system_audio
        };
        Some((s.media.capture_sources.selected.clone()?, audio))
    }
    pub(super) fn request_media(&mut self, intent: MediaIntent) {
        if !self.intent_valid(&intent, &self.snapshot) {
            return;
        }
        match intent {
            MediaIntent::Share {
                destination,
                audio: system_audio,
                video,
                ..
            } => {
                let sent = match destination {
                    Destination::Nearby => self.send(RuntimeCommand::ShareScreen {
                        system_audio,
                        video,
                    }),
                    Destination::Relay(connection, prefix, request) => {
                        let sent = self.send(RuntimeCommand::StartRelayShare {
                            connection,
                            prefix,
                            system_audio,
                            video,
                        });
                        if sent {
                            self.relay_ui.publish_pending = Some((connection, request));
                        }
                        sent
                    }
                };
                if sent {
                    self.format.submitted(self.snapshot.media.failed_encoder);
                }
            }
            MediaIntent::WatchNearby { path, revision, .. } => {
                if self.send(RuntimeCommand::WatchScreen { path, revision }) {
                    self.page = Page::Watch;
                }
            }
            MediaIntent::WatchRelay(selection) => {
                let cmd = crate::relay::Command::Watch(selection);
                if self.send(RuntimeCommand::Relay(cmd.clone())) {
                    self.relay_ui.queued(&cmd, &self.snapshot.relay);
                }
            }
        }
    }

    fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        match self.locale {
            Locale::Chinese => zh,
            Locale::English => en,
        }
    }
    pub(super) fn desktop_shell(&mut self, root: &mut egui::Ui) {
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
                    let options = [
                        (Page::Nearby, self.text("附近设备", "Nearby")),
                        (Page::Relay, "Relay"),
                    ];
                    if v2::home_header(ui, &mut self.page, &options, self.locale.settings()) {
                        self.settings_open = !self.settings_open;
                    }
                    return;
                }
                let source = self.watch_source();
                let title = match self.page {
                    Page::Nearby | Page::Relay => None,
                    Page::ScreenShare | Page::RelayShare => {
                        Some(if self.page == Page::RelayShare {
                            self.text("Relay 共享", "Relay sharing")
                        } else {
                            self.text("附近共享", "Nearby sharing")
                        })
                    }
                    Page::Watch => Some(source.as_deref().unwrap_or(self.text("播放器", "Player"))),
                };
                let response = v2::header(
                    ui,
                    v2::Header {
                        title,
                        back: if self.page == Page::RelayShare
                            || self.page == Page::Watch && self.snapshot.route.is_relay()
                        {
                            "Relay"
                        } else if self.page == Page::Watch
                            && ui.ctx().content_rect().width() < 680.0
                        {
                            self.text("返回", "Back")
                        } else {
                            self.text("附近设备", "Nearby")
                        },
                        settings: self.locale.settings(),
                    },
                );
                if response.back {
                    self.page = if self.page == Page::RelayShare
                        || self.page == Page::Watch && self.snapshot.route.is_relay()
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
        let active = !self.snapshot.access().media_idle;
        if self
            .relay_ui
            .reconcile(&self.snapshot.relay, &self.snapshot.route, active)
        {
            self.page = Page::Watch;
        }
        let watching = self.snapshot.view.path.is_some();
        let publishing = matches!(
            self.snapshot.media.phase,
            MediaPhase::Preparing | MediaPhase::Sharing | MediaPhase::Stopping
        );
        let relay = self.snapshot.route.is_relay();
        if matches!(self.page, Page::Nearby | Page::Relay)
            && (watching || publishing && (self.page == Page::Relay) != relay)
        {
            egui::Panel::top("active-media-banner")
                .exact_size(48.0)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
                )
                .show(root, |ui| {
                    let route = if relay {
                        "Relay"
                    } else {
                        self.text("附近设备", "Nearby")
                    };
                    let (tone, activity) = local_media_status(self.locale, &self.snapshot);
                    let name = if watching {
                        self.watch_source()
                            .or_else(|| self.snapshot.view.path.clone())
                    } else {
                        self.snapshot.media.path.clone()
                    };
                    ui.horizontal_centered(|ui| {
                        tone.indicator(ui);
                        egui::Frame::new()
                            .fill(p.soft)
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(6, 3))
                            .show(ui, |ui| ui.label(RichText::new(route).color(p.accent)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if (Action {
                                label: self.text("停止", "Stop"),
                                size: vec2(72.0, 34.0),
                                enabled: !matches!(self.snapshot.media.phase, MediaPhase::Stopping)
                                    && self.snapshot.view.phase != ViewPhase::Stopping,
                                tone: ActionTone::Danger,
                            })
                            .show(ui)
                            .clicked()
                            {
                                self.send(if relay {
                                    RuntimeCommand::Relay(crate::relay::Command::Stop(
                                        self.snapshot.route.clone(),
                                    ))
                                } else if watching {
                                    RuntimeCommand::StopWatching(self.snapshot.view.generation)
                                } else {
                                    RuntimeCommand::StopSharing(self.snapshot.media.generation)
                                });
                            }
                            let return_in_directory = self.page == Page::Relay
                                && matches!(&self.snapshot.route, crate::relay::MediaRoute::Watching(selection, _) if self.snapshot.relay.contains(selection));
                            if !return_in_directory && (Action {
                                label: if watching {
                                    self.text("返回播放器", "Return to player")
                                } else {
                                    self.text("管理共享", "Manage sharing")
                                },
                                size: vec2(108.0, 34.0),
                                enabled: true,
                                tone: ActionTone::Neutral,
                            })
                            .show(ui)
                            .clicked()
                            {
                                self.page = if watching {
                                    Page::Watch
                                } else if relay {
                                    Page::RelayShare
                                } else {
                                    Page::ScreenShare
                                };
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let message = name.map_or_else(
                                    || activity.to_owned(),
                                    |name| format!("{activity} · {name}"),
                                );
                                ui.add(egui::Label::new(&message).truncate())
                                    .on_hover_text(message);
                            });
                        });
                    });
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
                            let pending = self.nearby_turn_off_pending
                                || matches!(
                                    self.snapshot.discovery,
                                    DiscoveryState::Starting | DiscoveryState::Stopping
                                );
                            let active = self.snapshot.discovery.is_active();
                            let stops_nearby_media =
                                !self.snapshot.route.is_relay() && has_active_media(&self.snapshot);
                            if (Action {
                                label: if pending {
                                    self.text("处理中", "Pending")
                                } else if active {
                                    self.text("关闭附近设备", "Turn off Nearby")
                                } else {
                                    self.text("开启附近设备", "Turn on Nearby")
                                },
                                size: vec2(148.0, 40.0),
                                enabled: !pending,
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
                                if active {
                                    if !self.snapshot.route.is_relay()
                                        && has_active_media(&self.snapshot)
                                    {
                                        self.confirm_turn_off_nearby = true;
                                    } else {
                                        self.request_turn_off_nearby();
                                    }
                                } else {
                                    self.send(RuntimeCommand::StartScan);
                                }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let tone = match self.snapshot.discovery {
                                    DiscoveryState::Starting | DiscoveryState::Stopping => {
                                        StatusTone::Busy
                                    }
                                    DiscoveryState::Ready | DiscoveryState::Empty => {
                                        StatusTone::Success
                                    }
                                    DiscoveryState::Failed => StatusTone::Error,
                                    DiscoveryState::Stopped => StatusTone::Neutral,
                                };
                                tone.indicator(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(discovery_summary(
                                            self.locale,
                                            &self.snapshot,
                                        ))
                                        .size(12.0)
                                        .color(p.muted),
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
                    self.watch(ui);
                    return;
                }
                if self.page == Page::Relay {
                    use crate::relay::controls::ActionRequest;
                    match self.relay_ui.page(
                        ui,
                        self.locale == Locale::Chinese,
                        &self.snapshot.relay,
                        &self.snapshot.route,
                        crate::relay::controls::LocalDevice {
                            name: &self.snapshot.local_device_name,
                            active,
                            status: local_media_status(self.locale, &self.snapshot),
                        },
                    ) {
                        Some(ActionRequest::Command(crate::relay::Command::Watch(selection))) => {
                            self.request_media(MediaIntent::WatchRelay(selection));
                        }
                        Some(ActionRequest::Command(command)) => {
                            self.send(RuntimeCommand::Relay(command.clone()));
                            if self.command_error.is_none() {
                                self.relay_ui.queued(&command, &self.snapshot.relay);
                            }
                        }
                        Some(ActionRequest::Player) => self.page = Page::Watch,
                        Some(ActionRequest::Share) => {
                            if !active {
                                self.relay_audio_opt_in = None;
                                self.send(RuntimeCommand::RefreshCaptureSources);
                            }
                            self.page = Page::RelayShare;
                        }
                        None => {}
                    }
                    return;
                }
                let width = ui.available_width().min(if self.page == Page::Nearby {
                    1040.0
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
                                .show(ui, |ui| self.nearby(ui, metrics));
                        } else {
                            self.nearby(ui, metrics);
                        }
                    } else {
                        self.screen_share(ui);
                    }
                });
            });
        if self.command_error.is_some() && self.page != Page::Nearby {
            egui::Area::new(egui::Id::new("command-error"))
                .anchor(egui::Align2::CENTER_TOP, vec2(0.0, metrics.header + 4.0))
                .show(root.ctx(), |ui| {
                    p.card().show(ui, |ui| {
                        v2::notice(
                            ui,
                            StatusTone::Error,
                            self.text(
                                "操作未发送，请重试。",
                                "The action could not be sent. Retry.",
                            ),
                        )
                    });
                });
        }
        #[cfg(target_os = "windows")]
        self.invite.show(
            root.ctx(),
            self.snapshot.invite_id(self.nearby_pending()).filter(|_| {
                self.page == Page::Nearby
                    && !self.settings_open
                    && self.selected_peer.is_none()
                    && !self.confirm_turn_off_nearby
            }),
            self.locale == Locale::Chinese,
        );
        self.modals(root.ctx(), p);
    }
    fn nearby(&mut self, ui: &mut egui::Ui, metrics: Metrics) {
        let lan_sharing = !self.snapshot.route.is_relay()
            && matches!(
                self.snapshot.media.phase,
                MediaPhase::Preparing | MediaPhase::Sharing | MediaPhase::Stopping
            );
        let peers = visible_peers(&self.snapshot);
        let display_ids = v2::NearbyDisplayIds::resolve(
            self.snapshot.local_id.as_deref(),
            peers.iter().map(|peer| peer.id.as_str()),
        );
        let local_code = self
            .snapshot
            .local_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(|id| display_ids.code(id))
            .unwrap_or_default();
        let local_full = self.snapshot.local_id.as_deref().unwrap_or("");
        let (tone, status) = local_media_status(self.locale, &self.snapshot);
        if v2::context_card_with_hover(
            ui,
            v2::ContextCard {
                heading: "",
                name: &self.snapshot.local_device_name,
                identity: &local_code,
                tone,
                status,
                action: if lan_sharing {
                    self.text("管理共享", "Manage sharing")
                } else {
                    self.text("开始共享…", "Start sharing…")
                },
            },
            local_full,
            metrics,
            lan_sharing
                || (self.snapshot.access().media_idle
                    && self.relay_ui.publish_pending.is_none()
                    && self.relay_ui.watch_pending.is_none()),
        )
        .clicked()
        {
            self.page = Page::ScreenShare;
        }
        ui.add_space(metrics.gap);
        if self.command_error.is_some() || self.snapshot.last_error.is_some() {
            v2::notice(
                ui,
                StatusTone::Error,
                self.text("操作失败，请重试。", "The operation failed. Retry."),
            );
        }
        let off = self.snapshot.discovery == DiscoveryState::Stopped;
        let palette = Palette::for_ui(ui);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(self.locale.nearby())
                    .size(16.0)
                    .variation(b"wght", 600.0),
            );
            ui.label(
                RichText::new(peers.len().to_string())
                    .size(12.0)
                    .color(palette.muted),
            );
            #[cfg(target_os = "windows")]
            if let Some(id) = self.snapshot.invite_id(self.nearby_pending())
                && moqcast_ui::v2::qr_button(ui, self.locale == Locale::Chinese)
            {
                self.invite.open(ui.ctx(), id);
            }
        });
        ui.add_space(12.0);
        palette
            .card()
            .inner_margin(v2::NearbyList::margin(metrics.compact))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if off || peers.is_empty() {
                    ui.add_space(16.0);
                    ui.vertical_centered(|ui| {
                        let (icon, _) =
                            ui.allocate_exact_size(vec2(42.0, 34.0), egui::Sense::hover());
                        v2::monitor(ui, icon, palette.muted);
                        ui.label(if off {
                            self.text("发现同一网络的设备", "Discover devices on the same network")
                        } else {
                            self.text("暂无附近设备", "No nearby devices")
                        });
                    });
                    ui.add_space(16.0);
                    return;
                }
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt("v2-nearby-peers")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut rows = v2::NearbyList::default();
                        for peer in &peers {
                            let current = owns_playback(&self.snapshot, peer);
                            let (tone, status) = row_status(self.locale, &self.snapshot, peer);
                            let code = display_ids.code(&peer.id);
                            let name = peer_display_name(self.locale, &peer.id, &display_ids);
                            let subtitle =
                                format!("{}: {code}", remote_device_id_label(self.locale));
                            let response = rows.row(
                                ui,
                                v2::NearbyRow {
                                    id: egui::Id::new(("peer", &peer.id)),
                                    name: &name,
                                    subtitle: &subtitle,
                                    status,
                                    tone,
                                    current: current
                                        && self.snapshot.view.phase == ViewPhase::Viewing,
                                    watch_label: self.locale.watch(),
                                    watch_enabled: !current
                                        && can_watch(
                                            &self.snapshot,
                                            peer,
                                            self.nearby_turn_off_pending,
                                        ),
                                    details_label: self.text("设备详情", "Device details"),
                                    compact: metrics.compact,
                                },
                            );
                            if response.details {
                                self.selected_peer = Some(peer.id.clone());
                            }
                            if response.watch
                                && let Some(intent) = self.nearby_watch_intent(
                                    &self.snapshot,
                                    peer.id.clone(),
                                    crate::screen_path::for_peer(&peer.id),
                                )
                            {
                                self.request_media(intent);
                            }
                        }
                    });
            });
    }
    fn screen_share(&mut self, ui: &mut egui::Ui) {
        let p = Palette::for_ui(ui);
        let relay = self.page == Page::RelayShare;
        let active = !self.snapshot.access().media_idle;
        let draft = (
            self.snapshot.relay.lifecycle.generation(),
            self.snapshot.relay.publish_request,
        );
        if relay
            && self
                .format
                .failure(self.snapshot.media.failed_encoder)
                .is_some()
            && self
                .relay_audio_opt_in
                .is_some_and(|(connection, request)| {
                    connection == draft.0 && request.checked_add(1) == Some(draft.1)
                })
        {
            self.relay_audio_opt_in = Some(draft);
        }
        let mut system_audio = if relay {
            self.relay_audio_opt_in == Some(draft)
        } else {
            self.nearby_system_audio
        };
        let mut retry = false;
        let editing = matches!(
            self.snapshot.media.phase,
            MediaPhase::Idle | MediaPhase::Failed
        );
        let pending = relay && self.relay_ui.publish_pending.is_some();
        let editable = editing && !active && !pending;

        let mut can_start = false;
        let mut relay_disabled_reason: Option<&str> = None;
        let outer = ui.available_rect_before_wrap();
        let action_rect = egui::Rect::from_min_max(
            egui::pos2(outer.left(), (outer.bottom() - 56.0).max(outer.top())),
            outer.right_bottom(),
        );
        let content = egui::Rect::from_min_max(
            outer.min,
            egui::pos2(outer.right(), (action_rect.top() - 12.0).max(outer.top())),
        );
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if !editing {
                egui::ScrollArea::vertical()
                    .id_salt("publication-summary")
                    .show(ui, |ui| self.publication_summary(ui, relay));
                return;
            }
            if relay {
                egui::ScrollArea::vertical()
                    .id_salt("relay-share-form")
                    .max_height(content.height().max(0.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        p.card().inner_margin(16).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let prefix = self.relay_ui.prefix_input(
                                ui,
                                self.locale == Locale::Chinese,
                                editable,
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);
                            self.share_source_contents(
                                ui,
                                editable,
                                (content.height() - 514.0).clamp(48.0, 200.0),
                            );
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);
                            relay_disabled_reason = if self.snapshot.relay.lifecycle.phase()
                                != crate::relay::Phase::Connected
                            {
                                Some(self.text(
                                    "请先连接 Relay 服务器",
                                    "Connect to a Relay server first",
                                ))
                            } else if active {
                                Some(self.text(
                                    "请先停止当前媒体会话",
                                    "Stop the current media session first",
                                ))
                            } else if self.relay_ui.publish_pending.is_some() {
                                Some(
                                    self.text(
                                        "正在开始共享，请稍候",
                                        "Starting sharing; please wait",
                                    ),
                                )
                            } else if prefix.is_none() {
                                Some(self.text(
                                    "请输入有效的发布前缀",
                                    "Enter a valid publication prefix",
                                ))
                            } else if !selected_source_ready(&self.snapshot, self.capture_kind) {
                                Some(self.text("请先选择共享来源", "Select a sharing source first"))
                            } else {
                                None
                            };
                            can_start = editable && relay_disabled_reason.is_none();
                            retry = self.share_options_contents(
                                ui,
                                editable,
                                can_start,
                                &mut system_audio,
                            );
                        });
                    });
                return;
            }
            let remaining = content.bottom() - ui.cursor().top();
            self.share_source_card(ui, editable, (remaining - 370.0).clamp(44.0, 240.0));
            ui.add_space(8.0);
            // Keep the source list and the options as separate wheel targets.
            egui::ScrollArea::vertical()
                .id_salt("sharing-options")
                .max_height((content.bottom() - ui.cursor().top()).max(0.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    can_start = editable
                        && can_share(
                            &self.snapshot,
                            self.capture_kind,
                            self.nearby_turn_off_pending,
                        );
                    retry = self.share_options_card(ui, editable, can_start, &mut system_audio);
                });
        });
        if relay {
            self.relay_audio_opt_in = system_audio.then_some(draft);
        } else {
            self.nearby_system_audio = system_audio;
        }
        ui.scope_builder(UiBuilder::new().max_rect(action_rect), |ui| {
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (label, enabled, tone) = match self.snapshot.media.phase {
                    MediaPhase::Sharing => (
                        self.text("停止共享", "Stop sharing"),
                        true,
                        ActionTone::Danger,
                    ),
                    MediaPhase::Preparing => (
                        self.text("正在准备", "Preparing"),
                        false,
                        ActionTone::Neutral,
                    ),
                    MediaPhase::Stopping => {
                        (self.text("正在停止", "Stopping"), false, ActionTone::Danger)
                    }
                    _ if !relay
                        && matches!(
                            self.snapshot.discovery,
                            DiscoveryState::Stopped | DiscoveryState::Failed
                        ) =>
                    {
                        (
                            self.text("开启附近设备", "Turn on Nearby"),
                            !self.nearby_turn_off_pending,
                            ActionTone::Accent,
                        )
                    }
                    _ => (
                        self.text("开始共享", "Start sharing"),
                        can_start,
                        if relay {
                            ActionTone::Primary
                        } else {
                            ActionTone::Accent
                        },
                    ),
                };
                let can_act = enabled && (!active || self.snapshot.route.is_relay() == relay);
                let mut response = (Action {
                    label,
                    size: vec2(164.0, 40.0),
                    enabled: can_act,
                    tone,
                })
                .show(ui);
                if editing && let Some(reason) = relay_disabled_reason {
                    response = response.on_disabled_hover_text(reason);
                }
                if response.clicked()
                    || (retry && can_act && editable && (relay || self.snapshot.access().ready))
                {
                    if self.snapshot.media.phase == MediaPhase::Sharing {
                        if relay {
                            self.send(RuntimeCommand::Relay(crate::relay::Command::Stop(
                                self.snapshot.route.clone(),
                            )));
                        } else {
                            self.send(RuntimeCommand::StopSharing(self.snapshot.media.generation));
                        }
                    } else if !relay
                        && matches!(
                            self.snapshot.discovery,
                            DiscoveryState::Stopped | DiscoveryState::Failed
                        )
                    {
                        self.send(RuntimeCommand::StartScan);
                    } else if let Some(intent) = self.share_intent(&self.snapshot) {
                        self.request_media(intent);
                    }
                }
            });
        });
    }

    fn share_source_card(&mut self, ui: &mut egui::Ui, editable: bool, list_height: f32) {
        Palette::for_ui(ui).card().inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.share_source_contents(ui, editable, list_height);
        });
    }

    fn share_source_contents(&mut self, ui: &mut egui::Ui, editable: bool, list_height: f32) {
        ui.add_enabled_ui(editable, |ui| {
            let catalog = self.snapshot.media.capture_sources.clone();
            ui.horizontal(|ui| {
                ui.strong(self.text("共享来源", "Share source"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if (Action {
                        label: self.text("刷新来源", "Refresh sources"),
                        size: vec2(112.0, 32.0),
                        enabled: catalog.phase != CaptureSourceCatalogPhase::Loading,
                        tone: ActionTone::Neutral,
                    })
                    .show(ui)
                    .clicked()
                    {
                        self.send(RuntimeCommand::RefreshCaptureSources);
                    }
                });
            });
            let kinds = [
                (CaptureSourceKind::Display, self.text("屏幕", "Screen")),
                (CaptureSourceKind::Window, self.text("窗口", "Window")),
            ];
            v2::segmented(ui, &mut self.capture_kind, &kinds);
            ui.add_space(12.0);
            v2::source_list(ui, list_height, |ui| match catalog.phase {
                CaptureSourceCatalogPhase::Loading => {
                    ui.spinner();
                }
                CaptureSourceCatalogPhase::Empty => {
                    ui.label(self.text("没有可共享的来源", "No capture sources available"));
                }
                CaptureSourceCatalogPhase::Failed => v2::notice(
                    ui,
                    StatusTone::Error,
                    self.text(
                        "来源不可用，请刷新后重试。",
                        "Sources unavailable. Refresh and retry.",
                    ),
                ),
                CaptureSourceCatalogPhase::Ready => {
                    let mut count = 0;
                    let kind = self.capture_kind;
                    for choice in catalog.choices.iter().filter(|choice| choice.kind == kind) {
                        count += 1;
                        let selected = catalog
                            .selected
                            .as_ref()
                            .is_some_and(|s| s.kind == choice.kind && s.id == choice.id);
                        let label = format!(
                            "{} · {}",
                            choice.name,
                            capture_source_subtitle(self.locale, choice)
                        );
                        if v2::source_row(ui, &label, selected, editable).clicked() {
                            self.send(RuntimeCommand::SelectCaptureSource {
                                choice: choice.clone(),
                            });
                        }
                    }
                    if count == 0 {
                        ui.label(self.text(
                            "没有可用来源，请刷新。",
                            "No sources available. Refresh to retry.",
                        ));
                    }
                }
            });
        });
    }

    fn share_options_card(
        &mut self,
        ui: &mut egui::Ui,
        editable: bool,
        can_start: bool,
        system_audio: &mut bool,
    ) -> bool {
        let mut retry = false;
        Palette::for_ui(ui).card().inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            retry = self.share_options_contents(ui, editable, can_start, system_audio);
        });
        retry
    }

    fn share_options_contents(
        &mut self,
        ui: &mut egui::Ui,
        editable: bool,
        can_start: bool,
        system_audio: &mut bool,
    ) -> bool {
        let mut retry = false;
        let p = Palette::for_ui(ui);
        ui.strong(self.text("编码与声音", "Encoding and sound"));
        if editable {
            use media_diagnostics::ShareAudience;
            let chinese = self.locale == Locale::Chinese;
            let compatible = self.snapshot.media.video_encoding == VideoEncodingPolicy::Compatible;
            let audience = if self.page == Page::RelayShare {
                ShareAudience::Relay
            } else {
                #[cfg(target_os = "windows")]
                let hint = if self.snapshot.access().ready && !self.nearby_turn_off_pending {
                    use crate::nearby_media::SendPolicy;
                    let policy = match self.snapshot.media.video_encoding {
                        VideoEncodingPolicy::Compatible => SendPolicy::Compatible,
                        VideoEncodingPolicy::NativeQhdHardware => {
                            let source = self
                                .snapshot
                                .media
                                .capture_sources
                                .selected
                                .as_ref()
                                .filter(|_| can_start)
                                .map(|choice| (choice.width, choice.height));
                            SendPolicy::NativeQhd { source }
                        }
                    };
                    let peers = self.snapshot.peers.values().filter(|peer| peer.present);
                    crate::nearby_media::format_hint(
                        self.format.selected(),
                        policy,
                        peers.map(|peer| peer.capabilities),
                        chinese,
                    )
                } else {
                    None
                };
                #[cfg(not(target_os = "windows"))]
                let hint = None;
                ShareAudience::Nearby(hint)
            };
            retry = self.format.sharing(
                ui,
                chinese,
                self.snapshot.media.failed_encoder,
                compatible,
                can_start,
                audience,
            );
        }
        v2::settings_row(ui, self.text("视频编码", "Video encoding"), |ui| {
            let mut policy = self.snapshot.media.video_encoding;
            ui.add_enabled_ui(editable, |ui| {
                v2::select(
                    ui,
                    egui::ComboBox::from_id_salt("video-policy")
                        .selected_text(video_encoding_label(self.locale, policy)),
                    |ui| {
                        for candidate in [
                            VideoEncodingPolicy::Compatible,
                            VideoEncodingPolicy::NativeQhdHardware,
                        ] {
                            ui.selectable_value(
                                &mut policy,
                                candidate,
                                video_encoding_label(self.locale, candidate),
                            );
                        }
                    },
                );
            });
            if policy != self.snapshot.media.video_encoding {
                self.send(RuntimeCommand::SetVideoEncodingPolicy(policy));
            }
        });
        ui.add_space(6.0);
        let audio_note = self.text(
            "系统声音来自整机默认输出，包含所选窗口以外的声音。",
            "System audio uses the computer’s default output, including sounds from other windows.",
        );
        let label = self.text("共享系统声音", "Share system audio");
        if self.page == Page::RelayShare {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(editable, |ui| v2::switch(ui, system_audio, label));
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new(label).size(14.0));
                        ui.add(
                            egui::Label::new(RichText::new(audio_note).size(12.0).color(p.muted))
                                .wrap(),
                        );
                    });
                });
            });
        } else {
            ui.add_enabled_ui(editable, |ui| {
                v2::switch_with_label(ui, system_audio, label)
            });
            ui.label(audio_note);
        }
        if self.capture_kind == CaptureSourceKind::Window {
            ui.label(
                RichText::new(self.text(
                    "最小化会暂停画面；关闭窗口会结束共享。",
                    "Minimizing pauses video; closing the window ends sharing.",
                ))
                .small()
                .color(p.muted),
            );
        }
        if self.snapshot.view.phase != ViewPhase::Idle {
            v2::notice(
                ui,
                StatusTone::Neutral,
                self.text("停止观看后可开始共享。", "Stop watching before sharing."),
            );
        }
        self.publication_notices(
            ui,
            editable
                && self
                    .format
                    .failure(self.snapshot.media.failed_encoder)
                    .is_some(),
        );
        retry
    }

    fn publication_summary(&self, ui: &mut egui::Ui, relay: bool) {
        let p = Palette::for_ui(ui);
        // Rows contain observations, while the disclosure keeps its full-size interaction target.
        ui.spacing_mut().interact_size.y = 20.0;
        ui.spacing_mut().item_spacing.y = 4.0;
        let media = &self.snapshot.media;
        let (tone, status) = match media.phase {
            MediaPhase::Sharing if relay => (
                StatusTone::Success,
                self.text(
                    "本机正在共享 · Relay 可见性未确认",
                    "Sharing locally · Relay visibility unconfirmed",
                ),
            ),
            MediaPhase::Sharing => (
                StatusTone::Success,
                self.text("本机正在共享", "Sharing locally"),
            ),
            MediaPhase::Stopping => (
                StatusTone::Busy,
                self.text("正在停止共享", "Stopping sharing"),
            ),
            _ => (
                StatusTone::Busy,
                self.text("正在准备共享", "Preparing to share"),
            ),
        };
        v2::notice(ui, tone, status);
        ui.add_space(8.0);
        p.card().inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let source = media.capture_sources.selected.as_ref();
            ui.horizontal(|ui| {
                let prefix = match &self.snapshot.route {
                    crate::relay::MediaRoute::Publishing { path, .. } => {
                        path.rsplit_once('/').map(|(prefix, _)| prefix)
                    }
                    _ => None,
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(prefix) = prefix {
                        let width = ui.available_width() * 0.32;
                        let label = format!("{} · {prefix}", self.text("前缀", "Prefix"));
                        ui.add_sized(
                            vec2(width.min(172.0), 20.0),
                            egui::Label::new(&label).truncate(),
                        )
                        .on_hover_text(label);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(
                            RichText::new(self.text("当前共享来源", "Current source"))
                                .color(p.muted),
                        );
                        if let Some(source) = source {
                            ui.add(
                                egui::Label::new(RichText::new(&source.name).strong()).truncate(),
                            )
                            .on_hover_text(&source.name);
                        }
                    });
                });
            });
            let sound = if media.audio.phase == AudioPhase::Failed {
                self.text("系统声音不可用", "System audio unavailable")
            } else if media.audio.generation == media.generation {
                self.text("系统声音已开启", "System audio on")
            } else {
                self.text("系统声音已关闭", "System audio off")
            };
            let policy = video_encoding_label(self.locale, media.video_encoding);
            let summary = match source {
                Some(source) => format!(
                    "{} · {policy} · {sound}",
                    capture_source_subtitle(self.locale, source)
                ),
                None => format!("{policy} · {sound}"),
            };
            ui.add(egui::Label::new(RichText::new(&summary).color(p.muted)).wrap());
        });
        ui.add_space(8.0);
        if moqcast_diagnostics::media::publication().is_some() {
            p.card().inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                crate::app::media_diagnostics::sharing(
                    ui,
                    self.locale == Locale::Chinese,
                    true,
                    self.developer_mode,
                );
            });
        }
        self.publication_notices(ui, false);
    }

    fn publication_notices(&self, ui: &mut egui::Ui, encoder_notice_shown: bool) {
        if self.snapshot.media.audio.phase == AudioPhase::Failed {
            v2::notice(
                ui,
                StatusTone::Warning,
                self.text(
                    "系统声音不可用，画面共享继续。",
                    "System sound unavailable; video sharing continues.",
                ),
            );
        }
        if let Some(warning) = self.snapshot.media.capture_sources.warning {
            v2::notice(ui, StatusTone::Warning, warning);
        }
        if let Some(error) = self.snapshot.media.capture_sources.last_error.or(self
            .snapshot
            .media
            .last_error
            .filter(|_| !encoder_notice_shown))
        {
            v2::notice(ui, StatusTone::Error, error);
        }
    }
    fn watch(&mut self, ui: &mut egui::Ui) {
        if watch_projection(self.snapshot.view.phase) == WatchProjection::Player {
            self.show_player(ui);
            return;
        }
        let connection_error = (self.snapshot.view.phase == ViewPhase::Idle)
            .then_some(self.snapshot.view.last_error.as_deref())
            .flatten();
        let unsupported = crate::app::media_diagnostics::incompatible_watch(
            self.snapshot.view.last_error.as_deref(),
            self.locale == Locale::Chinese,
            self.snapshot.route.is_relay(),
        );
        if v2::canvas_message(
            ui,
            v2::CanvasMessage {
                title: if let Some((ref title, _)) = unsupported {
                    title
                } else {
                    match self.snapshot.view.phase {
                        ViewPhase::Failed => self.text("播放失败", "Playback failed"),
                        ViewPhase::Ended => self.text("共享已结束", "Sharing ended"),
                        ViewPhase::Unavailable => {
                            self.text("共享已不可用", "Sharing is no longer available")
                        }
                        _ if connection_error.is_some() && self.snapshot.route.is_relay() => {
                            self.text("Relay 连接已断开", "Relay connection lost")
                        }
                        _ if connection_error.is_some() => {
                            self.text("附近设备连接已断开", "Nearby connection lost")
                        }
                        _ => self.text("播放已结束", "Playback ended"),
                    }
                },
                detail: if unsupported.is_some() {
                    ""
                } else if self.snapshot.view.phase == ViewPhase::Failed {
                    crate::app::media_diagnostics::watch_failure_detail(
                        self.snapshot.view.last_error.as_deref(),
                        self.locale == Locale::Chinese,
                        self.developer_mode,
                    )
                } else if connection_error.is_some() {
                    self.text("请返回后重新连接。", "Go back and reconnect.")
                } else {
                    ""
                },
                action: if let Some((_, action)) = unsupported {
                    action
                } else if self.snapshot.view.path.is_some()
                    && self.snapshot.view.phase == ViewPhase::Failed
                {
                    self.text("停止并返回", "Stop and return")
                } else if self.snapshot.route.is_relay() {
                    self.text("返回 Relay", "Back to Relay")
                } else {
                    self.text("返回附近设备", "Back to Nearby")
                },
            },
        )
        .clicked()
        {
            if self.snapshot.view.path.is_some() {
                let command = if self.snapshot.route.is_relay() {
                    RuntimeCommand::Relay(crate::relay::Command::Stop(self.snapshot.route.clone()))
                } else {
                    RuntimeCommand::StopWatching(self.snapshot.view.generation)
                };
                if !self.send(command) {
                    return;
                }
            }
            self.page = if self.snapshot.route.is_relay() {
                Page::Relay
            } else {
                Page::Nearby
            };
        }
    }
    fn modals(&mut self, ctx: &egui::Context, p: Palette) {
        if self.settings_open {
            let response = v2::settings_dialog(ctx, |ui| {
                if self.format.detail_open() {
                    return self.format.detail(ui, self.locale == Locale::Chinese);
                }

                let close = v2::dialog_header(
                    ui,
                    self.locale.settings(),
                    self.text("关闭设置", "Close settings"),
                )
                .clicked();
                egui::ScrollArea::vertical()
                    .id_salt("settings-body")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // settings_row lays out controls right to left: Light stays visually first.
                        let theme_options = [
                            (
                                egui::ThemePreference::System,
                                self.text("跟随系统", "System"),
                            ),
                            (egui::ThemePreference::Dark, self.text("深色", "Dark")),
                            (egui::ThemePreference::Light, self.text("浅色", "Light")),
                        ];
                        v2::settings_row(ui, self.text("外观", "Appearance"), |ui| {
                            if v2::segmented(ui, &mut self.theme_preference, &theme_options) {
                                ctx.set_theme(self.theme_preference);
                            }
                        });
                        v2::settings_row(ui, self.text("语言", "Language"), |ui| {
                            v2::select(
                                ui,
                                egui::ComboBox::from_id_salt("v2-language").selected_text(
                                    if self.locale == Locale::Chinese {
                                        "简体中文"
                                    } else {
                                        "English"
                                    },
                                ),
                                |ui| {
                                    ui.selectable_value(
                                        &mut self.locale,
                                        Locale::Chinese,
                                        "简体中文",
                                    );
                                    ui.selectable_value(
                                        &mut self.locale,
                                        Locale::English,
                                        "English",
                                    );
                                },
                            );
                        });

                        self.diagnostics.show_settings(ui, self.locale);
                        let developer_label = self.text("开发者模式", "Developer mode");
                        v2::settings_row(ui, developer_label, |ui| {
                            v2::switch(ui, &mut self.developer_mode, developer_label);
                        });
                        self.format.settings(ui, self.locale == Locale::Chinese);
                        if self.developer_mode {
                            self.diagnostics.show_developer_settings(ui, self.locale);
                        } else {
                            self.diagnostics.hide_window();
                        }
                    });
                (close || self.diagnostics.visible())
                    .then_some(moqcast_ui::v2::codecs::CodecAction::CloseDialog)
            });
            moqcast_ui::v2::codecs::apply_modal_navigation(
                ctx,
                response.should_close(),
                response.inner,
                &mut self.settings_open,
                &mut self.format.page,
            );
        }
        if let Some(id) = self.selected_peer.clone() {
            let chinese = self.locale == Locale::Chinese;
            let name;
            let summary = if let Some(peer) = self.snapshot.peers.get(&id) {
                let display_ids = v2::NearbyDisplayIds::resolve(
                    self.snapshot.local_id.as_deref(),
                    self.snapshot.peers.keys().map(String::as_str),
                );
                name = peer_display_name(self.locale, &id, &display_ids);
                let (tone, status) = row_status(self.locale, &self.snapshot, peer);
                let estimate = peer.bandwidth.sample();
                Some(crate::nearby_details::PeerSummary {
                    name: &name,
                    id: Some(&id),
                    status,
                    tone,
                    notice: (!peer.present).then_some(v2::PeerNotice {
                        tone: StatusTone::Warning,
                        text: self.text("设备不再可发现", "Device no longer discoverable"),
                    }),
                    capabilities: peer.capabilities,
                    send_bps: estimate.send_bps,
                    recv_bps: estimate.recv_bps,
                })
            } else {
                None
            };
            if crate::nearby_details::show_modal(
                ctx,
                &id,
                chinese,
                summary,
                self.text("设备已离开", "Device unavailable"),
            ) {
                self.selected_peer = None;
            }
        }
        if self.confirm_turn_off_nearby {
            let response = egui::Modal::new(egui::Id::new("v2-nearby-off"))
                .frame(p.dialog())
                .show(ctx, |ui| {
                    ui.set_width((ctx.content_rect().width() - 96.0).clamp(240.0, 412.0));
                    let close = v2::dialog_header(
                        ui,
                        self.text("关闭附近设备？", "Turn off Nearby?"),
                        self.text("取消", "Cancel"),
                    )
                    .clicked();
                    ui.add(
                        egui::Label::new(
                            RichText::new(self.text(
                                "关闭会停止当前观看或共享，并断开附近连接。",
                                "Turning off Nearby stops media and closes nearby connections.",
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
            if response.inner.1 {
                self.request_turn_off_nearby();
            }
            if response.should_close() || response.inner.0 || response.inner.1 {
                self.confirm_turn_off_nearby = false;
            }
        }
    }
}
fn owns_playback(s: &RuntimeSnapshot, p: &PeerView) -> bool {
    matches!(
        s.view.phase,
        ViewPhase::Preparing | ViewPhase::Viewing | ViewPhase::Stopping
    ) && !s.route.is_relay()
        && s.view.path.as_deref() == Some(crate::screen_path::for_peer(&p.id).as_str())
}
fn can_watch(s: &RuntimeSnapshot, p: &PeerView, pending: bool) -> bool {
    !pending && s.can_watch(&crate::screen_path::for_peer(&p.id))
}
fn can_share(s: &RuntimeSnapshot, kind: CaptureSourceKind, pending: bool) -> bool {
    !pending && s.access().publish() && selected_source_ready(s, kind)
}
fn selected_source_ready(s: &RuntimeSnapshot, kind: CaptureSourceKind) -> bool {
    s.media.capture_sources.phase == CaptureSourceCatalogPhase::Ready
        && s.media
            .capture_sources
            .selected
            .as_ref()
            .is_some_and(|c| c.kind == kind)
}
fn local_media_status(locale: Locale, s: &RuntimeSnapshot) -> (StatusTone, &'static str) {
    let text = |zh, en| if locale == Locale::Chinese { zh } else { en };
    match s.view.phase {
        ViewPhase::Preparing => {
            return (StatusTone::Busy, text("正在准备观看", "Preparing playback"));
        }
        ViewPhase::Viewing => return (StatusTone::Active, text("正在观看", "Watching")),
        ViewPhase::Stopping => {
            return (StatusTone::Busy, text("正在停止观看", "Stopping playback"));
        }
        ViewPhase::Ended => return (StatusTone::Neutral, text("共享已结束", "Sharing ended")),
        ViewPhase::Unavailable => {
            return (
                StatusTone::Neutral,
                text("共享已不可用", "Sharing is no longer available"),
            );
        }
        _ => {}
    }
    match s.media.phase {
        MediaPhase::Idle if s.view.phase == ViewPhase::Failed => {
            (StatusTone::Error, text("播放失败", "Playback failed"))
        }
        MediaPhase::Idle => (StatusTone::Neutral, text("空闲", "Idle")),
        MediaPhase::Preparing => (StatusTone::Busy, text("正在准备共享", "Preparing sharing")),
        MediaPhase::Sharing => (StatusTone::Active, text("正在共享", "Sharing")),
        MediaPhase::Stopping => (StatusTone::Busy, text("正在停止共享", "Stopping sharing")),
        MediaPhase::Failed => (StatusTone::Error, text("共享失败", "Sharing failed")),
    }
}
fn row_status(locale: Locale, s: &RuntimeSnapshot, p: &PeerView) -> (StatusTone, &'static str) {
    if owns_playback(s, p) {
        return local_media_status(locale, s);
    }
    use moqcast_lan_state::Status;
    let tone = match p.facts().status() {
        Status::Available | Status::Connected => StatusTone::Active,
        Status::Connecting => StatusTone::Busy,
        Status::Failed | Status::Rejected => StatusTone::Error,
        _ => StatusTone::Neutral,
    };
    (tone, peer_status(locale, p))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (MoqCastApp, tokio::sync::mpsc::Receiver<RuntimeCommand>) {
        let (runtime, commands) = RuntimeOwner::isolated_for_ui_test(
            tokio::sync::watch::channel(RuntimeSnapshot::default()).1,
            tokio::sync::watch::channel(None).1,
        );
        let diagnostics = moqcast_diagnostics::init(moqcast_diagnostics::Config::without_file(
            moqcast_diagnostics::BuildInfo::new("test"),
            "UI fixture",
        ));
        let snapshot = RuntimeSnapshot {
            discovery: DiscoveryState::Stopped,
            ..Default::default()
        };
        (
            MoqCastApp {
                page: Page::Nearby,
                format: Default::default(),
                relay_ui: Default::default(),
                nearby_system_audio: true,
                relay_audio_opt_in: None,
                locale: Locale::English,
                developer_mode: false,
                settings_open: false,
                #[cfg(target_os = "windows")]
                invite: Default::default(),
                theme_preference: egui::ThemePreference::Light,
                capture_kind: CaptureSourceKind::Display,
                selected_peer: None,
                confirm_turn_off_nearby: false,
                nearby_turn_off_pending: false,
                diagnostics: DiagnosticsUi::new(diagnostics.handle(), false),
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
            },
            commands,
        )
    }
    #[test]
    fn texture_updates_count_only_first_acceptance_of_each_visible_slot_identity() {
        use crate::playback::PlaybackFrame;
        use std::{
            sync::Arc,
            time::{Duration, Instant},
        };

        let (mut app, _) = fixture();
        let (slots, playback) = tokio::sync::watch::channel(None);
        let (runtime, _) = RuntimeOwner::isolated_for_ui_test(
            tokio::sync::watch::channel(RuntimeSnapshot::default()).1,
            playback,
        );
        app.runtime = runtime;
        app.snapshot.view.generation = 3;
        app.snapshot.view.phase = ViewPhase::Viewing;
        let stats = app.runtime.playback_stats.clone();
        let session = stats.begin(3);
        let _decoder = session.decoder(1);
        stats.set_sampling(3, true);
        let ctx = egui::Context::default();
        let frame = |view_generation, sequence| {
            Arc::new(PlaybackFrame {
                identity: PlaybackFrameIdentity {
                    view_generation,
                    decoder_generation: 1,
                    sequence,
                },
                timestamp_us: u128::from(sequence),
                #[cfg(target_os = "windows")]
                nearby: None,
                source_timed: true,
                width: 1,
                height: 1,
                display_width: 1,
                display_height: 1,
                rgba: vec![0, 0, 0, 255],
            })
        };
        slots.send_replace(Some(frame(3, 1)));
        slots.send_replace(Some(frame(3, 2))); // Replaced the first frame before the UI read it.
        app.update_playback_texture(&ctx);
        app.update_playback_texture(&ctx);
        slots.send_replace(Some(frame(2, 20)));
        app.update_playback_texture(&ctx);
        slots.send_replace(Some(frame(3, 3)));
        app.update_playback_texture(&ctx);
        assert_eq!(app.playback_identity, Some(frame(3, 3).identity));
        assert!(app.playback_texture.is_some());

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let samples = stats.snapshot(3).unwrap().samples;
            let accepted: f64 = samples
                .iter()
                .filter_map(|s| Some(s.ui_fps? * (s.at - s.start)))
                .sum();
            if accepted.round() >= 2.0 {
                assert_eq!(accepted.round(), 2.0);
                break;
            }
            assert!(Instant::now() < deadline, "missing UI acceptance samples");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn render(
        ctx: &egui::Context,
        app: &mut MoqCastApp,
        size: egui::Vec2,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |root| app.desktop_shell(root),
        );
        out.textures_delta.clear();
        out
    }
    fn painted(out: &egui::FullOutput, label: &str) -> egui::Rect {
        out.shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => Some(
                    text.galley
                        .rect
                        .translate(text.pos.to_vec2())
                        .intersect(shape.clip_rect),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    }
    fn click(ctx: &egui::Context, app: &mut MoqCastApp, size: egui::Vec2, pos: egui::Pos2) {
        for pressed in [true, false] {
            render(
                ctx,
                app,
                size,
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
    }
    #[test]
    fn terminal_action_retries_the_current_owner_and_returns_to_its_source() {
        for (phase, heading) in [
            (ViewPhase::Ended, "Sharing ended"),
            (ViewPhase::Unavailable, "Sharing is no longer available"),
            (ViewPhase::Failed, "Playback failed"),
        ] {
            for relay in [false, true] {
                let (mut app, mut commands) = fixture();
                let ctx = egui::Context::default();
                let size = vec2(1040.0, 700.0);
                app.page = Page::Watch;
                let generation = app.snapshot.view.begin("screen").unwrap();
                match phase {
                    ViewPhase::Ended => assert!(app.snapshot.view.ended(generation, Ok(()))),
                    ViewPhase::Unavailable => assert!(app.snapshot.view.withdrawn(generation)),
                    ViewPhase::Failed => assert!(
                        app.snapshot
                            .view
                            .ended(generation, Err("fixture failure".into()))
                    ),
                    _ => unreachable!(),
                }
                if relay {
                    let connection = app
                        .snapshot
                        .relay
                        .lifecycle
                        .begin(crate::relay::Phase::Connected);
                    app.snapshot.route = crate::relay::MediaRoute::Watching(
                        crate::relay::Selection {
                            generation: connection,
                            path: "screen".into(),
                            revision: 2,
                        },
                        generation,
                    );
                }
                let output = render(&ctx, &mut app, size, vec![]);
                assert!(painted(&output, heading).is_positive());
                let action = if phase == ViewPhase::Failed {
                    "Stop and return"
                } else if relay {
                    "Back to Relay"
                } else {
                    "Back to Nearby"
                };
                let pos = painted(&output, action).center();
                while app
                    .runtime
                    .try_send(RuntimeCommand::RefreshCaptureSources)
                    .is_ok()
                {}
                click(&ctx, &mut app, size, pos);
                assert_eq!(app.page, Page::Watch);
                while commands.try_recv().is_ok() {}
                click(&ctx, &mut app, size, pos);
                let command = commands.try_recv().unwrap();
                if relay {
                    assert_eq!(
                        command,
                        RuntimeCommand::Relay(crate::relay::Command::Stop(
                            app.snapshot.route.clone()
                        ))
                    );
                    assert_eq!(app.page, Page::Relay);
                } else {
                    assert_eq!(command, RuntimeCommand::StopWatching(generation));
                    assert_eq!(app.page, Page::Nearby);
                }
            }
        }
    }
    #[test]
    fn a_released_relay_watch_shows_its_connection_failure_and_only_returns() {
        let (mut app, mut commands) = fixture();
        app.page = Page::Watch;
        let generation = app.snapshot.view.begin("screen").unwrap();
        assert_eq!(app.snapshot.view.begin_stop(), Some(generation));
        app.snapshot.view.stopped(generation);
        let connection = app
            .snapshot
            .relay
            .lifecycle
            .begin(crate::relay::Phase::Failed);
        app.snapshot.route = crate::relay::MediaRoute::Watching(
            crate::relay::Selection {
                generation: connection,
                path: "screen".into(),
                revision: 1,
            },
            generation,
        );
        app.snapshot.view.last_error = Some("fixture connection failed".into());
        let ctx = egui::Context::default();
        let size = vec2(1040.0, 700.0);
        let output = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&output, "Relay connection lost").is_positive());
        assert!(painted(&output, "Go back and reconnect.").is_positive());
        click(
            &ctx,
            &mut app,
            size,
            painted(&output, "Back to Relay").center(),
        );
        assert_eq!(app.page, Page::Relay);
        assert!(commands.try_recv().is_err());
    }

    fn relay_share_fixture() -> (MoqCastApp, tokio::sync::mpsc::Receiver<RuntimeCommand>) {
        let (mut app, commands) = fixture();
        app.page = Page::Relay;
        app.snapshot
            .relay
            .lifecycle
            .begin(crate::relay::Phase::Connected);
        app.snapshot.relay.server = "moqt://a.example".into();
        app.relay_ui.prefix = "fixture".into();
        app.snapshot
            .media
            .capture_sources_refreshed(vec![CaptureSourceChoice {
                kind: CaptureSourceKind::Display,
                id: "fixture".into(),
                name: "Fixture".into(),
                application: None,
                width: 640,
                height: 360,
            }]);
        (app, commands)
    }

    fn click_share_control(ctx: &egui::Context, app: &mut MoqCastApp, label: &str) {
        let size = vec2(1040.0, 700.0);
        let output = render(ctx, app, size, vec![]);
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .and_then(|tree| {
                tree.nodes
                    .iter()
                    .map(|(_, node)| node)
                    .find(|node| {
                        node.role() == egui::accesskit::Role::CheckBox
                            && node.label() == Some(label)
                    })
                    .and_then(|node| node.bounds())
                    .map(|b| egui::pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32))
            })
            .unwrap_or_else(|| painted(&output, label).center());
        click(ctx, app, size, target);
    }

    fn assert_share_audio_checkbox(
        ctx: &egui::Context,
        app: &mut MoqCastApp,
        checked: bool,
        enabled: bool,
    ) {
        let output = render(ctx, app, vec2(1040.0, 700.0), vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let checkbox = tree
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| node.label() == Some("Share system audio"))
            .expect("share system audio checkbox");
        assert_eq!(
            checkbox.toggled(),
            Some(egui::accesskit::Toggled::from(checked))
        );
        assert_eq!(!checkbox.is_disabled(), enabled);
    }

    #[test]
    fn keyboard_activates_the_named_back_button_on_the_relay_share_page() {
        let (mut app, mut commands) = relay_share_fixture();
        app.page = Page::RelayShare;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let size = vec2(1040.0, 700.0);
        let output = render(&ctx, &mut app, size, vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let (back, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::Button && n.label() == Some("Relay"))
            .expect("named header back button");
        assert_eq!(node.bounds().unwrap().height(), 40.0);

        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        let press = |app: &mut MoqCastApp, k| {
            render(&ctx, app, size, vec![key(k, true)]);
            render(&ctx, app, size, vec![key(k, false)])
        };
        let mut focused = tree.focus;
        for _ in 0..tree.nodes.len() {
            if focused == *back {
                break;
            }
            let output = press(&mut app, egui::Key::Tab);
            focused = output.platform_output.accesskit_update.unwrap().focus;
        }
        assert_eq!(focused, *back);
        press(&mut app, egui::Key::Space);
        assert_eq!(app.page, Page::Relay);
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn nearby_publish_command_uses_the_audio_switch_and_selected_format() {
        let (mut app, mut commands) = relay_share_fixture();
        app.page = Page::ScreenShare;
        app.snapshot.discovery = DiscoveryState::Ready;
        app.snapshot.local_id = Some("local".into());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        click_share_control(&ctx, &mut app, "H.264");
        click_share_control(&ctx, &mut app, "H.265");
        #[cfg(target_os = "windows")]
        {
            use mdns_avcaps::{Capabilities, VideoCodec};
            let _ = crate::nearby_media::local();
            let peer = PeerView {
                capabilities: Some(Capabilities::new().recv_video([VideoCodec::H264])),
                bandwidth: Default::default(),
                id: "peer".into(),
                candidates: vec![],
                should_dial: false,
                authenticated_discovery: false,
                tls_pinned: true,
                present: true,
                transport: Default::default(),
                screen: ScreenAvailability::Unavailable,
            };
            app.snapshot.peers.insert(peer.id.clone(), peer);
            let out = render(&ctx, &mut app, vec2(1040.0, 700.0), vec![]);
            let hint = "Consider H.264 (listed by 1 nearby receiver)";
            assert!(painted(&out, hint).is_positive());
            assert!(!app.format.needs_save());
            assert!(commands.try_recv().is_err());
        }
        click_share_control(&ctx, &mut app, "1080p");
        click_share_control(&ctx, &mut app, "720p");
        assert_eq!(
            app.format.selected(),
            crate::video_format::VideoFormat::H265
        );
        assert_share_audio_checkbox(&ctx, &mut app, true, true);
        for system_audio in [false, true] {
            click_share_control(&ctx, &mut app, "Share system audio");
            assert_share_audio_checkbox(&ctx, &mut app, system_audio, true);
            click_share_control(&ctx, &mut app, "Start sharing");
            assert_eq!(
                commands.try_recv().unwrap(),
                RuntimeCommand::ShareScreen {
                    video: crate::video_format::ShareVideo {
                        format: crate::video_format::VideoFormat::H265,
                        limit: crate::video_format::ResolutionLimit::P720
                    },
                    system_audio,
                },
            );
        }
        app.page = Page::RelayShare;
        assert_share_audio_checkbox(&ctx, &mut app, false, true);
    }

    #[test]
    fn native_qhd_replaces_the_resolution_picker_with_a_fixed_size() {
        let (mut app, _commands) = relay_share_fixture();
        app.page = Page::RelayShare;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let size = vec2(1040.0, 700.0);
        let has_picker = |out: &egui::FullOutput| {
            let tree = out.platform_output.accesskit_update.as_ref().unwrap();
            tree.nodes.iter().any(|(_, node)| {
                node.role() == egui::accesskit::Role::ComboBox
                    && node.label() == Some("Max resolution")
            })
        };
        assert!(has_picker(&render(&ctx, &mut app, size, vec![])));
        assert!(
            app.snapshot
                .media
                .set_video_encoding_policy(VideoEncodingPolicy::NativeQhdHardware)
        );
        let output = render(&ctx, &mut app, size, vec![]);
        assert!(!has_picker(&output));
        assert!(painted(&output, "Native resolution").is_positive());
        assert!(painted(&output, "2560 × 1440 · 30 fps").is_positive());
    }

    #[test]
    fn relay_publish_command_uses_the_selected_resolution() {
        let (mut app, mut commands) = relay_share_fixture();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        click_share_control(&ctx, &mut app, "Share to Relay…");
        assert_eq!(
            commands.try_recv().unwrap(),
            RuntimeCommand::RefreshCaptureSources
        );
        click_share_control(&ctx, &mut app, "1080p");
        click_share_control(&ctx, &mut app, "720p");
        click_share_control(&ctx, &mut app, "Start sharing");
        let RuntimeCommand::StartRelayShare { video, .. } = commands.try_recv().unwrap() else {
            panic!("expected a Relay share");
        };
        assert_eq!(video.limit, crate::video_format::ResolutionLimit::P720);
    }

    #[test]
    fn leaving_an_unsent_relay_draft_discards_its_audio_choice() {
        let (mut app, _commands) = relay_share_fixture();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        click_share_control(&ctx, &mut app, "Share to Relay…");
        click_share_control(&ctx, &mut app, "Share system audio");
        assert_share_audio_checkbox(&ctx, &mut app, true, true);
        click_share_control(&ctx, &mut app, "Relay");
        click_share_control(&ctx, &mut app, "Share to Relay…");
        assert_share_audio_checkbox(&ctx, &mut app, false, true);
    }

    #[test]
    fn new_relay_publication_requires_its_own_system_audio_choice() {
        for reconnect in [true, false] {
            let (mut app, mut commands) = relay_share_fixture();
            let ctx = egui::Context::default();
            let size = vec2(1040.0, 700.0);
            ctx.enable_accesskit();
            let first = app.snapshot.relay.lifecycle.generation();
            click_share_control(&ctx, &mut app, "Share to Relay…");
            assert_eq!(
                commands.try_recv().unwrap(),
                RuntimeCommand::RefreshCaptureSources
            );
            let output = render(&ctx, &mut app, size, vec![]);
            assert!(painted(&output, "System audio uses the computer’s default output, including sounds from other windows.").is_positive());
            assert_share_audio_checkbox(&ctx, &mut app, false, true);
            click_share_control(&ctx, &mut app, "Share system audio");
            assert_share_audio_checkbox(&ctx, &mut app, true, true);
            click_share_control(&ctx, &mut app, "Start sharing");
            click_share_control(&ctx, &mut app, "Share system audio");
            assert_share_audio_checkbox(&ctx, &mut app, true, false);
            assert!(
                matches!(commands.try_recv(), Ok(RuntimeCommand::StartRelayShare { connection, system_audio: true, .. }) if connection == first)
            );

            app.snapshot.relay.publish_request += 1;
            let path = String::from("fixture/first");
            let generation = app.snapshot.media.begin_path(path.clone(), true).unwrap();
            app.snapshot.media.started(
                generation,
                crate::media::PublicationInfo {
                    width: 640,
                    height: 360,
                },
            );
            app.snapshot.route = crate::relay::MediaRoute::Publishing {
                connection: first,
                path,
            };
            click_share_control(&ctx, &mut app, "Relay");
            click_share_control(&ctx, &mut app, "Manage sharing");
            assert!(commands.try_recv().is_err());
            let managed = render(&ctx, &mut app, size, vec![]);
            assert!(painted(&managed, "Current source").is_positive());
            assert!(managed.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text.ends_with("System audio on"))));
            click_share_control(&ctx, &mut app, "Stop sharing");
            assert_eq!(
                commands.try_recv().unwrap(),
                RuntimeCommand::Relay(crate::relay::Command::Stop(app.snapshot.route.clone()))
            );
            assert_eq!(app.snapshot.media.begin_stop(), Some(generation));
            assert!(app.snapshot.media.stopped(generation));
            app.snapshot.route = crate::relay::MediaRoute::Nearby;

            if reconnect {
                click_share_control(&ctx, &mut app, "Relay");
                app.snapshot
                    .relay
                    .lifecycle
                    .begin(crate::relay::Phase::Disconnected);
                render(&ctx, &mut app, size, vec![]);
                app.snapshot
                    .relay
                    .lifecycle
                    .begin(crate::relay::Phase::Connecting);
                render(&ctx, &mut app, size, vec![]);
                app.snapshot
                    .relay
                    .lifecycle
                    .begin(crate::relay::Phase::Connected);
                app.snapshot.relay.server = "moqt://b.example".into();
                click_share_control(&ctx, &mut app, "Share to Relay…");
                assert_eq!(
                    commands.try_recv().unwrap(),
                    RuntimeCommand::RefreshCaptureSources
                );
            }
            let second = app.snapshot.relay.lifecycle.generation();
            assert_eq!(second != first, reconnect);
            click_share_control(&ctx, &mut app, "Start sharing");
            click_share_control(&ctx, &mut app, "Share system audio");
            assert_share_audio_checkbox(&ctx, &mut app, false, false);
            let request = commands.try_recv().unwrap();
            assert!(
                matches!(request, RuntimeCommand::StartRelayShare { connection, system_audio: false, .. } if connection == second),
                "new publication inherited the previous audio choice: {request:?}"
            );
        }
    }

    #[test]
    fn nearby_highlights_only_playing_not_preparing_or_stopping() {
        for phase in [
            ViewPhase::Preparing,
            ViewPhase::Viewing,
            ViewPhase::Stopping,
        ] {
            let (mut app, mut commands) = fixture();
            app.nearby_turn_off_pending = true;
            app.snapshot.discovery = DiscoveryState::Ready;
            app.snapshot.peers.insert(
                "peer".into(),
                PeerView {
                    capabilities: None,
                    bandwidth: Default::default(),
                    id: "peer".into(),
                    candidates: vec![],
                    should_dial: false,
                    authenticated_discovery: false,
                    tls_pinned: true,
                    present: false,
                    transport: Default::default(),
                    screen: ScreenAvailability::Available,
                },
            );
            app.snapshot.view.phase = phase;
            app.snapshot.view.path = Some(crate::screen_path::for_peer("peer"));
            let ctx = egui::Context::default();
            v2::install(&ctx);
            ctx.set_theme(egui::Theme::Light);
            let out = render(&ctx, &mut app, vec2(1040.0, 700.0), vec![]);
            let highlighted = out.shapes.iter().any(|shape| {
                matches!(&shape.shape,
                egui::Shape::Rect(rect) if rect.fill == Palette::new(false).soft
                    && rect.rect.width() > 400.0 && rect.rect.height() < 100.0)
            });
            assert_eq!(highlighted, phase == ViewPhase::Viewing, "{phase:?}");
            let size = vec2(1040.0, 700.0);
            let out = render(&ctx, &mut app, size, vec![]);
            click(
                &ctx,
                &mut app,
                size,
                painted(&out, "Return to player").center(),
            );
            assert_eq!(app.page, Page::Watch);
            assert!(
                commands.try_recv().is_err(),
                "return must not start or stop media"
            );
        }
    }

    #[test]
    fn nearby_watch_click_requires_route_and_idle_lan_admission() {
        for (available, pending, sharing, expected) in [
            (false, false, false, false),
            (true, false, false, true),
            (true, true, false, false),
            (true, false, true, false),
        ] {
            let (mut app, mut commands) = fixture();
            app.snapshot.local_id = Some("local".into());
            app.snapshot.discovery = DiscoveryState::Ready;
            app.nearby_turn_off_pending = pending;
            if sharing {
                app.snapshot.media.phase = MediaPhase::Sharing;
            }
            let availability = if available {
                ScreenAvailability::Available
            } else {
                ScreenAvailability::Unavailable
            };
            app.snapshot.peers.insert(
                "peer".into(),
                PeerView {
                    capabilities: None,
                    bandwidth: Default::default(),
                    id: "peer".into(),
                    candidates: vec![],
                    should_dial: false,
                    authenticated_discovery: false,
                    tls_pinned: true,
                    present: true,
                    transport: Default::default(),
                    screen: availability,
                },
            );
            if available {
                // A route survives advertisement loss; discovery alone is not admission.
                app.snapshot.peers.get_mut("peer").unwrap().present = false;
                app.snapshot.remote_screens.insert(
                    crate::screen_path::for_peer("peer"),
                    crate::remote::RemoteScreenView {
                        revision: 0,
                        peer_id: "peer".into(),
                        availability,
                    },
                );
            }
            let ctx = egui::Context::default();
            v2::install(&ctx);
            let size = vec2(1040.0, 700.0);
            render(&ctx, &mut app, size, vec![]);
            let out = render(&ctx, &mut app, size, vec![]);
            click(&ctx, &mut app, size, painted(&out, "Watch").center());
            assert_eq!(
                commands.try_recv().is_ok(),
                expected,
                "available={available} pending={pending} sharing={sharing}"
            );
        }
    }

    #[test]
    fn short_publication_window_fits_sharing_information_above_the_stop_action() {
        // A separate process owns the diagnostics singleton while these production controls read it.
        let probe = "MOQCAST_SHARING_INFORMATION_WINDOW_TEST";
        if std::env::var_os(probe).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact","app::desktop::tests::short_publication_window_fits_sharing_information_above_the_stop_action"])
                .env(probe,"1").status().unwrap();
            assert!(status.success());
            return;
        }
        let (mut app, _commands) = relay_share_fixture();
        app.page = Page::RelayShare;
        let path = "cards/short".to_owned();
        let generation = app.snapshot.media.begin_path(path.clone(), false).unwrap();
        assert!(app.snapshot.media.started(
            generation,
            crate::media::PublicationInfo {
                width: 640,
                height: 360
            }
        ));
        app.snapshot.route = crate::relay::MediaRoute::Publishing {
            connection: app.snapshot.relay.lifecycle.generation(),
            path,
        };
        let record = moqcast_diagnostics::media::Session::publish(
            generation,
            moqcast_diagnostics::media::Source::Display,
            false,
        );
        record.format("H.264", Some((640, 360)));
        let ctx = egui::Context::default();
        v2::install(&ctx);
        install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        let size = vec2(960., 560.);
        let out = render(&ctx, &mut app, size, vec![]);
        let stop = painted(&out, "Stop sharing");
        click(
            &ctx,
            &mut app,
            size,
            painted(&out, "Sharing information").center(),
        );
        render(&ctx, &mut app, size, vec![]);
        let technical = ["Requested policy", "Actual encoder", "Execution"];
        for developer in [false, true] {
            app.developer_mode = developer;
            let expanded = render(&ctx, &mut app, size, vec![]);
            for label in ["Role", "Source type", "Codec", "Sent size"] {
                let rect = painted(&expanded, label);
                assert!(
                    rect.height() >= 14.0 && rect.bottom() < stop.top(),
                    "{label} clipped: {rect:?}"
                );
            }
            for label in technical {
                if developer {
                    let rect = painted(&expanded, label);
                    assert!(
                        rect.height() >= 14.0 && rect.bottom() < stop.top(),
                        "{label} clipped: {rect:?}"
                    );
                } else {
                    assert!(!expanded.shapes.iter().any(|shape| matches!(
                        &shape.shape, egui::Shape::Text(text) if text.galley.job.text == label
                    )));
                }
            }
            assert_eq!(painted(&expanded, "Stop sharing"), stop);
        }
        record.finish(false);
    }

    #[test]
    fn other_transport_publication_keeps_nearby_discovery_and_its_actions_independent() {
        let (mut app, mut commands) = relay_share_fixture();
        let connection = app.snapshot.relay.lifecycle.generation();
        let path = "cards/active".to_string();
        app.snapshot.route = crate::relay::MediaRoute::Publishing {
            connection,
            path: path.clone(),
        };
        let generation = app.snapshot.media.begin_path(path, false).unwrap();
        app.snapshot.media.started(
            generation,
            crate::media::PublicationInfo {
                width: 640,
                height: 360,
            },
        );
        app.page = Page::Nearby;
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let size = vec2(680.0, 520.0);
        let out = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&out, "Discover devices on the same network").is_positive());
        click(
            &ctx,
            &mut app,
            size,
            painted(&out, "Start sharing…").center(),
        );
        assert_eq!(app.page, Page::Nearby);
        assert!(commands.try_recv().is_err());
        app.snapshot.discovery = DiscoveryState::Empty;
        let out = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&out, "No nearby devices").is_positive());
        click(
            &ctx,
            &mut app,
            size,
            painted(&out, "Turn off Nearby").center(),
        );
        assert!(matches!(
            commands.try_recv().unwrap(),
            RuntimeCommand::StopScan
        ));
        assert!(!app.confirm_turn_off_nearby);
        click(&ctx, &mut app, size, painted(&out, "Stop").center());
        assert_eq!(
            commands.try_recv().unwrap(),
            RuntimeCommand::Relay(crate::relay::Command::Stop(app.snapshot.route.clone()))
        );
    }

    #[test]
    fn nearby_identity_is_visible_without_opening_details() {
        let (mut app, _commands) = fixture();
        app.snapshot.discovery = DiscoveryState::Ready;
        app.snapshot.peers.insert(
            "remote-peer".into(),
            PeerView {
                capabilities: None,
                bandwidth: Default::default(),
                id: "remote-peer".into(),
                candidates: vec![],
                should_dial: false,
                authenticated_discovery: false,
                tls_pinned: true,
                present: true,
                transport: Default::default(),
                screen: ScreenAvailability::Unavailable,
            },
        );
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let out = render(&ctx, &mut app, vec2(1040.0, 640.0), vec![]);
        assert!(painted(&out, "Device ID: remote-peer").is_positive());
    }
    #[test]
    fn pages_and_settings_keep_real_actions_visible() {
        let (mut app, _commands) = fixture();
        for width in [680.0, 919.0, 920.0, 1440.0] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
                v2::install(&ctx);
                ctx.set_theme(if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                });
                let size = vec2(width, 640.0);
                for page in [Page::Nearby, Page::ScreenShare, Page::Watch] {
                    app.page = page;
                    app.settings_open = false;
                    let out = render(&ctx, &mut app, size, vec![]);
                    let label = if page == Page::Watch {
                        "Back to Nearby"
                    } else {
                        "Turn on Nearby"
                    };
                    let rect = painted(&out, label);
                    assert!(rect.is_positive() && rect.bottom() <= size.y);
                }
                app.page = Page::Nearby;
                app.settings_open = true;
                render(&ctx, &mut app, size, vec![]);
                let out = render(&ctx, &mut app, size, vec![]);
                assert!(painted(&out, "Export logs").is_positive());
                assert!(painted(&out, "Light").center().x < painted(&out, "Dark").center().x);
                assert!(painted(&out, "Dark").center().x < painted(&out, "System").center().x);
                assert!(!app.developer_mode);
            }
        }
    }
    #[test]
    fn back_navigation_does_not_stop_playback() {
        let (mut app, mut commands) = fixture();
        let ctx = egui::Context::default();
        v2::install(&ctx);
        app.page = Page::Watch;
        app.snapshot.view.phase = ViewPhase::Preparing;
        let size = vec2(680.0, 640.0);
        let out = render(&ctx, &mut app, size, vec![]);
        click(&ctx, &mut app, size, painted(&out, "Nearby").center());
        assert_eq!(app.page, Page::Nearby);
        assert!(commands.try_recv().is_err());
    }
    #[test]
    fn source_tab_must_match_the_source_sent_for_sharing() {
        let mut s = RuntimeSnapshot {
            discovery: DiscoveryState::Ready,
            local_id: Some("local".into()),
            ..Default::default()
        };
        s.media.capture_sources.phase = CaptureSourceCatalogPhase::Ready;
        s.media.capture_sources.selected = Some(CaptureSourceChoice {
            kind: CaptureSourceKind::Display,
            id: "display".into(),
            name: "Display".into(),
            application: None,
            width: 1920,
            height: 1080,
        });
        assert!(can_share(&s, CaptureSourceKind::Display, false));
        assert!(!can_share(&s, CaptureSourceKind::Window, false));
        assert!(!can_share(&s, CaptureSourceKind::Display, true));
        s.stopping = true;
        assert!(!can_share(&s, CaptureSourceKind::Display, false));
    }
    #[test]
    fn missing_advertisement_does_not_hide_an_available_route() {
        let mut s = RuntimeSnapshot {
            discovery: DiscoveryState::Ready,
            local_id: Some("local".into()),
            ..Default::default()
        };
        let p = PeerView {
            capabilities: None,
            bandwidth: Default::default(),
            id: "peer".into(),
            candidates: vec![],
            should_dial: false,
            authenticated_discovery: false,
            tls_pinned: true,
            present: false,
            transport: Default::default(),
            screen: ScreenAvailability::Available,
        };
        s.peers.insert(p.id.clone(), p.clone());
        s.remote_screens.insert(
            crate::screen_path::for_peer(&p.id),
            crate::remote::RemoteScreenView {
                revision: 0,
                peer_id: p.id.clone(),
                availability: ScreenAvailability::Available,
            },
        );
        assert_eq!(visible_peers(&s).len(), 1);
        assert!(can_watch(&s, &p, false));
        assert_eq!(row_status(Locale::English, &s, &p).1, "Available");
        s.stopping = true;
        assert!(!can_watch(&s, &p, false));
        s.stopping = false;
        s.view.phase = ViewPhase::Preparing;
        s.view.path = Some(crate::screen_path::for_peer(&p.id));
        assert_eq!(row_status(Locale::English, &s, &p).1, "Preparing playback");
        assert!(!can_watch(&s, &p, false));
    }
    #[test]
    fn long_source_list_does_not_push_start_out_of_view() {
        let (mut app, mut commands) = fixture();
        app.page = Page::ScreenShare;
        app.snapshot.discovery = DiscoveryState::Ready;
        app.snapshot.local_id = Some("local".into());
        let catalog = &mut app.snapshot.media.capture_sources;
        catalog.phase = CaptureSourceCatalogPhase::Ready;
        catalog.choices = (0..60)
            .map(|n| CaptureSourceChoice {
                kind: CaptureSourceKind::Display,
                id: n.to_string(),
                name: format!("Display {n} {}", "Long name".repeat(12)),
                application: None,
                width: 1920,
                height: 1080,
            })
            .collect();
        catalog.selected = catalog.choices.first().cloned();
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let size = vec2(680.0, 640.0);
        let out = render(&ctx, &mut app, size, vec![]);
        let start = painted(&out, "Start sharing");
        assert!(start.is_positive() && start.bottom() < size.y);
        click(&ctx, &mut app, size, start.center());
        assert!(matches!(
            commands.try_recv(),
            Ok(RuntimeCommand::ShareScreen {
                video: crate::video_format::ShareVideo {
                    format: crate::video_format::VideoFormat::H264,
                    limit: crate::video_format::ResolutionLimit::P1080
                },
                system_audio: true,
            })
        ));
    }
    #[test]
    fn source_list_scroll_keeps_refresh_settings_and_start_fixed() {
        let (mut app, _commands) = fixture();
        app.page = Page::ScreenShare;
        app.capture_kind = CaptureSourceKind::Window;
        app.snapshot.discovery = DiscoveryState::Ready;
        app.snapshot.local_id = Some("local".into());
        let catalog = &mut app.snapshot.media.capture_sources;
        catalog.phase = CaptureSourceCatalogPhase::Ready;
        catalog.choices = (0..60)
            .map(|n| CaptureSourceChoice {
                kind: CaptureSourceKind::Window,
                id: n.to_string(),
                name: format!("Window {n}"),
                application: None,
                width: 1920,
                height: 1080,
            })
            .collect();
        catalog.selected = catalog.choices.first().cloned();
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let size = vec2(1040.0, 760.0);
        let before = render(&ctx, &mut app, size, vec![]);
        let labels = ["Refresh sources", "Video encoding", "Start sharing"];
        let fixed = labels.map(|label| painted(&before, label));
        assert!(
            fixed.iter().all(|r| r.is_positive()),
            "all controls must be visible before scrolling"
        );
        let first = before
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text.starts_with("Window 0 ·") => Some(
                    t.galley
                        .rect
                        .translate(t.pos.to_vec2())
                        .intersect(s.clip_rect),
                ),
                _ => None,
            })
            .unwrap();
        let mut after = render(
            &ctx,
            &mut app,
            size,
            vec![
                egui::Event::PointerMoved(first.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    delta: vec2(0.0, -400.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..20 {
            after = render(&ctx, &mut app, size, vec![]);
        }
        // Reach the end, then keep scrolling to catch propagation into a parent area.
        for _ in 0..3 {
            render(
                &ctx,
                &mut app,
                size,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    delta: vec2(0.0, -10000.0),
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            for _ in 0..20 {
                after = render(&ctx, &mut app, size, vec![]);
            }
        }
        assert!(
            after.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.job.text.starts_with("Window 59 ·")
                && t.galley.rect.translate(t.pos.to_vec2()).intersect(s.clip_rect).is_positive()
            )),
            "the last source must remain reachable"
        );
        for (label, rect) in labels.into_iter().zip(fixed) {
            assert_eq!(
                painted(&after, label),
                rect,
                "{label} moved with the source list"
            );
        }
        assert!(
            !after.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.job.text.starts_with("Window 0 ·")
                && t.galley.rect.translate(t.pos.to_vec2()).intersect(s.clip_rect).is_positive()
            )),
            "the source list must actually scroll"
        );
    }

    #[test]
    fn snapshot_channel_updates_render_rows_without_inbound_attribution() {
        let (mut app, _) = fixture();
        let (updates, receiver) = tokio::sync::watch::channel(RuntimeSnapshot::default());
        let (runtime, _commands) =
            RuntimeOwner::isolated_for_ui_test(receiver, tokio::sync::watch::channel(None).1);
        app.runtime = runtime;
        let ctx = egui::Context::default();
        v2::install(&ctx);
        let size = vec2(1040.0, 640.0);
        let mut snapshot = RuntimeSnapshot {
            discovery: DiscoveryState::Ready,
            local_id: Some("local".into()),
            inbound_sessions: 1,
            ..Default::default()
        };
        let peer = PeerView {
            capabilities: None,
            bandwidth: Default::default(),
            id: "peer".into(),
            candidates: vec![],
            should_dial: false,
            authenticated_discovery: false,
            tls_pinned: true,
            present: true,
            transport: Default::default(),
            screen: ScreenAvailability::Unavailable,
        };
        snapshot.peers.insert(peer.id.clone(), peer);
        // The same watch receiver feeds the real UI; multiple updates may coalesce.
        updates.send(snapshot.clone()).unwrap();
        app.snapshot = app.runtime.snapshot();
        let out = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&out, "Found").is_positive());
        assert!(painted(&out, "1 nearby").is_positive());
        assert!(!can_watch(
            &app.snapshot,
            &app.snapshot.peers["peer"],
            false
        ));
        snapshot.discovery = DiscoveryState::Empty;
        snapshot.peers.get_mut("peer").unwrap().present = false;
        snapshot.peers.get_mut("peer").unwrap().screen = ScreenAvailability::Available;
        snapshot.remote_screens.insert(
            crate::screen_path::for_peer("peer"),
            crate::remote::RemoteScreenView {
                revision: 0,
                peer_id: "peer".into(),
                availability: ScreenAvailability::Available,
            },
        );
        updates.send(snapshot.clone()).unwrap();
        app.snapshot = app.runtime.snapshot();
        let out = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&out, "Available").is_positive());
        assert!(painted(&out, "1 nearby").is_positive());
        assert!(can_watch(&app.snapshot, &app.snapshot.peers["peer"], false));
        snapshot.remote_screens.clear();
        snapshot.peers.get_mut("peer").unwrap().screen = ScreenAvailability::Withdrawn;
        updates.send(snapshot).unwrap();
        app.snapshot = app.runtime.snapshot();
        assert_eq!(visible_peer_views(&app.snapshot).count(), 0);
        let out = render(&ctx, &mut app, size, vec![]);
        assert!(painted(&out, "Nearby is on").is_positive());
        assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.job.text == "Nearby device · peer")));
    }

    #[test]
    fn active_sharing_takes_precedence_over_a_previous_view_failure() {
        let mut s = RuntimeSnapshot::default();
        s.view.phase = ViewPhase::Failed;
        s.media.phase = MediaPhase::Sharing;
        assert_eq!(
            local_media_status(Locale::English, &s),
            (StatusTone::Active, "Sharing")
        );
        s.media.phase = MediaPhase::Idle;
        assert_eq!(
            local_media_status(Locale::English, &s),
            (StatusTone::Error, "Playback failed")
        );
    }

    #[test]
    fn screen_share_source_kind_uses_v2_segmented_and_switches_capture_kind() {
        let (mut app, _commands) = fixture();
        app.page = Page::ScreenShare;
        app.locale = Locale::English;
        let ctx = egui::Context::default();
        v2::install(&ctx);
        ctx.enable_accesskit();
        let size = vec2(960.0, 720.0);
        let _ = render(&ctx, &mut app, size, vec![]);
        let out = render(&ctx, &mut app, size, vec![]);
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("AccessKit update");
        let radios: Vec<&str> = update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::RadioButton)
            .filter_map(|(_, node)| node.label())
            .collect();
        assert!(
            radios.contains(&"Screen") && radios.contains(&"Window"),
            "expected v2::segmented RadioButtons for Screen/Window, got {radios:?}"
        );
        let window_center = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Window" => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            })
            .expect("Window segment must be painted");
        assert_eq!(app.capture_kind, CaptureSourceKind::Display);
        for pressed in [true, false] {
            let _ = render(
                &ctx,
                &mut app,
                size,
                vec![
                    egui::Event::PointerMoved(window_center),
                    egui::Event::PointerButton {
                        pos: window_center,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(app.capture_kind, CaptureSourceKind::Window);
    }

    #[test]
    fn windows_nearby_idle_neutral_heading_above_card_no_local_heading_and_short_ids() {
        let (mut app, _commands) = fixture();
        app.locale = Locale::Chinese;
        app.snapshot.discovery = DiscoveryState::Ready;
        app.snapshot.local_device_name = "这台设备".into();
        app.snapshot.local_id = Some("00112233447c2a91".into());
        app.snapshot.peers.insert(
            "aaaa00000012ab34".into(),
            PeerView {
                capabilities: None,
                bandwidth: Default::default(),
                id: "aaaa00000012ab34".into(),
                candidates: vec![],
                should_dial: false,
                authenticated_discovery: false,
                tls_pinned: true,
                present: true,
                transport: Default::default(),
                screen: ScreenAvailability::Available,
            },
        );
        let ctx = egui::Context::default();
        install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        v2::install(&ctx);
        ctx.set_theme(egui::Theme::Light);
        let p = v2::Palette::new(false);

        for size in [vec2(1040.0, 700.0), vec2(680.0, 520.0)] {
            let out = render(&ctx, &mut app, size, vec![]);
            // Item 12: no separate "本机" heading row
            assert!(!out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.job.text == "本机")));
            // Item 13: local & remote short IDs visible in wide and narrow
            assert!(painted(&out, "空闲 · 7C2A91").is_positive());
            assert!(painted(&out, "附近设备 · 12AB34").is_positive());
            // Item 11: "附近设备" heading is above the list card
            let heading = painted(&out, "附近设备");
            #[cfg(target_os = "windows")]
            assert!(painted(&out, "显示二维码").left() > heading.right());
            let peer = painted(&out, "附近设备 · 12AB34");
            let peer_card = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.fill == p.surface && r.rect.contains(peer.center()) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .expect("peer list card");
            assert!(
                heading.bottom() <= peer_card.top(),
                "Nearby heading must be above list card: heading={heading:?} card={peer_card:?}"
            );
            // Item 3: idle "关闭附近设备" uses Neutral border
            let off_text = painted(&out, "关闭附近设备");
            let off_rect = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.fill != egui::Color32::TRANSPARENT
                            && r.rect.contains(off_text.center())
                            && r.rect.width() < 260.0 =>
                    {
                        Some(r.clone())
                    }
                    _ => None,
                })
                .expect("Turn off Nearby rect");
            assert_eq!(off_rect.stroke.color, p.neutral_border());
        }

        // Item 13: collision expands colliding rows to full ID while non-colliding stays short
        app.snapshot.peers.insert(
            "bbbb0000007c2a91".into(),
            PeerView {
                capabilities: None,
                bandwidth: Default::default(),
                id: "bbbb0000007c2a91".into(),
                candidates: vec![],
                should_dial: false,
                authenticated_discovery: false,
                tls_pinned: true,
                present: true,
                transport: Default::default(),
                screen: ScreenAvailability::Unavailable,
            },
        );
        let col = render(&ctx, &mut app, vec2(680.0, 520.0), vec![]);
        assert!(painted(&col, "空闲 · 00112233447c2a91").is_positive());
        assert!(painted(&col, "附近设备 · bbbb0000007c2a91").is_positive());
        assert!(painted(&col, "附近设备 · 12AB34").is_positive());
    }

    #[test]
    fn windows_relay_draft_uses_single_form_card_and_right_aligned_audio_switch() {
        let (mut app, mut commands) = relay_share_fixture();
        app.page = Page::RelayShare;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        install_ui_font(&ctx, std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC));
        v2::install(&ctx);
        let size = vec2(1040.0, 760.0);
        let run_at = |app: &mut MoqCastApp, time: f64, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |root| app.desktop_shell(root),
            );
            out.textures_delta.clear();
            out
        };
        ctx.set_theme(egui::Theme::Light);
        let p = v2::Palette::new(false);
        let out = run_at(&mut app, 0.0, vec![]);

        let prefix = painted(&out, "Publication prefix");
        let source = painted(&out, "Share source");
        let audio_label = painted(&out, "Share system audio");
        // Item 20 B: all three sections live inside one single form card
        let form_card = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.fill == p.surface
                        && r.rect.contains(prefix.center())
                        && r.rect.contains(source.center())
                        && r.rect.contains(audio_label.center()) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("all three Relay draft groups must be in a single form card");
        assert!(prefix.bottom() < source.top() && source.bottom() < audio_label.top());

        // Item 19 B: switch sits right-aligned at row end, to the right of the left-aligned label
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let sw = tree
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| {
                node.role() == egui::accesskit::Role::CheckBox
                    && node.label() == Some("Share system audio")
            })
            .and_then(|node| node.bounds())
            .expect("Relay system audio switch bounds");
        assert!(
            (sw.x0 as f32) > audio_label.right(),
            "switch must sit to the right of its label"
        );
        assert!(
            (sw.x1 as f32) > form_card.center().x,
            "switch must be right-aligned at row end"
        );

        // Item 21 B: Start sharing right-aligned to the form right edge
        let start_label = painted(&out, "Start sharing");
        let start_btn = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.rect.contains(start_label.center()) && r.rect.width() < 260.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Start sharing button rect");
        assert!((start_btn.right() - form_card.right()).abs() <= 2.0);

        // Item 22 B: enabled rest state uses soft cyan fill + accent text/border in light & dark
        for dark in [false, true] {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let p = v2::Palette::new(dark);
            let base = if dark { 0.6 } else { 0.2 };
            run_at(
                &mut app,
                base,
                vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
            );
            let themed = run_at(
                &mut app,
                base + 0.2,
                vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
            );
            let (btn_pos, btn_text_color) = themed
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "Start sharing" => Some((
                        t.galley.rect.translate(t.pos.to_vec2()).center(),
                        t.galley.job.sections[0].format.color,
                    )),
                    _ => None,
                })
                .expect("enabled Start sharing label");
            assert_eq!(btn_text_color, p.accent);
            assert!(
                themed.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Rect(r)
                        if r.fill == p.soft
                            && r.stroke.color == p.accent
                            && r.rect.contains(btn_pos))),
                "enabled Start sharing must use Primary soft fill and accent border (dark={dark})"
            );
        }

        // Item 23 A: when no source is ready, hint appears only on hover and click never starts
        ctx.set_theme(egui::Theme::Light);
        app.snapshot.media.capture_sources_refreshed(vec![]);
        let disabled_out = run_at(
            &mut app,
            1.0,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        assert!(
            !disabled_out.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
            "disabled hint must not be shown before hover"
        );
        let pos = start_btn.center();
        run_at(&mut app, 1.2, vec![egui::Event::PointerMoved(pos)]);
        run_at(&mut app, 2.2, vec![]);
        let hovered = run_at(&mut app, 2.25, vec![]);
        assert!(
            hovered.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
            "hovering disabled Start sharing must display missing-source hint"
        );
        for pressed in [true, false] {
            run_at(
                &mut app,
                2.3,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(
            commands.try_recv().is_err(),
            "clicking disabled Start sharing must not emit command"
        );
        let left = run_at(
            &mut app,
            2.8,
            vec![egui::Event::PointerMoved(egui::pos2(8.0, 8.0))],
        );
        assert!(
            !left.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.job.text.contains("Select a sharing source first"))),
            "leaving disabled Start sharing must dismiss tooltip"
        );
    }
}
