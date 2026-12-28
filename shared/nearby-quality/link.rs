//! A locally approved publisher on one direct Nearby connection. Select this
//! at setup instead of a screen-only connection, never as a side effect of
//! discovery. No credential from the viewer supplies an origin prefix.

use super::{LowerTrack, Offer, PayloadReaders, access::Access};
use anyhow::{Result, ensure};
use moq_net::{Identity, SessionError, auth, origin, stats};
use moq_tokio::{Addrs, connect, connection::Dials, server::Request};
use std::sync::{Arc, Weak};
use tokio::{sync::watch, time::Instant};

#[path = "link/choice.rs"]
pub(crate) mod choice;
#[path = "link/sharing.rs"]
pub(crate) mod sharing;

pub(crate) fn direct_target(
    config: &connect::Config,
    targets: &Addrs,
    expected_path: &str,
) -> bool {
    let [target] = targets.as_slice() else {
        return false;
    };
    let url = target.url();
    target.addresses().is_some()
        && url.scheme() == "moqt"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path() == expected_path
        && expected_path
            .strip_prefix("/.cluster/")
            .is_some_and(|secret| !secret.is_empty() && !secret.contains('/'))
        && config.tls.fingerprint.len() == 1
        && !config.tls.fingerprint[0].is_empty()
        && config.goaway.redirect == moq_tokio::Redirect::Ignore
        && config.versions().iter().all(|v| v.has_request_path())
}

/// Borrow, rather than clone, the publication owner's route. A link cannot
/// keep a stopped screen announced. The original audio stays on that screen.
pub(crate) struct Publication<'a> {
    screen: &'a origin::Route,
    publisher: origin::Consumer,
    changes: origin::Routes,
    base: auth::Grant,
    choices: choice::Lane,
}

impl<'a> Publication<'a> {
    pub(crate) fn new(origin: &origin::Producer, screen: &'a origin::Route) -> Result<Self> {
        let path = screen.broadcast().info().path.as_str();
        let Some(peer) = path.strip_prefix("moqcast.screen/") else {
            anyhow::bail!("expected a Nearby screen");
        };
        ensure!(
            screen.is_announced() && !peer.is_empty() && !peer.contains('/') && !peer.contains('*'),
            "invalid or inactive Nearby screen"
        );
        let mut base = auth::Grant::default();
        base.subscribe.insert(path.try_into()?);
        // Register before the handshake so even a withdrawal during setup
        // is visible without waiting for a new video frame.
        let mut changes = origin.consume().scope("", &base.subscribe)?.routes();
        ensure!(
            changes
                .try_next()
                .is_some_and(|event| event.kind == origin::RouteKind::Start
                    && event.announce.prefix.as_str() == path
                    && event.announce.route.identity() == &screen.identity()),
            "screen is not published on this origin"
        );
        let choices = choice::Lane::new(origin, &mut base)?;
        let mut ceiling = base.subscribe.clone();
        ceiling.insert(format!("moqcast.lower/{peer}").as_str().try_into()?);
        Ok(Self {
            screen,
            changes,
            publisher: origin.consume().scope("", &ceiling)?,
            base,
            choices,
        })
    }

    // One meter per direct connection. A track can be live because another
    // peer is watching, even when this peer only reads its metadata.
    fn meter() -> stats::Session {
        stats::Registry::new(stats::Config::new().with_tracks(true))
            .tier(stats::Tier::default())
            .session(stats::SessionInfo::new(moq_net::Path::from_static(
                "nearby",
            )))
    }

    /// Check the ordinary listener credential before accepting the handshake.
    /// This path is for direct, path-only Nearby peers; no extra token issuer.
    pub(crate) async fn accept(
        self,
        request: Request,
        authorized: impl FnOnce(&str) -> bool,
    ) -> Result<Link<'a>> {
        if !authorized(request.path())
            || request.query().is_some()
            || request.token().is_some()
            || !self.screen.is_announced()
        {
            request.reject(SessionError::Unauthorized);
            anyhow::bail!("invalid Nearby read credential");
        }
        let access = Access::new(request.auth(), self.base)?;
        let meter = Self::meter();
        let session = request
            .with_stats(meter.clone())
            .with_publisher(self.publisher)
            .ok()
            .await?;
        Link::new(
            self.screen,
            self.changes,
            self.choices,
            access,
            meter,
            Transport::Inbound(session),
        )
    }

    /// One pinned authority can have many LAN sockets. Keep the SDK's socket
    /// race and the caller's absolute deadline. A new handshake always needs
    /// a new Link: an elevated auth handle must not survive automatic redial.
    pub(crate) async fn dial(
        self,
        config: connect::Config,
        targets: Addrs,
        expected_path: &str,
        deadline: Instant,
    ) -> Result<Link<'a>> {
        ensure!(
            direct_target(&config, &targets, expected_path)
                && self.screen.is_announced()
                && Instant::now() < deadline,
            "invalid or expired direct Nearby target"
        );

        let url = targets.as_slice()[0].url();
        let url = url.clone();
        // Build a fresh path-only client. Never overwrite another client's
        // credentials. Dials blocks the transport until the limit is installed.
        let dials = Dials::new();
        let meter = Self::meter();
        let connecting = config
            .init(moq_tokio::quic::Config::default())?
            .with_stats(meter.clone())
            .with_reconnect(false)
            .with_credentials(dials.clone())
            .with_publisher(self.publisher)
            .connect(targets);
        let access = Access::new(connecting.auth(), self.base)?;
        let connection = tokio::time::timeout_at(deadline, async {
            let attempt = dials
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("Nearby dial ended"))?;
            ensure!(
                attempt.url() == &url && self.screen.is_announced(),
                "stale Nearby dial"
            );
            attempt.present(Vec::new());
            Ok::<_, anyhow::Error>(connecting.await?)
        })
        .await??;
        Link::new(
            self.screen,
            self.changes,
            self.choices,
            access,
            meter,
            Transport::Outbound(connection),
        )
    }
}

