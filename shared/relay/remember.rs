//! A single local Relay preset. Only the form's Save action changes it.
use super::{Config, ConfigError, Endpoint};
use eframe::{Storage, egui};
use moqcast_ui::v2;

const KEY: &str = "moqcast.relay.server.v1";

// Kept outside ServerMemory: no restore/save path and no manual server or pin.
#[derive(Default)]
pub(crate) struct Access {
    pub pro: bool,
    secret: String,
    scope: String,
}

impl Access {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
        editable: bool,
        error: &mut Option<ConfigError>,
    ) {
        let text = |zh, en| if chinese { zh } else { en };
        // A bare token pasted into a manual URL (even at the end of a query)
        // must not be painted, remembered by Undo or sent to the manual host.
        let public_field = ui.memory(|m| {
            ["relay-address", "relay-fingerprint", "moq-pro-scope"]
                .iter()
                .any(|id| m.has_focus(egui::Id::new(*id)))
        });
        if editable && public_field {
            ui.input_mut(|input| {
                input.events.retain(|event| {
                    if let egui::Event::Paste(value) = event
                        && super::pro::sensitive_paste(value)
                    {
                        *error = Some(ConfigError::Authorization);
                        return false;
                    }
                    true
                })
            });
        }
        ui.add_enabled_ui(editable, |ui| {
            let before = self.pro;
            v2::segmented(
                ui,
                &mut self.pro,
                &[
                    (false, text("自建 Relay", "Self-hosted")),
                    (true, "MoQ Pro"),
                ],
            );
            if self.pro != before {
                self.secret.clear();
                self.scope.clear();
                *error = None;
            }
            if !self.pro {
                return;
            }
            ui.label("https://cdn.moq.pro");
            let mut output = egui::TextEdit::singleline(&mut self.secret)
                .id(egui::Id::new("moq-pro-authorization"))
                .password(true)
                .desired_width(f32::INFINITY)
                .hint_text(text(
                    "短期 JWT 或完整授权链接",
                    "Short-lived JWT or authorization link",
                ))
                .show(ui);
            output.state.clear_undoer();
            output.state.store(ui.ctx(), output.response.id);
            let scope = egui::TextEdit::singleline(&mut self.scope)
                .id(egui::Id::new("moq-pro-scope"))
                .desired_width(f32::INFINITY)
                .hint_text(text(
                    "可选：项目/房间（默认使用授权路径）",
                    "Optional: project/room (defaults to token or link path)",
                ))
                .show(ui);
            if output.response.changed() || scope.response.changed() {
                *error = None;
            }
            if let Some(e) = error {
                let message = if *e == ConfigError::Expired {
                    text(
                        "授权已过期，请使用新令牌",
                        "Authorization expired. Enter a new token.",
                    )
                } else {
                    text(
                        "请提供有效的限时 JWT 和唯一项目路径，或本站授权链接",
                        "Enter a short-lived JWT and one project path, or a MoQ Pro link.",
                    )
                };
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
        });
    }

    pub fn config(&mut self, address: &str, pin: &str) -> Result<Config, ConfigError> {
        if self.pro {
            let config = Config::pro(&std::mem::take(&mut self.secret), &self.scope)?;
            self.scope.clear();
            Ok(config)
        } else {
            Config::parse(address, pin)
        }
    }
}

impl super::Snapshot {
    pub(crate) fn access_label(&self, chinese: bool) -> &'static str {
        let text = |zh, en| if chinese { zh } else { en };
        match &self.grant {
            None => text("已连接", "Connected"),
            Some(g) if g.publish.is_empty() => text("仅观看", "Watch only"),
            Some(g) if g.subscribe.is_empty() => text("仅发布", "Publish only"),
            Some(_) => text("发布和观看", "Publish and watch"),
        }
    }

    pub(crate) fn allows_prefix(&self, value: &str) -> bool {
        self.grant.as_ref().is_none_or(|g| {
            super::PublishPrefix::parse(value).is_some_and(|p| g.publish.matches(&p.0))
        })
    }
}

