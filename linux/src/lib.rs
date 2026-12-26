//! MoQCast Desktop application state, UI, and runtime ownership.

#[cfg(test)]
#[path = "../../shared/nearby-txt-tests.rs"]
mod nearby_txt;

#[path = "../../shared/nearby-capabilities.rs"]
mod nearby_capabilities;

#[path = "../../shared/nearby-details.rs"]
mod nearby_details;

#[cfg(target_os = "linux")]
#[path = "../../shared/nearby-media.rs"]
mod nearby_media;

#[cfg(any(target_os = "linux", test))]
#[path = "../../shared/nearby-quality.rs"]
mod nearby_quality;

#[path = "../../shared/task-cleanup.rs"]
mod cleanup;

#[path = "../../shared/relay/desktop.rs"]
mod relay;

#[path = "../../shared/connection-bandwidth.rs"]
mod bandwidth;

#[path = "../../shared/watch-session.rs"]
mod watch_session;

pub mod app;
mod network;
mod publish;
pub mod runtime;
#[path = "../../shared/video-format.rs"]
mod video_format;

mod screen_path;
