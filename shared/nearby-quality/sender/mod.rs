//! Explicit Nearby H.264 path for a publication with a read-permission owner.
//! The normal SDK capture driver does not expose its input frames.

mod lower;

use crate::nearby_quality::link::sharing::Sharing;
#[cfg(test)]
use lower::Access;
use lower::Control;

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use moq_mux::catalog;
use moq_net::{Timestamp, origin, track};
use moq_video::{Color, Frame, FrameRate, Size, encode};
use tokio::sync::watch;

use crate::nearby_quality::fit_size;
use lower::{Feed, Lower, Workers};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    size: Size,
    color: Color,
}

impl Format {
    fn new(size: Size, color: Option<Color>) -> Self {
        Self {
            size,
            color: color.unwrap_or_else(|| Color::infer(size)),
        }
    }

    fn main(self, limit: (u32, u32)) -> Result<encode::Config> {
        let source = (self.size.width, self.size.height);
        let (width, height) = fit_size(source, limit).context("invalid screen geometry")?;
        let mut config = encode::Config::new(width, height, FrameRate::new(30, 1).unwrap());
        config.codec = encode::Codec::H264;
        config.preset = encode::Preset::LowLatency;
        config.color = Some(self.color);
        if (width, height) != source {
            config.resize = Some(Default::default());
        }
        Ok(config)
    }
}

/// The same selected source survives viewer changes, but only a single open
/// may exist. The parent awaits release even if it cancelled the open itself.
trait Source {
    async fn open(&mut self) -> Result<Format>;
    async fn read(&mut self) -> Result<Option<Frame>>;
    async fn release(&mut self) -> Result<(), String>;
}

/// Keep the SDK path for adaptive sharing, other codecs, and a user
/// ceiling that already fits the smaller rendition.
pub(crate) fn eligible(video: crate::video_format::ShareVideo, fixed_rate: bool) -> bool {
    use crate::video_format::{ResolutionLimit, VideoFormat};
    fixed_rate && video.format == VideoFormat::H264 && video.limit == ResolutionLimit::P1080
}

mod screen;
#[cfg(target_os = "linux")]
pub(crate) use screen::run;
#[cfg(not(target_os = "linux"))]
pub(crate) use screen::run_until;

/// Confirm only the current local screen. No network name or codec supplied
/// by the viewer is used to choose the source or create an encoder.
impl lower::Access {
    async fn follow(mut self, route: &origin::Route, sharing: Sharing) {
        let mut registration = None;
        loop {
            let pending = self.current.borrow_and_update().clone();
            match pending {
                Some(candidate) if candidate.share == route.identity() && route.is_announced() => {
                    if candidate.track.is_none() {
                        registration = None;
                        self.confirmed
                            .send_replace(Some((candidate.share, candidate.offer)));
                    } else if registration.is_none()
                        && let Some(output) = self.direct_output()
                    {
                        match sharing.register(route, output) {
                            Ok(guard) => registration = Some(guard),
                            Err(error) => tracing::warn!(%error, "ignoring inactive Nearby output"),
                        }
                    }
                }
                _ => {
                    registration = None;
                    self.confirmed.send_replace(None);
                }
            }
            if self.current.changed().await.is_err() {
                break;
            }
        }
    }
}

/// One mapping per capture open, shared by both encoders. Stream::now is
/// private to moq-video, so the public timebase anchors on first arrival.
/// This preserves source spacing but cannot compensate for the first queue
/// delay or follow changes in the clock offset like the SDK capture driver.
struct Timeline {
    base: catalog::Timebase,
    lead: Option<u64>,
}

impl Timeline {
    fn map(&mut self, mut frame: Frame, next_pts: &mut u64) -> Result<Arc<Frame>> {
        let source = u64::try_from(self.base.shift(frame.timestamp)?.as_micros()?)?;
        let floor = *next_pts;
        let lead = *self
            .lead
            .get_or_insert_with(|| floor.saturating_sub(source));
        let mapped = source
            .checked_add(lead)
            .context("video timestamp overflow")?
            .max(floor);
        frame.timestamp = Timestamp::from_micros(mapped)?;
        *next_pts = mapped.checked_add(1).context("video timestamp exhausted")?;
        Ok(Arc::new(frame))
    }
}

// One guard per open encoder, including when a viewer returns after idle.
enum OutputOrder {
    Confirmed,
    #[cfg(target_os = "windows")]
    Inspect(Box<crate::media::avc::AccessUnits>),
}

