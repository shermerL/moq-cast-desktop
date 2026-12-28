//! One choice per direct link and generation. The viewer subscribes to
//! request the grant, then confirms after opening the actual video track.
//! The signals are private to the link. Video is shared across links.
use super::{Link, Output, Selection};
use anyhow::{Context, Result, ensure};
use moq_net::{Identity, Timestamp, auth, broadcast, frame, origin, track};
use tokio::time::{Instant, timeout_at};

const REQUEST: &str = "watch";
const READY: &str = "ready";

pub(super) struct Lane {
    pub(super) id: Identity,
    origin: origin::Producer,
}

impl Lane {
    pub(super) fn new(origin: &origin::Producer, base: &mut auth::Grant) -> Result<Self> {
        let id = Identity::random();
        let path = format!("moqcast.view/{}", id.as_str());
        let prefix = moq_net::Prefix::try_from(path.as_str())?;
        let only = [prefix.clone()].into_iter().collect();
        base.subscribe.insert(prefix);
        Ok(Self {
            id,
            origin: origin.scope("", &only)?,
        })
    }
}

fn signal(route: &origin::Route, name: &str) -> Result<track::Producer> {
    Ok(route
        .broadcast()
        .reserve_unlisted_track(name)
        .context("duplicate viewer signal")?
        .accept(track::Info::default()))
}

fn reply(track: &track::Producer, bytes: &[u8]) -> Result<()> {
    let frame = frame::Frame::new(Timestamp::unscaled(0), bytes.to_vec());
    track.append_group(frame)?.finish()?;
    Ok(())
}

async fn requested(track: &mut track::Producer) -> Result<()> {
    while track.subscription().is_none() {
        track.subscription_changed().await?;
    }
    Ok(())
}

async fn released(track: &mut track::Producer) -> Result<()> {
    while track.subscription().is_some() {
        track.subscription_changed().await?;
    }
    Ok(())
}

// A cancellation at any await after granting must also undo the grant.
struct Grant<'a, 'b> {
    link: &'a mut Link<'b>,
    receipt: Identity,
}

impl Drop for Grant<'_, '_> {
    fn drop(&mut self) {
        self.link.end(&self.receipt);
    }
}

impl Link<'_> {
    // A cancelled or expired handshake consumes this offer, not the screen.
    // Keep errors from the signal tracks distinct from an incomplete request.
    async fn confirmed(
        &mut self,
        held: &mut track::Producer,
        next: &mut track::Producer,
        deadline: Instant,
    ) -> Result<bool> {
        tokio::select! {
            biased;
            () = self.ended() => Ok(false),
            result = released(held) => result.map(|()| false),
            () = tokio::time::sleep_until(deadline) => Ok(false),
            result = requested(next) => result.map(|()| true),
        }
    }

    /// Serve a locally approved option, never a path supplied by the peer.
    /// The caller may withdraw the option by dropping this future at any time.
    pub(crate) async fn serve_choice(&mut self, output: &Output, deadline: Instant) -> Result<()> {
        let lower = &output.lower;
        ensure!(
            self.screen.is_announced()
                && lower.screen.is_clone(&self.screen.broadcast().consume())
                && !lower.broadcast.is_closed()
                && !output.viewers.is_closed()
                && Instant::now() < deadline,
            "inactive Nearby choice"
        );
        tokio::select! {
            () = lower.broadcast.closed() => Ok(()),
            () = output.viewers.closed() => Ok(()),
            result = self.exchange(output, Some(deadline)) => result,
        }
    }

    pub(super) async fn exchange(
        &mut self,
        output: &Output,
        deadline: Option<Instant>,
    ) -> Result<()> {
        let lower = &output.lower;
        let generation = self
            .generation
            .checked_add(1)
            .context("viewer generation exhausted")?;
        let selected = Selection {
            link: self.id().clone(),
            screen: self.screen.identity(),
            generation,
            lower: lower.identity.clone(),
            name: lower.name.clone(),
        };
        let key = selected
            .name
            .strip_suffix(".avc3")
            .context("expected lower AVC track")?;
        let path = format!(
            "moqcast.view/{}/{generation}/{}/{}/{key}",
            selected.link.as_str(),
            selected.screen.as_str(),
            selected.lower.as_str()
        );
        let route = self
            .choices
            .origin
            .route(path.as_str(), origin::RouteOptions::hidden())?;
        // Demand can be visible before the session meter updates, and a
        // metadata reader also causes demand. Only a payload reader can
        // follow this one-use response to the subscription for this choice.
        let ticket = Identity::random();
        let mut request = signal(&route, REQUEST)?;
        let mut watch = signal(&route, ticket.as_str())?;
        let mut ready = signal(&route, READY)?;
        route.announce()?;
        // A mesh can predate the share. Start its setup budget only on a
        // real request, never while a user is just looking at the menu.
        tokio::select! {
            () = self.ended() => return Ok(()),
            result = async {
                if let Some(end) = deadline {
                    timeout_at(end, requested(&mut request)).await??;
                } else {
                    requested(&mut request).await?;
                }
                Ok::<_, anyhow::Error>(())
            } => result?,
        }
        let deadline =
            deadline.unwrap_or_else(|| Instant::now() + std::time::Duration::from_secs(5));
        reply(&request, ticket.as_str().as_bytes())?;
        let signals = &route.broadcast().info().path;
        if !self.confirmed(&mut request, &mut watch, deadline).await?
            || !self.reading(signals, REQUEST)
        {
            // No grant was issued, but this ticket must never be reused.
            self.generation = generation;
            return Ok(());
        }
        drop(request);
        let receipt = self.begin(&selected, output)?;
        let grant = Grant {
            link: self,
            receipt,
        };
        if !grant
            .link
            .confirmed(&mut watch, &mut ready, deadline)
            .await?
            || !grant.link.reading(signals, ticket.as_str())
            || !grant.link.subscribed(&grant.receipt, output)
        {
            // Dropping the grant revokes only this viewer's pending read.
            return Ok(());
        }
        reply(&ready, &[1])?;
        tokio::select! {
            () = grant.link.ended() => Ok(()),
            result = released(&mut watch) => result,
            result = released(&mut ready) => result,
        }
    }
}

