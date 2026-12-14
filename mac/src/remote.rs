//! Direct-session screen directory, scoped to this application's screen paths.

#[path = "../../shared/nearby-directory.rs"]
mod directory;

pub(crate) use directory::{Directory, Update};
#[cfg(feature = "watch")]
pub(crate) use directory::{ScreenAvailability, ScreenView};

fn announcement_peer<'a>(path: &'a str, local_peer_id: &str) -> Option<&'a str> {
    crate::contract::screen_peer_id(path).filter(|peer_id| *peer_id != local_peer_id)
}