impl OutputOrder {
    fn new(name: &str, preset: Option<encode::Preset>) -> Result<Self> {
        match preset {
            Some(encode::Preset::LowLatency) => Ok(Self::Confirmed),
            // Media Foundation requests low latency but cannot confirm it.
            // Keep hardware encoding and validate each picture before publication.
            #[cfg(target_os = "windows")]
            None if name == "mediafoundation" => Ok(Self::Inspect(Box::default())),
            _ => anyhow::bail!("{name} cannot confirm low latency without frame reordering"),
        }
    }

    fn check(&mut self, packet: &encode::Encoded, size: Size) -> Result<()> {
        match (self, packet, size) {
            (Self::Confirmed, _, _) => Ok(()),
            #[cfg(target_os = "windows")]
            (Self::Inspect(units), packet, size) => units.check(packet, size).map(|_| ()),
        }
    }
}

struct Video<'a> {
    route: &'a origin::Route,
    catalog: &'a catalog::Producer,
    limit: (u32, u32),
    main_backend: encode::Backend,
    lower_backend: encode::Backend,
}

impl Video<'_> {
    async fn share(
        &self,
        source: &mut impl Source,
        sharing: Sharing,
        cancelled: watch::Receiver<bool>,
    ) -> Result<()> {
        let (control, access) = Control::new(sharing.origin());
        let video = self.run(source, control, cancelled);
        tokio::pin!(video);
        tokio::select! {
            biased;
            result = &mut video => result,
            () = access.follow(self.route, sharing) => video.await,
        }
    }

    async fn run(
        &self,
        source: &mut impl Source,
        mut control: Control,
        mut cancelled: watch::Receiver<bool>,
    ) -> Result<()> {
        if *cancelled.borrow() || cancelled.has_changed().is_err() {
            return Ok(());
        }
        // Probe the selected source once, then release it while no one watches.
        let probed = tokio::select! {
            biased;
            _ = cancelled.changed() => Ok(None),
            format = source.open() => format.map(Some),
        };
        let Some(format) = released(probed, source.release().await)? else {
            return Ok(());
        };
        let mut workers = Workers::new();
        let result = self
            .publish(source, format, &mut control, &mut cancelled, &mut workers)
            .await;
        lower::drain(&mut workers).await;
        result
    }

    async fn publish(
        &self,
        source: &mut impl Source,
        mut format: Format,
        control: &mut Control,
        cancelled: &mut watch::Receiver<bool>,
        workers: &mut Workers,
    ) -> Result<()> {
        let mut next_pts = 0;
        loop {
            let mut config = format.main(self.limit)?;
            config.backend = self.main_backend.clone();
            let rendition = tokio::select! {
                biased;
                _ = cancelled.changed() => return Ok(()),
                result = config.probe() => result?,
            };
            // The probe can omit the SPS reorder bound on Windows. OutputOrder
            // enforces it on the live encoder. Never override a positive bound.
            #[cfg(target_os = "windows")]
            let rendition = {
                let mut rendition = rendition;
                rendition.reorder.get_or_insert(0);
                rendition
            };
            ensure!(
                rendition.reorder == Some(0),
                "screen encoder cannot confirm zero reordering"
            );
            ensure!(
                rendition.coded_width == Some(config.width)
                    && rendition.coded_height == Some(config.height),
                "screen encoder did not confirm the requested size"
            );
            let broadcast = self.route.broadcast();
            let track = broadcast.unique_track(
                ".avc3",
                self.catalog.track_info(hang::catalog::PRIORITY.video),
            );
            let writer = encode::Publisher::new(
                track,
                self.catalog
                    .reserve()
                    .with_interval(config.effective_join()),
                rendition,
            )?;
            let (feed, lower_input) = watch::channel(None);
            let mut video = Main {
                format,
                config,
                catalog: self.catalog,
                writer,
                next_pts: &mut next_pts,
                published: false,
                lower: lower_input,
            };
            loop {
                let mut lower_config = video.config.clone();
                lower_config.backend = self.lower_backend.clone();
                let main = video.writer.demand();
                let mut lower = Lower {
                    broadcast,
                    share: self.route.identity(),
                    main: main.name(),
                    clock: self.catalog.clock(),
                    config: lower_config,
                    feed: &feed,
                    workers,
                };
                let captured = tokio::select! {
                    biased;
                    _ = cancelled.changed() => Ok(None),
                    result = video.capture(source, &mut lower, control) => result.map(Some),
                };
                // Withdraw the old offer before waiting for portal shutdown.
                // A cancelled open still owns its close. No viewer update
                // may interrupt that barrier or start a second capture.
                match released(captured, source.release().await)? {
                    Some(End::Reopen) => video.end_segment()?,
                    Some(End::Changed(changed)) => {
                        format = changed;
                        break;
                    }
                    None => {
                        drop(video.writer.finish()?);
                        return Ok(());
                    }
                }
            }
            drop(video.writer.finish()?);
        }
    }
}

