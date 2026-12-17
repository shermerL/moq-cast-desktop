//! Native Relay form and directory for desktop supervisors.
use super::{
    Command, Config, ConfigError, Endpoint, Generation, MediaRoute, Phase, PublishPrefix,
    Selection, Snapshot,
};
use eframe::egui;
use moqcast_ui::v2::{self, Action, ActionTone, Palette, StatusTone, notice};
pub(crate) enum ActionRequest {
    Command(Command),
    Share,
    Player,
}
/// The platform owns the media lifecycle and its localized projection.
#[derive(Clone, Copy)]
pub(crate) struct LocalDevice<'a> {
    pub(crate) name: &'a str,
    pub(crate) active: bool,
    pub(crate) status: (StatusTone, &'a str),
}

#[derive(Default)]
pub(crate) struct Ui {
    access: super::remember::Access,
    pub(crate) memory: crate::relay::remember::ServerMemory,
    address: String,
    pub(crate) prefix: String,
    pub(crate) publish_pending: Option<(Generation, u64)>,
    fingerprint: String,
    error: Option<ConfigError>,
    pending: Option<Generation>,
    pin_endpoint: Option<Endpoint>,
    pin_cleared: bool,
    suppress_connect_gesture: bool,
    confirm_disconnect: Option<Generation>,
    pub(crate) watch_pending: Option<(u64, Selection)>,
}

