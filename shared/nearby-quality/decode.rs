//! Decode only the optional video. The original playback task owns the
//! source clock, audio and fallback picture for the lifetime of the scene.
#[path = "selection.rs"]
pub(crate) mod selection;

use crate::nearby_quality::{
    link::choice::Viewing,
    lower_size,
    playback::{Picture, Reader},
};
use anyhow::{Context, Result, ensure};
use moq_net::track;
use moq_video::{Frame, Size, decode};
use std::sync::Arc;

/// The lower track always carries an upright screen image. Only the
/// platform's existing frame conversion and texture ownership differ.
pub(crate) trait LowerPicture: Picture + Sized {
    /// Some platforms need a specific decoder to preserve source timestamps.
    const SOURCE_DECODER: Option<&'static str> = None;

    fn lower_config() -> decode::Config {
        let mut config = decode::Config::new();
        if let Some(name) = Self::SOURCE_DECODER {
            config.backend = decode::Backend::Named(name.to_owned());
        }
        config
    }

    fn from_lower(
        frame: Frame,
        view_generation: u64,
        decoder_generation: u64,
        sequence: u64,
    ) -> anyhow::Result<Self>;
}

/// The decoder borrows the scheduler of the exact original view that
/// supplied its clock. Retiring either owner cancels outstanding work.
pub(crate) struct Scheduled<F> {
    reader: Arc<Reader<F>>,
    clock: crate::nearby_timing::Clock,
}

impl<F: LowerPicture + Send + Sync + 'static> Scheduled<F> {
    pub(crate) fn new(reader: Reader<F>, clock: crate::nearby_timing::Clock) -> Self {
        clock.bind(&reader);
        Self {
            reader: Arc::new(reader),
            clock,
        }
    }

    pub(crate) async fn watch(
        self,
        viewing: Viewing,
        original: Size,
        config: &decode::Config,
    ) -> Result<()> {
        let (width, height) =
            lower_size((original.width, original.height)).context("no smaller Nearby size")?;
        let size = Size { width, height };
        let retired = async {
            tokio::select! {
                () = self.reader.retired() => {}
                () = self.clock.closed() => {}
            }
        };
        viewing
            .receive(retired, |video| self.read(video, size, config))
            .await
    }

    async fn read(
        &self,
        video: track::Subscriber,
        size: Size,
        config: &decode::Config,
    ) -> Result<()> {
        let mut sequence = 0_u64;
        let mut sink = None;
        let mut groups = video.ordered();
        while let Some(mut group) = groups.next_group().await? {
            let mut first = true;
            // A live group can expire while its last picture is being
            // displayed. Resume at the next group on this subscription.
            // Track errors and malformed frames still end lower playback.
            while let Ok(Some(frame)) = group.read_frame().await {
                let packet = hang::container::Frame::decode(frame.payload)?;
                ensure!(
                    frame.timestamp == packet.timestamp,
                    "inconsistent Nearby clock"
                );
                if first {
                    // Each group starts with an in-band AVC configuration. Do
                    // not borrow a catalog or decoder from the original track.
                    let video = moq_mux::codec::h264::config(&packet.payload)?;
                    ensure!(
                        video.description.is_none()
                            && !video.interlaced
                            && video.reorder.unwrap_or(0) == 0
                            && video.coded_width == Some(size.width)
                            && video.coded_height == Some(size.height),
                        "unexpected lower AVC configuration"
                    );
                    if sink.is_none() {
                        let decoder = decode::Sink::open(&video, config).await?;
                        ensure!(
                            F::SOURCE_DECODER.is_none_or(|name| name == decoder.name()),
                            "lower decoder cannot confirm the source clock"
                        );
                        sink = Some(decoder);
                    }
                }
                let decoder = sink.as_mut().expect("opened at group start");
                decoder
                    .decode(packet.payload, packet.timestamp, first)
                    .await?;
                first = false;
                while let Some(picture) = decoder.receive()? {
                    ensure!(picture.size() == size, "unexpected lower picture size");
                    let timestamp = picture.timestamp;
                    let pts = timestamp.as_micros()?;
                    sequence = sequence
                        .checked_add(1)
                        .context("lower sequence exhausted")?;
                    let ready =
                        F::from_lower(picture, self.reader.view, self.reader.decoder, sequence)?;
                    ensure!(
                        ready.pts_us() == Some(pts),
                        "lower picture lost its source clock"
                    );
                    // A pending deadline must not prolong the life of the
                    // decoder or keep its presentation slot open.
                    let reader = Arc::downgrade(&self.reader);
                    self.clock
                        .schedule(std::time::Duration::try_from(timestamp)?, move || {
                            if let Some(reader) = reader.upgrade() {
                                reader.due(Arc::new(ready));
                            }
                        })
                        .await;
                }
            }
        }
        Ok(())
    }
}