enum Transport {
    Inbound(moq_net::Session),
    Outbound(moq_tokio::Connection),
}

/// Only the local publication supplies identities for this viewing action.
struct Selection {
    link: Identity,
    screen: Identity,
    generation: u64,
    lower: Identity,
    name: String,
}

pub(crate) struct Link<'a> {
    choices: choice::Lane,
    screen: &'a origin::Route,
    generation: u64,
    changes: origin::Routes,
    access: Access,
    meter: stats::Session,
    // A mesh connection is owned by the network task, never by a share.
    transport: Option<Transport>,
}

impl<'a> Link<'a> {
    fn new(
        screen: &'a origin::Route,
        changes: origin::Routes,
        choices: choice::Lane,
        access: Access,
        meter: stats::Session,
        transport: Transport,
    ) -> Result<Self> {
        ensure!(screen.is_announced(), "Nearby screen ended during setup");
        Ok(Self {
            choices,
            screen,
            generation: 0,
            changes,
            access,
            meter,
            transport: Some(transport),
        })
    }

    fn id(&self) -> &Identity {
        &self.choices.id
    }

    /// Only call for a locally approved selection. The grant alone never
    /// starts capture. Confirm a full subscription separately with subscribed.
    fn begin(&mut self, selected: &Selection, output: &Output) -> Result<Identity> {
        ensure!(
            self.id() == &selected.link
                && self.screen.is_announced()
                && self.screen.identity() == selected.screen
                && selected.generation > self.generation,
            "stale Nearby viewing action"
        );
        let receipt = self.access.begin(
            &self.screen.broadcast().consume(),
            &output.lower,
            &selected.lower,
            &selected.name,
        )?;
        self.generation = selected.generation;
        Ok(receipt)
    }

    fn reading(&self, path: &moq_net::Path, name: &str) -> bool {
        self.meter
            .track(path, name)
            .is_some_and(|track| track.egress.subscriptions == 1)
    }

    fn subscribed(&mut self, receipt: &Identity, output: &Output) -> bool {
        let lower = &output.lower;
        self.screen.is_announced()
            && self.reading(&lower.broadcast.info().path, &lower.name)
            && self.access.subscribed(receipt, output)
    }

    fn end(&mut self, receipt: &Identity) -> bool {
        self.access.end(receipt)
    }

    /// Select alongside explicit viewer actions. Withdrawal can leave a live
    /// producer handle behind; waiting only for transport or frame EOF leaks
    /// the lower grant on static screens.
    pub(crate) async fn ended(&mut self) {
        let disconnected = async {
            let Some(transport) = &self.transport else {
                return std::future::pending::<()>().await;
            };
            match transport {
                Transport::Inbound(session) => {
                    session.closed().await;
                }
                Transport::Outbound(connection) => {
                    let _ = connection.closed().await;
                }
            }
        };
        let withdrawn = async {
            while let Some(event) = self.changes.next().await {
                if event.announce.prefix.as_str() == self.screen.broadcast().info().path.as_str()
                    && (event.kind != origin::RouteKind::Update
                        || event.announce.route.identity() != &self.screen.identity())
                {
                    break;
                }
            }
        };
        tokio::select! {
            () = disconnected => (),
            () = withdrawn => (),
        }
        if self.transport.is_some() {
            self.access
                .replace_base(auth::Grant::default())
                .expect("empty grant");
        }
    }
}

/// One per offered encoder. Multiple connections share this demand snapshot.
/// The worker still checks the actual live subscription on its track.
pub(crate) struct Output {
    lower: LowerTrack,
    offer: Offer,
    viewers: Arc<watch::Sender<PayloadReaders>>,
}

impl Output {
    pub(crate) fn new(
        lower: LowerTrack,
        offer: Offer,
        viewers: Arc<watch::Sender<PayloadReaders>>,
    ) -> Self {
        Self {
            lower,
            offer,
            viewers,
        }
    }

    pub(super) fn join(&self, lower: &LowerTrack) -> Option<Viewer> {
        if self.viewers.is_closed()
            || lower.screen.is_closed()
            || lower.broadcast.is_closed()
            || !lower.broadcast.is_clone(&self.lower.broadcast)
        {
            return None;
        }
        let mut joined = None;
        self.viewers.send_if_modified(|readers| {
            if let Some(period) = &readers.period {
                if **period != self.offer {
                    return false;
                }
                readers.count += 1;
                joined = Some(period.clone());
                false
            } else {
                readers.set(Some(self.offer.clone()));
                joined = readers.period.clone();
                true
            }
        });
        joined.map(|period| Viewer {
            period,
            viewers: Arc::downgrade(&self.viewers),
        })
    }
}

/// A confirmed receipt holds one slot. Exiting a superseded period cannot
/// decrement a new viewer's slot even if both periods used the same offer.
pub(super) struct Viewer {
    period: Arc<Offer>,
    // An outstanding receipt must not keep a stopped output connected.
    viewers: Weak<watch::Sender<PayloadReaders>>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let Some(viewers) = self.viewers.upgrade() else {
            return;
        };
        viewers.send_if_modified(|readers| {
            if !readers
                .period
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &self.period))
            {
                return false;
            }
            readers.count -= 1;
            readers.count == 0 && readers.set(None)
        });
    }
}

#[cfg(test)]
#[path = "link/tests.rs"]
pub(crate) mod tests;
