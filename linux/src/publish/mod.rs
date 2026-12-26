//! Screen publication lifecycle and media pipeline.

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
pub(crate) mod nearby;
pub(crate) mod session;
pub(crate) mod source;
