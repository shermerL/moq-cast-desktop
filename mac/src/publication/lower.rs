//! One optional Nearby rendition of an already negotiated screen source.
//! Only the publication owner can supply the read grant and mapped frames.
//! This module never opens a capture stream or reads a clock.

use std::sync::Arc;

use crate::nearby_quality::{self, LowerAction, LowerGate, LowerOutput, LowerTrack, fit_size};
pub(super) use crate::nearby_quality::{Offer, PayloadReaders};
use anyhow::{Result, ensure};
use hang::catalog::VideoConfig;
use moq_mux::catalog::{self, Stream};
use moq_mux::container;
use moq_net::{broadcast, track};
use moq_video::{Color, Frame, FrameRate, Size, capture, encode};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// Supplied by the Nearby owner only after it has established read access.
/// Neither a track name nor an Offer is an access credential.
pub(super) struct ReadGrant {
    pub(super) origin: moq_net::origin::Producer,
    pub(super) broadcast: broadcast::Consumer,
    pub(super) offer: Offer,
    pub(super) revoked: oneshot::Receiver<()>,
}

/// The owner confirms this offer only while it has actual video payload
/// readers. Clear on the last departure and close the channel on teardown.
/// A header-only subscriber can produce the same SDK ranges as a video reader.
pub(super) type ContentReaders = watch::Receiver<PayloadReaders>;

struct Main {
    name: String,
    config: VideoConfig,
}

impl Main {
    fn matches(&self, root: &hang::Catalog) -> bool {
        let entries = &root.video.renditions;
        entries.len() == 1
            && entries.get(&self.name).is_some_and(|current| {
                current.enabled
                    && current.same_identity(&self.config)
                    && current.coded_width == self.config.coded_width
                    && current.coded_height == self.config.coded_height
                    && current.framerate == self.config.framerate
                    && current.reorder == self.config.reorder
            })
    }

    async fn ended(self, mut changes: catalog::Consumer, scope: broadcast::Consumer) -> Result<()> {
        loop {
            tokio::select! {
                _ = scope.closed() => return Ok(()),
                change = changes.next() => {
                    if !change?.is_some_and(|root| self.matches(&root.value)) {
                        return Ok(());
                    }
                }
            }
        }
    }
}

/// Use the negotiated stream's pixel size, never the picker's size in points.
pub(super) struct Candidate<'a> {
    gate: LowerGate,
    main: Main,
    source: Size,
    screen: &'a broadcast::Producer,
    catalog: &'a catalog::Producer,
}

impl<'a> Candidate<'a> {
    pub(super) fn new(
        options: &encode::Capture,
        source: Size,
        screen: &'a broadcast::Producer,
        catalog: &'a catalog::Producer,
    ) -> Option<Self> {
        if !matches!(
            options.capture.source,
            capture::Source::Display(_) | capture::Source::Window(_)
        ) || options.codec != encode::Codec::H264
            || options.capture.framerate? != FrameRate::new(30, 1).expect("valid frame rate")
            || !options.on_demand
            || !options.renditions.is_empty()
        {
            return None;
        }
        let limit = options.max_size?;
        let bounds = (limit.width, limit.height);
        let size = fit_size((source.width, source.height), bounds)?;
        let mut entries = catalog.snapshot().video.renditions.into_iter();
        let (name, config) = entries.next()?;
        // codedWidth/Height are ceilings. A reopened source can send a smaller
        // picture under the same name when parameter sets travel in-band.
        let ceiling = (config.coded_width?, config.coded_height?);
        if !config.enabled
            || entries.next().is_some()
            || !matches!(config.codec, hang::catalog::VideoCodec::H264(_))
            || config.framerate != Some(30.0)
            || config.reorder != Some(0)
            || fit_size(ceiling, bounds)? != ceiling
            || size.0 > ceiling.0
            || size.1 > ceiling.1
            || (config.description.is_some() && size != ceiling)
        {
            return None;
        }
        Some(Self {
            gate: LowerGate::new(size)?,
            main: Main { name, config },
            source,
            screen,
            catalog,
        })
    }

