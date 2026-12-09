//! Standalone diagnostics. Desktop never starts this executable or reads its reports.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[path = "mod.rs"]
mod codec_probe;
#[path = "media.rs"]
mod local_codec_media;
#[path = "../video-format.rs"]
pub mod video_format;

use eframe::egui;
use moqcast_ui::v2::codecs::{CodecPanelState, ProbeAction, probe_view};
use std::time::Duration;

const NAME: &str = "MoQCast Codec Check (Beta)";
const APP_ID: &str = "dev.moq.moqcast.codec-check-beta";

fn main() -> anyhow::Result<()> {
    if codec_probe::dispatch()? {
        return Ok(());
    }
    match std::env::args_os().nth(1) {
        Some(arg) if arg == "--version" => {
            println!("{NAME} {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(arg) if arg == "--build-info" => {
            print!(
                "{}",
                include_str!(concat!(env!("OUT_DIR"), "/moqcast-build-info.txt"))
            );
            return Ok(());
        }
        Some(arg) if arg == "--help" => {
            println!(
                "{NAME}\nLaunch without arguments for the desktop tool.\n--build-info prints the build and dependency revisions.\n--local-codec-check <H.264|H.265|AV1|VP8|VP9> <encode|decode> [hardware|software]"
            );
            return Ok(());
        }
        Some(_) => anyhow::bail!("unknown option; use --help"),
        None => {}
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_inner_size([800.0, 680.0])
            .with_min_inner_size([620.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        NAME,
        options,
        Box::new(|cc| Ok(Box::new(CodecCheckApp::new(cc)))),
    )
    .map_err(anyhow::Error::from)
}

struct CodecCheckApp {
    check: codec_probe::Check,
    panel: CodecPanelState,
    chinese: bool,
}

impl CodecCheckApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        moqcast_ui::install_ui_font(
            &cc.egui_ctx,
            std::borrow::Cow::Borrowed(moqcast_ui::NOTO_SANS_SC),
        );
        moqcast_ui::v2::install(&cc.egui_ctx);
        let adapter = cc
            .wgpu_render_state
            .as_ref()
            .map(|render| format!("{:?}", render.adapter.get_info()))
            .unwrap_or_default();
        Self {
            check: codec_probe::Check::load(cc.storage, adapter),
            panel: CodecPanelState::default(),
            chinese: cc
                .storage
                .and_then(|store| store.get_string("language"))
                .as_deref()
                != Some("en"),
        }
    }
}

impl eframe::App for CodecCheckApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.check.tick();
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.chinese, true, "简体中文");
            ui.selectable_value(&mut self.chinese, false, "English");
        });
        ui.label(if self.chinese {
            "使用合成画面检查此构建的编解码路径。请在空闲时运行。结果仅保存在检测工具中。"
        } else {
            "Test this build’s codec paths using sample video. Run while the device is idle. Results are saved only in this tool."
        });
        match probe_view(ui, &self.check.view(self.chinese), &mut self.panel) {
            Some(ProbeAction::Start | ProbeAction::Retest) => self.check.start(),
            Some(ProbeAction::Cancel) => self.check.cancel("Cancelled"),
            None => {}
        }
        if self.check.dirty
            && let Some(storage) = frame.storage_mut()
        {
            self.check.save(storage);
            storage.flush();
            self.check.dirty = false;
        }
        if self.check.running() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.check.save(storage);
        storage.set_string("language", if self.chinese { "zh" } else { "en" }.into());
    }
}
