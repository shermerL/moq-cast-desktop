//! Native S2 shell. Runtime snapshots remain the source of network and media state.

use super::*;
use egui::{RichText, Sense, UiBuilder, vec2};
use moqcast_ui::v2::{
    Action, ActionTone, Palette, StatusTone, action, dialog_header, monitor, notice,
};

impl AppSnapshot {
    fn invite_id(&self, pending: bool) -> Option<&str> {
        self.local_peer_id.as_deref().filter(|id| {
            !id.is_empty()
                && !pending
                && self.access().ready
                && matches!(
                    self.discovery.phase(),
                    DiscoveryPhase::Scanning | DiscoveryPhase::Ready | DiscoveryPhase::Empty
                )
        })
    }
}

impl MoqCastApp {
    pub(super) fn nearby_pending(&self) -> bool {
        self.nearby_action_pending.is_some()
    }
    pub(super) fn can_watch_target(&self, s: &AppSnapshot, peer: &str, path: &str) -> bool {
        s.can_watch(peer, path)
    }
    pub(super) fn intent_source(&self, s: &AppSnapshot) -> Option<(IntentSource, bool)> {
        if self.capture_permission != CapturePermission::Allowed || self.picker_pending {
            return None;
        }
        let source = s
            .share_selection
            .as_ref()
            .filter(|s| self.picker_kind.matches(s))?;
        Some((source.clone(), s.share_system_audio))
    }
    pub(super) fn request_media(&mut self, intent: MediaIntent, state: &AppSnapshot) {
        if !self.intent_valid(&intent, state) {
            return;
        }
        match intent {
            MediaIntent::Share {
                destination, video, ..
            } => {
                let sent = match destination {
                    Destination::Nearby => self.runtime.start_sharing(video),
                    Destination::Relay(connection, prefix, request) => {
                        let sent = self.runtime.start_relay_share(connection, prefix, video);
                        if sent {
                            self.relay_ui.publish_pending = Some((connection, request));
                        }
                        sent
                    }
                };
                self.command_error = !sent;
                if sent {
                    self.format.submitted(state.failed_encoder);
                }
            }
            MediaIntent::WatchNearby {
                peer,
                path,
                revision,
                ..
            } => {
                self.command_error = !self.runtime.watch_screen(peer, path, revision);
                if !self.command_error {
                    self.page = Page::Watch;
                }
            }
            MediaIntent::WatchRelay(selection) => {
                self.command_error = !self.runtime.watch_relay(selection.clone());
                if !self.command_error {
                    self.relay_ui.watch_pending = Some((state.relay.watch_request, selection));
                }
            }
        }
    }

