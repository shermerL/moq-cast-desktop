//! Native Windows desktop entry point for MoQCast.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(test)]
#[path = "../../shared/nearby-txt-tests.rs"]
mod nearby_txt;

#[path = "../../shared/nearby-quality/ingress.rs"]
mod nearby_ingress;

#[path = "../../shared/nearby-capabilities.rs"]
mod nearby_capabilities;

#[path = "../../shared/nearby-invite.rs"]
mod nearby_invite;

#[path = "../../shared/nearby-details.rs"]
mod nearby_details;

#[cfg(target_os = "windows")]
#[path = "../../shared/nearby-media.rs"]
mod nearby_media;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[path = "../../shared/nearby-quality.rs"]
mod nearby_quality;

#[cfg(target_os = "windows")]
#[path = "../../shared/nearby-quality/sender/mod.rs"]
mod nearby_sender;

#[cfg(target_os = "windows")]
#[path = "../../shared/nearby-quality/decode.rs"]
mod nearby_decode;

#[cfg(target_os = "windows")]
#[path = "../../shared/nearby-quality/controls.rs"]
mod nearby_controls;

#[path = "../../shared/nearby-quality/timing.rs"]
mod nearby_timing;

#[path = "../../shared/task-cleanup.rs"]
mod cleanup;

#[path = "../../shared/relay/desktop.rs"]
mod relay;

#[path = "../../shared/connection-bandwidth.rs"]
mod bandwidth;

#[path = "../../shared/watch-session.rs"]
mod watch_session;

#[cfg(target_os = "windows")]
#[path = "../../shared/slide-reader.rs"]
mod slide_reader;

#[path = "../../shared/slide-watch.rs"]
mod slide_watch;

mod app;
mod audio;
mod build_info;
mod diagnostics;
mod media;
mod playback;
mod player;
mod registry;
mod remote;
mod runtime;
#[path = "../../shared/video-format.rs"]
mod video_format;

mod screen_path;
mod session;

use std::{net::SocketAddr, path::PathBuf};

use anyhow::Result;
use clap::Parser;
use moqcast_diagnostics::{Config, Paths};
use runtime::{RuntimeConfig, RuntimeOwner};
use url::Url;

const APP_ICON_SIZE: u32 = 64;
const APP_ICON_RGBA: &[u8; 64 * 64 * 4] = include_bytes!("../assets/icons/moqcast-window-64.rgba");

#[derive(Debug, Parser)]
#[command(version, about)]
struct Args {
    /// Address for the direct MoQ/QUIC listener.
    #[arg(long, default_value = "[::]:0")]
    bind: SocketAddr,

    /// Canonical node URL advertised instead of address-derived candidates.
    #[arg(long)]
    node: Option<Url>,

    /// File containing a 32-byte LAN secret as 64 hexadecimal characters.
    #[arg(long, value_name = "PATH")]
    secret_file: Option<PathBuf>,
}

fn main() -> Result<()> {
    let build = build_info::current();
    let diagnostics_config = match Paths::discover() {
        Ok(paths) => Config::new(paths, build).with_minimal_export_metadata(),
        Err(error) => {
            eprintln!("MoQCast diagnostics path unavailable: {error}");
            Config::without_file(build, error.to_string()).with_minimal_export_metadata()
        }
    };
    let diagnostics = moqcast_diagnostics::init(diagnostics_config);
    let diagnostics_handle = diagnostics.handle();

    let args = Args::parse();
    let runtime = match RuntimeOwner::start(RuntimeConfig {
        bind: args.bind,
        node: args.node,
        secret_file: args.secret_file,
    }) {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(
                stage = "runtime-owner-start",
                error = %error,
                "MoQCast Windows startup failed"
            );
            return Err(error.into());
        }
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: desktop_viewport(),
        ..Default::default()
    };

    let result = match eframe::run_native(
        "MoQCast",
        options,
        Box::new(move |context| {
            Ok(Box::new(app::MoqCastApp::new(
                context,
                runtime,
                diagnostics_handle,
            )))
        }),
    ) {
        Ok(()) => Ok(()),
        Err(error) => {
            tracing::error!(
                stage = "eframe-run-native",
                error = %error,
                "MoQCast Windows startup failed"
            );
            Err(anyhow::anyhow!(error.to_string()))
        }
    };
    drop(diagnostics);
    result
}

fn desktop_viewport() -> eframe::egui::ViewportBuilder {
    eframe::egui::ViewportBuilder::default()
        .with_icon(app_icon())
        .with_inner_size([1120.0, 760.0])
        .with_min_inner_size([680.0, 520.0])
}

#[test]
fn desktop_viewport_accepts_short_publication_and_minimum_windows() {
    use eframe::egui::vec2;
    let viewport = desktop_viewport();
    let minimum = viewport.min_inner_size.unwrap();
    assert_eq!(minimum, vec2(680.0, 520.0));
    assert!(minimum.x <= 960.0 && minimum.y <= 560.0);
    assert_eq!(viewport.inner_size, Some(vec2(1120.0, 760.0)));
}

fn app_icon() -> eframe::egui::IconData {
    eframe::egui::IconData {
        rgba: APP_ICON_RGBA.to_vec(),
        width: APP_ICON_SIZE,
        height: APP_ICON_SIZE,
    }
}