impl Ui {
    pub(crate) fn from_storage(storage: Option<&dyn eframe::Storage>) -> Self {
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

    pub(crate) fn queued(&mut self, command: &Command, relay: &Snapshot) {
        match command {
            Command::Connect(_) | Command::Disconnect(_) => {
                self.pending = Some(relay.lifecycle.generation())
            }
            Command::Watch(selection) => {
                self.watch_pending = Some((relay.watch_request, selection.clone()))
            }
            _ => {}
        }
    }

    pub(crate) fn reconcile(&mut self, relay: &Snapshot, route: &MediaRoute, active: bool) -> bool {
        let generation = relay.lifecycle.generation();
        if self.pending.is_some_and(|g| g != generation) {
            self.pending = None;
        }
        if self.confirm_disconnect.is_some_and(|g| g != generation) {
            self.confirm_disconnect = None;
        }
        if self
            .publish_pending
            .is_some_and(|(g, n)| g != generation || n != relay.publish_request)
        {
            self.publish_pending = None;
        }
        let mut navigate = false;
        if let Some((n, selection)) = &self.watch_pending
            && (selection.generation != generation || *n != relay.watch_request)
        {
            navigate = matches!(route, MediaRoute::Watching(s, _) if s == selection)
                && active
                && self.confirm_disconnect.is_none();
            self.watch_pending = None;
        }
        if !(active && route.is_relay())
            && self.watch_pending.is_none()
            && self.publish_pending.is_none()
        {
            self.confirm_disconnect = None;
        }
        navigate
    }
    pub(crate) fn prefix_input(
        &mut self,
        ui: &mut egui::Ui,
        relay: &Snapshot,
        chinese: bool,
        editable: bool,
    ) -> Option<PublishPrefix> {
        let text = |zh, en| if chinese { zh } else { en };
        let invalid = !self.prefix.is_empty() && PublishPrefix::parse(&self.prefix).is_none();
        (v2::TextField {
            id: egui::Id::new("relay-prefix"),
            label: text("发布前缀", "Publication prefix"),
            hint: "screen",
            enabled: editable,
            error: invalid.then(|| text("请输入有效的相对前缀", "Enter a valid relative prefix")),
        })
        .show(ui, &mut self.prefix);
        let prefix = PublishPrefix::parse(&self.prefix)?;
        if !relay.allows_prefix(&self.prefix) {
            notice(
                ui,
                StatusTone::Error,
                text("未获此路径发布权限", "No publication grant for this prefix"),
            );
            return None;
        }
        Some(prefix)
    }

    pub(crate) fn page(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
        relay: &Snapshot,
        route: &MediaRoute,
        local: LocalDevice<'_>,
    ) -> Option<ActionRequest> {
        let area = ui.available_rect_before_wrap();
        let width = area
            .width()
            .min(if relay.lifecycle.phase() == Phase::Connected {
                1040.0
            } else {
                680.0
            });
        let column = egui::Rect::from_min_size(
            egui::pos2(area.center().x - width / 2.0, area.top()),
            egui::vec2(width, area.height()),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("relay-body")
                .auto_shrink([false, true])
                .show(ui, |ui| self.contents(ui, chinese, relay, route, local))
                .inner
        })
        .inner
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
        relay: &Snapshot,
        route: &MediaRoute,
        local: LocalDevice<'_>,
    ) -> Option<ActionRequest> {
        let LocalDevice {
            name: device,
            active,
            status,
        } = local;
        let text = |zh, en| if chinese { zh } else { en };
        let mut result = None;
        let generation = relay.lifecycle.generation();
        let palette = Palette::for_ui(ui);
        let phase = relay.lifecycle.phase();
        if phase != Phase::Connected {
            palette.card().inner_margin(18).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.heading(text("连接 Relay", "Connect to Relay"));
                ui.add_space(8.0);
                let editable =
                    matches!(phase, Phase::Disconnected | Phase::Failed) && self.pending.is_none();
                self.connection_fields(ui, chinese, editable);
                let label = if phase == Phase::Connecting {
                    text("取消连接", "Cancel connection")
                } else {
                    text("连接", "Connect")
                };
                ui.add_space(8.0);
                if ui
                    .horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let action = Action {
                                label,
                                size: egui::vec2(144.0, 40.0),
                                enabled: editable
                                    || phase == Phase::Connecting && self.pending.is_none(),
                                tone: ActionTone::Accent,
                            };
                            if phase == Phase::Connecting {
                                action.show(ui)
                            } else {
                                action.show_relay_connect(ui)
                            }
                            .clicked()
                        })
                        .inner
                    })
                    .inner
                {
                    if phase == Phase::Connecting {
                        result = Some(ActionRequest::Command(Command::Disconnect(generation)));
                    } else if self.access.pro
                        || (!self.suppress_connect_gesture && !self.finish_address_edit())
                    {
                        match self.access.config(&self.address, &self.fingerprint) {
                            Ok(config) => {
                                result = Some(ActionRequest::Command(Command::Connect(config)))
                            }
                            Err(error) => {
                                self.error = Some(error);
                                if error == ConfigError::Fingerprint {
                                    ui.memory_mut(|m| {
                                        m.request_focus(egui::Id::new("relay-fingerprint"))
                                    });
                                }
                            }
                        }
                    }
                }
                if !ui.input(|i| i.pointer.any_down()) {
                    self.suppress_connect_gesture = false;
                }
                if let Some(e) = &relay.error {
                    notice(ui, StatusTone::Error, e);
                }
            });
            return result;
        }
        let available = self.pending.is_none()
            && !active
            && self.publish_pending.is_none()
            && self.watch_pending.is_none();
        v2::relay_connected_bar(
            ui,
            v2::RelayConnectedBar {
                id: egui::Id::new("relay-connected-address-copy"),
                status_label: relay.access_label(chinese),
                server: &relay.server,
                copied_feedback: text("✓ 已复制到粘贴板", "✓ Copied to clipboard"),
                copy_hint: text("点击复制服务器地址", "Click to copy server address"),
                copy_a11y_label: text("复制 Relay 服务器地址", "Copy Relay server address"),
            },
            |ui| {
                if (Action {
                    label: text("断开", "Disconnect"),
                    size: egui::vec2(84.0, 40.0),
                    enabled: self.pending.is_none(),
                    tone: ActionTone::Danger,
                })
                .show(ui)
                .clicked()
                {
                    if active && route.is_relay()
                        || self.watch_pending.is_some()
                        || self.publish_pending.is_some()
                    {
                        self.confirm_disconnect = Some(generation);
                    } else {
                        result = Some(ActionRequest::Command(Command::Disconnect(generation)));
                    }
                }
            },
        );
        ui.add_space(10.0);
        let publication = match route {
            MediaRoute::Publishing { connection, path } if active && *connection == generation => {
                Some(path)
            }
            _ => None,
        };
        let mut local_card = palette.card().inner_margin(16);
        if publication.is_some() {
            local_card = local_card.stroke(egui::Stroke::new(1.0, palette.accent));
        }
        local_card.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(text("本机", "This computer"))
                    .size(14.0)
                    .color(palette.muted),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if publication.is_some()
                        && (Action {
                            label: text("停止", "Stop"),
                            size: egui::vec2(72.0, 40.0),
                            enabled: self.pending.is_none(),
                            tone: ActionTone::Danger,
                        })
                        .show(ui)
                        .clicked()
                    {
                        result = Some(ActionRequest::Command(Command::Stop(route.clone())));
                    }
                    let label = if publication.is_some() {
                        text("管理共享", "Manage sharing")
                    } else {
                        text("共享到 Relay…", "Share to Relay…")
                    };
                    if v2::action(
                        ui,
                        label,
                        egui::vec2(148.0, 40.0),
                        available || publication.is_some(),
                    )
                    .clicked()
                    {
                        result = Some(ActionRequest::Share);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let (_, rect) = ui.allocate_space(egui::vec2(40.0, 48.0));
                        v2::monitor(ui, rect, palette.accent);
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(device).strong()).truncate(),
                            )
                            .on_hover_text(device);
                            let (tone, label) = status;
                            ui.horizontal(|ui| {
                                tone.indicator(ui);
                                let prefix = publication
                                    .and_then(|path| path.rsplit_once('/'))
                                    .map(|(p, _)| p);
                                let status = if let Some(prefix) = prefix {
                                    format!("{label} · {prefix}")
                                } else {
                                    label.to_owned()
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&status).color(tone.color(palette)),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(status);
                            });
                        });
                    });
                })
            });
        });
        ui.add_space(10.0);
        palette.card().inner_margin(16).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong(text("共享目录", "Shared broadcasts"));
                ui.weak(relay.entries.len().to_string());
            });
            if relay.entries.is_empty() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    let (_, rect) = ui.allocate_space(egui::vec2(32.0, 32.0));
                    v2::monitor(ui, rect, palette.muted);
                    ui.label(
                        egui::RichText::new(text("当前未发现共享", "No broadcasts found"))
                            .color(palette.muted),
                    );
                });
                ui.add_space(12.0);
            }
            for (path, revision) in &relay.entries {
                ui.separator();
                let selected = Selection {
                    generation,
                    path: path.clone(),
                    revision: *revision,
                };
                let current =
                    active && matches!(route, MediaRoute::Watching(s, _) if s == &selected);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if current {
                            text("返回播放器", "Return to player")
                        } else {
                            text("观看", "Watch")
                        };
                        if ui
                            .push_id((generation.value(), *revision), |ui| {
                                v2::action(ui, label, egui::vec2(128.0, 40.0), available || current)
                            })
                            .inner
                            .clicked()
                        {
                            result = Some(if current {
                                ActionRequest::Player
                            } else {
                                ActionRequest::Command(Command::Watch(selected))
                            });
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let (_, rect) = ui.allocate_space(egui::vec2(34.0, 40.0));
                            v2::monitor(ui, rect, palette.muted);
                            ui.add(egui::Label::new(path.as_str()).truncate())
                                .on_hover_text(path);
                        });
                    })
                });
            }
        });
        if self.confirm_disconnect == Some(generation) {
            let modal = egui::Modal::new("relay-disconnect".into())
                .frame(palette.dialog())
                .show(ui.ctx(), |ui| {
                    ui.set_width((ui.ctx().content_rect().width() - 96.0).clamp(240.0, 412.0));
                    let close = v2::dialog_header(
                        ui,
                        text("断开 Relay？", "Disconnect Relay?"),
                        text("关闭弹窗", "Close dialog"),
                    )
                    .clicked();
                    ui.label(text(
                        "断开会结束本场 Relay 媒体。",
                        "Disconnecting will stop this Relay session.",
                    ));
                    let actions = v2::confirm_dialog_actions(
                        ui,
                        text("取消", "Cancel"),
                        text("停止并断开", "Stop and disconnect"),
                        164.0,
                    );
                    (close || actions.cancelled, actions.confirmed)
                });
            if modal.inner.1 {
                self.confirm_disconnect = None;
                result = Some(ActionRequest::Command(Command::Disconnect(generation)));
            } else if modal.inner.0 || modal.should_close() {
                self.confirm_disconnect = None;
            }
        }
        result
    }

    fn connection_fields(&mut self, ui: &mut egui::Ui, chinese: bool, editable: bool) {
        let text = |zh, en| if chinese { zh } else { en };
        self.access.show(ui, chinese, editable, &mut self.error);
        if self.access.pro {
            return;
        }
        let error = self.error.map(|error| match error {
            ConfigError::Authorization | ConfigError::Expired => text(
                "请在 MoQ Pro 中粘贴授权",
                "Paste authorization in MoQ Pro instead",
            ),
            ConfigError::Url => text("请输入有效的服务器地址", "Enter a valid server URL"),
            ConfigError::Scheme => text(
                "使用 https:// 或 moqt:// 地址，不包含用户名或 # 片段",
                "Use https:// or moqt:// without user information or a fragment",
            ),
            ConfigError::Fingerprint => text(
                "证书指纹须为 SHA-256 十六进制值",
                "Certificate pin must be a hex-encoded SHA-256 fingerprint",
            ),
        });
        let address_label = text("服务器地址", "Server URL");
        let address_error = if self.error == Some(ConfigError::Fingerprint) {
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
        let (address, save) = self.memory.address_field(
            ui,
            chinese,
            field,
            &mut self.address,
            &self.fingerprint,
            self.pin_endpoint.as_ref(),
        );
        if address.changed() {
            self.error = None;
        }
        if editable && (address.lost_focus() || save) && self.finish_address_edit() {
            self.suppress_connect_gesture = true;
        }
        if save {
            self.error = self
                .memory
                .save_form(
                    &self.address,
                    &mut self.fingerprint,
                    &mut self.pin_endpoint,
                    &mut self.pin_cleared,
                )
                .err();
        }
        let pin_set = !self.fingerprint.trim().is_empty()
            && moq_tokio::tls::parse_fingerprint(self.fingerprint.trim()).is_ok();
        let title = text("证书校验", "Certificate verification");
        let badge = pin_set.then_some(text("已设置", "Set"));
        ui.add_enabled_ui(editable, |ui| {
            v2::disclosure_with_badge(
                ui,
                egui::Id::new("relay-pin-section"),
                title,
                badge,
                self.error == Some(ConfigError::Fingerprint),
                |ui| {
                    let label = text(
                        "SHA-256 证书指纹（留空使用系统信任）",
                        "SHA-256 certificate pin (empty for system trust)",
                    );
                    if (moqcast_ui::v2::TextField {
                        id: egui::Id::new("relay-fingerprint"),
                        label,
                        hint: "",
                        enabled: true,
                        error: if self.error == Some(ConfigError::Fingerprint) {
                            error
                        } else {
                            None
                        },
                    })
                    .show(ui, &mut self.fingerprint)
                    .changed()
                    {
                        self.error = None;
                        self.pin_cleared = false;
                        self.pin_endpoint =
                            Config::parse(&self.address, "").ok().map(|c| c.endpoint());
                    }
                    if !self.fingerprint.is_empty()
                        && (Action {
                            label: text("清空指纹", "Clear pin"),
                            size: egui::vec2(118.0, 40.0),
                            enabled: editable,
                            tone: ActionTone::Neutral,
                        })
                        .show(ui)
                        .clicked()
                    {
                        self.fingerprint.clear();
                        self.pin_endpoint = None;
                        self.error = None;
                        self.pin_cleared = false;
                    }
                },
            );
        });
        if self.pin_cleared {
            notice(
                ui,
                StatusTone::Warning,
                text(
                    "服务器已更改，旧指纹已清除。请核对证书后再连接。",
                    "Server changed. The old pin was cleared. Check the certificate before connecting.",
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the same form and modal used by both desktop supervisors.
    fn frame(
        form: &mut Ui,
        ctx: &egui::Context,
        state: &Snapshot,
        events: Vec<egui::Event>,
        chinese: bool,
    ) -> (egui::FullOutput, Option<ActionRequest>) {
        let mut action = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1040.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| {
                    action = form.page(
                        ui,
                        chinese,
                        state,
                        &MediaRoute::Nearby,
                        LocalDevice {
                            name: "Test computer",
                            active: false,
                            status: (StatusTone::Neutral, "Idle"),
                        },
                    );
                });
            },
        );
        output.textures_delta.clear();
        (output, action)
    }

    fn click(
        form: &mut Ui,
        ctx: &egui::Context,
        state: &Snapshot,
        label: &str,
    ) -> Option<ActionRequest> {
        let (out, _) = frame(form, ctx, state, vec![], false);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => Some(
                    t.galley
                        .rect
                        .translate(t.pos.to_vec2())
                        .intersect(s.clip_rect)
                        .center(),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing action {label}"));
        let mut action = None;
        for pressed in [true, false] {
            action = frame(
                form,
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                false,
            )
            .1;
        }
        action
    }

    #[test]
    fn pro_link_is_masked_and_never_uses_the_manual_endpoint() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let state = Snapshot::default();
        let mut form = Ui {
            address: "moqt://private.example/".into(),
            fingerprint: "ab".repeat(32),
            ..Default::default()
        };
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjQxMDI0NDQ4MDB9.YWJj";
        frame(&mut form, &ctx, &state, vec![], false);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("relay-address")));
        frame(
            &mut form,
            &ctx,
            &state,
            vec![egui::Event::Paste(jwt.into())],
            false,
        );
        assert_eq!(form.address, "moqt://private.example/");
        assert_eq!(form.error, Some(ConfigError::Authorization));
        click(&mut form, &ctx, &state, "MoQ Pro");
        assert!(form.access.pro);
        let link = format!("https://cdn.moq.pro/project?jwt={jwt}");
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("moq-pro-authorization")));
        let (out, _) = frame(
            &mut form,
            &ctx,
            &state,
            vec![egui::Event::Paste(link)],
            false,
        );
        assert!(!format!("{:?}", out.platform_output.accesskit_update).contains(jwt));
        assert!(
            !out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text.contains(jwt))
            )
        );
        let Some(ActionRequest::Command(Command::Connect(config))) =
            click(&mut form, &ctx, &state, "Connect")
        else {
            panic!("expected a Pro connection")
        };
        assert_eq!(config.summary(), "https://cdn.moq.pro");
        assert!(!format!("{config:?}").contains(jwt));
        assert!(click(&mut form, &ctx, &state, "Connect").is_none());
        click(&mut form, &ctx, &state, "Self-hosted");
        assert_eq!(form.address, "moqt://private.example/");
        assert_eq!(form.fingerprint, "ab".repeat(32));
    }

    #[test]
    fn relay_pin_badge_and_invalid_pin_focus_reach_the_connection_form() {
        for (chinese, expected) in [
            (false, "Certificate verification · Set"),
            (true, "证书校验 · 已设置"),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let state = Snapshot::default();
            let mut form = Ui {
                address: "moqt://relay.example/".into(),
                fingerprint: "ab".repeat(32),
                ..Default::default()
            };
            let (out, _) = frame(&mut form, &ctx, &state, vec![], chinese);
            let tree = out.platform_output.accesskit_update.unwrap();
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(expected))
            );
            form.fingerprint = "invalid".into();
            assert!(click(&mut form, &ctx, &state, "Connect").is_none());
            frame(&mut form, &ctx, &state, vec![], false);
            assert_eq!(form.error, Some(ConfigError::Fingerprint));
            assert!(ctx.memory(|m| m.has_focus(egui::Id::new("relay-fingerprint"))));
        }
    }

    #[test]
    fn disconnect_dialog_cancels_or_disconnects_only_the_pending_publications_connection() {
        let ctx = egui::Context::default();
        let mut state = Snapshot::default();
        let first = state.lifecycle.begin(Phase::Connected);
        let mut form = Ui {
            publish_pending: Some((first, state.publish_request)),
            ..Default::default()
        };
        assert!(click(&mut form, &ctx, &state, "Disconnect").is_none());
        assert_eq!(form.confirm_disconnect, Some(first));
        assert!(click(&mut form, &ctx, &state, "Cancel").is_none());
        assert_eq!(form.confirm_disconnect, None);
        assert!(click(&mut form, &ctx, &state, "Disconnect").is_none());
        let second = state.lifecycle.begin(Phase::Connected);
        form.reconcile(&state, &MediaRoute::Nearby, false);
        assert_eq!(form.confirm_disconnect, None);
        form.publish_pending = Some((second, state.publish_request));
        assert!(click(&mut form, &ctx, &state, "Disconnect").is_none());
        assert!(
            matches!(click(&mut form, &ctx, &state, "Stop and disconnect"),
            Some(ActionRequest::Command(Command::Disconnect(g))) if g == second)
        );
    }

    #[test]
    fn pin_survives_scope_edit_but_retarget_requires_another_gesture() {
        let mut form = Ui {
            address: "https://example.test:443/start".into(),
            fingerprint: "aa".repeat(32),
            ..Default::default()
        };
        assert!(!form.finish_address_edit());
        form.address = "https://EXAMPLE.test/end?scope=2".into();
        assert!(!form.finish_address_edit());
        assert!(!form.fingerprint.is_empty());
        form.address = "moqt://example.test/end".into();
        assert!(form.finish_address_edit());
        assert!(form.pin_cleared && form.fingerprint.is_empty());
    }

    #[test]
    fn watch_acknowledgement_matches_the_requested_route_and_connection() {
        let mut state = Snapshot::default();
        let generation = state.lifecycle.begin(Phase::Connected);
        let selected = Selection {
            generation,
            path: "test/one".into(),
            revision: 7,
        };
        let mut form = Ui::default();
        form.queued(&Command::Watch(selected.clone()), &state);
        assert!(!form.reconcile(&state, &MediaRoute::Nearby, false));
        state.watch_request += 1;
        assert!(form.reconcile(&state, &MediaRoute::Watching(selected.clone(), 1), true));
        form.queued(&Command::Watch(selected.clone()), &state);
        state.lifecycle.begin(Phase::Disconnected);
        assert!(!form.reconcile(&state, &MediaRoute::Nearby, false));
        assert!(form.watch_pending.is_none());
    }

    #[test]
    fn relay_saved_label_skips_tab_and_connect_is_right_aligned_36pt_in_40pt_hit() {
        #[derive(Default)]
        struct MemStorage(std::collections::HashMap<String, String>);
        impl eframe::Storage for MemStorage {
            fn get_string(&self, k: &str) -> Option<String> {
                self.0.get(k).cloned()
            }
            fn set_string(&mut self, k: &str, v: String) {
                self.0.insert(k.into(), v);
            }
            fn remove_string(&mut self, k: &str) {
                self.0.remove(k);
            }
            fn flush(&mut self) {}
        }

        let ctx = egui::Context::default();
        v2::install(&ctx);
        let state = Snapshot::default();
        let mut storage = MemStorage::default();
        let mut form = Ui::from_storage(Some(&storage));
        form.address = "https://relay.example".into();

        // Click Save -> static "✓ 已保存" appears and storage saves the record
        assert!(click(&mut form, &ctx, &state, "Save").is_none());
        form.memory.flush(Some(&mut storage));
        let (out_zh, _) = frame(&mut form, &ctx, &state, vec![], true);
        assert!(
            out_zh.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "✓ 已保存")
            ),
            "expected static ✓ 已保存 after saving"
        );
        let (out_en, _) = frame(&mut form, &ctx, &state, vec![], false);
        assert!(
            out_en.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "✓ Saved")
            ),
            "expected static ✓ Saved after saving"
        );

        // Tab from relay-address skips the saved label (focus moves directly to disclosure, not saved label)
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("relay-address")));
        frame(&mut form, &ctx, &state, vec![], false);
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new("relay-address"))));
        frame(
            &mut form,
            &ctx,
            &state,
            vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            false,
        );
        let (after_tab, _) = frame(&mut form, &ctx, &state, vec![], false);
        let focused = ctx.memory(|m| m.focused());
        assert!(focused.is_some());
        assert_ne!(focused, Some(egui::Id::new("relay-address")));
        // Confirm saved label is not a focusable button in AccessKit
        ctx.enable_accesskit();
        let (ak_out, _) = frame(&mut form, &ctx, &state, vec![], false);
        let ak = ak_out.platform_output.accesskit_update.unwrap();
        assert!(
            !ak.nodes.iter().any(|(_, n)| {
                n.role() == egui::accesskit::Role::Button && n.label() == Some("✓ Saved")
            }),
            "saved state must not be a button"
        );

        // Connect button is right-aligned with 36pt visible outer frame
        let connect_text = after_tab
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "Connect" => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                _ => None,
            })
            .expect("Connect label");
        let card_rect = after_tab
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.width() > 500.0 && r.rect.height() > 150.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .expect("Relay card rect");
        assert!(
            connect_text.center().x > card_rect.center().x,
            "Connect must be right-aligned inside Relay form card"
        );
        let connect_box = after_tab
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill != egui::Color32::TRANSPARENT
                        && r.rect.contains(connect_text.center())
                        && r.rect.width() < 260.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("Connect button rect");
        assert!(
            (connect_box.height() - 36.0).abs() < 0.2,
            "Relay Connect outer frame must be 36pt, got {:?}",
            connect_box
        );

        // Editing to a different valid URL restores Save without updating stored record until clicked
        form.address = "https://other.example".into();
        let (edited, _) = frame(&mut form, &ctx, &state, vec![], false);
        assert!(
            edited
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == "Save")),
            "editing to a new URL must restore Save button"
        );
        form.memory.flush(Some(&mut storage));
        assert_eq!(
            storage.0.get("moqcast.relay.server.v1").map(String::as_str),
            Some("https://relay.example")
        );
        assert!(click(&mut form, &ctx, &state, "Save").is_none());
        form.memory.flush(Some(&mut storage));
        assert_eq!(
            storage.0.get("moqcast.relay.server.v1").map(String::as_str),
            Some("https://other.example")
        );
    }

    #[test]
    fn relay_connected_status_bar_uses_soft_tint_in_light_and_dark() {
        for (dark, expected_fill) in [
            (false, egui::Color32::from_rgb(0xe8, 0xf7, 0xf7)),
            (true, egui::Color32::from_rgb(0x29, 0x3e, 0x3a)),
        ] {
            let ctx = egui::Context::default();
            v2::install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut state = Snapshot::default();
            state.lifecycle.begin(Phase::Connected);
            state.server = "moqt://relay.example:4443".into();
            let mut form = Ui::default();
            let (out, _) = frame(&mut form, &ctx, &state, vec![], true);
            let status_pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "已连接" => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .expect("Connected label");
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.job.text == "moqt://relay.example:4443")),
                "server address must remain visible"
            );
            let p = Palette::new(dark);
            let (disconnect_pos, disconnect_color) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == "断开" => Some((
                        t.galley.rect.translate(t.pos.to_vec2()).center(),
                        t.galley.job.sections[0].format.color,
                    )),
                    _ => None,
                })
                .expect("Disconnect action must remain visible");
            assert_eq!(
                disconnect_color, p.danger,
                "idle Relay Disconnect text must use danger color (dark={dark})"
            );
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Rect(r)
                        if r.fill == p.danger_soft
                            && r.stroke.color == p.danger
                            && r.rect.contains(disconnect_pos))),
                "idle Relay Disconnect border/fill must use danger palette (dark={dark})"
            );
            assert!(
                out.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Rect(r) if r.fill == expected_fill && r.rect.contains(status_pos))),
                "connected status bar must fill {expected_fill:?} (dark={dark})"
            );
            // Idle Disconnect must still disconnect immediately without confirmation.
            let clicked = click(&mut form, &ctx, &state, "Disconnect");
            assert!(
                matches!(
                    clicked,
                    Some(ActionRequest::Command(Command::Disconnect(_)))
                ),
                "idle Relay Disconnect must still emit Disconnect directly"
            );
            assert!(form.confirm_disconnect.is_none());
        }
    }
}