/// A single announced option on the origin receiving this direct session.
/// The main broadcast remains the owner of audio and the fallback picture.
pub(crate) struct Choice {
    peer: moq_net::NodeId,
    path: String,
    identity: Identity,
    screen: broadcast::Consumer,
    lower_path: String,
    lower: Identity,
    name: String,
}

fn valid_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn subscribe(broadcast: &broadcast::Consumer, name: &str) -> Result<track::Subscriber> {
    Ok(broadcast
        .track(name)?
        .subscribe(track::Subscription::default())
        .await?)
}

async fn response(track: &mut track::Subscriber) -> Result<frame::Frame> {
    let mut group = track
        .recv_group()
        .await?
        .context("missing Nearby response")?;
    group.read_frame().await?.context("empty Nearby response")
}

impl Choice {
    pub(crate) fn announced(
        screen: &broadcast::Consumer,
        event: &origin::RouteEvent,
    ) -> Option<Self> {
        if !matches!(
            event.kind,
            origin::RouteKind::Start | origin::RouteKind::Restart
        ) || !event.announce.route.available()
            || screen.is_closed()
        {
            return None;
        }
        let path = event.announce.prefix.as_str();
        let mut parts = path.strip_prefix("moqcast.view/")?.split('/');
        let link = parts.next()?;
        let generation = parts.next()?.parse::<u64>().ok()?;
        let scene = parts.next()?;
        let lower = parts.next()?;
        let key = parts.next()?;
        // Only the fixed, locally generated identifiers are legal. A peer
        // cannot point playback at an arbitrary track, path or another screen.
        let current = screen.info().identity.as_ref()?;
        let peer = screen
            .info()
            .path
            .as_str()
            .strip_prefix("moqcast.screen/")?;
        if parts.next().is_some()
            || generation == 0
            || peer.is_empty()
            || peer.contains('/')
            || current.is_minted()
            || current.as_str() != scene
            || [link, scene, lower, key].iter().any(|id| !valid_key(id))
        {
            return None;
        }
        Some(Self {
            peer: event.announce.route.peer_node()?,
            path: path.to_owned(),
            identity: event.announce.route.identity().clone(),
            screen: screen.clone(),
            lower_path: format!("moqcast.lower/{peer}/{key}"),
            lower: lower.parse().ok()?,
            name: format!("{key}.avc3"),
        })
    }

