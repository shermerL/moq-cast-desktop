//! Screen publication lifecycle and media pipeline.

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
#[path = "../../../shared/nearby-quality/sender/mod.rs"]
pub(crate) mod nearby;
pub(crate) mod session;
pub(crate) mod source;
