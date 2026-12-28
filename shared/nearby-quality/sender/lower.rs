//! The optional track has its own demand, bounded input and encoder lifetime.
//! Only this task writes its track. The blocking worker never owns a publisher.

use std::sync::Arc;

use anyhow::{Result, ensure};
use moq_mux::catalog;
use moq_net::{Identity, broadcast, track};
use moq_video::{Frame, encode};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinSet;

use crate::nearby_quality::{
    LowerAction, LowerGate, LowerOutput, LowerTrack, Offer, PayloadReaders,
};

/// The owner restricts the origin before confirming each offer. The screen
/// and its optional video have independently authorized paths.
pub(crate) struct Access {
    pub(crate) current: watch::Receiver<Option<Candidate>>,
    pub(crate) confirmed: watch::Sender<Option<(Identity, Offer)>>,
    pub(super) payload_readers: Arc<watch::Sender<PayloadReaders>>,
}

impl Access {
    /// Bind only a confirmed, materialized track. A replacement can arrive
    /// before the old connections finish processing their withdrawals.
    pub(crate) fn direct_output(&self) -> Option<crate::nearby_quality::link::Output> {
        let current = self.current.borrow();
        let candidate = current.as_ref()?;
        let track = candidate.track.as_ref()?;
        let approval = self.confirmed.borrow();
        let (share, offer) = approval.as_ref()?;
        if *share != candidate.share || *offer != candidate.offer || track.broadcast.is_closed() {
            return None;
        }
        self.payload_readers
            .send_if_modified(|readers| readers.clear_previous(offer));
        Some(crate::nearby_quality::link::Output::new(
            track.clone(),
            offer.clone(),
            self.payload_readers.clone(),
        ))
    }

    /// Confirm the first live payload reader and clear on the last exit.
    /// Never count headers, intent or bandwidth.
    #[cfg(test)]
    pub(crate) fn set_readers(&self, offer: Option<Offer>) -> bool {
        self.payload_readers
            .send_if_modified(|readers| readers.set(offer))
    }
}

#[derive(Clone)]
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "consumed by the authorization adapter")
)]
pub(crate) struct Candidate {
    pub(crate) share: Identity,
    pub(crate) main: String,
    pub(crate) offer: Offer,
    pub(crate) size: (u32, u32),
    /// Only supplied after confirmation. The default catalog never names it.
    pub(crate) track: Option<LowerTrack>,
    /// Published locally only after a real first keyframe.
    pub(crate) config: Option<hang::catalog::VideoConfig>,
    #[cfg(test)]
    pub(super) input: watch::Receiver<Option<Feed>>,
}

pub(super) struct Control {
    origin: moq_net::origin::Producer,
    current: watch::Sender<Option<Candidate>>,
    confirmed: watch::Receiver<Option<(Identity, Offer)>>,
    payload_readers: watch::Receiver<PayloadReaders>,
}

impl Control {
    pub(super) fn new(origin: &moq_net::origin::Producer) -> (Self, Access) {
        let (current, offered) = watch::channel(None);
        let (approve, confirmed) = watch::channel(None);
        let (readers, payload_readers) = watch::channel(PayloadReaders::default());
        (
            Self {
                origin: origin.clone(),
                current,
                confirmed,
                payload_readers,
            },
            Access {
                current: offered,
                confirmed: approve,
                payload_readers: Arc::new(readers),
            },
        )
    }
}

/// Withdraw on every exit, including cancellation during an open or a write.
struct Published<'a> {
    current: &'a watch::Sender<Option<Candidate>>,
    feed: &'a watch::Sender<Option<Feed>>,
}

impl Drop for Published<'_> {
    fn drop(&mut self) {
        self.feed.send_replace(None);
        self.current.send_replace(None);
    }
}

pub(super) struct Feed {
    frames: mpsc::Sender<Arc<Frame>>,
    overflow: Arc<Notify>,
}

impl Feed {
    #[cfg(test)]
    pub(super) fn hold_slot(&self) -> mpsc::OwnedPermit<Arc<Frame>> {
        self.frames.clone().try_reserve_owned().unwrap()
    }

