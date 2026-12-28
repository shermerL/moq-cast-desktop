//! An existing direct connection can outlive many local screen shares.
//! One slot belongs to the publishing origin, not to the process or a peer.
use super::{Access, Link, Output, Publication};
use anyhow::{Result, ensure};
use moq_net::{auth, origin, stats};
use std::sync::Arc;
use tokio::sync::watch;

struct Active {
    screen: origin::Route,
    output: Output,
}

#[derive(Clone)]
pub(crate) struct Sharing {
    origin: origin::Producer,
    current: watch::Sender<Option<Arc<Active>>>,
}

pub(crate) struct Registration {
    current: watch::Sender<Option<Arc<Active>>>,
    active: Arc<Active>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.current.send_if_modified(|slot| {
            if slot
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(live, &self.active))
            {
                *slot = None;
                return true;
            }
            false
        });
    }
}

impl Sharing {
    pub(crate) fn requested() -> bool {
        std::env::var_os("MOQCAST_NEARBY_DUAL_SEND").as_deref() == Some(std::ffi::OsStr::new("1"))
    }

    pub(crate) fn enabled(origin: &origin::Producer) -> Option<Self> {
        Self::requested().then(|| Self::new(origin))
    }

    #[cfg(test)]
    pub(super) async fn disconnected(&self) {
        self.current.closed().await;
    }

    pub(crate) fn new(origin: &origin::Producer) -> Self {
        Self {
            origin: origin.clone(),
            current: watch::channel(None).0,
        }
    }

    pub(crate) fn origin(&self) -> &origin::Producer {
        &self.origin
    }

    pub(crate) fn register(&self, screen: &origin::Route, output: Output) -> Result<Registration> {
        ensure!(
            screen.is_announced()
                && output.lower.screen.is_clone(&screen.broadcast().consume())
                && !output.lower.broadcast.is_closed()
                && !output.viewers.is_closed(),
            "inactive Nearby output"
        );
        let active = Arc::new(Active {
            screen: screen.clone(),
            output,
        });
        self.current.send_replace(Some(active.clone()));
        Ok(Registration {
            current: self.current.clone(),
            active,
        })
    }

    fn peer(
        &self,
        receive: &origin::Producer,
    ) -> Result<(Peer, origin::Consumer), moq_tokio::Error> {
        let mut base = auth::Grant::default();
        base.subscribe
            .insert("moqcast.screen".try_into().expect("screen prefix"));
        base.publish = receive.allowed();
        let mut ceiling = base.subscribe.clone();
        for name in ["moqcast.view", "moqcast.lower"] {
            ceiling.insert(name.try_into().expect("static video prefix"));
        }
        let publisher = self.origin.consume().scope("", &ceiling)?;
        let peer = Peer {
            origin: self.origin.clone(),
            changes: self.current.subscribe(),
            meter: Publication::meter(),
            base,
        };
        Ok((peer, publisher))
    }

    // Called only for a single, fingerprint-pinned cluster authority. The
    // transport must not present any credential before its ceiling is set.
    pub(in crate::nearby_quality) fn dial(
        &self,
        client: moq_tokio::Client,
        targets: moq_tokio::Addrs,
        receive: origin::Producer,
    ) -> Result<moq_tokio::Connecting, moq_tokio::Error> {
        let (peer, publisher) = self.peer(&receive)?;
        let url = targets.as_slice()[0].url().clone();
        let dials = moq_tokio::connection::Dials::new();
        let connecting = client
            .with_reconnect(false)
            .with_credentials(dials.clone())
            .with_stats(peer.meter.clone())
            .with_publisher(publisher)
            .with_subscriber(receive)
            .connect(targets);
        let handle = connecting.auth();
        handle.authorize(&peer.base);
        tokio::spawn(async move {
            let Some(first) = dials.next().await else {
                return;
            };
            if first.url() != &url {
                return;
            }
            first.present(Vec::new());
            // A handover or a fresh handshake must never inherit this grant.
            // Dropping an unanswered dial terminates the old policy.
            tokio::select! {
                biased;
                _ = dials.next() => {}
                () = peer.follow(handle) => {}
            }
        });
        Ok(connecting)
    }

    // The caller has already checked the normal path credential. No HELLO
    // tokens or alternative grants may attach to this path-only session.
    pub(in crate::nearby_quality) async fn accept(
        &self,
        request: moq_tokio::server::Request,
        receive: origin::Producer,
    ) -> Result<moq_net::Session, moq_tokio::Error> {
        let handle = request.auth();
        let (peer, publisher) = self.peer(&receive)?;
        handle.authorize(&peer.base);
        let session = request
            .with_stats(peer.meter.clone())
            .with_publisher(publisher)
            .with_subscriber(receive)
            .ok()
            .await?;
        peer.serve(handle);
        Ok(session)
    }
}

struct Peer {
    meter: stats::Session,
    base: auth::Grant,
    origin: origin::Producer,
    changes: watch::Receiver<Option<Arc<Active>>>,
}

impl Peer {
    /// Observe the session's own authorization handle. Keeping a cloned
    /// Session here would defeat cancellation by its last real owner.
    fn serve(self, handle: auth::Handle) {
        tokio::spawn(async move {
            let mut lifetime = handle.grant();
            tokio::select! {
                biased;
                () = async { while lifetime.changed().await.is_ok() {} } => {}
                () = self.follow(handle) => {}
            }
        });
    }

    async fn follow(mut self, handle: auth::Handle) {
        loop {
            let active = self.changes.borrow_and_update().clone();
            let Some(active) = active else {
                if self.changes.changed().await.is_err() {
                    return;
                }
                continue;
            };
            let output = &active.output;
            let result = tokio::select! {
                biased;
                changed = self.changes.changed() => {
                    handle.authorize(&self.base);
                    if changed.is_err() { return; }
                    continue;
                },
                () = output.lower.broadcast.closed() => None,
                () = output.viewers.closed() => None,
                result = Self::choices(&self.origin, &active, &self.base, handle.clone(), self.meter.clone()) => Some(result),
            };
            // Always undo the private lane and optional read. The ordinary
            // video, audio and opposite direction keep their original grant.
            handle.authorize(&self.base);
            if let Some(Err(error)) = &result {
                tracing::warn!(%error, "Nearby video option unavailable");
            }
            if self.changes.changed().await.is_err() {
                return;
            }
        }
    }

    async fn choices(
        origin: &origin::Producer,
        active: &Active,
        base: &auth::Grant,
        handle: auth::Handle,
        meter: stats::Session,
    ) -> Result<()> {
        let prepared = Publication::new(origin, &active.screen)?;
        let mut grant = base.clone();
        for path in prepared.base.subscribe.iter() {
            grant.subscribe.insert(path.clone());
        }
        let mut link = Link {
            choices: prepared.choices,
            screen: prepared.screen,
            generation: 0,
            changes: prepared.changes,
            access: Access::new(handle, grant)?,
            meter,
            transport: None,
        };
        while active.screen.is_announced() && !active.output.lower.broadcast.is_closed() {
            // After the final exit the encoder retires this identity. Only
            // the next registration can offer a fresh stream.
            let demand = active.output.viewers.subscribe();
            link.exchange(&active.output, None).await?;
            if demand.has_changed()? && demand.borrow().count == 0 {
                break;
            }
        }
        Ok(())
    }
}
