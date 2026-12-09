//! MoQCast Desktop application state, UI, and runtime ownership.

#[path = "../../shared/task-cleanup.rs"]
mod cleanup;

#[path = "../../shared/relay/desktop.rs"]
mod relay;

#[path = "../../shared/connection-bandwidth.rs"]
mod bandwidth;

#[path = "../../shared/watch-session.rs"]
mod watch_session;

pub mod app;
#[path = "../../shared/codec-probe/mod.rs"]
pub mod codec_probe;
#[cfg(target_os = "linux")]
#[path = "../../shared/codec-probe/media.rs"]
mod local_codec_media;
mod network;
mod publish;
pub mod runtime;
#[cfg(not(target_os = "linux"))]
mod local_codec_media {
    use crate::codec_probe::{DeviceIdentity, Direction, Execution, Outcome};
    pub fn current_device(_: &str) -> Option<DeviceIdentity> {
        None
    }
    pub fn check(
        _: crate::video_format::VideoFormat,
        _: Direction,
        _: Option<Execution>,
    ) -> Outcome {
        Outcome::Unavailable("Platform media unavailable".into())
    }
}
#[path = "../../shared/video-format.rs"]
mod video_format;

mod screen_path;