    /// Resolving the control broadcast does not consume the one-use offer.
    pub(crate) async fn prepare<'a>(
        &'a self,
        media: &'a origin::Consumer,
        current: &broadcast::Consumer,
        deadline: Instant,
    ) -> Result<Prepared<'a>> {
        ensure!(
            current.is_clone(&self.screen) && !current.is_closed() && Instant::now() < deadline,
            "expired Nearby choice"
        );
        let lookup = media.request(self.path.as_str(), self.identity.clone());
        let control = tokio::select! {
            () = current.closed() => anyhow::bail!("screen ended"),
            result = timeout_at(deadline, lookup) => result??,
        };
        Ok(Prepared {
            choice: self,
            media,
            control,
            deadline,
        })
    }

    // Keep both signal subscriptions until playback exits. The original
    // broadcast still owns the capture and audio subscription.
    async fn confirm(
        &self,
        media: &origin::Consumer,
        control: &broadcast::Consumer,
        ticket: &str,
        mut routes: origin::Routes,
    ) -> Result<Viewing> {
        let mut watch = subscribe(control, ticket).await?;
        loop {
            let event = tokio::select! {
                _ = watch.recv_group() => anyhow::bail!("Nearby offer withdrawn"),
                event = routes.next() => event.context("Nearby link ended")?,
            };
            if event.announce.prefix.as_str() != self.lower_path {
                continue;
            }
            let route = &event.announce.route;
            // Re-entry can first replay the previous, unavailable route.
            // Wait for this grant without reading from the retired one.
            if !route.available()
                || !matches!(
                    event.kind,
                    origin::RouteKind::Start
                        | origin::RouteKind::Update
                        | origin::RouteKind::Restart
                )
            {
                continue;
            }
            ensure!(
                route.identity() == &self.lower && route.peer_node() == Some(self.peer),
                "different Nearby video route"
            );
            break;
        }
        let lower = media
            .request(self.lower_path.as_str(), self.lower.clone())
            .await?;
        let video = subscribe(&lower, &self.name).await?;
        let mut ready = subscribe(control, READY).await?;
        let ack = response(&mut ready).await?;
        ensure!(
            ack.payload.as_ref() == [1] && !self.screen.is_closed(),
            "stale Nearby confirmation"
        );
        Ok(Viewing {
            screen: self.screen.clone(),
            video,
            watch,
            _ready: ready,
            routes,
            peer: self.peer,
            lower: self.lower.clone(),
            lower_path: self.lower_path.clone(),
        })
    }

    #[cfg(test)]
    pub(crate) async fn watch(
        &self,
        media: &origin::Consumer,
        current: &broadcast::Consumer,
        deadline: Instant,
    ) -> Result<Viewing> {
        self.prepare(media, current, deadline)
            .await?
            .request(std::future::pending())
            .await?
            .context("cancelled Nearby choice")
    }
}

// A resolved offer stays bound to its original screen, peer and deadline.
pub(crate) struct Prepared<'a> {
    choice: &'a Choice,
    media: &'a origin::Consumer,
    control: broadcast::Consumer,
    deadline: Instant,
}

impl Prepared<'_> {
    /// Keep the first subscription through the bounded reply, even if the
    /// viewer cancels in flight. Otherwise we cannot tell whether this offer
    /// was spent. Never confirm a cancelled request or open its video.
    pub(crate) async fn request(
        self,
        retired: impl Future<Output = ()>,
    ) -> Result<Option<Viewing>> {
        let Self {
            choice,
            media,
            control,
            deadline,
        } = self;
        let setup = async {
            let routes = media
                .scope(
                    "",
                    &[moq_net::Prefix::try_from(choice.lower_path.as_str())?]
                        .into_iter()
                        .collect(),
                )?
                .routes();
            let mut request = subscribe(&control, REQUEST).await?;
            let reply = response(&mut request).await?;
            ensure!(reply.payload.len() == 32, "invalid Nearby response size");
            let ticket = std::str::from_utf8(reply.payload.as_ref())?;
            ensure!(valid_key(ticket), "invalid Nearby response");
            tokio::select! {
                biased;
                () = retired => Ok(None),
                result = choice.confirm(media, &control, ticket, routes) => result.map(Some),
            }
        };
        tokio::select! {
            () = choice.screen.closed() => anyhow::bail!("screen ended"),
            result = timeout_at(deadline, setup) => result?,
        }
    }
}