#[derive(Default)]
pub(crate) struct ServerMemory {
    record: Option<String>,
    dirty: bool,
    writable: bool,
}

impl ServerMemory {
    pub(crate) fn restore(
        &mut self,
        storage: Option<&dyn Storage>,
        address: &mut String,
        pin: &mut String,
        pin_endpoint: &mut Option<Endpoint>,
    ) {
        self.writable = storage.is_some();
        let Some(record) = storage.and_then(|s| s.get_string(KEY)) else {
            return;
        };
        let (server, fingerprint) = record.split_once('\n').unwrap_or((&record, ""));
        if let Ok(config) = Config::parse(server, fingerprint)
            && Self::record_for(&config) == record
        {
            *address = server.to_owned();
            *pin = fingerprint.to_owned();
            *pin_endpoint = config.fingerprint.as_ref().map(|_| config.endpoint());
            self.record = Some(record);
        }
    }

    fn record_for(config: &Config) -> String {
        let mut record = config.summary(); // Server authority only, including any non-default port.
        if let Some(pin) = &config.fingerprint {
            record.push('\n');
            record.push_str(&pin.to_ascii_lowercase());
        }
        record
    }

    fn draft(address: &str, pin: &str) -> Result<Option<String>, ConfigError> {
        if address.trim().is_empty() {
            return Ok(None);
        }
        Config::parse(address, pin).map(|config| Some(Self::record_for(&config)))
    }

    pub(crate) fn save(&mut self, address: &str, pin: &str) -> Result<(), ConfigError> {
        let next = Self::draft(address, pin)?;
        if self.record != next {
            self.record = next;
            self.dirty = true;
        }
        Ok(())
    }

    pub(crate) fn save_form(
        &mut self,
        address: &str,
        pin: &mut String,
        endpoint: &mut Option<Endpoint>,
        pin_cleared: &mut bool,
    ) -> Result<(), ConfigError> {
        self.save(address, pin)?;
        if address.trim().is_empty() {
            pin.clear();
            *endpoint = None;
            *pin_cleared = false;
        }
        Ok(())
    }

    pub(crate) fn flush<S: Storage + ?Sized>(&mut self, storage: Option<&mut S>) {
        if self.dirty
            && let Some(storage) = storage
        {
            if let Some(record) = &self.record {
                storage.set_string(KEY, record.clone());
            } else {
                storage.remove_string(KEY);
            }
            storage.flush();
            self.dirty = false;
        }
    }