    pub(super) fn send(&self, frame: &Arc<Frame>) {
        if self.frames.try_send(frame.clone()).is_err() {
            self.overflow.notify_one();
        }
    }
}

pub(super) type Workers = JoinSet<Result<()>>;

/// Never join a busy encoder on the capture path. The next lower offer and
/// final shutdown both wait for the previous worker to release the hardware.
pub(super) async fn drain(workers: &mut Workers) {
    while let Some(result) = workers.join_next().await {
        if let Err(error) = result
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            tracing::warn!(%error, "Nearby lower encoder stopped");
        }
    }
}

/// Demand::wanted also counts queries, fetches and outstanding group readers.
fn live(track: &track::Producer) -> bool {
    track.subscription().is_some_and(|subscription| {
        subscription
            .ranges
            .iter()
            .any(|range| matches!(range.start, track::Start::Live { .. }) && range.end.is_none())
    })
}

async fn until_idle(track: &mut track::Producer) -> moq_net::Result<()> {
    while live(track) {
        track.subscription_changed().await?;
    }
    Ok(())
}

pub(super) struct Lower<'a> {
    pub(super) broadcast: &'a broadcast::Producer,
    pub(super) share: Identity,
    pub(super) main: &'a str,
    pub(super) clock: moq_mux::Clock,
    pub(super) config: encode::Config,
    pub(super) feed: &'a watch::Sender<Option<Feed>>,
    pub(super) workers: &'a mut Workers,
}