    pub(super) fn offer(&self) -> Offer {
        self.gate.offer()
    }

    /// Return one connection-facing output for all viewers of this encoder.
    /// Losing that owner closes the receiver even when capture is idle.
    pub(super) fn bind_direct(
        self,
        grant: ReadGrant,
    ) -> Result<(LowerVideo, nearby_quality::link::Output)> {
        let offer = self.offer();
        let (viewers, readers) = watch::channel(PayloadReaders::default());
        let video = self.bind(grant, readers)?;
        let output =
            nearby_quality::link::Output::new(video.lower.clone(), offer, Arc::new(viewers));
        Ok((video, output))
    }

    /// Reserve a name without starting capture or encoding. The owner sends
    /// or drops the revocation signal on any loss of access.
    pub(super) fn bind(self, grant: ReadGrant, readers: ContentReaders) -> Result<LowerVideo> {
        self.bind_with(grant, readers, open_encoder)
    }

    fn bind_with<E>(
        self,
        mut grant: ReadGrant,
        readers: ContentReaders,
        open: impl FnOnce(encode::Config) -> Result<E> + Send + 'static,
    ) -> Result<LowerVideo>
    where
        E: FnMut(&Frame) -> Packet + 'static,
    {
        ensure!(
            grant.offer == self.offer()
                && grant.broadcast.is_clone(&self.screen.consume())
                && !grant.broadcast.is_closed(),
            "stale lower video permission"
        );
        ensure!(
            matches!(
                grant.revoked.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "lower video permission ended"
        );
        ensure!(
            self.main.matches(&self.catalog.snapshot()),
            "main video changed"
        );
        ensure!(
            readers.has_changed().is_ok(),
            "lower video reader channel closed"
        );
        let ended = self.main.ended(self.catalog.consume()?, grant.broadcast);

        let (output, lower, track) = LowerOutput::open(
            &grant.origin,
            self.screen,
            self.catalog.track_info(hang::catalog::PRIORITY.video),
        )?;
        let (frames, input) = mpsc::channel(1);
        let (active, demand) = watch::channel(false);
        let (stop, stopped) = oneshot::channel();
        let driver = Driver {
            _output: output,
            gate: self.gate,
            authorized: grant.offer,
            revoked: grant.revoked,
            readers,
            track,
            input,
            active,
            stopped,
        };
        let task = tokio::spawn(driver.run(open, ended));
        Ok(LowerVideo {
            lower,
            source: self.source,
            demand,
            frames,
            stop: Some(stop),
            task,
        })
    }
}

/// The main publication still owns the only capture. Race `changed` alongside
/// its own demand, even when a read is pending or the screen has gone blank.
pub(super) struct LowerVideo {
    pub(super) lower: LowerTrack,
    source: Size,
    demand: watch::Receiver<bool>,
    frames: mpsc::Sender<Arc<Frame>>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<()>>,
}

impl LowerVideo {
    pub(super) fn name(&self) -> &str {
        &self.lower.name
    }

    pub(super) fn needs_capture(&self, main_wanted: bool) -> bool {
        main_wanted
            || (self.stop.is_some() && self.demand.has_changed().is_ok() && *self.demand.borrow())
    }

    /// Both false and channel closure retire this offer. Do not wait for a frame.
    pub(super) async fn changed(&mut self) -> Option<bool> {
        self.demand.changed().await.ok()?;
        Some(*self.demand.borrow_and_update())
    }

    /// Borrow exactly the Arc handed to the main encoder, after the SDK's
    /// per-frame offset, reopen lead and monotonic floor have been applied.
    pub(super) fn submit_mapped(&mut self, frame: &Arc<Frame>) {
        if frame.size() != self.source {
            self.stop.take();
            return;
        }
        if self.needs_capture(false)
            && let Err(error) = self.frames.try_send(frame.clone())
        {
            // Never stall the main encoder. A full queue ends the entire offer.
            if matches!(error, mpsc::error::TrySendError::Full(_)) {
                tracing::warn!("lower video queue full, withdrawing rendition");
            }
            self.stop.take();
        }
    }