    pub(super) fn desktop_shell(&mut self, root: &mut egui::Ui, snapshot: &AppSnapshot) {
        let p = Palette::for_ui(root);
        let metrics = moqcast_ui::v2::Metrics::for_width(root.ctx().content_rect().width());
        egui::Panel::top("s2-header")
            .exact_size(if self.page == Page::Watch { 48.0 } else { 52.0 })
            .frame(
                Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
            )
            .show(root, |ui| {
                let pages = [
                    (Page::Nearby, self.text("附近设备", "Nearby")),
                    #[cfg(target_arch = "aarch64")]
                    (Page::Slides, self.text("演示", "Slides")),
                    (Page::Relay, "Relay"),
                ];
                if pages.iter().any(|(page, _)| *page == self.page) {
                    let settings = self.text("设置", "Settings");
                    if moqcast_ui::v2::home_header(ui, &mut self.page, &pages, settings) {
                        self.settings_open = !self.settings_open;
                    }
                    return;
                }
                let title = match self.page {
                    Page::Nearby | Page::Relay => None,
                    Page::RelayShare => {
                        Some(self.text("共享到 Relay", "Share to Relay").to_owned())
                    }
                    Page::Watch => Some(self.player_device_name(snapshot)),
                    _ => Some(self.text("共享设置", "Sharing settings").to_owned()),
                };
                let response = moqcast_ui::v2::header(
                    ui,
                    moqcast_ui::v2::Header {
                        title: title.as_deref(),
                        back: if self.page == Page::Watch && ui.ctx().content_rect().width() < 680.0
                        {
                            self.text("返回", "Back")
                        } else if self.page == Page::RelayShare
                            || self.page == Page::Watch
                                && matches!(
                                    snapshot.media_source,
                                    crate::runtime::MediaSource::Relay(_)
                                )
                        {
                            "Relay"
                        } else {
                            self.text("附近设备", "Nearby")
                        },
                        settings: self.text("设置", "Settings"),
                    },
                );
                if response.back {
                    self.page = self.watch_return_page(snapshot);
                }
                if response.settings {
                    self.settings_open = !self.settings_open;
                }
            });

        self.relay_navigation(root, snapshot, metrics);

        if self.page == Page::Nearby {
            egui::Panel::bottom("s2-footer")
                .exact_size(metrics.footer)
                .frame(
                    Frame::new()
                        .fill(p.canvas)
                        .inner_margin(egui::Margin::symmetric(metrics.inset, 0)),
                )
                .show(root, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let active = !matches!(
                                snapshot.discovery.phase(),
                                DiscoveryPhase::Stopped | DiscoveryPhase::Failed
                            );
                            let label = if snapshot.nearby_stopping {
                                self.text("正在关闭", "Turning off")
                            } else if self.nearby_action_pending.is_some() {
                                self.text("处理中", "Pending")
                            } else if active {
                                self.text("关闭附近设备", "Turn off Nearby")
                            } else {
                                self.text("开启附近设备", "Turn on Nearby")
                            };
                            let stops_nearby_media =
                                has_active_media(snapshot) && !snapshot.relay_media();
                            if (Action {
                                label,
                                size: vec2(148.0, 40.0),
                                enabled: !snapshot.nearby_stopping
                                    && nearby_action_enabled(
                                        self.nearby_action_pending,
                                        snapshot.runtime.phase(),
                                    ),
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
                                    if has_active_media(snapshot) && !snapshot.relay_media() {
                                        self.confirm_turn_off_nearby = true;
                                    } else {
                                        self.request_turn_off_nearby(snapshot);
                                    }
                                } else {
                                    self.request_turn_on_nearby(snapshot);
                                }
                            }
                            let (tone, status) = discovery_status(
                                snapshot,
                                self.nearby_action_pending.map(|pending| pending.action),
                                self.locale,
                            );
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                tone.indicator(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status).size(12.0).color(p.muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(global_summary(snapshot, self.locale));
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
                if self.page == Page::Nearby {
                    let width = ui.available_width().min(1240.0);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(ui.max_rect().center().x - width / 2.0, ui.cursor().top()),
                        vec2(width, ui.available_height()),
                    );
                    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                        // At extreme zoom, keep controls reachable without changing native minimum size.
                        if ui.available_width() < 580.0 || ui.available_height() < 260.0 {
                            egui::ScrollArea::both()
                                .id_salt("v2-nearby-safety-scroll")
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    ui.set_min_width(580.0);
                                    self.s2_nearby(ui, snapshot, metrics);
                                });
                        } else {
                            self.s2_nearby(ui, snapshot, metrics);
                        }
                    });
                } else {
                    match self.page {
                        Page::ScreenShare | Page::RelayShare => {
                            let width = ui.available_width().min(792.0);
                            let rect = egui::Rect::from_center_size(
                                ui.available_rect_before_wrap().center(),
                                vec2(width, ui.available_height()),
                            );
                            ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
                                self.s2_share(ui, snapshot)
                            });
                        }
                        Page::Watch if Self::player_active(snapshot) => {
                            self.watch_player(ui, snapshot)
                        }
                        Page::Watch => {
                            self.s2_watch_empty(ui, snapshot);
                        }
                        Page::Relay => self.relay_page(ui, snapshot),
                        #[cfg(target_arch = "aarch64")]
                        Page::Slides => {
                            if snapshot.media_owner == Some(MediaOwner::Share)
                                && !snapshot.presenting
                                && has_active_media(snapshot)
                            {
                                ui.centered_and_justified(|ui| {
                                    ui.label(self.text(
                                        "请先停止屏幕共享，再预览 PDF。",
                                        "Stop screen sharing before previewing a PDF.",
                                    ));
                                });
                            } else {
                                let blocked = self.settings_open
                                    || self.confirm_turn_off_nearby
                                    || self.detail_peer.is_some();
                                ui.add_enabled_ui(!blocked, |ui| {
                                    self.slides.nearby(
                                        ui,
                                        self.locale,
                                        snapshot,
                                        &self.runtime,
                                        &mut self.command_error,
                                    );
                                });
                                self.slides.show(ui, self.locale, blocked);
                            }
                        }
                        Page::Nearby => {}
                    }
                }
            });
        self.invite.show(
            root.ctx(),
            snapshot.invite_id(self.nearby_pending()).filter(|_| {
                self.page == Page::Nearby
                    && !self.settings_open
                    && self.detail_peer.is_none()
                    && !self.confirm_turn_off_nearby
            }),
            self.locale == Locale::Chinese,
        );
        if self.settings_open {
            let response = moqcast_ui::v2::settings_dialog(root.ctx(), |ui| {
                if self.format.detail_open() {
                    return self.format.detail(ui, self.locale == Locale::Chinese);
                }

                let close = dialog_header(
                    ui,
                    self.text("设置", "Settings"),
                    self.text("关闭设置", "Close settings"),
                )
                .clicked();
                self.s2_settings(ui);
                (close).then_some(moqcast_ui::v2::codecs::CodecAction::CloseDialog)
            });
            moqcast_ui::v2::codecs::apply_modal_navigation(
                root.ctx(),
                response.should_close(),
                response.inner,
                &mut self.settings_open,
                &mut self.format.page,
            );
        }
        if let Some(peer_id) = self.detail_peer.clone() {
            let chinese = self.locale == Locale::Chinese;
            let name;
            let summary = if let Some(peer) = snapshot.peers.get(&peer_id) {
                let display_ids = nearby_display_ids(snapshot);
                name = device_name(&peer_id, &display_ids, self.locale);
                let view = PeerPresentation::from(peer);
                let availability = screen_availability(&peer_id, &snapshot.remote_screens);
                let owned = snapshot.media_owner == Some(MediaOwner::Watch)
                    && snapshot.media_peer.as_deref() == Some(peer_id.as_str());
                let (tone, status) = if owned {
                    peer_status(availability, Some(snapshot.media.phase()), self.locale)
                } else {
                    let lan_status = view
                        .facts(availability == ScreenAvailability::Available)
                        .status();
                    let tone = match lan_status {
                        moqcast_lan_state::Status::Available
                        | moqcast_lan_state::Status::Connected => StatusTone::Active,
                        moqcast_lan_state::Status::Connecting => StatusTone::Busy,
                        moqcast_lan_state::Status::Failed | moqcast_lan_state::Status::Rejected => {
                            StatusTone::Error
                        }
                        _ => StatusTone::Neutral,
                    };
                    (tone, lan_status.label(chinese))
                };
                let notice = if !peer.discovered {
                    Some(moqcast_ui::v2::PeerNotice {
                        tone: StatusTone::Warning,
                        text: self.text("设备不再可发现", "Device no longer discoverable"),
                    })
                } else if availability == ScreenAvailability::Withdrawn {
                    Some(moqcast_ui::v2::PeerNotice {
                        tone: StatusTone::Neutral,
                        text: screen_label(availability, self.locale),
                    })
                } else {
                    None
                };
                let estimate = peer.bandwidth.sample();
                Some(crate::nearby_details::PeerSummary {
                    name: &name,
                    id: Some(&peer_id),
                    status,
                    tone,
                    notice,
                    capabilities: peer.capabilities,
                    send_bps: estimate.send_bps,
                    recv_bps: estimate.recv_bps,
                })
            } else {
                None
            };
            if crate::nearby_details::show_modal(
                root.ctx(),
                &peer_id,
                chinese,
                summary,
                self.text(
                    "设备已离开，当前没有可用信息。",
                    "The device is no longer available.",
                ),
            ) {
                self.detail_peer = None;
            }
        }
    }

    pub(super) fn local_share_strip(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let p = Palette::for_ui(ui);
        let relay = self.page == Page::Relay;
        let local_display_id = (!relay)
            .then(|| {
                let display_ids = nearby_display_ids(snapshot);
                snapshot
                    .local_peer_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .map(|id| display_ids.code(id))
            })
            .flatten();
        let owns =
            snapshot.media_owner == Some(MediaOwner::Share) && snapshot.relay_media() == relay;
        let stopping = snapshot.media.phase() == MediaPhase::Stopping;
        let name = snapshot
            .local_device_name
            .as_deref()
            .unwrap_or(self.text("这台 Mac", "This Mac"));
        let status = match snapshot.media.phase() {
            MediaPhase::Idle => self.text("空闲", "Idle"),
            MediaPhase::PreparingShare => self.text("正在准备共享", "Preparing to share"),
            MediaPhase::Sharing => self.text("正在共享", "Sharing"),
            MediaPhase::PreparingWatch => self.text("正在连接画面", "Opening stream"),
            MediaPhase::Watching => self.text("正在观看", "Watching"),
            MediaPhase::WatchEnded(_) => self.text("播放已结束", "Playback ended"),
            MediaPhase::Stopping => self.text("正在停止", "Stopping"),
            MediaPhase::Failed => self.text("媒体任务需要处理", "Media needs attention"),
        };
        let enabled = owns
            || (snapshot.media_owner.is_none()
                && self.relay_ui.publish_pending.is_none()
                && self.relay_ui.watch_pending.is_none()
                && if relay {
                    !self.picker_pending && snapshot.media.phase() == MediaPhase::Idle
                } else {
                    self.nearby_action_pending.is_none() && !snapshot.nearby_stopping
                });
        p.card()
            .inner_margin(egui::Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if owns
                            && (Action {
                                label: self.text("停止", "Stop"),
                                size: vec2(74.0, 36.0),
                                enabled: !stopping,
                                tone: ActionTone::Danger,
                            })
                            .show(ui)
                            .clicked()
                        {
                            self.command_error =
                                !self.runtime.stop_sharing(snapshot.media.generation());
                        }
                        let label = if owns {
                            self.text("管理共享", "Manage sharing")
                        } else if relay {
                            self.text("共享到 Relay…", "Share to Relay…")
                        } else {
                            self.text("开始共享…", "Share…")
                        };
                        if (Action {
                            label,
                            size: vec2(134.0, 36.0),
                            enabled,
                            tone: if owns {
                                ActionTone::Neutral
                            } else {
                                ActionTone::Primary
                            },
                        })
                        .show(ui)
                        .clicked()
                        {
                            self.page = if relay {
                                Page::RelayShare
                            } else {
                                Page::ScreenShare
                            };
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let icon_size = if relay {
                                vec2(28.0, 32.0)
                            } else {
                                let compact = moqcast_ui::v2::Metrics::for_width(
                                    ui.ctx().content_rect().width(),
                                )
                                .compact;
                                ui.add_space(if compact { 2.0 } else { 8.0 });
                                ui.spacing_mut().item_spacing.x = if compact { 12.0 } else { 18.0 };
                                vec2(40.0, 36.0)
                            };
                            let (_, rect) = ui.allocate_space(icon_size);
                            monitor(ui, rect, p.muted);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let name_label = if relay {
                                    RichText::new(name).size(15.0).strong()
                                } else {
                                    RichText::new(name).size(16.0).variation(b"wght", 600.0)
                                };
                                ui.add(egui::Label::new(name_label).truncate())
                                    .on_hover_text(local_device_description(
                                        self.locale,
                                        name,
                                        local_status(snapshot, self.locale),
                                        snapshot.local_peer_id.as_deref(),
                                    ));
                                let prefix = owns && relay && !self.relay_ui.prefix.is_empty();
                                let detail = if prefix {
                                    format!("{status} · {}", self.relay_ui.prefix)
                                } else if let Some(code) = &local_display_id {
                                    format!("{status} · {code}")
                                } else {
                                    status.to_owned()
                                };
                                let mut job = egui::text::LayoutJob::default();
                                let font_id = egui::FontId::proportional(12.0);
                                let status_color = media_tone(snapshot.media.phase()).color(p);
                                if prefix {
                                    job.append(
                                        &detail,
                                        0.0,
                                        egui::TextFormat {
                                            font_id,
                                            color: status_color,
                                            ..Default::default()
                                        },
                                    );
                                } else {
                                    job.append(
                                        status,
                                        0.0,
                                        egui::TextFormat {
                                            font_id: font_id.clone(),
                                            color: status_color,
                                            ..Default::default()
                                        },
                                    );
                                    if let Some(code) = &local_display_id {
                                        job.append(
                                            &format!(" · {code}"),
                                            0.0,
                                            egui::TextFormat {
                                                font_id,
                                                color: p.muted,
                                                ..Default::default()
                                            },
                                        );
                                    }
                                }
                                ui.add(egui::Label::new(job).truncate()).on_hover_text(
                                    local_device_description(
                                        self.locale,
                                        name,
                                        status,
                                        snapshot.local_peer_id.as_deref(),
                                    ),
                                );
                            });
                        });
                    });
                });
            });
    }

    fn s2_nearby(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &AppSnapshot,
        metrics: moqcast_ui::v2::Metrics,
    ) {
        let p = Palette::for_ui(ui);
        let compact = metrics.compact;
        ui.spacing_mut().item_spacing.y = 0.0;
        self.local_share_strip(ui, snapshot);
        ui.add_space(metrics.gap);
        if let Some(issue) = snapshot.nearby_issue {
            // Keep existing recovery actions and error explanations, not just a colored dot.
            ui.scope(|ui| {
                notice(ui, StatusTone::Warning, issue_message(issue, self.locale));
                if matches!(
                    issue,
                    NearbyIssue::DiscoveryStopped
                        | NearbyIssue::ListenerStopped
                        | NearbyIssue::ServicesStopped
                ) && action(
                    ui,
                    self.text("重新启动附近设备", "Restart Nearby"),
                    vec2(180.0, 40.0),
                    nearby_action_enabled(self.nearby_action_pending, snapshot.runtime.phase()),
                )
                .clicked()
                {
                    self.request_turn_on_nearby(snapshot);
                }
            });
        }
        self.s2_command_notice(ui);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(self.text("附近设备", "Nearby devices"))
                    .size(16.0)
                    .variation(b"wght", 600.0),
            );
            ui.label(
                RichText::new(snapshot.peers.len().to_string())
                    .size(12.0)
                    .color(p.muted),
            );
            if let Some(id) = snapshot.invite_id(self.nearby_pending())
                && moqcast_ui::v2::qr_button(ui, self.locale == Locale::Chinese)
            {
                self.invite.open(ui.ctx(), id);
            }
        });
        ui.add_space(12.0);
        let card = p
            .card()
            .inner_margin(moqcast_ui::v2::NearbyList::margin(compact));
        let inset = card.total_margin().sum().y;
        let desired_height = if snapshot.peers.is_empty() {
            216.0
        } else {
            snapshot.peers.len() as f32 * moqcast_ui::v2::NearbyList::ROW_HEIGHT + inset
        };
        let height = desired_height.min(ui.available_height().clamp(100.0, 440.0));
        let list_height = (height - inset).max(40.0);
        card.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(list_height);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .id_salt("s2-nearby-list")
                .max_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if snapshot.peers.is_empty() {
                        // The wide shell leaves less height at the minimum window size.
                        ui.add_space(((list_height - 98.0) / 2.0).max(0.0));
                        ui.vertical_centered(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(56.0, 42.0), Sense::hover());
                            let (tone, _) = discovery_status(
                                snapshot,
                                self.nearby_action_pending.map(|pending| pending.action),
                                self.locale,
                            );
                            monitor(ui, rect, tone.color(p));
                            let title = match snapshot.discovery.phase() {
                                DiscoveryPhase::Stopped => {
                                    self.text("附近设备已关闭", "Nearby is off")
                                }
                                DiscoveryPhase::Failed => {
                                    self.text("暂时无法搜索设备", "Device discovery unavailable")
                                }
                                DiscoveryPhase::Starting => {
                                    self.text("正在开启附近设备", "Starting Nearby")
                                }
                                _ => self.text("暂无附近设备", "No nearby devices"),
                            };
                            ui.label(
                                RichText::new(title)
                                    .size(17.0)
                                    .variation(b"wght", 500.0)
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(match snapshot.discovery.phase() {
                                    DiscoveryPhase::Stopped => self.text(
                                        "开启后可发现同一网络的设备",
                                        "Turn on Nearby to discover devices on your network",
                                    ),
                                    DiscoveryPhase::Failed => self.text(
                                        "查看上方提示，恢复后重新开启附近设备",
                                        "Check the notice above, then turn on Nearby again",
                                    ),
                                    DiscoveryPhase::Starting => self.text("请稍候", "Please wait"),
                                    _ => self.text(
                                        "在同一网络的其他设备上打开 MoQCast",
                                        "Open MoQCast on another device on this network",
                                    ),
                                })
                                .size(13.0)
                                .color(p.muted),
                            );
                        });
                    }
                    let display_ids = nearby_display_ids(snapshot);
                    let mut rows = moqcast_ui::v2::NearbyList::default();
                    for (id, peer) in &snapshot.peers {
                        let _ = peer;
                        let availability = screen_availability(id, &snapshot.remote_screens);
                        let path = crate::contract::screen_path(id);
                        let owned = snapshot.media_owner == Some(MediaOwner::Watch)
                            && snapshot.media_peer.as_deref() == Some(id.as_str());
                        let current = owned && snapshot.media.phase() == MediaPhase::Watching;
                        let (tone, status) = peer_status(
                            availability,
                            owned.then_some(snapshot.media.phase()),
                            self.locale,
                        );
                        let name = device_name(id, &display_ids, self.locale);
                        let code = display_ids.code(id);
                        let subtitle = if compact {
                            status.to_owned()
                        } else {
                            peer_list_subtitle(self.locale, &code)
                        };
                        let response = rows.row(
                            ui,
                            moqcast_ui::v2::NearbyRow {
                                id: egui::Id::new(id),
                                name: &name,
                                subtitle: &subtitle,
                                status,
                                tone,
                                current,
                                watch_label: if owned {
                                    self.text("返回播放", "Return")
                                } else {
                                    self.text("观看", "Watch")
                                },
                                watch_enabled: owned
                                    || (self.nearby_action_pending.is_none()
                                        && self.relay_ui.watch_pending.is_none()
                                        && !self.picker_pending
                                        && snapshot.can_watch(id, &path)),
                                details_label: self.text("设备详情", "Device details"),
                                compact,
                            },
                        );
                        if response.details {
                            self.detail_peer = Some(id.clone());
                        }
                        if response.watch {
                            if owned {
                                self.page = Page::Watch;
                            } else if let Some(intent) =
                                self.nearby_watch_intent(snapshot, id.clone(), path)
                            {
                                self.request_media(intent, snapshot);
                            }
                        }
                    }
                });
        });
    }

    fn s2_settings(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                Frame::NONE.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let appearance = self.text("外观", "Appearance");
                    let theme_options = [
                        (egui::ThemePreference::Dark, self.text("深色", "Dark")),
                        (egui::ThemePreference::Light, self.text("浅色", "Light")),
                        (
                            egui::ThemePreference::System,
                            self.text("跟随系统", "System"),
                        ),
                    ];
                    moqcast_ui::v2::settings_row(ui, appearance, |ui| {
                        if moqcast_ui::v2::segmented(ui, &mut self.theme_preference, &theme_options)
                        {
                            ui.ctx().set_theme(self.theme_preference);
                        }
                    });
                    let language = self.text("语言", "Language");
                    moqcast_ui::v2::settings_row(ui, language, |ui| {
                        moqcast_ui::v2::select(
                            ui,
                            egui::ComboBox::from_id_salt("v2-language").selected_text(
                                if self.locale == Locale::Chinese {
                                    "简体中文"
                                } else {
                                    "English"
                                },
                            ),
                            |ui| {
                                ui.selectable_value(&mut self.locale, Locale::Chinese, "简体中文");
                                ui.selectable_value(&mut self.locale, Locale::English, "English");
                            },
                        );
                    });

                    self.diagnostics.show_settings(ui, self.locale);
                    let developer = self.text("开发者模式", "Developer mode");
                    let previous = self.developer_mode;
                    moqcast_ui::v2::settings_row(ui, developer, |ui| {
                        moqcast_ui::v2::switch(ui, &mut self.developer_mode, developer)
                            .on_hover_text(developer);
                    });
                    if previous != self.developer_mode {
                        self.diagnostics.set_detailed(self.developer_mode);
                        if !self.developer_mode {
                            self.diagnostics.hide_window();
                        }
                    }
                    self.format.settings(ui, self.locale == Locale::Chinese);
                    if self.developer_mode
                        && self.diagnostics.show_developer_settings(ui, self.locale)
                    {
                        self.settings_open = false;
                    }
                });
            });
    }
    fn s2_share(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let p = Palette::for_ui(ui);
        let relay = self.page == Page::RelayShare;
        let mut retry = false;
        let mut can_start = false;
        let mut relay_disabled_reason: Option<&str> = None;
        let share_owned =
            snapshot.media_owner == Some(MediaOwner::Share) && snapshot.relay_media() == relay;
        let stopping = snapshot.media.phase() == MediaPhase::Stopping;
        let idle = snapshot.media.phase() == MediaPhase::Idle;
        let ready = if relay {
            snapshot.relay.lifecycle.phase() == crate::relay::Phase::Connected
        } else {
            snapshot.access().ready
        };
        // Keep actions outside scrolling content at the minimum window size.
        let available = ui.available_rect_before_wrap();
        let actions = egui::Rect::from_min_max(
            egui::pos2(available.left(), available.bottom() - 58.0),
            available.right_bottom(),
        );
        let body = egui::Rect::from_min_max(
            available.min,
            egui::pos2(available.right(), actions.top() - 16.0),
        );
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("v2-share-content")
                .max_height(body.height())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    self.share_status(ui, snapshot, relay, ready);
                    p.card().inner_margin(16).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 8.0;
                        if share_owned {
                            let source = snapshot
                                .share_selection
                                .as_ref()
                                .map(|selection| selection.label())
                                .unwrap_or(self.text("未选择来源", "No source selected"));
                            let audio = match snapshot.share_audio {
                                ShareAudioPhase::Off => self.text("关闭", "Off"),
                                ShareAudioPhase::Preparing => self.text("准备中", "Preparing"),
                                ShareAudioPhase::Included => self.text("已包含", "Included"),
                                ShareAudioPhase::Failed => self.text("不可用", "Unavailable"),
                            };
                            egui::Grid::new("current-share-source")
                                .min_row_height(20.0)
                                .spacing([14.0, 4.0])
                                .show(ui, |ui| {
                                    let prefix = self.relay_ui.prefix.as_str();
                                    for (label, value) in [
                                        (
                                            self.text("发布路径前缀", "Broadcast path prefix"),
                                            relay.then_some(prefix),
                                        ),
                                        (self.text("共享来源", "Sharing source"), Some(source)),
                                        (
                                            self.text("共享系统声音", "Share system audio"),
                                            Some(audio),
                                        ),
                                    ] {
                                        if let Some(value) = value {
                                            ui.label(
                                                RichText::new(label).size(13.0).color(p.muted),
                                            );
                                            let width = (ui.max_rect().width() - 154.0).max(60.0);
                                            ui.add_sized(
                                                vec2(width, 20.0),
                                                egui::Label::new(value)
                                                    .halign(Align::Min)
                                                    .truncate(),
                                            )
                                            .on_hover_text(value);
                                            ui.end_row();
                                        }
                                    }
                                });
                            if relay && let Some(error) = &snapshot.relay.error {
                                notice(ui, StatusTone::Error, error);
                            }
                            return;
                        }
                        let editable = idle && self.relay_ui.publish_pending.is_none();
                        if relay {
                            let error = crate::relay::PublishPrefix::parse(&self.relay_ui.prefix)
                                .is_none()
                                .then_some(self.text(
                                    "请输入有效的相对路径前缀",
                                    "Enter a valid relative path prefix",
                                ));
                            (moqcast_ui::v2::TextField {
                                id: egui::Id::new("relay-share-prefix"),
                                label: self.text("发布路径前缀", "Broadcast path prefix"),
                                hint: "screen",
                                enabled: editable,
                                error,
                            })
                            .show(ui, &mut self.relay_ui.prefix);
                            if let Some(error) = &snapshot.relay.error {
                                notice(ui, StatusTone::Error, error);
                            }
                            ui.separator();
                        }
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(self.text("共享来源", "Sharing source"))
                                    .size(15.0)
                                    .strong(),
                            );
                            let kinds = [
                                (capture_picker::Kind::Window, self.text("窗口", "Window")),
                                (capture_picker::Kind::Display, self.text("屏幕", "Screen")),
                            ];
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_enabled_ui(editable && !self.picker_pending, |ui| {
                                    moqcast_ui::v2::segmented(ui, &mut self.picker_kind, &kinds);
                                });
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if (Action {
                                    label: if self.picker_pending {
                                        self.text("正在打开…", "Opening…")
                                    } else {
                                        self.text("更改来源…", "Change source…")
                                    },
                                    size: vec2(136.0, 36.0),
                                    enabled: editable && ready && !self.picker_pending,
                                    tone: ActionTone::Neutral,
                                })
                                .show(ui)
                                .clicked()
                                {
                                    self.present_source_picker(ui.ctx());
                                }
                                let label = snapshot
                                    .share_selection
                                    .as_ref()
                                    .filter(|selection| self.picker_kind.matches(selection))
                                    .map(|selection| selection.label())
                                    .unwrap_or(self.text("未选择来源", "No source selected"));
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let (_, rect) = ui.allocate_space(vec2(32.0, 36.0));
                                    monitor(ui, rect, p.muted);
                                    ui.add(
                                        egui::Label::new(RichText::new(label).size(15.0))
                                            .truncate(),
                                    )
                                    .on_hover_text(label);
                                });
                            });
                        });
                        ui.separator();
                        relay_disabled_reason = if !relay {
                            None
                        } else if !ready {
                            Some(
                                self.text(
                                    "请先连接 Relay 服务器",
                                    "Connect to a Relay server first",
                                ),
                            )
                        } else if !idle {
                            Some(self.text(
                                "请先停止当前媒体会话",
                                "Stop the current media session first",
                            ))
                        } else if self.relay_ui.publish_pending.is_some() {
                            Some(self.text("正在开始共享，请稍候", "Starting sharing; please wait"))
                        } else if self.capture_permission != CapturePermission::Allowed {
                            Some(self.text(
                                "请先授予屏幕录制权限",
                                "Allow screen recording permission first",
                            ))
                        } else if crate::relay::PublishPrefix::parse(&self.relay_ui.prefix)
                            .is_none()
                        {
                            Some(self.text(
                                "请输入有效的发布路径前缀",
                                "Enter a valid broadcast path prefix",
                            ))
                        } else if self.picker_pending
                            || !snapshot
                                .share_selection
                                .as_ref()
                                .is_some_and(|s| self.picker_kind.matches(s))
                        {
                            Some(self.text("请先选择共享来源", "Select a sharing source first"))
                        } else {
                            None
                        };
                        can_start = if relay {
                            relay_disabled_reason.is_none()
                        } else {
                            !self.picker_pending
                                && self.nearby_action_pending.is_none()
                                && snapshot
                                    .share_selection
                                    .as_ref()
                                    .is_some_and(|s| self.picker_kind.matches(s))
                                && share_action_available(self.capture_permission, snapshot)
                        };
                        if editable {
                            use media_diagnostics::ShareAudience;
                            let chinese = self.locale == Locale::Chinese;
                            let audience = if relay {
                                ShareAudience::Relay
                            } else if ready
                                && snapshot.discovery.phase() == DiscoveryPhase::Ready
                                && self.nearby_action_pending.is_none()
                            {
                                let peers = snapshot.peers.values().filter(|peer| peer.discovered);
                                ShareAudience::Nearby(crate::nearby_media::format_hint(
                                    self.format.selected(),
                                    crate::nearby_media::SendPolicy::Compatible,
                                    peers.map(|peer| peer.capabilities),
                                    chinese,
                                ))
                            } else {
                                ShareAudience::Nearby(None)
                            };
                            retry = self.format.sharing(
                                ui,
                                chinese,
                                snapshot.failed_encoder,
                                true,
                                can_start,
                                audience,
                            );
                        }
                        let audio_available = editable
                            && self.picker_kind == capture_picker::Kind::Display
                            && if relay {
                                ready
                                    && snapshot.share_selection.as_ref().is_some_and(
                                        crate::publication::Selection::supports_system_audio,
                                    )
                            } else {
                                system_audio_action_available(snapshot)
                            };
                        let mut audio = share_audio_selected(snapshot, self.picker_kind);
                        let title = self.text("共享系统声音", "Share system audio");
                        let capability = if self.picker_kind == capture_picker::Kind::Window {
                            self.text(
                                "窗口采集暂不支持系统声音。",
                                "Window capture does not support system audio.",
                            )
                        } else {
                            self.text(
                                "仅主显示器支持，不含麦克风。",
                                "Main display only; microphone excluded.",
                            )
                        };
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let switch = ui
                                    .add_enabled_ui(audio_available, |ui| {
                                        moqcast_ui::v2::switch(ui, &mut audio, title)
                                    })
                                    .inner;
                                if switch.changed() {
                                    self.command_error =
                                        !self.runtime.set_share_system_audio(audio);
                                }
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.label(RichText::new(title).size(14.0));
                                    ui.label(RichText::new(capability).size(12.0).color(p.muted));
                                });
                            });
                        });
                    });
                    if share_owned {
                        ui.add_space(8.0);
                        crate::app::media_diagnostics::sharing(
                            ui,
                            self.locale == Locale::Chinese,
                            false,
                            self.developer_mode,
                        );
                    }
                });
        });
        ui.painter().line_segment(
            [actions.left_top(), actions.right_top()],
            egui::Stroke::new(1.0, p.border),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(actions)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                if share_owned {
                    let label = if stopping {
                        self.text("正在停止", "Stopping")
                    } else if snapshot.media.phase() == MediaPhase::PreparingShare {
                        self.text("取消共享", "Cancel sharing")
                    } else if snapshot.media.phase() == MediaPhase::Failed {
                        self.text("结束任务", "End task")
                    } else {
                        self.text("停止共享", "Stop sharing")
                    };
                    if (Action {
                        label,
                        size: vec2(156.0, 44.0),
                        enabled: !stopping,
                        tone: ActionTone::Danger,
                    })
                    .show(ui)
                    .clicked()
                    {
                        self.command_error =
                            !self.runtime.stop_sharing(snapshot.media.generation());
                    }
                } else {
                    let mut response = (Action {
                        label: self.text("开始共享", "Start sharing"),
                        size: vec2(156.0, 44.0),
                        enabled: can_start,
                        tone: ActionTone::Primary,
                    })
                    .show(ui);
                    if let Some(reason) = relay_disabled_reason {
                        response = response.on_disabled_hover_text(reason);
                    }
                    if (response.clicked() || (retry && can_start))
                        && let Some(intent) = self.share_intent(snapshot)
                    {
                        self.request_media(intent, snapshot);
                    }
                }
                if !relay
                    && !ready
                    && matches!(
                        snapshot.discovery.phase(),
                        DiscoveryPhase::Stopped | DiscoveryPhase::Failed
                    )
                    && (Action {
                        label: self.text("开启附近设备", "Turn on Nearby"),
                        size: vec2(160.0, 40.0),
                        enabled: !snapshot.nearby_stopping
                            && nearby_action_enabled(
                                self.nearby_action_pending,
                                snapshot.runtime.phase(),
                            ),
                        tone: ActionTone::Neutral,
                    })
                    .show(ui)
                    .clicked()
                {
                    self.request_turn_on_nearby(snapshot);
                }
            },
        );
    }

    fn share_status(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &AppSnapshot,
        relay: bool,
        ready: bool,
    ) {
        let state = if self.picker_error {
            Some((
                StatusTone::Error,
                self.text(
                    "无法打开系统选择器，请检查屏幕录制权限后重试。",
                    "Could not open the picker. Check Screen Recording permission and try again.",
                ),
            ))
        } else if self.capture_permission == CapturePermission::Denied {
            Some((StatusTone::Warning, self.text("需要屏幕录制权限。请在系统设置中允许 MoQCast，然后重新选择。", "Screen Recording permission is required. Allow MoQCast in System Settings, then choose again.")))
        } else if !ready {
            Some((
                StatusTone::Warning,
                if relay {
                    self.text(
                        "请返回 Relay 并手动连接。",
                        "Return to Relay and connect manually.",
                    )
                } else {
                    self.text(
                        "请先开启附近设备并等待服务就绪。",
                        "Turn on Nearby and wait for its services to become ready.",
                    )
                },
            ))
        } else if snapshot.media_owner == Some(MediaOwner::Watch) {
            Some((
                StatusTone::Neutral,
                self.text(
                    "正在观看。请先停止播放，再开始共享。",
                    "Stop the current playback before sharing.",
                ),
            ))
        } else if snapshot.media_owner.is_some() {
            let message = match snapshot.media.phase() {
                MediaPhase::PreparingShare => self.text("正在准备共享…", "Preparing to share…"),
                MediaPhase::Sharing if relay => self.text(
                    "本机正在共享。Relay 可见性未确认。",
                    "Sharing locally. Relay visibility is unconfirmed.",
                ),
                MediaPhase::Sharing => self.text("正在共享", "Sharing"),
                MediaPhase::Stopping => self.text("正在停止共享…", "Stopping sharing…"),
                MediaPhase::Failed => snapshot.media_error.as_deref().unwrap_or(self.text(
                    "共享失败，请结束当前任务后重新选择来源。",
                    "Sharing failed. End the task and choose a source again.",
                )),
                _ => self.text("媒体任务尚未结束。", "The media task is not finished."),
            };
            Some((media_tone(snapshot.media.phase()), message))
        } else {
            None
        };
        if let Some((tone, message)) = state {
            notice(ui, tone, message);
        }
        if snapshot.share_audio == ShareAudioPhase::Failed {
            notice(
                ui,
                StatusTone::Warning,
                snapshot.share_audio_error.as_deref().unwrap_or(self.text(
                    "系统声音不可用，画面共享继续。",
                    "System audio unavailable; video sharing continues.",
                )),
            );
        }
        self.s2_command_notice(ui);
    }

    fn present_source_picker(&mut self, context: &egui::Context) {
        self.picker_error = false;
        if self.capture_permission == CapturePermission::Allowed
            || capture_picker::request_permission()
        {
            self.capture_permission = CapturePermission::Allowed;
            self.picker_pending = true;
            let picker = self.capture_picker.get_or_insert_with(|| {
                let repaint = context.clone();
                capture_picker::Picker::new(move || repaint.request_repaint())
            });
            picker.present(self.picker_kind);
        } else {
            self.capture_permission = CapturePermission::Denied;
        }
    }

    fn s2_watch_empty(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let owns_watch = snapshot.media_owner == Some(MediaOwner::Watch);
        let relay_error = (!owns_watch
            && matches!(snapshot.media_source, crate::runtime::MediaSource::Relay(_)))
        .then_some(snapshot.media_error.as_deref())
        .flatten();
        let failed = owns_watch && snapshot.media.phase() == MediaPhase::Failed;
        let unsupported = crate::app::media_diagnostics::incompatible_watch(
            snapshot.media_error.as_deref(),
            self.locale == Locale::Chinese,
            matches!(snapshot.media_source, crate::runtime::MediaSource::Relay(_)),
        );
        let detail = if unsupported.is_some() {
            ""
        } else if self.command_error {
            self.text(
                "操作未能发送，请稍后重试。",
                "The action could not be sent. Try again.",
            )
        } else if failed {
            crate::app::media_diagnostics::watch_failure_detail(
                snapshot.media_error.as_deref(),
                self.locale == Locale::Chinese,
                self.developer_mode,
            )
        } else if snapshot.media.phase()
            == MediaPhase::WatchEnded(crate::runtime::WatchEnd::Withdrawn)
        {
            self.text(
                "当前共享已不可用。",
                "This broadcast is no longer available.",
            )
        } else if relay_error.is_some()
            && !self.developer_mode
            && snapshot.relay.lifecycle.phase() == crate::relay::Phase::Failed
        {
            self.text(
                "Relay 已断开，请返回后重新连接。",
                "Relay disconnected. Go back and reconnect.",
            )
        } else if relay_error.is_some() {
            crate::app::media_diagnostics::watch_failure_detail(
                relay_error,
                self.locale == Locale::Chinese,
                self.developer_mode,
            )
        } else if matches!(snapshot.media_source, crate::runtime::MediaSource::Relay(_)) {
            self.text(
                "返回 Relay 选择共享。",
                "Return to Relay to select a broadcast.",
            )
        } else {
            self.text(
                "返回附近设备，选择有可观看内容的设备。",
                "Return to Nearby and choose a device with available content.",
            )
        };
        if moqcast_ui::v2::canvas_message(
            ui,
            moqcast_ui::v2::CanvasMessage {
                title: if let Some((ref title, _)) = unsupported {
                    title
                } else if failed || relay_error.is_some() {
                    self.text("无法继续播放", "Playback unavailable")
                } else {
                    self.text("播放已结束", "Playback ended")
                },
                detail,
                action: if let Some((_, action)) = unsupported {
                    action
                } else if owns_watch && !matches!(snapshot.media.phase(), MediaPhase::WatchEnded(_))
                {
                    self.text("停止并返回", "Stop and return")
                } else if matches!(snapshot.media_source, crate::runtime::MediaSource::Relay(_)) {
                    self.text("返回 Relay", "Return to Relay")
                } else {
                    self.text("返回附近设备", "Return to Nearby")
                },
            },
        )
        .clicked()
        {
            if !owns_watch || self.runtime.stop_watching(snapshot.media.generation()) {
                self.page = self.watch_return_page(snapshot);
                self.command_error = false;
            } else {
                self.command_error = true;
            }
        }
    }

    pub(super) fn s2_command_notice(&mut self, ui: &mut egui::Ui) {
        if self.command_error {
            notice(
                ui,
                StatusTone::Error,
                self.text(
                    "操作未能发送，请检查服务状态后重试。",
                    "The action could not be sent. Check service status before trying again.",
                ),
            );
            if ui.small_button(self.text("关闭提示", "Dismiss")).clicked() {
                self.command_error = false;
            }
        }
    }
}

