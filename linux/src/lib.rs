//! MoQCast Desktop application state, UI, and runtime ownership.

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

#[cfg(target_os = "linux")]
#[path = "../../shared/nearby-media.rs"]
mod nearby_media;

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
#[path = "../../shared/nearby-quality.rs"]
mod nearby_quality;

#[cfg(target_os = "linux")]
#[path = "../../shared/nearby-quality/decode.rs"]
mod nearby_decode;

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[path = "../../shared/slide-reader.rs"]
mod slide_reader;

#[path = "../../shared/slide-watch.rs"]
mod slide_watch;

#[path = "../../shared/watch-session.rs"]
mod watch_session;

pub mod app;
mod network;
mod publish;
pub mod runtime;
#[path = "../../shared/video-format.rs"]
mod video_format;

mod screen_path;
