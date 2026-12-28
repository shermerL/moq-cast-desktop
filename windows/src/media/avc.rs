//! The H.264 MFT requests low latency but cannot confirm that it took effect.
//! Check the actual access units before exposing them on either Nearby track.

use anyhow::{Context, Result, bail, ensure};
use hang::catalog::VideoConfig;
use moq_mux::codec::{annexb::NalIterator, h264};
use moq_video::{Size, encode::Encoded};

#[derive(Default)]
pub(crate) struct AccessUnits {
    config: Option<VideoConfig>,
    last_micros: Option<u128>,
}

impl AccessUnits {
    pub(crate) fn check(&mut self, unit: &Encoded, size: Size) -> Result<&VideoConfig> {
        let micros = unit.timestamp.as_micros()?;
        ensure!(
            self.last_micros.is_none_or(|last| micros > last),
            "Media Foundation reordered or repeated a Nearby video timestamp"
        );
        ensure!(
            unit.keyframe || self.config.is_some(),
            "Nearby H.264 must start with an IDR"
        );
        let macroblocks = size.width.div_ceil(16) * size.height.div_ceil(16);
        let mut data = unit.payload.clone();
        let mut nals = NalIterator::new(&mut data);
        let mut picture = false;
        let mut sps = false;
        let mut pps = false;
        let mut inspect = |nal: &[u8]| -> Result<()> {
            let (&header, rbsp) = nal.split_first().context("empty H.264 NAL")?;
            ensure!(header & 0x80 == 0, "invalid H.264 NAL header");
            match header & 31 {
                7 if unit.keyframe && !picture => sps = true,
                8 if unit.keyframe && !picture => pps = true,
                6 | 9 | 12 => {} // SEI, access unit delimiter, filler
                kind @ (1 | 5) => {
                    let idr = kind == 5;
                    ensure!(idr == unit.keyframe, "inconsistent H.264 keyframe flag");
                    ensure!(!idr || (sps && pps), "missing inline SPS/PPS before IDR");
                    let (first_mb, slice) =
                        slice_header(rbsp).context("invalid H.264 slice header")?;
                    ensure!(
                        first_mb < macroblocks && picture == (first_mb != 0),
                        "incomplete or multiple H.264 pictures"
                    );
                    ensure!(
                        matches!(slice, 2 | 7) || (!idr && matches!(slice, 0 | 5)),
                        "expected only H.264 I/P slices, got type {slice}"
                    );
                    picture = true;
                }
                kind => bail!("unexpected H.264 NAL type {kind}"),
            }
            Ok(())
        };
        for nal in nals.by_ref() {
            inspect(&nal?)?;
        }
        if let Some(last) = nals.flush()? {
            inspect(&last)?;
        }
        ensure!(picture, "missing Nearby video picture");
        if unit.keyframe {
            let mut config = h264::config(&unit.payload)?;
            ensure!(
                (config.coded_width, config.coded_height) == (Some(size.width), Some(size.height))
                    && !config.interlaced
                    && config.reorder.unwrap_or(0) == 0,
                "unexpected Nearby H.264 dimensions, interlace or reordering"
            );
            ensure!(
                self.config
                    .as_ref()
                    .is_none_or(|old| old.same_identity(&config)),
                "Nearby H.264 decoder identity changed"
            );
            let rate = super::screen_frame_rate().as_f64();
            ensure!(
                *config.framerate.get_or_insert(rate) == rate,
                "unexpected Nearby H.264 frame rate"
            );
            self.config = Some(config);
        }
        self.last_micros = Some(micros);
        Ok(self.config.as_ref().expect("checked the initial IDR"))
    }
}

/// first_mb_in_slice and slice_type are the first two unsigned Exp-Golomb
/// codes. At 1080p there are at most 8,160 macroblocks. These fields therefore
/// fit in 32 bits and cannot contain the 16 zeros of an emulation escape.
fn slice_header(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut bits = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |i| (byte >> i) & 1))
        .take(32);
    let mut read = || {
        let zeros = bits.position(|bit| bit == 1)?;
        let value = (0..zeros).try_fold(1u32, |v, _| Some(v * 2 + u32::from(bits.next()?)))?;
        Some(value - 1)
    };
    let first = read()?;
    let kind = read()?;
    (kind <= 9).then_some((first, kind))
}
