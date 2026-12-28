//! The publisher gives each raw connection a separate access owner before
//! serving it. Do not share this handle with a reconnect or another writer.
//! Token grants are additive: the host must exclude overlapping token grants
//! and bind the origin ceiling before accepting a connection.

use super::{
    LowerTrack,
    link::{Output, Viewer},
};
use anyhow::{Result, ensure};
use moq_net::{Identity, Prefix, auth, broadcast};

/// The owner maps an accepted request on this connection to a fresh receipt.
/// Neither a track name nor an old receipt can open a read.
pub(crate) struct Access {
    handle: auth::Handle,
    base: auth::Grant,
    active: Option<Read>,
}

struct Read {
    receipt: Identity,
    lower: LowerTrack,
    prefix: Prefix,
    viewer: Option<Viewer>,
}

impl Access {
    pub(crate) fn new(handle: auth::Handle, base: auth::Grant) -> Result<Self> {
        let mut access = Self {
            handle,
            base: auth::Grant::default(),
            active: None,
        };
        access.replace_base(base)?;
        Ok(access)
    }

    pub(crate) fn replace_base(&mut self, base: auth::Grant) -> Result<()> {
        if base.subscribe.overlaps("moqcast.lower") {
            self.active = None;
            self.base = auth::Grant::default();
            self.handle.authorize(&self.base);
            anyhow::bail!("base grant overlaps the lower video namespace");
        }
        self.base = base;
        if self
            .active
            .as_ref()
            .is_some_and(|read| !self.permits(&read.lower))
        {
            self.active = None;
        }
        self.refresh();
        Ok(())
    }

    fn permits(&self, lower: &LowerTrack) -> bool {
        !lower.screen.is_closed()
            && !lower.broadcast.is_closed()
            && self
                .base
                .subscribe
                .matches(lower.screen.info().path.as_str())
    }

    // The caller has already approved this peer and checked the request
    // generation. Only the local publication supplies a path to authorize.
    pub(crate) fn begin(
        &mut self,
        screen: &broadcast::Consumer,
        lower: &LowerTrack,
        identity: &Identity,
        track: &str,
    ) -> Result<Identity> {
        ensure!(self.active.is_none(), "a lower read is still active");
        ensure!(
            lower.screen.is_clone(screen)
                && self.permits(lower)
                && lower.identity == *identity
                && lower.name == track,
            "stale lower video request"
        );
        let receipt = Identity::random();
        self.active = Some(Read {
            receipt: receipt.clone(),
            lower: lower.clone(),
            viewer: None,
            prefix: lower.broadcast.info().path.as_str().try_into()?,
        });
        self.refresh();
        Ok(receipt)
    }

    pub(super) fn subscribed(&mut self, receipt: &Identity, output: &Output) -> bool {
        let Some(read) = self.active.as_mut() else {
            return false;
        };
        if read.receipt != *receipt || read.viewer.is_some() {
            return false;
        }
        read.viewer = output.join(&read.lower);
        read.viewer.is_some()
    }

    pub(crate) fn end(&mut self, receipt: &Identity) -> bool {
        if !self
            .active
            .as_ref()
            .is_some_and(|read| read.receipt == *receipt)
        {
            return false;
        }
        self.active = None;
        self.handle.authorize(&self.base);
        true
    }

    fn refresh(&self) {
        let mut grant = self.base.clone();
        if let Some(read) = &self.active {
            grant.subscribe.insert(read.prefix.clone());
        }
        self.handle.authorize(&grant);
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        if self.active.is_some() {
            self.handle.authorize(&self.base);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::LowerOutput;
    use super::*;
    use moq_net::{origin, track};

    fn grant(path: &str) -> auth::Grant {
        let mut base = auth::Grant::default();
        base.subscribe.insert(path.try_into().unwrap());
        base
    }

    #[test]
    fn only_a_current_scene_and_receipt_can_change_the_lower_grant() {
        let (origin, _driver) = origin::Producer::new(Default::default());
        let main = "moqcast.screen/peer";
        let screen = origin.route(main, origin::RouteOptions::hidden()).unwrap();
        let other = origin
            .route("moqcast.screen/other", origin::RouteOptions::hidden())
            .unwrap();
        screen.announce().unwrap();
        let (output, low, _video) =
            LowerOutput::open(&origin, screen.broadcast(), track::Info::default()).unwrap();
        let current = screen.broadcast().consume();
        let mut access = Access::new(auth::Handle::new(), grant(main)).unwrap();
        let begin = |access: &mut Access| access.begin(&current, &low, &low.identity, &low.name);
        assert!(
            access
                .begin(&other.broadcast().consume(), &low, &low.identity, &low.name)
                .is_err()
        );
        assert!(
            access
                .begin(&current, &low, &Identity::random(), &low.name)
                .is_err()
        );
        assert!(
            access
                .begin(&current, &low, &low.identity, "different")
                .is_err()
        );
        let first = begin(&mut access).unwrap();
        assert!(begin(&mut access).is_err());
        assert!(access.end(&first));
        let second = begin(&mut access).unwrap();
        assert!(!access.end(&first));
        assert!(access.end(&second));
        let third = begin(&mut access).unwrap();
        access.replace_base(grant("moqcast.screen/other")).unwrap();
        assert!(!access.end(&third));
        assert!(begin(&mut access).is_err());
        access.replace_base(grant(main)).unwrap();
        drop(output);
        assert!(begin(&mut access).is_err());
    }

    #[test]
    fn overlapping_base_grants_cannot_keep_a_lower_read_alive() {
        for path in ["", "moqcast.lower", "moqcast.lower/peer/one"] {
            assert!(Access::new(auth::Handle::new(), grant(path)).is_err());
        }
    }
}