    /// Join cleanup before starting another encoder. Dropping the handle also
    /// disconnects `stop`, including when the publication itself is cancelled.
    pub(super) async fn finish(mut self) -> Result<()> {
        self.stop.take();
        (&mut self.task).await?
    }
}

impl Drop for LowerVideo {
    fn drop(&mut self) {
        self.stop.take();
    }
}

fn live(subscription: Option<track::Subscription>) -> bool {
    subscription.is_some_and(|s| {
        s.ranges
            .iter()
            .any(|range| matches!(range.start, track::Start::Live { .. }) && range.end.is_none())
    })
}

struct Driver {
    _output: LowerOutput,
    gate: LowerGate,
    authorized: Offer,
    revoked: oneshot::Receiver<()>,
    readers: ContentReaders,
    track: track::Producer,
    input: mpsc::Receiver<Arc<Frame>>,
    active: watch::Sender<bool>,
    stopped: oneshot::Receiver<()>,
}

type Packet = Result<Option<encode::Encoded>>;
type Job = (Arc<Frame>, oneshot::Sender<Packet>);

impl Driver {
    fn update(&mut self) -> LowerAction {
        if !matches!(
            self.revoked.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) || !matches!(
            self.stopped.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) || self.readers.has_changed().is_err()
        {
            self.gate.retire(&self.authorized);
            return LowerAction::Retire;
        }
        let open_live = live(self.track.subscription());
        let readers = self.readers.borrow();
        let confirmed = open_live.then_some(&*readers);
        let action = self.gate.update(Some(&self.authorized), confirmed);
        if action == LowerAction::Start {
            self.active.send_replace(true);
        }
        action
    }

    async fn run<E>(
        mut self,
        open: impl FnOnce(encode::Config) -> Result<E> + Send + 'static,
        ended: impl Future<Output = Result<()>>,
    ) -> Result<()>
    where
        E: FnMut(&Frame) -> Packet + 'static,
    {
        let mut worker = None;
        let result = tokio::select! {
            biased;
            result = ended => result,
            result = self.drive(open, &mut worker) => result,
        };
        self.gate.retire(&self.authorized);
        if *self.active.borrow() {
            self.active.send_replace(false);
        }
        // Withdraw the track and release the queued frame before waiting for
        // an uncancellable VideoToolbox call or its teardown.
        drop(self);
        if let Some(worker) = worker {
            worker.await?;
        }
        result
    }

