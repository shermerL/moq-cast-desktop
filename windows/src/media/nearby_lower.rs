//! One optional Nearby H.264 track for a single WGC stream and main track.
//!
//! The stock capture driver owns the clock mapping and has no mapped-frame
//! callback. Keep it as the default. A capture owner supplying that callback
//! must call `LowerLane::begin` on every reopen, even at the same dimensions.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use hang::catalog::{VideoCodec, VideoConfig};
use moq_mux::container::{self, Kind, legacy::Wire};
use moq_net::{Identity, broadcast, track};
use moq_video::{Color, Frame, Size, capture::Source, encode};
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use super::Publication;
use crate::nearby_quality::{
    LowerAction, LowerGate, LowerOutput, LowerTrack, Offer, PayloadReaders, fit_size,
};

mod avc;

/// The owner supplies the pre-scoped origin and revokes this offer on loss
/// of access. A main-only grant must never cover its sibling video path.
pub(super) struct ReadGrant {
    pub(super) share: Identity,
    pub(super) main: String,
    pub(super) offer: Offer,
    pub(super) revoked: oneshot::Receiver<()>,
}

/// Owned by the video future across WGC reopens. The route and catalog
/// shutdown remain with Publication::run_tracks. Only the optional encoder
/// waits for its predecessor to release the MFT.
pub(super) struct LowerLane {
    origin: moq_net::origin::Producer,
    share: Identity,
    broadcast: broadcast::Producer,
    catalog: moq_mux::catalog::Producer,
    hardware: Arc<Mutex<()>>,
    current: Option<oneshot::Sender<()>>,
}

pub(super) struct Candidate<'a> {
    lane: &'a mut LowerLane,
    main: track::Demand,
    source: Size,
    gate: LowerGate,
}

impl LowerLane {
    pub(super) fn new(publication: &Publication, origin: &moq_net::origin::Producer) -> Self {
        Self {
            origin: origin.clone(),
            share: publication.route.identity(),
            broadcast: publication.route.broadcast().clone(),
            catalog: publication.catalog.clone(),
            hardware: Arc::default(),
            current: None,
        }
    }

    /// Use the actual catalog and negotiated WGC size, not the picker dimensions.
    /// Replacing a source even with an ineligible one retires the previous offer.
    pub(super) fn begin(
        &mut self,
        options: &encode::Capture,
        main: track::Demand,
        source: Size,
    ) -> Option<Candidate<'_>> {
        self.current = None;
        let snapshot = self.catalog.snapshot();
        let config = snapshot.video.renditions.get(main.name())?;
        if !config.enabled
            || config.broadcast.is_some()
            || !matches!(config.codec, VideoCodec::H264(_))
            || config
                .framerate
                .is_some_and(|rate| rate != super::screen_frame_rate().as_f64())
            || !matches!(
                options.capture.source,
                Source::Display(_) | Source::Window(_)
            )
            || !options.on_demand
            || options.codec != encode::Codec::H264
            || options.capture.framerate != Some(super::screen_frame_rate())
            || !options.renditions.is_empty()
        {
            return None;
        }
        let actual = (config.coded_width?, config.coded_height?);
        let negotiated = (source.width, source.height);
        let expected = match options.max_size {
            Some(limit) => fit_size(negotiated, (limit.width, limit.height))?,
            // Only the existing native hardware policy omits a sender limit.
            None if options.backend == encode::Backend::Hardware => negotiated,
            None => return None,
        };
        if actual != expected {
            return None;
        }
        Some(Candidate {
            lane: self,
            main,
            source,
            gate: LowerGate::new(actual)?,
        })
    }
}

