//! The ordinary Nearby connection can carry screens, including their original
//! audio, in both directions. Limit the origin views *before* starting QUIC:
//! a connection can redial, and session token grants are additive.

use moq_net::{Prefixes, origin};

use super::link::sharing::Sharing;
use crate::nearby_ingress;

/// A direct session with a private grant must be rebuilt by its owner.
/// Ordinary sessions retain the SDK's transparent reconnect policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reconnect {
    Sdk,
    Owner,
}

pub(crate) struct Screens {
    publish: origin::Consumer,
    receive: origin::Producer,
}

impl Screens {
    pub(crate) fn new(
        publish: &origin::Producer,
        receive: &origin::Producer,
    ) -> Result<Self, moq_tokio::Error> {
        // The receive and send experiments are independent. Ordinary
        // sessions remain screen-only in both directions.
        Self::scoped(publish, receive, nearby_ingress::enabled())
    }

    fn scoped(
        publish: &origin::Producer,
        receive: &origin::Producer,
        choices: bool,
    ) -> Result<Self, moq_tokio::Error> {
        let screens: Prefixes =
            [moq_net::Prefix::try_from("moqcast.screen").expect("static screen prefix")]
                .into_iter()
                .collect();
        Ok(Self {
            publish: publish.consume().scope("", &screens)?,
            receive: if choices {
                nearby_ingress::with_choices(receive)?
            } else {
                receive.scope("", &screens)?
            },
        })
    }

    pub(crate) fn dial(
        self,
        config: moq_tokio::connect::Config,
        targets: moq_tokio::Addrs,
        expected_path: &str,
        sharing: Option<&Sharing>,
    ) -> Result<(moq_tokio::Connecting, Reconnect), moq_tokio::Error> {
        let sharing = sharing.filter(|sender| {
            sender.origin().node() == self.publish.node()
                && crate::nearby_quality::link::direct_target(&config, &targets, expected_path)
        });
        let client = config.init(moq_tokio::quic::Config::default())?;
        if let Some(sharing) = sharing {
            let connection = sharing.dial(client, targets, self.receive)?;
            return Ok((connection, Reconnect::Owner));
        }
        let connection = client
            .with_reconnect(true)
            .with_publisher(self.publish)
            .with_subscriber(self.receive)
            .connect(targets);
        Ok((connection, Reconnect::Sdk))
    }

    // The listener must check its path credential first.
    pub(crate) async fn accept(
        self,
        request: moq_tokio::server::Request,
        sharing: Option<&Sharing>,
    ) -> Result<moq_net::Session, moq_tokio::Error> {
        if let Some(sharing) = sharing
            && request.query().is_none()
            && request.token().is_none()
            && sharing.origin().node() == self.publish.node()
        {
            return sharing.accept(request, self.receive).await;
        }
        request
            .with_publisher(self.publish)
            .with_subscriber(self.receive)
            .ok()
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_video_only_extends_the_receive_side() {
        let (local, _a) = origin::Producer::new(Default::default());
        let (remote, _b) = origin::Producer::new(Default::default());
        let link = Screens::scoped(&local, &remote, true).unwrap();
        for path in ["moqcast.view/id", "moqcast.lower/id"] {
            assert!(link.receive.allowed().matches(path));
            assert!(!link.publish.allowed().matches(path));
        }
        assert!(!link.receive.allowed().matches("other/id"));
        assert!(link.receive.allowed().matches("moqcast.screen/id"));
    }

    #[test]
    fn ordinary_links_never_expose_or_import_lower_video() {
        let (local, _a) = origin::Producer::new(Default::default());
        let (remote, _b) = origin::Producer::new(Default::default());
        let link = Screens::scoped(&local, &remote, false).unwrap();
        for allowed in [link.publish.allowed(), link.receive.allowed()] {
            assert!(allowed.matches("moqcast.screen/desktop"));
            assert!(!allowed.overlaps("moqcast.lower"));
            assert!(!allowed.overlaps("moqcast.view"));
        }
        assert!(local.allowed().matches("moqcast.lower/desktop/one"));
        assert!(remote.allowed().matches("moqcast.lower/desktop/one"));
    }
}