pub(crate) struct Viewing {
    screen: broadcast::Consumer,
    video: track::Subscriber,
    watch: track::Subscriber,
    _ready: track::Subscriber,
    routes: origin::Routes,
    peer: moq_net::NodeId,
    lower: Identity,
    lower_path: String,
}

impl Viewing {
    /// A choice is consumed once. Drop the entire read on cancellation,
    /// including the decoder and either subscription that keeps it alive.
    pub(crate) async fn receive<T: Future<Output = Result<()>>>(
        mut self,
        retired: impl Future<Output = ()>,
        read: impl FnOnce(track::Subscriber) -> T,
    ) -> Result<()> {
        // Keep the cursor that observed the grant. Re-resolving the same
        // identity on another session must not extend this reader's lease.
        let withdrawn = async {
            while let Some(event) = self.routes.next().await {
                if event.announce.prefix.as_str() != self.lower_path {
                    continue;
                }
                let route = &event.announce.route;
                if !matches!(event.kind, origin::RouteKind::Update)
                    || !route.available()
                    || route.identity() != &self.lower
                    || route.peer_node() != Some(self.peer)
                {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = retired => Ok(()),
            () = withdrawn => Ok(()),
            () = self.screen.closed() => Ok(()),
            _ = self.watch.recv_group() => Ok(()),
            result = read(self.video) => result,
        }
    }

    #[cfg(test)]
    pub(crate) fn video(&mut self) -> &mut track::Subscriber {
        &mut self.video
    }
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_and_incomplete_requests_leave_a_fresh_choice_on_the_same_screen() {
    use super::{
        sharing::Sharing,
        tests::{before_share, next_choice},
    };
    use crate::nearby_quality::{LowerGate, LowerOutput, PayloadReaders};
    use std::{sync::Arc, time::Duration};

    moq_tokio::crypto::install_default();
    tokio::time::timeout(Duration::from_secs(6), async {
        let origin = moq_tokio::origin::spawn();
        let sharing = Sharing::new(&origin);
        let (_local, peer) = before_share(&sharing, false).await;
        let path = "moqcast.screen/desktop";
        let screen = origin.route(path, origin::RouteOptions::hidden()).unwrap();
        screen.announce().unwrap();
        let current = peer.resolve(path, screen.identity()).await;
        let (_route, lower, _video) =
            LowerOutput::open(&origin, screen.broadcast(), Default::default()).unwrap();
        let (tx, mut readers) = tokio::sync::watch::channel(PayloadReaders::default());
        let output = Output::new(
            lower,
            LowerGate::new((1920, 1080)).unwrap().offer(),
            Arc::new(tx),
        );
        let _registration = sharing.register(&screen, output).unwrap();
        let media = peer.media.consume();
        let mut routes = media.routes();
        let first = next_choice(&mut routes, &current).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        let prepared = first.prepare(&media, &current, deadline).await.unwrap();
        // The request is in flight when the user cancels. Once a reply
        // arrives, cancellation wins over opening the confirmation track.
        let cancelled = prepared.request(std::future::ready(())).await.unwrap();
        assert!(cancelled.is_none());

        let second = next_choice(&mut routes, &current).await;
        assert_ne!(second.path, first.path);
        // The video subscription can disappear before the publisher sees
        // ready. Keep both signals open so only the missing video rejects it.
        let control = second
            .prepare(&media, &current, deadline)
            .await
            .unwrap()
            .control;
        let mut request = subscribe(&control, REQUEST).await.unwrap();
        let ticket = response(&mut request).await.unwrap();
        let _watch = subscribe(&control, std::str::from_utf8(&ticket.payload).unwrap())
            .await
            .unwrap();
        if let Ok(mut ready) = subscribe(&control, READY).await {
            assert!(response(&mut ready).await.is_err());
        }
        let next = next_choice(&mut routes, &current).await;
        assert_ne!(next.path, second.path);
        assert!(!readers.has_changed().unwrap());
        let viewing = next
            .watch(&media, &current, Instant::now() + Duration::from_secs(3))
            .await
            .unwrap();
        readers.changed().await.unwrap();
        drop(viewing);
        readers.changed().await.unwrap();
    })
    .await
    .expect("a cancelled handshake left the screen without an offer");
}