impl Candidate<'_> {
    pub(super) fn offer(&self) -> Offer {
        self.gate.offer()
    }

    /// Only this offer's connection owner can wake the optional worker.
    pub(super) fn bind_direct(
        self,
        grant: ReadGrant,
    ) -> Result<(Input, Driver, crate::nearby_quality::link::Output)> {
        let offer = self.offer();
        let (viewers, readers) = watch::channel(PayloadReaders::default());
        let (input, driver) = self.bind(grant, readers)?;
        let output =
            crate::nearby_quality::link::Output::new(input.lower.clone(), offer, Arc::new(viewers));
        Ok((input, driver, output))
    }

    /// Reserve a fresh track without changing the original catalog. The owner
    /// independently confirms actual payload readers of this offer. Clear the
    /// snapshot on the last departure, even if another viewer is about to join.
    pub(super) fn bind(
        self,
        mut grant: ReadGrant,
        viewers: watch::Receiver<PayloadReaders>,
    ) -> Result<(Input, Driver)> {
        ensure!(
            grant.share == self.lane.share
                && grant.main == self.main.name()
                && grant.offer == self.offer()
                && matches!(
                    grant.revoked.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ),
            "expired or mismatched Nearby read grant"
        );
        ensure!(
            viewers.has_changed().is_ok(),
            "Nearby viewer owner has stopped"
        );
        // Keep both existing media tracks ahead of this optional track.
        let priority = hang::catalog::PRIORITY.video.saturating_sub(1);
        let (output, lower, track) = LowerOutput::open(
            &self.lane.origin,
            &self.lane.broadcast,
            self.lane.catalog.track_info(priority),
        )?;
        let (current, replaced) = oneshot::channel();
        self.lane.current = Some(current);
        let (active, frames) = watch::channel(None);
        let (stop, stopped) = oneshot::channel();
        let (ready, config) = oneshot::channel();
        let input = Input {
            lower,
            config,
            source: self.source,
            share: grant.share,
            main: grant.main,
            frames,
            stop: Some(stop),
        };
        let driver = Driver {
            _output: output,
            gate: self.gate,
            main: self.main,
            track,
            authorized: grant.offer,
            revoked: grant.revoked,
            viewers,
            hardware: self.lane.hardware.clone(),
            replaced,
            active,
            stopped,
            ready: Some(ready),
        };
        Ok((input, driver))
    }
}

/// The capture owner drops this on stop, source replacement or cancellation.
/// Only the main write can backpressure capture or return a publication error.
pub(super) struct Input {
    pub(super) lower: LowerTrack,
    /// In-band parameters checked and the first IDR written. Use only while
    /// this input is current. This is not a remote playback acknowledgement.
    pub(super) config: oneshot::Receiver<VideoConfig>,
    source: Size,
    share: Identity,
    main: String,
    frames: watch::Receiver<Option<mpsc::Sender<Arc<Frame>>>>,
    stop: Option<oneshot::Sender<End>>,
}

impl Input {
    /// Combine with main demand when deciding whether to keep WGC open.
    pub(super) fn wanted(&self) -> bool {
        self.stop.is_some()
            && self
                .frames
                .borrow()
                .as_ref()
                .is_some_and(|tx| !tx.is_closed())
    }

    /// A false result is terminal. Remove this input from the capture loop.
    pub(super) async fn changed(&mut self) -> bool {
        self.frames.changed().await.is_ok() && self.wanted()
    }

    /// On normal end, drain the current MFT before the main catalog is finished.
    /// Dropping the input instead cancels pending output.
    pub(super) fn finish(mut self) {
        self.retire(End::Finished);
    }

    /// Hand off the same WGC picture after mapping its acquisition time once.
    /// A cancelled main write retires the whole capture. Drop this input with it.
    pub(super) async fn write_mapped(
        &mut self,
        lane: &LowerLane,
        main: &mut encode::Producer,
        frame: impl Into<Arc<Frame>>,
    ) -> Result<(), moq_video::Error> {
        let frame = frame.into();
        if let Err(error) = main.write(frame.clone()).await {
            self.retire(End::Stopped);
            return Err(error);
        }
        self.submit(lane, main.demand().name(), &frame);
        Ok(())
    }

    fn submit(&mut self, lane: &LowerLane, main: &str, frame: &Arc<Frame>) {
        if self.stop.is_none() {
            return;
        }
        if self.share != lane.share || main != self.main || frame.size() != self.source {
            self.retire(End::Replaced);
            return;
        }
        let result = self
            .frames
            .borrow()
            .as_ref()
            .map(|tx| tx.try_send(frame.clone()));
        if matches!(result, Some(Err(mpsc::error::TrySendError::Full(_)))) {
            self.retire(End::Overloaded);
        }
    }

