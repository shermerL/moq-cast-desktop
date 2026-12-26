//! One manually connected relay, isolated from LAN discovery and publication.

// The full runtime shares one generation type with its media owners.
#[cfg(feature = "watch")]
use crate::runtime::{Generation, Lifecycle};
#[cfg(not(feature = "watch"))]
include!("../../shared/relay/lifecycle.rs");

include!("../../shared/relay/transport.rs");

#[path = "../../shared/relay/nearby_allocators.rs"]
mod nearby_allocators;

#[cfg(test)]
pub(crate) use nearby_allocators::AllocatorGuard;
pub(crate) use nearby_allocators::{NearbyAllocators, NearbyPeers};

#[cfg(feature = "publish")]
#[path = "../../shared/relay/bitrate.rs"]
mod bitrate;

#[cfg(feature = "publish")]
pub(crate) use bitrate::{AudioBandwidth, NearbyAudioRegistrar, PublishBandwidth, drive_bridge};

#[cfg(feature = "app")]
#[path = "../../shared/relay/remember.rs"]
pub(crate) mod remember;

#[cfg(test)]
#[path = "../../shared/relay/test_server.rs"]
mod test_server;

#[cfg(all(test, feature = "watch"))]
#[path = "relay/tests.rs"]
mod integration_tests;
