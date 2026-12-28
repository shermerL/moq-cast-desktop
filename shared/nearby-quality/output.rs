//! An independently revocable route for one optional H.264 encoder.
//! The session owner must scope every peer before supplying the origin.
//! Neither a random name nor an unlisted track restricts read access.

use anyhow::{Context, Result};
use moq_net::{Identity, broadcast, origin, track};

/// Kept by the worker, never by an observer of the candidate.
pub(crate) struct LowerOutput(origin::Route);

/// Send only the path, pinned identity and track name to an approved reader.
/// The local handle does not own the route or extend the encoder's lifetime.
#[derive(Clone)]
pub(crate) struct LowerTrack {
    pub(super) screen: broadcast::Consumer,
    pub(crate) broadcast: broadcast::Consumer,
    pub(crate) identity: Identity,
    pub(crate) name: String,
}

impl LowerOutput {
    pub(crate) fn open(
        origin: &origin::Producer,
        screen: &broadcast::Producer,
        info: track::Info,
    ) -> Result<(Self, LowerTrack, track::Producer)> {
        let peer = screen
            .info()
            .path
            .as_str()
            .strip_prefix("moqcast.screen/")
            .filter(|id| !id.is_empty() && !id.contains('/'))
            .context("expected the peer path of a Nearby screen")?;
        // A sibling of the screen prefix, never a child of a main-only grant.
        // Reopening at the same dimensions still starts a different stream.
        let key = Identity::random();
        let path = format!("moqcast.lower/{peer}/{}", key.as_str());
        let route = origin.route(path.as_str(), origin::RouteOptions::hidden())?;
        let name = format!("{}.avc3", key.as_str());
        let track = route
            .broadcast()
            .reserve_unlisted_track(name.as_str())
            .ok_or(moq_net::Error::Duplicate)?
            .accept(info);
        let lower = LowerTrack {
            screen: screen.consume(),
            broadcast: route.broadcast().consume(),
            identity: route.identity(),
            name,
        };
        route.announce()?;
        Ok((Self(route), lower, track))
    }
}

impl Drop for LowerOutput {
    fn drop(&mut self) {
        // Withdrawing alone leaves held broadcast readers alive.
        self.0.withdraw();
        self.0.broadcast().close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withdrawing_the_lower_route_keeps_the_screen_and_never_reuses_the_old_stream() {
        let (origin, _driver) = origin::Producer::new(Default::default());
        let screen = origin
            .route("moqcast.screen/test", origin::RouteOptions::hidden())
            .unwrap();
        screen.announce().unwrap();
        let open =
            || LowerOutput::open(&origin, screen.broadcast(), track::Info::default()).unwrap();
        let (output, first, old) = open();
        assert!(output.0.is_announced());
        assert_eq!(output.0.identity(), first.identity);
        assert!(!first.broadcast.is_clone(&screen.broadcast().consume()));
        assert!(
            first
                .broadcast
                .info()
                .path
                .as_str()
                .starts_with("moqcast.lower/test/")
        );
        assert_eq!(first.name, old.name());
        drop(output);
        assert!(first.broadcast.is_closed());
        assert!(screen.is_announced());
        let (_output, next, _new) = open();
        assert_ne!(first.identity, next.identity);
        assert_ne!(first.broadcast.info().path, next.broadcast.info().path);
        assert_ne!(first.name, next.name);
        assert!(!next.broadcast.is_closed());
    }
}