    /// Return the Save gesture so the form can first discard a pin bound to a different endpoint.
    pub(crate) fn address_field(
        &self,
        ui: &mut egui::Ui,
        chinese: bool,
        field: v2::TextField<'_>,
        address: &mut String,
        pin: &str,
        pin_endpoint: Option<&Endpoint>,
    ) -> (egui::Response, bool) {
        let enabled = field.enabled;
        let error = field.error;
        let result = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 0.0),
                egui::Layout::left_to_right(egui::Align::BOTTOM),
                |ui| {
                    let palette = v2::Palette::for_ui(ui);
                    let measure = |ui: &egui::Ui, text: &str| {
                        egui::WidgetText::from(
                            egui::RichText::new(text)
                                .size(14.0)
                                .line_height(Some(20.0))
                                .variation(b"wght", 500.0),
                        )
                        .into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            egui::FontSelection::Default,
                        )
                        .size()
                        .x
                    };
                    let saved_label = if chinese {
                        "✓ 已保存"
                    } else {
                        "✓ Saved"
                    };
                    let save_label = if chinese { "保存" } else { "Save" };
                    let clear_label = if chinese { "清除" } else { "Clear" };
                    let pad = 2.0 * ui.spacing().button_padding.x;
                    let slot_width = (measure(ui, saved_label) + 16.0)
                        .max(measure(ui, save_label) + pad)
                        .max(measure(ui, clear_label) + pad)
                        .max(72.0);
                    let width =
                        (ui.available_width() - ui.spacing().item_spacing.x - slot_width).max(1.0);
                    let input = ui
                        .allocate_ui_with_layout(
                            egui::vec2(width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                v2::TextField {
                                    error: None,
                                    ..field
                                }
                                .show(ui, address)
                            },
                        )
                        .inner;
                    let unchanged =
                        Self::draft(address, pin).is_ok_and(|draft| self.record == draft);
                    let saved = self.record.is_some() && unchanged;
                    let clearing = self.record.is_some() && address.trim().is_empty();
                    let label = if saved {
                        saved_label
                    } else if clearing {
                        clear_label
                    } else {
                        save_label
                    };
                    let size = egui::vec2(slot_width, input.rect.height());
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(ui.next_widget_position().x, input.rect.top()),
                        size,
                    );
                    if saved {
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                let (slot_rect, response) =
                                    ui.allocate_exact_size(size, egui::Sense::hover());
                                let mut job = egui::text::LayoutJob::default();
                                let font_id = egui::FontId::proportional(14.0);
                                let check_color = palette.success;
                                let text_color = palette.muted;
                                job.append(
                                    "✓ ",
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font_id.clone(),
                                        color: check_color,
                                        line_height: Some(20.0),
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    if chinese { "已保存" } else { "Saved" },
                                    0.0,
                                    egui::TextFormat {
                                        font_id,
                                        color: text_color,
                                        line_height: Some(20.0),
                                        ..Default::default()
                                    },
                                );
                                let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                                let pos = slot_rect.center() - galley.size() * 0.5;
                                ui.painter().galley(pos, galley, text_color);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label)
                                });
                                response.on_hover_text(if chinese {
                                    "当前服务器设置已保存"
                                } else {
                                    "Current server settings are saved"
                                });
                            },
                        );
                        return (input, false);
                    }
                    let button = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                v2::Action {
                                    label,
                                    size,
                                    enabled: enabled && self.writable && !unchanged,
                                    tone: v2::ActionTone::Neutral,
                                }
                                .show(ui)
                            },
                        )
                        .inner;
                    let hint = if !self.writable {
                        if chinese {
                            "本机设置不可用"
                        } else {
                            "Local settings unavailable"
                        }
                    } else if clearing {
                        if chinese {
                            "清除已保存的服务器"
                        } else {
                            "Clear the saved server"
                        }
                    } else if chinese {
                        "保存服务器地址和已填写的证书指纹"
                    } else {
                        "Save the server address and any entered certificate pin"
                    };
                    (input, button.on_hover_text(hint).clicked())
                },
            )
            .inner;
        if result.0.has_focus()
            && !pin.is_empty()
            && let Some(previous) = pin_endpoint
            && Config::parse(address, "").is_ok_and(|config| config.endpoint() != *previous)
        {
            v2::notice(
                ui,
                v2::StatusTone::Warning,
                if chinese {
                    "保存新地址时将清除旧指纹。"
                } else {
                    "Saving the new address will clear the previous certificate pin."
                },
            );
        }
        if let Some(error) = error {
            v2::notice(ui, v2::StatusTone::Error, error);
        }
        if let Ok(config) = Config::parse(address, "")
            && (!matches!(config.url.path(), "" | "/") || config.url.query().is_some())
        {
            ui.weak(if chinese {
                "路径和查询参数仅用于本次连接。"
            } else {
                "Paths and query parameters are used for this connection only."
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Settings(HashMap<String, String>);
    impl Storage for Settings {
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

    fn reopen(storage: &Settings) -> (ServerMemory, String, String, Option<Endpoint>) {
        let (mut memory, mut address, mut pin, mut endpoint) =
            (ServerMemory::default(), String::new(), String::new(), None);
        memory.restore(Some(storage), &mut address, &mut pin, &mut endpoint);
        (memory, address, pin, endpoint)
    }

    #[test]
    fn pro_does_not_inherit_a_manual_server_or_pin() {
        let mut access = Access {
            pro: true,
            secret: "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjQxMDI0NDQ4MDB9.YWJj".into(),
            scope: "project".into(),
        };
        let address = "moqt://manual.example/room?jwt=manual";
        let config = access.config(address, "not a pin").unwrap();
        assert!(access.secret.is_empty());
        assert_eq!(config.summary(), "https://cdn.moq.pro");
        assert!(config.fingerprint.is_none());
        assert!(config.url.query().is_none());
        assert!(access.config(address, "").is_err());
        access.pro = false;
        let manual = access.config(address, "").unwrap();
        assert!(manual.credential.is_none());
        assert_eq!(manual.url.query(), Some("jwt=manual"));
    }

    #[test]
    fn publication_ui_requires_the_granted_subtree() {
        let mut state = super::super::Snapshot::default();
        let mut grant = moq_net::auth::Grant::all();
        grant.publish = Default::default();
        state.grant = Some(grant.clone());
        assert_eq!(state.access_label(false), "Watch only");
        assert!(!state.allows_prefix("screen"));
        grant.publish.insert("room/device".parse().unwrap());
        state.grant = Some(grant);
        assert!(state.allows_prefix("room/device/screen"));
        assert!(!state.allows_prefix("room/device2/screen"));
        assert!(!state.allows_prefix("room"));
    }

    #[test]
    fn only_explicit_save_replaces_or_clears_a_saved_server() {
        let mut storage = Settings::default();
        storage.set_string("theme", "dark".into());
        let (mut memory, initial, _, _) = reopen(&storage);
        assert!(initial.is_empty());
        let a = "moqt://[2001:db8::1]:4443";
        let b = "https://b.example";
        let pin = "AB".repeat(32);
        memory.save(a, &pin).unwrap();
        memory.flush(Some(&mut storage));
        let (mut memory, mut draft, mut draft_pin, bound) = reopen(&storage);
        assert_eq!(draft, a);
        assert_eq!(draft_pin, pin.to_ascii_lowercase());
        assert!(bound == Some(Config::parse(a, "").unwrap().endpoint()));
        draft.clear();
        draft.push_str(b);
        draft_pin.clear();
        memory.flush(Some(&mut storage));
        assert_eq!(reopen(&storage).1, a);
        assert!(memory.save("bad address", "").is_err());
        assert!(memory.save(&draft, "invalid-pin").is_err());
        memory.flush(Some(&mut storage));
        assert_eq!(reopen(&storage).1, a);
        memory.save(&draft, &draft_pin).unwrap();
        memory.flush(Some(&mut storage));
        let (mut memory, address, pin, bound) = reopen(&storage);
        assert_eq!(address, b);
        assert!(pin.is_empty() && bound.is_none());
        memory.save("", "").unwrap();
        memory.flush(Some(&mut storage));
        assert!(reopen(&storage).1.is_empty());
        assert_eq!(storage.0, HashMap::from([("theme".into(), "dark".into())]));
    }

    #[test]
    fn clearing_the_saved_server_clears_visible_trust_fields_immediately() {
        let mut storage = Settings::default();
        let mut memory = reopen(&storage).0;
        memory.save("https://relay.test", &"AB".repeat(32)).unwrap();
        memory.flush(Some(&mut storage));
        let (mut memory, _, mut pin, mut endpoint) = reopen(&storage);
        let mut pin_cleared = true;
        memory
            .save_form(" ", &mut pin, &mut endpoint, &mut pin_cleared)
            .unwrap();
        assert!(pin.is_empty() && endpoint.is_none() && !pin_cleared);
        memory.flush(Some(&mut storage));
        assert!(reopen(&storage).1.is_empty());
    }

    #[test]
    fn only_saveable_fields_round_trip() {
        let mut storage = Settings::default();
        let mut memory = reopen(&storage).0;
        memory
            .save("moqt://relay.test:4443/private?token=abc", "")
            .unwrap();
        memory.flush(Some(&mut storage));
        assert_eq!(
            storage.get_string(KEY).as_deref(),
            Some("moqt://relay.test:4443")
        );
        for record in [
            "moqt://user:secret@relay.test",
            "https://relay.test/private",
            "http://relay.test",
            "https://relay.test\nbad-pin",
        ] {
            storage.set_string(KEY, record.into());
            assert!(reopen(&storage).1.is_empty());
        }
    }
}
