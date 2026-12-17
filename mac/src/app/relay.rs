//! Relay page composition; connection and playback remain runtime-owned.
use super::*;
use crate::relay::{Config, ConfigError, Endpoint, Phase, Selection};
use crate::runtime::MediaSource;
use egui::RichText;
use moqcast_ui::v2::{Action, ActionTone, Palette, StatusTone, notice};

#[derive(Default)]
pub(super) struct Ui {
    access: crate::relay::remember::Access,
    pub(super) memory: crate::relay::remember::ServerMemory,
    address: String,
    pub(super) prefix: String,
    pub(super) publish_pending: Option<(Generation, u64)>,
    fingerprint: String,
    error: Option<ConfigError>,
    pending: Option<Generation>,
    pin_endpoint: Option<Endpoint>,
    pin_cleared: bool,
    suppress_connect_gesture: bool,
    confirm_disconnect: Option<Generation>,
    pub(super) watch_pending: Option<(u64, Selection)>,
}

impl Ui {
    pub(super) fn from_storage(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut form = Self::default();
        form.memory.restore(
            storage,
            &mut form.address,
            &mut form.fingerprint,
            &mut form.pin_endpoint,
        );
        form
    }

    // Compare only completed edits. Invalid intermediate text is never a new endpoint.
    fn finish_address_edit(&mut self) -> bool {
        if self.fingerprint.is_empty() {
            return false;
        }
        let Ok(config) = Config::parse(&self.address, "") else {
            return false;
        };
        let endpoint = config.endpoint();
        if self
            .pin_endpoint
            .as_ref()
            .is_some_and(|old| *old != endpoint)
        {
            self.fingerprint.clear();
            self.pin_endpoint = None;
            self.pin_cleared = true;
            self.error = None;
            return true;
        }
        self.pin_endpoint = Some(endpoint);
        false
    }

    fn affects_media(&self, snapshot: &AppSnapshot) -> bool {
        let generation = snapshot.relay.lifecycle.generation();
        snapshot.relay.lifecycle.phase() == Phase::Connected
            && ((snapshot.media_owner == Some(MediaOwner::Watch)
                && matches!(&snapshot.media_source, MediaSource::Relay(s) if s.generation == generation))
                || (snapshot.media_owner == Some(MediaOwner::Share)
                    && snapshot.media_source == MediaSource::RelayShare(generation))
                || self.publish_pending.is_some_and(|(g, _)| g == generation)
                || self
                    .watch_pending
                    .as_ref()
                    .is_some_and(|(_, s)| s.generation == generation))
    }

    pub(super) fn reconcile(&mut self, snapshot: &AppSnapshot) -> bool {
        if self.pending.is_some_and(|g| {
            g != snapshot.relay.lifecycle.generation()
                || snapshot.runtime.phase() != RuntimePhase::Ready
        }) {
            self.pending = None;
        }
        if self.publish_pending.is_some_and(|(g, n)| {
            g != snapshot.relay.lifecycle.generation() || n != snapshot.relay.publish_request
        }) {
            self.publish_pending = None;
        }
        let mut navigate = false;
        if let Some((request, selection)) = &self.watch_pending
            && (*request != snapshot.relay.watch_request
                || selection.generation != snapshot.relay.lifecycle.generation())
        {
            let accepted = *request != snapshot.relay.watch_request
                && selection.generation == snapshot.relay.lifecycle.generation()
                && snapshot.media_owner == Some(MediaOwner::Watch)
                && snapshot.media_source == MediaSource::Relay(selection.clone());
            self.watch_pending = None;
            navigate = accepted && self.confirm_disconnect.is_none();
        }
        if self.confirm_disconnect != Some(snapshot.relay.lifecycle.generation())
            || !self.affects_media(snapshot)
        {
            self.confirm_disconnect = None;
        }
        navigate
    }
}

