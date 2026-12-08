//! Controls shared by the three native application shells.
use eframe::egui;
use moqcast_diagnostics::media;

use crate::video_format::VideoFormat;

pub(crate) fn sharing_format(ui: &mut egui::Ui, chinese: bool, selected: &mut VideoFormat) {
    let label = if chinese {
        "视频格式"
    } else {
        "Video format"
    };
    moqcast_ui::v2::settings_row(ui, label, |ui| {
        moqcast_ui::v2::select(
            ui,
            egui::ComboBox::from_id_salt(label).selected_text(selected.label()),
            |ui| {
                for &format in VideoFormat::FORMATS {
                    ui.selectable_value(selected, format, format.label());
                }
            },
        );
    });
}

pub(crate) fn sharing(ui: &mut egui::Ui, chinese: bool, include_role: bool) {
    let Some(record) = media::publication() else {
        return;
    };
    let text = |zh, en| if chinese { zh } else { en };
    let render = |ui: &mut egui::Ui| {
        let p = moqcast_ui::v2::Palette::for_ui(ui);
        let unavailable = text("未提供", "Unavailable");
        let source = if record.source() == "window" {
            text("窗口", "Window")
        } else {
            text("屏幕", "Display")
        };
        let policy = if record.policy == "hardware" {
            text("仅硬件", "Hardware only")
        } else {
            text("自动", "Auto")
        };
        let missing = if record.awaiting_backend() {
            text("等待中", "Waiting")
        } else {
            unavailable
        };
        let execution = match record.execution() {
            Some("hardware") => text("硬件编码", "Hardware encoding"),
            Some("software") => text("软件编码", "Software encoding"),
            _ => missing,
        };
        let size = record.dimensions.map(|(w, h)| format!("{w} × {h}"));
        egui::Grid::new("publication-observations")
            .num_columns(2)
            .min_row_height(18.0)
            .spacing([16.0, 3.0])
            .show(ui, |ui| {
                let role = include_role.then(|| (text("角色", "Role"), text("发布", "Publisher")));
                for (label, value) in role.into_iter().chain([
                    (text("来源类型", "Source type"), source),
                    (
                        text("编码格式", "Codec"),
                        record.codec.unwrap_or(unavailable),
                    ),
                    (
                        text("来源尺寸", "Source size"),
                        size.as_deref().unwrap_or(unavailable),
                    ),
                    (text("请求策略", "Requested policy"), policy),
                    (
                        text("实际编码器", "Actual encoder"),
                        record.backend.unwrap_or(missing),
                    ),
                    (text("执行方式", "Execution"), execution),
                ]) {
                    ui.label(egui::RichText::new(label).size(13.0).color(p.muted));
                    ui.label(egui::RichText::new(value).size(13.0).color(p.text));
                    ui.end_row();
                }
            });
    };
    let label = text("共享信息", "Sharing information");
    moqcast_ui::v2::disclosure(
        ui,
        egui::Id::new("publication-information"),
        label,
        false,
        render,
    );
}
