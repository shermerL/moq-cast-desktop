//! MoQCast macOS application state and runtime ownership.

#[cfg(feature = "network")]
#[path = "../../shared/nearby-quality/ingress.rs"]
mod nearby_ingress;

#[cfg(feature = "network")]
#[path = "../../shared/nearby-capabilities.rs"]
mod nearby_capabilities;

#[cfg(feature = "network")]
#[path = "../../shared/nearby-invite.rs"]
mod nearby_invite;

#[cfg(feature = "app")]
#[path = "../../shared/nearby-details.rs"]
mod nearby_details;

#[cfg(feature = "publish")]
#[path = "../../shared/nearby-media.rs"]
mod nearby_media;

#[cfg(feature = "network")]
#[cfg_attr(
    not(feature = "app"),
    allow(dead_code, reason = "the display requires the app")
)]
#[path = "../../shared/nearby-quality.rs"]
mod nearby_quality;

#[cfg(feature = "publish")]
#[path = "../../shared/nearby-quality/sender/mod.rs"]
mod nearby_sender;

#[cfg(any(feature = "app", all(test, feature = "publish")))]
#[path = "../../shared/nearby-quality/decode.rs"]
mod nearby_decode;

#[cfg(feature = "app")]
#[path = "../../shared/nearby-quality/controls.rs"]
mod nearby_controls;

#[cfg(feature = "watch")]
#[path = "../../shared/nearby-quality/timing.rs"]
mod nearby_timing;

#[cfg(feature = "network")]
#[path = "../../shared/task-cleanup.rs"]
mod cleanup;

#[cfg(feature = "network")]
#[path = "../../shared/connection-bandwidth.rs"]
mod bandwidth;

#[cfg(feature = "watch")]
#[path = "../../shared/watch-session.rs"]
mod watch_session;

#[cfg(feature = "app")]
mod app;
#[cfg(any(feature = "app", test))]
mod build_info;
#[cfg(all(feature = "app", target_arch = "aarch64"))]
#[path = "../../shared/slide-reader.rs"]
mod slide_reader;
#[cfg(all(feature = "app", target_arch = "aarch64"))]
#[path = "../../shared/slide-watch.rs"]
mod slide_watch;
#[cfg(feature = "watch")]
#[path = "../../shared/video-format.rs"]
mod video_format;

mod contract;
#[cfg(feature = "network")]
mod network;
#[cfg(feature = "watch")]
mod playback;
#[cfg(feature = "publish")]
mod publication;
#[cfg(feature = "network")]
mod relay;
#[cfg(feature = "network")]
mod remote;
#[cfg(feature = "watch")]
mod runtime;

/// Start the native MoQCast macOS application.
#[cfg(feature = "app")]
pub fn run() -> anyhow::Result<()> {
    use std::time::Duration;

    use eframe::egui;
    use moqcast_diagnostics::{Config, Paths};

    let build = build_info::diagnostics();
    let diagnostics_config = match Paths::discover() {
        Ok(paths) => Config::new(paths, build),
        Err(error) => {
            eprintln!("MoQCast diagnostics path unavailable: {error}");
            Config::without_file(build, error.to_string())
        }
    }
    .with_file_retention(Duration::from_secs(7 * 24 * 60 * 60))
    .with_owner_only_file_permissions()
    .with_minimal_export_metadata()
    .with_private_location_redaction();
    let diagnostics = moqcast_diagnostics::init(diagnostics_config);
    let diagnostics_handle = diagnostics.handle();
    tracing::info!(
        stage = "startup",
        version = env!("CARGO_PKG_VERSION"),
        "local diagnostics initialized"
    );

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("dev.moq.moqcast.macos")
            .with_inner_size([1040.0, 700.0])
            .with_min_inner_size([680.0, 520.0]),
        persist_window: true,
        ..Default::default()
    };
    let result = eframe::run_native(
        "MoQCast",
        options,
        Box::new(move |context| {
            Ok(Box::new(app::MoqCastApp::new(
                context,
                diagnostics_handle.clone(),
            )?))
        }),
    )
    .map_err(anyhow::Error::from);
    if let Err(error) = &result {
        tracing::error!(stage = "application", %error, "native application exited with an error");
    }
    drop(diagnostics);
    result
}