// Project lifecycle facts once, so labels and colors cannot independently imply success.
fn discovery_status(
    snapshot: &AppSnapshot,
    pending: Option<NearbyAction>,
    locale: Locale,
) -> (StatusTone, &'static str) {
    if snapshot.runtime.phase() == RuntimePhase::Suspended {
        return (
            StatusTone::Neutral,
            text(locale, "睡眠期间已暂停", "Paused while the Mac sleeps"),
        );
    }
    if snapshot.runtime.phase() == RuntimePhase::Stopped {
        return (
            StatusTone::Error,
            text(locale, "应用服务已停止", "Application services stopped"),
        );
    }
    if snapshot.nearby_stopping {
        return (
            StatusTone::Busy,
            text(locale, "正在关闭附近设备", "Turning off Nearby"),
        );
    }
    if let Some(action) = pending {
        return (
            StatusTone::Busy,
            match action {
                NearbyAction::TurnOn => text(locale, "正在开启附近设备", "Turning on Nearby"),
                NearbyAction::TurnOff => text(locale, "正在关闭附近设备", "Turning off Nearby"),
            },
        );
    }
    match snapshot.discovery.phase() {
        DiscoveryPhase::Stopped => (
            StatusTone::Neutral,
            text(locale, "附近设备已关闭", "Nearby is off"),
        ),
        DiscoveryPhase::Failed => (
            StatusTone::Error,
            text(locale, "附近设备不可用", "Nearby is unavailable"),
        ),
        DiscoveryPhase::Starting => (
            StatusTone::Busy,
            text(locale, "正在开启附近设备", "Turning on Nearby"),
        ),
        _ => match snapshot.session.phase() {
            SessionPhase::Starting => (
                StatusTone::Busy,
                text(locale, "正在准备设备连接", "Preparing device connections"),
            ),
            SessionPhase::Failed | SessionPhase::Stopped => (
                StatusTone::Warning,
                text(
                    locale,
                    "正在查找，但设备连接服务不可用",
                    "Discovering; device connections unavailable",
                ),
            ),
            SessionPhase::Listening => (
                StatusTone::Success,
                text(locale, "正在查找附近设备", "Discovering nearby devices"),
            ),
        },
    }
}

