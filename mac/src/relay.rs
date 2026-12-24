//! One manually connected relay, isolated from LAN discovery and publication.

// The full runtime shares one generation type with its media owners.
#[cfg(feature = "watch")]
use crate::runtime::{Generation, Lifecycle};
#[cfg(not(feature = "watch"))]
include!("../../shared/relay/lifecycle.rs");

include!("../../shared/relay/transport.rs");

#[cfg(feature = "publish")]
#[path = "../../shared/relay/bitrate.rs"]
mod bitrate;

#[cfg(feature = "app")]
#[path = "../../shared/relay/remember.rs"]
pub(crate) mod remember;

#[cfg(test)]
#[path = "../../shared/relay/test_server.rs"]
mod test_server;

#[cfg(all(test, feature = "watch"))]
#[path = "relay/tests.rs"]
mod integration_tests;