fn active_banner(
    ui: &mut egui::Ui,
    source: &str,
    path: &str,
    return_label: Option<&str>,
    stop_label: &str,
    stop_enabled: bool,
) -> (bool, bool) {
    let p = Palette::for_ui(ui);
    let mut returned = false;
    let mut stopped = false;
    egui::Frame::new()
        .fill(p.soft)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(40.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    stopped = Action {
                        label: stop_label,
                        size: egui::vec2(88.0, 40.0),
                        enabled: stop_enabled,
                        tone: ActionTone::Danger,
                    }
                    .show(ui)
                    .clicked();
                    if let Some(label) = return_label {
                        returned = Action {
                            label,
                            size: egui::vec2(88.0, 40.0),
                            enabled: true,
                            tone: ActionTone::Neutral,
                        }
                        .show(ui)
                        .clicked();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (_, dot) = ui.allocate_space(egui::vec2(8.0, 8.0));
                        ui.painter().circle_filled(dot.center(), 4.0, p.accent);
                        egui::Frame::new()
                            .fill(p.surface)
                            .stroke(egui::Stroke::new(1.0, p.border))
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(source)
                                        .size(12.0)
                                        .variation(b"wght", 500.0)
                                        .color(p.text),
                                );
                            });
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(path)
                                    .size(14.0)
                                    .variation(b"wght", 500.0)
                                    .color(p.text),
                            )
                            .halign(egui::Align::Min)
                            .truncate(),
                        )
                        .on_hover_text(path);
                    });
                });
            });
        });
    (returned, stopped)
}

impl MoqCastApp {
    pub(super) fn watch_return_page(&self, snapshot: &AppSnapshot) -> Page {
        if self.page == Page::RelayShare
            || (self.page == Page::Watch && matches!(snapshot.media_source, MediaSource::Relay(_)))
        {
            Page::Relay
        } else {
            Page::Nearby
        }
    }

    pub(super) fn relay_navigation(
        &mut self,
        root: &mut egui::Ui,
        snapshot: &AppSnapshot,
        metrics: moqcast_ui::v2::Metrics,
    ) {
        if !matches!(self.page, Page::Relay | Page::Nearby)
            || snapshot.media_owner.is_none()
            || (snapshot.media_owner == Some(MediaOwner::Share)
                && snapshot.relay_media() == (self.page == Page::Relay))
        {
            return;
        }
        egui::Panel::top("active-media-navigation")
            .frame(
                Frame::new()
                    .fill(Palette::for_ui(root).canvas)
                    .inner_margin(egui::Margin::symmetric(metrics.inset, 4)),
            )
            .show(root, |ui| {
                let relay = snapshot.relay_media();
                let source = if relay {
                    "Relay"
                } else {
                    self.text("附近设备", "Nearby")
                };
                let path = snapshot
                    .media_path
                    .as_deref()
                    .unwrap_or(self.text("屏幕共享", "Screen share"));
                let directory_has_return = self.page == Page::Relay
                    && snapshot.media_owner == Some(MediaOwner::Watch)
                    && matches!(&snapshot.media_source, MediaSource::Relay(selection) if snapshot.relay.contains(selection));
                let (returned, stopped) = active_banner(
                    ui,
                    source,
                    path,
                    (!directory_has_return).then_some(self.text("返回", "Return")),
                    self.text("停止", "Stop"),
                    snapshot.media.phase() != MediaPhase::Stopping,
                );
                if returned {
                    self.page = if snapshot.media_owner == Some(MediaOwner::Watch) {
                        Page::Watch
                    } else if relay {
                        Page::RelayShare
                    } else {
                        Page::ScreenShare
                    };
                }
                if stopped {
                    self.command_error = !if snapshot.media_owner == Some(MediaOwner::Watch) {
                        self.runtime.stop_watching(snapshot.media.generation())
                    } else {
                        self.runtime.stop_sharing(snapshot.media.generation())
                    };
                }
            });
    }