pub(super) fn media_tone(phase: MediaPhase) -> StatusTone {
    match phase {
        MediaPhase::Idle | MediaPhase::WatchEnded(_) => StatusTone::Neutral,
        MediaPhase::PreparingWatch | MediaPhase::PreparingShare | MediaPhase::Stopping => {
            StatusTone::Busy
        }
        MediaPhase::Watching | MediaPhase::Sharing => StatusTone::Active,
        MediaPhase::Failed => StatusTone::Error,
    }
}

fn peer_status(
    availability: ScreenAvailability,
    owned: Option<MediaPhase>,
    locale: Locale,
) -> (StatusTone, &'static str) {
    if let Some(phase) = owned {
        let label = match phase {
            MediaPhase::Watching => Some(text(locale, "正在观看", "Watching")),
            MediaPhase::PreparingWatch => Some(text(locale, "正在连接画面", "Opening stream")),
            MediaPhase::Stopping => Some(text(locale, "正在停止", "Stopping")),
            MediaPhase::Failed => Some(text(locale, "播放失败", "Playback failed")),
            MediaPhase::WatchEnded(_) => Some(text(locale, "播放已结束", "Playback ended")),
            _ => None,
        };
        if let Some(label) = label {
            return (media_tone(phase), label);
        }
    }
    let tone = if availability == ScreenAvailability::Available {
        StatusTone::Active
    } else {
        StatusTone::Neutral
    };
    (tone, screen_label(availability, locale))
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn pending_off_and_suspension_never_claim_healthy_discovery() {
        let mut snapshot = AppSnapshot::default();
        snapshot.runtime.begin(RuntimePhase::Ready);
        snapshot.discovery.begin(DiscoveryPhase::Scanning);
        snapshot.session.begin(SessionPhase::Listening);
        assert_eq!(
            discovery_status(&snapshot, Some(NearbyAction::TurnOff), Locale::English),
            (StatusTone::Busy, "Turning off Nearby")
        );
        snapshot.nearby_stopping = true;
        assert_eq!(
            discovery_status(&snapshot, None, Locale::English),
            (StatusTone::Busy, "Turning off Nearby")
        );
        snapshot.nearby_stopping = false;
        snapshot.runtime.begin(RuntimePhase::Suspended);
        assert_eq!(
            discovery_status(&snapshot, None, Locale::English),
            (StatusTone::Neutral, "Paused while the Mac sleeps")
        );
        snapshot.runtime.begin(RuntimePhase::Stopped);
        assert_eq!(
            discovery_status(&snapshot, None, Locale::English).0,
            StatusTone::Error
        );
        snapshot.runtime.begin(RuntimePhase::Ready);
        snapshot.discovery.begin(DiscoveryPhase::Failed);
        assert_eq!(
            discovery_status(&snapshot, None, Locale::English).0,
            StatusTone::Error
        );
        snapshot.discovery.begin(DiscoveryPhase::Stopped);
        assert_eq!(
            discovery_status(&snapshot, None, Locale::English).0,
            StatusTone::Neutral
        );
    }

    #[test]
    fn available_route_survives_discovery_loss_but_is_not_playback() {
        assert_eq!(
            peer_status(ScreenAvailability::Available, None, Locale::English),
            (StatusTone::Active, "Available")
        );
        assert_eq!(
            peer_status(ScreenAvailability::Unavailable, None, Locale::English),
            (StatusTone::Neutral, "Not shared")
        );
    }

    #[test]
    fn watch_owner_reports_startup_and_failure_even_with_available_content() {
        for (phase, tone, label) in [
            (
                MediaPhase::PreparingWatch,
                StatusTone::Busy,
                "Opening stream",
            ),
            (MediaPhase::Watching, StatusTone::Active, "Watching"),
            (MediaPhase::Failed, StatusTone::Error, "Playback failed"),
        ] {
            assert_eq!(
                peer_status(ScreenAvailability::Available, Some(phase), Locale::English),
                (tone, label)
            );
        }
    }
}

fn share_audio_selected(snapshot: &AppSnapshot, kind: capture_picker::Kind) -> bool {
    snapshot.share_system_audio
        && snapshot
            .share_selection
            .as_ref()
            .is_some_and(|s| kind.matches(s) && s.supports_system_audio())
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    #[test]
    fn sharing_disables_edits_without_hiding_selected_audio() {
        let mut snapshot = AppSnapshot {
            share_selection: Some(crate::publication::Selection::Display {
                display_id: 1,
                primary: true,
                label: "Main display".into(),
            }),
            share_system_audio: true,
            ..Default::default()
        };
        snapshot.media.begin(MediaPhase::Sharing);
        assert!(share_audio_selected(
            &snapshot,
            capture_picker::Kind::Display
        ));
        assert!(!system_audio_action_available(&snapshot));
        assert!(!share_audio_selected(
            &snapshot,
            capture_picker::Kind::Window
        ));
        snapshot.share_selection = Some(crate::publication::Selection::Window {
            window_id: 2,
            label: "Window".into(),
        });
        assert!(!share_audio_selected(
            &snapshot,
            capture_picker::Kind::Window
        ));
    }
}