fn released<T>(result: Result<Option<T>>, cleanup: Result<(), String>) -> Result<Option<T>> {
    match (result, cleanup) {
        (Err(error), Err(close)) => {
            Err(error.context(format!("capture cleanup also failed: {close}")))
        }
        (result, Ok(())) => result,
        // A stream fault may arrive only during cleanup. Match the SDK before
        // reusing the source, but keep an explicit stop's close error separate.
        (Ok(Some(_)), Err(close)) => Err(moq_video::Error::SourceUnavailable(close).into()),
        (Ok(None), Err(close)) => Err(anyhow::Error::msg(close)),
    }
}

struct Main<'a> {
    format: Format,
    config: encode::Config,
    catalog: &'a catalog::Producer,
    writer: encode::Publisher,
    next_pts: &'a mut u64,
    published: bool,
    lower: watch::Receiver<Option<Feed>>,
}

enum End {
    Reopen,
    Changed(Format),
}

impl Main<'_> {
    // The main encoder may have stopped while the lower stream kept capture
    // alive. Closing that capture must not insert another break on the main track.
    fn end_segment(&mut self) -> Result<()> {
        if self.published {
            self.writer.discontinuity()?;
            self.published = false;
            // The empty marker takes one tick. Keep both outputs past it even
            // when the reopened capture clock anchors behind the previous frame.
            *self.next_pts = self
                .next_pts
                .checked_add(1)
                .context("video timestamp exhausted")?;
        }
        Ok(())
    }

    async fn capture(
        &mut self,
        source: &mut impl Source,
        lower: &mut Lower<'_>,
        control: &mut Control,
    ) -> Result<End> {
        let primary = self.drive(source);
        tokio::pin!(primary);
        tokio::select! {
            biased;
            // Process withdrawals before feeding another picture.
            () = lower.run(control) => primary.await,
            result = &mut primary => result,
        }
    }

    async fn drive(&mut self, source: &mut impl Source) -> Result<End> {
        let mut demand = self.writer.demand();
        until_needed(&mut demand, &mut self.lower, true).await?;
        let opened = tokio::select! {
            biased;
            idle = until_needed(&mut demand, &mut self.lower, false) => {
                idle?;
                return Ok(End::Reopen);
            },
            result = source.open() => result?,
        };
        if opened != self.format {
            return Ok(End::Changed(opened));
        }
        let mut timeline = Timeline {
            base: self.catalog.timebase(),
            lead: None,
        };
        let mut encoder = None;
        loop {
            if !demand.wanted() {
                if self.lower.borrow().is_none() {
                    return Ok(End::Reopen);
                }
                if encoder.take().is_some() {
                    self.end_segment()?;
                }
            }
            let frame = tokio::select! {
                biased;
                changed = demand.wanted_changed() => { changed?; continue; },
                changed = self.lower.changed() => { changed?; continue; },
                result = source.read() => match result? {
                    Some(frame) => frame,
                    None => return Ok(End::Reopen),
                },
            };
            let format = Format::new(frame.size(), frame.surface.color());
            if format != self.format {
                return Ok(End::Changed(format));
            }
            let frame = timeline.map(frame, self.next_pts)?;
            if let Some(feed) = self.lower.borrow().as_ref() {
                feed.send(&frame);
            }
            if !demand.wanted() {
                continue;
            }
            let (sink, order) = match &mut encoder {
                Some(active) => active,
                None => {
                    let sink = encode::Sink::open(&self.config).await?;
                    let order = OutputOrder::new(sink.name(), sink.applied().preset)?;
                    tracing::info!(encoder = sink.name(), "opened Nearby main encoder");
                    encoder.insert((sink, order))
                }
            };
            sink.encode(frame).await?;
            while let Some(packet) = sink.receive()? {
                order.check(&packet, self.config.size())?;
                self.writer.publish(&packet)?;
                self.published = true;
            }
            if self.writer.demand().name() != demand.name() {
                // The importer already replaced the track on a decoder
                // identity change. Keep that publisher and rebind the offer.
                return Ok(End::Reopen);
            }
        }
    }
}

async fn until_needed(
    main: &mut track::Demand,
    lower: &mut watch::Receiver<Option<Feed>>,
    wanted: bool,
) -> Result<()> {
    while (main.wanted() || lower.borrow().is_some()) != wanted {
        tokio::select! {
            changed = main.wanted_changed() => { changed?; },
            changed = lower.changed() => changed?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