impl Lower<'_> {
    pub(super) async fn run(&mut self, control: &mut Control) {
        let main_size = (self.config.width, self.config.height);
        while let Some(mut gate) = LowerGate::new(main_size) {
            drain(self.workers).await;
            if control.current.is_closed()
                || control.confirmed.has_changed().is_err()
                || control.payload_readers.has_changed().is_err()
            {
                return;
            }
            let offer = gate.offer();
            let mut candidate = Candidate {
                share: self.share.clone(),
                main: self.main.to_owned(),
                offer: offer.clone(),
                size: gate.size(),
                track: None,
                config: None,
                #[cfg(test)]
                input: self.feed.subscribe(),
            };
            let _published = Published {
                current: &control.current,
                feed: self.feed,
            };
            control.current.send_replace(Some(candidate.clone()));
            loop {
                let matches = control
                    .confirmed
                    .borrow_and_update()
                    .as_ref()
                    .is_some_and(|(share, allowed)| *share == self.share && *allowed == offer);
                if matches {
                    break;
                }
                tokio::select! {
                    _ = control.current.closed() => return,
                    changed = control.confirmed.changed() => if changed.is_err() { return; },
                    changed = control.payload_readers.changed() => if changed.is_err() { return; },
                }
            }

            // A confirmation is single-use. Even a rapid revoke/regrant of
            // the same value invalidates this attempt.
            let approved = control.confirmed.clone();
            let result = tokio::select! {
                biased;
                _ = control.current.closed() => return,
                _ = control.confirmed.changed() => Ok(()),
                result = self.serve(
                    &control.origin,
                    &mut gate,
                    &mut candidate,
                    &control.current,
                    &approved,
                    &mut control.payload_readers,
                ) => result,
            };
            gate.retire(&offer);
            if let Err(error) = result {
                tracing::warn!(%error, "withdrawing Nearby lower video");
            }
        }
    }

    async fn serve(
        &mut self,
        origin: &moq_net::origin::Producer,
        gate: &mut LowerGate,
        candidate: &mut Candidate,
        current: &watch::Sender<Option<Candidate>>,
        approved: &watch::Receiver<Option<(Identity, Offer)>>,
        readers: &mut watch::Receiver<PayloadReaders>,
    ) -> Result<()> {
        // Keep importer metadata private. Only the independently scoped
        // video route carries media, on the original screen clock.
        let mut local = broadcast::Info::new().produce();
        let catalog = catalog::Producer::new(
            &mut local,
            catalog::Config::default().with_clock(self.clock.clone()),
        )?;
        let (_output, lower, track) = LowerOutput::open(
            origin,
            self.broadcast,
            catalog.track_info(hang::catalog::PRIORITY.video),
        )?;
        candidate.track = Some(lower);
        current.send_replace(Some(candidate.clone()));
        // Metadata subscriptions can create exactly the same Live aggregate
        // as payload subscriptions, and keep it alive after the last viewer.
        let admission = |gate: &mut LowerGate, readers: &watch::Receiver<PayloadReaders>| {
            let confirmation = approved.borrow();
            let permission = confirmation
                .as_ref()
                .filter(|(share, _)| *share == candidate.share && !confirmation.has_changed())
                .map(|(_, offer)| offer);
            let evidence = readers.borrow();
            let demand =
                (matches!(readers.has_changed(), Ok(false)) && live(&track)).then_some(&*evidence);
            gate.update(permission, demand)
        };
        let mut subscriber = track.clone();
        while admission(gate, readers) != LowerAction::Start {
            tokio::select! {
                changed = readers.changed() => if changed.is_err() { return Ok(()); },
                changed = subscriber.subscription_changed() => { changed?; },
            }
        }
        let mut config = self.config.clone();
        (config.width, config.height) = gate.size();
        config.resize = Some(Default::default());
        let overflow = Arc::new(Notify::new());
        let (frames, input) = mpsc::channel(1);
        let (encoded, mut output) = mpsc::channel(1);
        let encoder = config.clone();
        let permission = approved.clone();
        let active = readers.clone();
        self.workers
            .spawn_blocking(move || encode_frames(&encoder, &permission, &active, input, encoded));
        let mut publisher = None;
        loop {
            let packet = tokio::select! {
                biased;
                // A rapid exit and reentry must also retire this generation.
                _ = readers.changed() => return Ok(()),
                result = until_idle(&mut subscriber) => return Ok(result?),
                _ = overflow.notified() => anyhow::bail!("lower video input is full"),
                message = output.recv() => match message {
                    Some(message) => message,
                    None => return Ok(()),
                },
            };
            if admission(gate, readers) != LowerAction::Keep || !gate.accepts(&candidate.offer) {
                return Ok(());
            }
            let Packet::Frame(packet) = packet else {
                self.feed.send_replace(Some(Feed {
                    frames: frames.clone(),
                    overflow: overflow.clone(),
                }));
                continue;
            };
            if publisher.is_none() {
                ensure!(packet.keyframe, "lower video did not start with a keyframe");
                let mut description = moq_mux::codec::h264::config(&packet.payload)?;
                ensure!(
                    description.coded_width == Some(config.width)
                        && description.coded_height == Some(config.height),
                    "lower encoder produced an unexpected size"
                );
                description.bitrate = Some(config.resolved_bitrate().as_bps());
                description.framerate = Some(config.framerate.as_f64());
                description.reorder = Some(0);
                publisher = Some(encode::Publisher::new(
                    track.clone(),
                    catalog.reserve().with_interval(config.effective_join()),
                    description,
                )?);
            }
            let video = publisher
                .as_mut()
                .expect("initialized by the first keyframe");
            video.publish(&packet)?;
            ensure!(
                video.demand().name() == track.name(),
                "lower decoder identity changed"
            );
            if candidate.config.is_none() {
                candidate.config = catalog.snapshot().video.renditions.remove(track.name());
                ensure!(
                    candidate.config.is_some(),
                    "missing lower video configuration"
                );
                current.send_replace(Some(candidate.clone()));
            }
        }
    }
}

enum Packet {
    Ready,
    Frame(encode::Encoded),
}