    fn retire(&mut self, reason: End) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(reason);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum End {
    Finished,
    Stopped,
    Replaced,
    Retired,
    Overloaded,
}

pub(super) struct Driver {
    _output: LowerOutput,
    gate: LowerGate,
    main: track::Demand,
    track: track::Producer,
    authorized: Offer,
    revoked: oneshot::Receiver<()>,
    viewers: watch::Receiver<PayloadReaders>,
    replaced: oneshot::Receiver<()>,
    hardware: Arc<Mutex<()>>,
    active: watch::Sender<Option<mpsc::Sender<Arc<Frame>>>>,
    stopped: oneshot::Receiver<End>,
    ready: Option<oneshot::Sender<VideoConfig>>,
}

impl Driver {
    /// Drive alongside the main video future. Always withdraw this track before
    /// waiting for an outstanding native call to release its hardware session.
    pub(super) async fn run(self) -> Result<End> {
        self.run_with(|size, worker| encode_frames(size, worker, encode::Encoder::new))
            .await
    }

    fn update(&mut self) -> LowerAction {
        // A grant cannot be renewed in place, including before the first viewer.
        if !matches!(
            self.revoked.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) || self.viewers.has_changed().is_err()
        {
            self.gate.retire(&self.authorized);
            return LowerAction::Retire;
        }
        // Demand::wanted includes retained groups. Even an open-ended Live
        // range can be a metadata-only subscription on the same SDK track.
        let live = self.track.subscription().is_some_and(|subscription| {
            subscription.ranges.iter().any(|range| {
                matches!(range.start, track::Start::Live { .. }) && range.end.is_none()
            })
        });
        let viewers = self.viewers.borrow_and_update();
        self.gate
            .update(Some(&self.authorized), live.then_some(&*viewers))
    }

    fn current(&mut self) -> bool {
        matches!(
            self.replaced.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) && self.update() != LowerAction::Retire
            && self.gate.accepts(&self.authorized)
    }

    async fn run_with(
        mut self,
        encode: impl FnOnce(Size, &mut Worker) -> Result<()> + Send + 'static,
    ) -> Result<End> {
        let slot = self.hardware.clone().lock_owned();
        tokio::pin!(slot);
        let guard = loop {
            let action = self.update();
            if action == LowerAction::Retire {
                return Ok(End::Retired);
            }
            tokio::select! {
                biased;
                stop = &mut self.stopped => return Ok(stop.unwrap_or(End::Stopped)),
                _ = &mut self.revoked => return Ok(End::Retired),
                _ = &mut self.replaced => return Ok(End::Replaced),
                _ = self.main.closed() => return Ok(End::Replaced),
                _ = self.viewers.changed() => {}
                changed = self.track.subscription_changed() => { changed?; }
                guard = &mut slot, if matches!(action, LowerAction::Start | LowerAction::Keep) => break guard,
            }
        };
        if !self.current() {
            return Ok(End::Retired);
        }

        let size = Size::from(self.gate.size());
        let (tx, frames) = mpsc::channel(1);
        let (work, commands) = mpsc::channel(1);
        let (events, mut output) = mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut worker = Worker { events, commands };
            if let Err(error) = encode(size, &mut worker) {
                // A failure that arrives after withdrawal belongs to the old
                // offer. It must not replace the stop reason or reach a new one.
                let _ = worker.events.blocking_send(Event::Failed(error));
            }
        });
        self.active.send_replace(Some(tx));
        let mut video = container::Producer::new(self.track.clone(), Wire(Kind::Video));
        let result = self
            .publish(frames, work, &mut output, &mut video, size)
            .await;
        if matches!(result, Ok(End::Finished)) {
            worker
                .await
                .context("Nearby encoder worker stopped unexpectedly")?;
            let _finished = video.finish()?;
            return result;
        }
        drop(output);
        drop(video);
        drop(self);
        worker
            .await
            .context("Nearby encoder worker stopped unexpectedly")?;
        result
    }

    async fn publish(
        &mut self,
        mut frames: mpsc::Receiver<Arc<Frame>>,
        work: mpsc::Sender<Work>,
        output: &mut mpsc::Receiver<Event>,
        video: &mut container::Producer<Wire>,
        size: Size,
    ) -> Result<End> {
        let mut avc = avc::AccessUnits::default();
        let mut finishing = false;
        let mut ready = false;
        loop {
            tokio::select! {
                biased;
                _ = &mut self.revoked => return Ok(End::Retired),
                _ = &mut self.replaced => return Ok(End::Replaced),
                _ = self.main.closed() => return Ok(End::Replaced),
                _ = self.viewers.changed() => {
                    if !self.current() {
                        return Ok(End::Retired);
                    }
                }
                stop = &mut self.stopped, if !finishing => {
                    let end = stop.unwrap_or(End::Stopped);
                    if end != End::Finished {
                        return Ok(end);
                    }
                    finishing = true;
                    self.active.send_replace(None);
                }
                changed = self.track.subscription_changed() => {
                    changed?;
                    if self.update() == LowerAction::Retire {
                        return Ok(End::Retired);
                    }
                }
                frame = frames.recv(), if ready => {
                    // Recheck after waiting, including the first frame that opens the MFT.
                    if !self.current() {
                        return Ok(End::Retired);
                    }
                    ready = false;
                    // One request per consumed command. The next slot is empty.
                    work.try_send(frame.map_or(Work::Flush, Work::Encode))
                        .context("Nearby video worker did not accept its requested frame")?;
                }
                event = output.recv() => {
                    let packet = match event {
                        Some(Event::Ready) => {
                            ready = true;
                            continue;
                        }
                        Some(Event::Packet(packet)) => packet,
                        Some(Event::Failed(error)) => return Err(error),
                        None => return Ok(if finishing { End::Finished } else { End::Stopped }),
                    };
                    let config = avc.check(&packet, size)?;
                    if !self.current() {
                        return Ok(End::Retired);
                    }
                    let frame = container::Frame::new(packet.timestamp, packet.payload)
                        .with_keyframe(packet.keyframe);
                    video.write(frame)?;
                    if let Some(ready) = self.ready.take() {
                        let _ = ready.send(config.clone());
                    }
                }
            }
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.gate.retire(&self.authorized);
        // A watch receiver keeps its last value even when its sender is gone.
        // Clear demand even when the driver itself is cancelled.
        self.active.send_replace(None);
    }
}