    pub(super) fn relay_page(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let connected = matches!(
            snapshot.relay.lifecycle.phase(),
            Phase::Connected | Phase::Disconnecting
        );
        let width = ui
            .available_width()
            .min(if connected { 1100.0 } else { 700.0 });
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                if connected {
                    self.s2_command_notice(ui);
                    moqcast_ui::v2::relay_connected_bar(
                        ui,
                        moqcast_ui::v2::RelayConnectedBar {
                            id: egui::Id::new("relay-connected-address-copy"),
                            status_label: if snapshot.relay.lifecycle.phase()
                                == Phase::Disconnecting
                            {
                                self.text("正在断开", "Disconnecting")
                            } else {
                                snapshot.relay.access_label(self.locale == Locale::Chinese)
                            },
                            server: &snapshot.relay.server,
                            copied_feedback: self.text("✓ 已复制到粘贴板", "✓ Copied to clipboard"),
                            copy_hint: self
                                .text("点击复制服务器地址", "Click to copy server address"),
                            copy_a11y_label: self
                                .text("复制 Relay 服务器地址", "Copy Relay server address"),
                        },
                        |ui| self.connection_action(ui, snapshot, false),
                    );
                    if let Some(error) = &snapshot.relay.error {
                        notice(ui, StatusTone::Error, error);
                    }
                    if snapshot.relay.lifecycle.phase() == Phase::Connected {
                        ui.add_space(12.0);
                        self.local_share_strip(ui, snapshot);
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(self.text("共享列表", "Shared broadcasts"))
                                    .size(16.0)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(snapshot.relay.entries.len().to_string())
                                    .size(12.0)
                                    .color(Palette::for_ui(ui).muted),
                            );
                        });
                        ui.add_space(8.0);
                        Palette::for_ui(ui).card().inner_margin(12).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            self.directory(ui, snapshot);
                        });
                    }
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("relay-connection-form")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            Palette::for_ui(ui).card().inner_margin(24).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.heading(self.text("连接 Relay", "Connect to Relay"));
                                self.s2_command_notice(ui);
                                self.connection_form(ui, snapshot);
                                if let Some(error) = &snapshot.relay.error {
                                    notice(ui, StatusTone::Error, error);
                                }
                            });
                        });
                }
                self.disconnect_confirmation(ui, snapshot);
            });
        });
    }

    fn connection_form(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let editable = matches!(
            snapshot.relay.lifecycle.phase(),
            Phase::Disconnected | Phase::Failed
        ) && self.relay_ui.pending.is_none();
        self.relay_ui.access.show(
            ui,
            self.locale == Locale::Chinese,
            editable,
            &mut self.relay_ui.error,
        );
        if self.relay_ui.access.pro {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.connection_action(ui, snapshot, editable);
            });
            return;
        }
        let error = self.relay_ui.error.map(|error| match error {
            ConfigError::Authorization | ConfigError::Expired => self.text(
                "请在 MoQ Pro 中粘贴授权",
                "Paste authorization in MoQ Pro instead",
            ),
            ConfigError::Url => self.text("请输入有效的服务器地址", "Enter a valid server URL"),
            ConfigError::Scheme => self.text(
                "使用 https:// 或 moqt:// 地址，不包含用户名或 # 片段",
                "Use https:// or moqt:// without user information or a fragment",
            ),
            ConfigError::Fingerprint => self.text(
                "证书指纹须为 SHA-256 十六进制值",
                "Certificate pin must be a hex-encoded SHA-256 fingerprint",
            ),
        });
        let address_label = self.text("服务器地址", "Server URL");
        let address_error = if self.relay_ui.error == Some(ConfigError::Fingerprint) {
            None
        } else {
            error
        };
        let field = moqcast_ui::v2::TextField {
            id: egui::Id::new("relay-address"),
            label: address_label,
            hint: "moqt://relay.example/",
            enabled: editable,
            error: address_error,
        };
        let (address, save) = self.relay_ui.memory.address_field(
            ui,
            self.locale == Locale::Chinese,
            field,
            &mut self.relay_ui.address,
            &self.relay_ui.fingerprint,
            self.relay_ui.pin_endpoint.as_ref(),
        );
        if address.changed() {
            self.relay_ui.error = None;
        }
        if editable && (address.lost_focus() || save) && self.relay_ui.finish_address_edit() {
            self.relay_ui.suppress_connect_gesture = true;
        }
        if save {
            self.relay_ui.error = self
                .relay_ui
                .memory
                .save_form(
                    &self.relay_ui.address,
                    &mut self.relay_ui.fingerprint,
                    &mut self.relay_ui.pin_endpoint,
                    &mut self.relay_ui.pin_cleared,
                )
                .err();
        }
        let pin_set = !self.relay_ui.fingerprint.trim().is_empty()
            && moq_tokio::tls::parse_fingerprint(self.relay_ui.fingerprint.trim()).is_ok();
        let title = self.text("证书校验", "Certificate verification");
        let badge = pin_set.then_some(self.text("已设置", "Set"));
        ui.add_enabled_ui(editable, |ui| {
            moqcast_ui::v2::disclosure_with_badge(
                ui,
                egui::Id::new("relay-pin-section"),
                title,
                badge,
                self.relay_ui.error == Some(ConfigError::Fingerprint),
                |ui| {
                    let label = self.text(
                        "SHA-256 证书指纹（留空使用系统信任）",
                        "SHA-256 certificate pin (empty for system trust)",
                    );
                    if (moqcast_ui::v2::TextField {
                        id: egui::Id::new("relay-fingerprint"),
                        label,
                        hint: "",
                        enabled: true,
                        error: if self.relay_ui.error == Some(ConfigError::Fingerprint) {
                            error
                        } else {
                            None
                        },
                    })
                    .show(ui, &mut self.relay_ui.fingerprint)
                    .changed()
                    {
                        self.relay_ui.error = None;
                        self.relay_ui.pin_cleared = false;
                        self.relay_ui.pin_endpoint = Config::parse(&self.relay_ui.address, "")
                            .ok()
                            .map(|c| c.endpoint());
                    }
                    if !self.relay_ui.fingerprint.is_empty()
                        && (Action {
                            label: self.text("清空指纹", "Clear pin"),
                            size: egui::vec2(118.0, 40.0),
                            enabled: editable,
                            tone: ActionTone::Neutral,
                        })
                        .show(ui)
                        .clicked()
                    {
                        self.relay_ui.fingerprint.clear();
                        self.relay_ui.pin_endpoint = None;
                        self.relay_ui.error = None;
                        self.relay_ui.pin_cleared = false;
                    }
                },
            );
        });
        if self.relay_ui.pin_cleared {
            notice(ui, StatusTone::Warning, self.text("服务器已更改，旧指纹已清除。请核对证书后再连接。", "Server changed. The old pin was cleared. Check the certificate before connecting."));
        }
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.connection_action(ui, snapshot, editable);
                if snapshot.relay.lifecycle.phase() == Phase::Connecting {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        notice(ui, StatusTone::Busy, self.text("正在连接…", "Connecting…"));
                    });
                }
            });
        });
        if !ui.input(|i| i.pointer.any_down()) {
            self.relay_ui.suppress_connect_gesture = false;
        }
    }

    fn connection_action(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot, editable: bool) {
        let phase = snapshot.relay.lifecycle.phase();
        let label = match phase {
            Phase::Connecting => self.text("取消连接", "Cancel connection"),
            Phase::Connected => self.text("断开", "Disconnect"),
            Phase::Disconnecting => self.text("正在断开", "Disconnecting"),
            Phase::Disconnected | Phase::Failed => self.text("连接", "Connect"),
        };
        let action = Action {
            label,
            size: if matches!(phase, Phase::Connected | Phase::Disconnecting) {
                egui::vec2(96.0, 34.0)
            } else {
                egui::vec2(146.0, 40.0)
            },
            enabled: phase != Phase::Disconnecting
                && self.relay_ui.pending.is_none()
                && snapshot.runtime.phase() == RuntimePhase::Ready,
            tone: match phase {
                Phase::Connected => ActionTone::Danger,
                Phase::Connecting | Phase::Disconnecting => ActionTone::Neutral,
                Phase::Disconnected | Phase::Failed => ActionTone::Primary,
            },
        };
        let response = if matches!(phase, Phase::Disconnected | Phase::Failed) {
            action.show_relay_connect(ui)
        } else {
            action.show(ui)
        };
        if response.clicked() {
            if editable {
                if !self.relay_ui.access.pro
                    && (self.relay_ui.suppress_connect_gesture
                        || self.relay_ui.finish_address_edit())
                {
                    return;
                }
                match self
                    .relay_ui
                    .access
                    .config(&self.relay_ui.address, &self.relay_ui.fingerprint)
                {
                    Ok(config) => {
                        self.command_error = !self.runtime.connect_relay(config);
                        if !self.command_error {
                            self.relay_ui.pin_cleared = false;
                            self.relay_ui.pending = Some(snapshot.relay.lifecycle.generation());
                            self.relay_ui.error = None;
                        }
                    }
                    Err(error) => {
                        self.relay_ui.error = Some(error);
                        if error == ConfigError::Fingerprint {
                            ui.memory_mut(|memory| {
                                memory.request_focus(egui::Id::new("relay-fingerprint"))
                            });
                        }
                    }
                }
            } else if self.relay_ui.affects_media(snapshot) {
                self.relay_ui.confirm_disconnect = Some(snapshot.relay.lifecycle.generation());
            } else {
                self.disconnect_relay(snapshot);
            }
        }
    }

    fn disconnect_confirmation(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        if self.relay_ui.confirm_disconnect == Some(snapshot.relay.lifecycle.generation())
            && self.relay_ui.affects_media(snapshot)
        {
            let response = egui::Modal::new(egui::Id::new("disconnect-relay"))
                .frame(Palette::for_ui(ui).dialog())
                .show(ui.ctx(), |ui| {
                    ui.set_width((ui.ctx().content_rect().width() - 96.0).clamp(240.0, 412.0));
                    if moqcast_ui::v2::dialog_header(
                        ui,
                        self.text("断开 Relay？", "Disconnect Relay?"),
                        self.text("关闭弹窗", "Close dialog"),
                    )
                    .clicked()
                    {
                        self.relay_ui.confirm_disconnect = None;
                    }
                    let sharing = matches!(snapshot.media_source, MediaSource::RelayShare(_))
                        || self.relay_ui.publish_pending.is_some();
                    let p = Palette::for_ui(ui);
                    ui.add(
                        egui::Label::new(
                            RichText::new(if sharing {
                                self.text(
                                    "将停止当前共享并从 Relay 撤回广播。",
                                    "Sharing will stop and the broadcast will be withdrawn.",
                                )
                            } else {
                                self.text(
                                    "这会停止当前 Relay 观看。附近设备设置保持不变。",
                                    "This stops Relay playback. Your Nearby setting stays the same.",
                                )
                            })
                            .size(14.0)
                            .color(p.muted),
                        )
                        .wrap(),
                    );
                    let actions = moqcast_ui::v2::confirm_dialog_actions(
                        ui,
                        self.text("取消", "Cancel"),
                        self.text("停止并断开", "Stop and disconnect"),
                        144.0,
                    );
                    if actions.confirmed {
                        self.relay_ui.confirm_disconnect = None;
                        self.disconnect_relay(snapshot);
                    } else if actions.cancelled {
                        self.relay_ui.confirm_disconnect = None;
                    }
                });
            if response.should_close() {
                self.relay_ui.confirm_disconnect = None;
            }
        }
    }

    fn directory(&mut self, ui: &mut egui::Ui, snapshot: &AppSnapshot) {
        let p = Palette::for_ui(ui);
        if snapshot.relay.entries.is_empty() {
            // The pinned SDK has no directory-complete signal. Silence is not an empty or refused directory.
            let empty_height = ui.available_height().clamp(120.0, 152.0);
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), empty_height),
                egui::Sense::hover(),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.add_space(((empty_height - 92.0) * 0.5).max(8.0));
                    let (_, icon_rect) = ui.allocate_space(egui::vec2(36.0, 36.0));
                    moqcast_ui::v2::monitor(ui, icon_rect, p.muted);
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            self.text("当前未发现共享", "No broadcasts found at the moment"),
                        )
                        .size(15.0)
                        .variation(b"wght", 500.0)
                        .color(p.text),
                    );
                },
            );
            return;
        }
        ui.add_space(8.0);
        let max_height = ui.available_height().clamp(72.0, 480.0);
        egui::ScrollArea::vertical()
            .id_salt("relay-broadcasts")
            .max_height(max_height)
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                for (index, (path, revision)) in snapshot.relay.entries.iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    let selection = Selection {
                        generation: snapshot.relay.lifecycle.generation(),
                        path: path.clone(),
                        revision: *revision,
                    };
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let current = snapshot.media_owner == Some(MediaOwner::Watch)
                                && snapshot.media_source == MediaSource::Relay(selection.clone());
                            let action = Action {
                                label: if current {
                                    self.text("返回播放", "Return to player")
                                } else {
                                    self.text("观看", "Watch")
                                },
                                size: egui::vec2(112.0, 36.0),
                                enabled: current
                                    || (self.relay_ui.pending.is_none()
                                        && self.relay_ui.watch_pending.is_none()
                                        && self.relay_ui.publish_pending.is_none()
                                        && !self.picker_pending
                                        && snapshot.can_watch_relay(&selection)),
                                tone: ActionTone::Primary,
                            };
                            if ui
                                .push_id((selection.generation.value(), *revision), |ui| {
                                    action.show(ui)
                                })
                                .inner
                                .clicked()
                            {
                                if current {
                                    self.page = Page::Watch;
                                } else {
                                    self.request_media(
                                        MediaIntent::WatchRelay(selection),
                                        snapshot,
                                    );
                                }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let (_, rect) = ui.allocate_space(egui::vec2(30.0, 32.0));
                                moqcast_ui::v2::monitor(ui, rect, p.muted);
                                ui.add(
                                    egui::Label::new(RichText::new(path).monospace()).truncate(),
                                )
                                .on_hover_text(path);
                            });
                        });
                    });
                }
            });
    }

    fn disconnect_relay(&mut self, snapshot: &AppSnapshot) {
        self.command_error = !self
            .runtime
            .disconnect_relay(snapshot.relay.lifecycle.generation());
        if !self.command_error {
            self.relay_ui.pending = Some(snapshot.relay.lifecycle.generation());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_follows_tls_endpoint_across_completed_edits() {
        for changed in [
            "https://example.com/a",
            "moqt://peer.example/b",
            "moqt://example.com:4443/a",
        ] {
            let mut ui = Ui {
                address: "moqt://EXAMPLE.com/a?token=one".into(),
                fingerprint: "ab".repeat(32),
                ..Default::default()
            };
            assert!(!ui.finish_address_edit());
            ui.address = "moqt://".into();
            assert!(!ui.finish_address_edit());
            ui.address = "moqt://example.com:443/b?token=two".into();
            assert!(!ui.finish_address_edit());
            assert_eq!(ui.fingerprint.len(), 64);
            ui.address = changed.into();
            assert!(ui.finish_address_edit());
            assert!(ui.fingerprint.is_empty() && ui.pin_cleared);
            assert!(!ui.finish_address_edit());
        }
    }

    #[test]
    fn disconnect_confirmation_covers_queued_watch_and_expires_on_replacement() {
        let mut snapshot = AppSnapshot::default();
        let generation = snapshot.relay.lifecycle.begin(Phase::Connected);
        let selection = Selection {
            generation,
            path: "sample".into(),
            revision: 1,
        };
        let mut ui = Ui {
            watch_pending: Some((0, selection.clone())),
            ..Default::default()
        };
        assert!(ui.affects_media(&snapshot));
        ui.confirm_disconnect = Some(generation);
        snapshot.media_source = MediaSource::Relay(selection);
        snapshot.media_owner = Some(MediaOwner::Watch);
        snapshot.relay.watch_request = 1;
        assert!(!ui.reconcile(&snapshot));
        assert_eq!(ui.confirm_disconnect, Some(generation));
        snapshot.relay.lifecycle.begin(Phase::Connected);
        assert!(!ui.reconcile(&snapshot));
        assert!(ui.confirm_disconnect.is_none());
        snapshot.media_source = MediaSource::Nearby;
        assert!(!ui.affects_media(&snapshot));
    }

    #[test]
    fn refused_connection_can_be_retried_without_editing_the_form() {
        let (mut app, mut received) = crate::app::tests::layout::app();
        let mut snapshot = AppSnapshot::default();
        snapshot.runtime.begin(RuntimePhase::Ready);
        app.relay_ui.address = "moqt://localhost/".into();
        while app.runtime.stop_watching(snapshot.media.generation()) {}
        let ctx = egui::Context::default();
        let render = |app: &mut MoqCastApp, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default()
                        .show(root, |ui| app.connection_action(ui, &snapshot, true));
                },
            );
            output.textures_delta.clear();
            output
        };
        let output = render(&mut app, vec![]);
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == "Connect" => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                }
                _ => None,
            })
            .unwrap();
        for accepted in [false, true] {
            for pressed in [true, false] {
                let _ = render(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert_eq!(app.command_error, !accepted);
            assert_eq!(app.relay_ui.pending.is_some(), accepted);
            assert!(received());
            while received() {}
        }
    }

    #[test]
    fn invalid_pin_is_visible_when_certificate_section_was_collapsed() {
        let (mut app, _commands) = crate::app::tests::layout::app();
        app.relay_ui.address = "moqt://localhost/".into();
        app.relay_ui.fingerprint = "invalid".into();
        app.relay_ui.error = Config::parse(&app.relay_ui.address, &app.relay_ui.fingerprint).err();
        let ctx = egui::Context::default();
        moqcast_ui::v2::install(&ctx);
        let snapshot = AppSnapshot::default();
        let mut visible = false;
        for _ in 0..3 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |root| {
                egui::CentralPanel::default().show(root, |ui| app.relay_page(ui, &snapshot));
            });
            visible = output.shapes.iter().any(|s| {
                matches!(&s.shape, egui::epaint::Shape::Text(t)
                if t.galley.job.text.contains("Certificate pin must"))
            });
            output.textures_delta.clear();
        }
        assert!(
            visible,
            "pin validation must not disappear inside a collapsed section"
        );
    }

    #[test]
    fn collapsed_certificate_section_exposes_pin_status_in_accesskit() {
        let valid_pin = "ab".repeat(32);
        for (locale, plain_label, badge_label) in [
            (Locale::Chinese, "证书校验", "证书校验 · 已设置"),
            (
                Locale::English,
                "Certificate verification",
                "Certificate verification · Set",
            ),
        ] {
            for pin_set in [false, true] {
                let (mut app, _commands) = crate::app::tests::layout::app();
                app.locale = locale;
                app.relay_ui.address = "moqt://localhost/".into();
                if pin_set {
                    app.relay_ui.fingerprint = valid_pin.clone();
                }
                let ctx = egui::Context::default();
                moqcast_ui::v2::install(&ctx);
                ctx.enable_accesskit();
                let snapshot = AppSnapshot::default();
                let mut output = ctx.run_ui(egui::RawInput::default(), |root| {
                    egui::CentralPanel::default().show(root, |ui| app.relay_page(ui, &snapshot));
                });
                let update = output
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .expect("AccessKit update must be present");
                let labels: Vec<&str> = update
                    .nodes
                    .iter()
                    .filter(|(_, node)| node.role() == egui::accesskit::Role::Button)
                    .filter_map(|(_, node)| node.label())
                    .collect();
                let expected = if pin_set { badge_label } else { plain_label };
                assert!(
                    labels.contains(&expected),
                    "locale={locale:?} pin_set={pin_set}: expected {expected:?} in {labels:?}"
                );
                if !pin_set {
                    assert!(
                        !labels.contains(&badge_label),
                        "locale={locale:?} unset pin must not advertise {badge_label:?}"
                    );
                }
                output.textures_delta.clear();
            }
        }
    }

    #[test]
    fn watch_navigation_waits_for_acceptance_and_releases_rejected_click() {
        let mut snapshot = AppSnapshot::default();
        let generation = snapshot.relay.lifecycle.begin(Phase::Connected);
        let selection = Selection {
            generation,
            path: "test/one".into(),
            revision: 1,
        };
        let mut ui = Ui {
            watch_pending: Some((0, selection.clone())),
            ..Default::default()
        };
        assert!(!ui.reconcile(&snapshot));
        assert!(ui.watch_pending.is_some());
        snapshot.relay.watch_request = 1;
        snapshot.relay.error = Some("withdrawn".into());
        assert!(!ui.reconcile(&snapshot));
        assert!(ui.watch_pending.is_none());
        ui.watch_pending = Some((1, selection.clone()));
        snapshot.relay.watch_request = 2;
        snapshot.media_owner = Some(MediaOwner::Watch);
        snapshot.media_source = MediaSource::Relay(selection);
        assert!(ui.reconcile(&snapshot));
        assert!(ui.watch_pending.is_none());
        let MediaSource::Relay(selection) = snapshot.media_source.clone() else {
            unreachable!()
        };
        ui.watch_pending = Some((snapshot.relay.watch_request, selection));
        snapshot.relay.lifecycle.begin(Phase::Disconnected);
        assert!(!ui.reconcile(&snapshot));
        assert!(ui.watch_pending.is_none());
    }
}

#[cfg(test)]
mod publish_confirmation_tests {
    use super::*;

    #[test]
    fn queued_and_running_publication_require_confirmation_only_for_their_connection() {
        let mut state = Ui::default();
        let mut s = AppSnapshot::default();
        let connection = s.relay.lifecycle.begin(Phase::Connected);
        state.publish_pending = Some((connection, s.relay.publish_request));
        assert!(state.affects_media(&s));
        state.confirm_disconnect = Some(connection);
        s.relay.publish_request += 1;
        s.media_source = MediaSource::RelayShare(connection);
        s.media_owner = Some(MediaOwner::Share);
        state.reconcile(&s);
        assert!(state.publish_pending.is_none());
        assert_eq!(state.confirm_disconnect, Some(connection));
        s.relay.lifecycle.begin(Phase::Connected);
        state.reconcile(&s);
        assert!(state.confirm_disconnect.is_none());
        assert!(!state.affects_media(&s));
    }
}