fn encode_frames(
    config: &encode::Config,
    permission: &watch::Receiver<Option<(Identity, Offer)>>,
    readers: &watch::Receiver<PayloadReaders>,
    mut input: mpsc::Receiver<Arc<Frame>>,
    output: mpsc::Sender<Packet>,
) -> Result<()> {
    // The worker may have waited to start or be holding a queued frame when
    // permission or the last payload reader disappeared.
    let ended = || {
        output.is_closed()
            || !matches!(permission.has_changed(), Ok(false))
            || !matches!(readers.has_changed(), Ok(false))
    };
    if ended() {
        return Ok(());
    }
    let mut encoder = encode::Encoder::new(config)?;
    let mut order = super::OutputOrder::new(encoder.name(), encoder.applied().preset)?;
    tracing::info!(encoder = encoder.name(), "opened Nearby lower encoder");
    if output.blocking_send(Packet::Ready).is_err() {
        return Ok(());
    }
    while let Some(frame) = input.blocking_recv() {
        if ended() {
            break;
        }
        encoder.encode(&frame)?;
        while let Some(packet) = encoder.receive()? {
            order.check(&packet, config.size())?;
            if output.blocking_send(Packet::Frame(packet)).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{
        Format,
        tests::{MAIN, poll_pending},
    };
    use super::*;

    #[test]
    fn history_and_bounded_reads_are_not_live_viewers() {
        let broadcast = broadcast::Info::new().produce();
        let track = broadcast.create_track("optional", None).unwrap();
        let history = track.subscribe(track::Subscription::from(track::Start::Oldest));
        assert!(track.demand().wanted());
        assert!(!live(&track));
        drop(history);
        let finite = track.subscribe(track::Subscription::from(
            track::Range::default().with_end(9),
        ));
        assert!(!live(&track));
        drop(finite);
        let viewer = track.subscribe(None);
        assert!(live(&track));
        drop(viewer);
        assert!(!live(&track));
    }

    #[tokio::test]
    async fn unrelated_grants_track_lookups_and_metadata_only_reads_do_not_start_an_encoder() {
        let (origin, _driver) = moq_net::origin::Producer::new(Default::default());
        let screen = origin
            .route(
                "moqcast.screen/test",
                moq_net::origin::RouteOptions::hidden(),
            )
            .unwrap();
        let other = origin
            .route("other", moq_net::origin::RouteOptions::hidden())
            .unwrap();
        let (mut control, access) = Control::new(&origin);
        let (feed, input) = watch::channel(None);
        let mut workers = Workers::new();
        let mut config = Format::new(MAIN, None).main((1920, 1080)).unwrap();
        config.backend = encode::Backend::Software;
        let mut lower = Lower {
            broadcast: screen.broadcast(),
            share: screen.identity(),
            main: "original",
            clock: moq_mux::Clock::new(),
            config,
            feed: &feed,
            workers: &mut workers,
        };
        {
            let run = lower.run(&mut control);
            tokio::pin!(run);
            poll_pending(run.as_mut()).await;
            let candidate = access.current.borrow().clone().unwrap();
            assert!(candidate.track.is_none());
            access
                .confirmed
                .send(Some((other.identity(), candidate.offer.clone())))
                .unwrap();
            poll_pending(run.as_mut()).await;
            assert!(access.current.borrow().as_ref().unwrap().track.is_none());

            access
                .confirmed
                .send(Some((screen.identity(), candidate.offer.clone())))
                .unwrap();
            poll_pending(run.as_mut()).await;
            let lower = access
                .current
                .borrow()
                .as_ref()
                .unwrap()
                .track
                .clone()
                .unwrap();
            let name = lower.name;
            let reader = lower.broadcast;
            let lookup = reader.track(&name).unwrap();
            poll_pending(run.as_mut()).await;
            assert!(input.borrow().is_none());
            assert!(access.current.borrow().as_ref().unwrap().config.is_none());
            // A premature snapshot from the owner cannot replace SDK Live.
            assert!(access.set_readers(Some(candidate.offer)));
            poll_pending(run.as_mut()).await;
            assert!(access.set_readers(None));
            poll_pending(run.as_mut()).await;
            drop(lookup);
            let headers = reader.meta(&name).unwrap().subscribe(None).await.unwrap();
            poll_pending(run.as_mut()).await;
            let stale = LowerGate::new((1920, 1080)).unwrap().offer();
            assert!(access.set_readers(Some(stale)));
            poll_pending(run.as_mut()).await;
            drop(headers);
        }
        assert!(workers.is_empty(), "headers alone started an encoder");
        assert!(access.current.borrow().is_none());
    }
}