fn lower_config(size: Size, first: &Frame) -> encode::Config {
    let mut config = encode::Config::new(size.width, size.height, super::screen_frame_rate());
    config.codec = encode::Codec::H264;
    config.backend = encode::Backend::Hardware;
    config.preset = encode::Preset::LowLatency;
    config.resize = Some(Default::default());
    config.color = Some(
        first
            .surface
            .color()
            .unwrap_or_else(|| Color::infer(first.size())),
    );
    config
}

// Keep the single waiting frame on the driver side. Withdrawing the track
// releases it even if the native encoder is still inside the previous call.
enum Event {
    Ready,
    Packet(encode::Encoded),
    Failed(anyhow::Error),
}

enum Work {
    Encode(Arc<Frame>),
    Flush,
}

struct Worker {
    events: mpsc::Sender<Event>,
    commands: mpsc::Receiver<Work>,
}

impl Worker {
    fn next(&mut self) -> Option<Work> {
        // Keep the sole command sender in the driver, never inside Ready.
        // A concurrent shutdown must wake us even if nobody receives Ready.
        self.events.blocking_send(Event::Ready).ok()?;
        self.commands.blocking_recv()
    }
}

/// The MFT is thread-bound. A blocked open, write or COM teardown must not
/// park the capture executor. Only the driver above owns publication rights.
fn encode_frames(
    size: Size,
    worker: &mut Worker,
    open: impl FnOnce(&encode::Config) -> Result<encode::Encoder, moq_video::Error>,
) -> Result<()> {
    let Some(Work::Encode(first)) = worker.next() else {
        return Ok(());
    };
    if worker.events.is_closed() {
        return Ok(());
    }
    let mut encoder = open(&lower_config(size, &first))?;
    let mut next = Work::Encode(first);
    while !worker.events.is_closed() {
        let draining = matches!(next, Work::Flush);
        match next {
            Work::Encode(frame) => encoder.encode(&frame)?,
            Work::Flush => encoder.flush()?,
        }
        while let Some(packet) = encoder.receive()? {
            if worker.events.blocking_send(Event::Packet(packet)).is_err() {
                return Ok(());
            }
        }
        if draining {
            break;
        }
        let Some(request) = worker.next() else { break };
        next = request;
    }
    // A withdrawn offer must not drain delayed frames into the next one.
    Ok(())
}

#[cfg(test)]
mod tests;