    async fn drive<E>(
        &mut self,
        open: impl FnOnce(encode::Config) -> Result<E> + Send + 'static,
        worker: &mut Option<JoinHandle<()>>,
    ) -> Result<()>
    where
        E: FnMut(&Frame) -> Packet + 'static,
    {
        let (work, jobs) = mpsc::channel::<Job>(1);
        let mut startup = Some((open, jobs));
        // VideoToolbox already emits one Annex B access unit per frame, with
        // SPS/PPS on each keyframe. A plain hang writer keeps this track out
        // of the main catalog and cannot mint a replacement on a format change.
        let wire = catalog::hang::Wire::legacy(container::Kind::Video);
        let mut output = container::Producer::new(self.track.clone(), wire);
        let mut format: Option<VideoConfig> = None;
        let mut pending: Option<oneshot::Receiver<Packet>> = None;
        let mut previous = None;
        loop {
            let active = self.gate.accepts(&self.authorized);
            tokio::select! {
                biased;
                _ = &mut self.stopped => break,
                _ = &mut self.revoked => break,
                changed = self.readers.changed() => {
                    if changed.is_err() || self.update() == LowerAction::Retire { break; }
                }
                change = self.track.subscription_changed() => {
                    // Never undo an observed last departure with a later join.
                    if !live(change?) && active { break; }
                    if self.update() == LowerAction::Retire { break; }
                }
                reply = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                    pending = None;
                    if self.update() == LowerAction::Retire { break; }
                    let Some(packet) = reply?? else { continue };
                    if packet.keyframe {
                        let current = self.keyframe_config(&packet)?;
                        if let Some(initial) = &format {
                            ensure!(initial.same_identity(&current), "lower video identity changed");
                        } else {
                            format = Some(current);
                        }
                    } else {
                        ensure!(format.is_some(), "lower video did not start with a keyframe");
                    }
                    if self.update() != LowerAction::Keep { break; }
                    let frame = container::Frame::new(packet.timestamp, packet.payload)
                        .with_keyframe(packet.keyframe);
                    output.write(frame)?;
                }
                frame = self.input.recv(), if active && pending.is_none() => {
                    let Some(frame) = frame else { break };
                    if self.update() == LowerAction::Retire { break; }
                    let micros = frame.timestamp.as_micros()?;
                    ensure!(previous.is_none_or(|last| micros > last), "non-increasing mapped video timestamp");
                    previous = Some(micros);
                    if let Some((open, jobs)) = startup.take() {
                        let size = self.gate.size();
                        *worker = Some(tokio::task::spawn_blocking(move || encode_frames(size, open, jobs)));
                    }
                    let (reply, result) = oneshot::channel();
                    work.try_send((frame, reply)).map_err(|_| anyhow::anyhow!("lower video worker unavailable"))?;
                    pending = Some(result);
                }
            }
        }
        Ok(())
    }

    fn keyframe_config(&self, packet: &encode::Encoded) -> Result<VideoConfig> {
        let rendition = moq_mux::codec::h264::config(&packet.payload)?;
        let (width, height) = self.gate.size();
        ensure!(
            rendition.coded_width == Some(width)
                && rendition.coded_height == Some(height)
                && rendition.reorder == Some(0)
                && rendition.description.is_none(),
            "unexpected lower video format"
        );
        Ok(rendition)
    }
}

// An encoder and its callbacks stay on one worker. It has no publication or track.
fn encode_frames<E>(
    (width, height): (u32, u32),
    open: impl FnOnce(encode::Config) -> Result<E>,
    mut jobs: mpsc::Receiver<Job>,
) where
    E: FnMut(&Frame) -> Packet,
{
    let Some((first, reply)) = jobs.blocking_recv() else {
        return;
    };
    if reply.is_closed() {
        return;
    }
    let mut config = encode::Config::new(
        width,
        height,
        FrameRate::new(30, 1).expect("valid frame rate"),
    );
    config.codec = encode::Codec::H264;
    config.backend = encode::Backend::Hardware;
    config.resize = Some(Default::default());
    config.color = Some(
        first
            .surface
            .color()
            .unwrap_or_else(|| Color::infer(first.size())),
    );
    let mut encode = match open(config) {
        Ok(encode) => encode,
        Err(error) => {
            let _ = reply.send(Err(error));
            return;
        }
    };
    let mut next = Some((first, reply));
    while let Some((frame, reply)) = next {
        if reply.is_closed() || reply.send(encode(&frame)).is_err() {
            break;
        }
        next = jobs.blocking_recv();
    }
}

fn open_encoder(config: encode::Config) -> Result<impl FnMut(&Frame) -> Packet> {
    let mut encoder = encode::Encoder::new(&config)?;
    ensure!(
        encoder.name() == "videotoolbox" && encoder.execution() == Some("hardware"),
        "lower video requires hardware VideoToolbox"
    );
    encoder.cut()?;
    Ok(move |frame: &Frame| {
        encoder.encode(frame)?;
        let packet = encoder.receive()?;
        if let Some(packet) = &packet {
            ensure!(
                packet.timestamp == frame.timestamp,
                "lower video timestamp changed"
            );
            ensure!(
                encoder.receive()?.is_none(),
                "unexpected delayed video output"
            );
        }
        Ok(packet)
    })
}

#[cfg(test)]
mod tests;
