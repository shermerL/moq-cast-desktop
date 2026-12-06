//! A single local Relay preset. Only the form's Save action changes it.
use super::{Config, ConfigError, Endpoint};
use eframe::{Storage, egui};
use moqcast_ui::v2;

const KEY: &str = "moqcast.relay.server.v1";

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
    ) -> (egui::Response, bool) {
        let enabled = field.enabled;
        let error = field.error;
        let result = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 0.0),
                egui::Layout::left_to_right(egui::Align::BOTTOM),
                |ui| {
                    let button_width = 72.0;
                    let width = (ui.available_width() - ui.spacing().item_spacing.x - button_width)
                        .max(1.0);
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
                    let label = match (chinese, saved) {
                        (true, true) => "已保存",
                        (false, true) => "Saved",
                        (true, false) => "保存",
                        (false, false) => "Save",
                    };
                    let palette = v2::Palette::for_ui(ui);
                    let color = if saved { palette.muted } else { palette.accent };
                    let button = ui.add_enabled(
                        enabled && self.writable && !unchanged,
                        egui::Button::new(egui::RichText::new(label).size(14.0).color(color))
                            .min_size(egui::vec2(button_width, 44.0))
                            .frame_when_inactive(false),
                    );
                    let hint = if !self.writable {
                        if chinese {
                            "本机设置不可用"
                        } else {
                            "Local settings unavailable"
                        }
                    } else if address.trim().is_empty() && self.record.is_some() {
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
