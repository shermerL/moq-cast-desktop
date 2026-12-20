//! Runs one isolated cell. No capture, transport, storage or diagnostics are initialized.
use crate::codec_probe::{
    DeviceIdentity, Direction, Execution, Interruption, Measurement, Outcome,
};
#[path = "device.rs"]
mod device;
pub(crate) use device::current_device;
#[cfg(target_os = "macos")]
#[path = "metal.rs"]
mod metal;
use crate::video_format::VideoFormat;
use anyhow::{Result, ensure};
use moq_net::Timestamp;
use moq_video::{Frame, I420, Size, Surface, decode, encode};
use std::time::Instant;
#[path = "vectors.rs"]
mod vectors;

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const FPS: u64 = 30;
const ENCODE_FRAMES: usize = 30;
const DECODE_FRAMES: usize = 8;

impl Execution {
    fn encoder(self) -> encode::Backend {
        match self {
            Self::Hardware => encode::Backend::Hardware,
            Self::Software => encode::Backend::Software,
        }
    }

    fn decoder(self) -> decode::Backend {
        match self {
            Self::Hardware => decode::Backend::Hardware,
            Self::Software => decode::Backend::Software,
        }
    }
}

impl VideoFormat {
    fn decoder_codec(self) -> decode::Codec {
        match self {
            Self::H264 => decode::Codec::H264,
            Self::H265 => decode::Codec::H265,
            #[cfg(feature = "software-codecs")]
            Self::Av1 => decode::Codec::Av1,
            #[cfg(feature = "software-codecs")]
            Self::Vp8 => decode::Codec::Vp8,
            #[cfg(feature = "software-codecs")]
            Self::Vp9 => decode::Codec::Vp9,
        }
    }

    fn sdk_codec(self) -> encode::Codec {
        match self {
            Self::H264 => encode::Codec::H264,
            Self::H265 => encode::Codec::H265,
            #[cfg(feature = "software-codecs")]
            Self::Av1 => encode::Codec::Av1,
            #[cfg(feature = "software-codecs")]
            Self::Vp8 => encode::Codec::Vp8,
            #[cfg(feature = "software-codecs")]
            Self::Vp9 => encode::Codec::Vp9,
        }
    }
}

fn timestamp(index: usize) -> Result<Timestamp> {
    Ok(Timestamp::from_micros(index as u64 * 1_000_000 / FPS)?)
}

fn encode_motion(format: VideoFormat, kind: encode::Backend) -> Result<Measurement> {
    let config = {
        let mut c = encode::Config::new(
            WIDTH as u32,
            HEIGHT as u32,
            moq_video::FrameRate::new(30, 1)?,
        );
        c.codec = format.sdk_codec();
        c.backend = kind;
        c
    };
    let mut encoder = encode::Encoder::new(&config)?;
    let backend = encoder.name().to_owned();
    let target_bps = encoder.bitrate().as_bps();
    let mut packets = Vec::new();
    let size = config.size();
    let clock = Instant::now();
    for i in 0..ENCODE_FRAMES {
        let mut plane = vec![128; I420::len(size)?];
        plane[..WIDTH * HEIGHT].fill(36);
        let x = 80 + (i * 53) % (WIDTH - 240);
        for y in 460..620 {
            plane[y * WIDTH + x..y * WIDTH + x + 160].fill(212);
        }
        let frame = Frame::new(timestamp(i)?, Surface::I420(I420::new(size, plane)?));
        encoder.encode(&frame)?;
        while let Some(packet) = encoder.receive()? {
            packets.push(packet);
        }
    }
    let execution = encoder.execution();
    let adapter = encoder.adapter_id();
    encoder.flush()?;
    while let Some(packet) = encoder.receive()? {
        packets.push(packet);
    }
    let elapsed = clock.elapsed();
    ensure!(
        packets.len() == ENCODE_FRAMES && packets[0].keyframe,
        "missing coded pictures or first keyframe"
    );
    for (i, packet) in packets.iter().enumerate() {
        ensure!(
            !packet.payload.is_empty() && packet.timestamp == timestamp(i)?,
            "invalid coded picture {i}"
        );
    }
    let bytes = packets.iter().map(|p| p.payload.len() as u64).sum();
    // Inspect the first emitted keyframe via the production importer's configuration parser.
    let catalog = match format {
        VideoFormat::H264 => moq_mux::codec::h264::config(&packets[0].payload)?,
        VideoFormat::H265 => moq_mux::codec::h265::config(&packets[0].payload)?,
        #[cfg(feature = "software-codecs")]
        _ => moq_video::encode::packet_config(config.codec, &packets)?,
    };
    ensure!(
        catalog.coded_width == Some(WIDTH as u32) && catalog.coded_height == Some(HEIGHT as u32),
        "unexpected coded dimensions"
    );
    let mut m = Measurement::new(
        backend,
        catalog.codec.to_string(),
        packets.len(),
        elapsed,
        bytes,
        Some(target_bps),
    );
    set_execution(&mut m, execution, adapter);
    Ok(m)
}

fn decode_vector(format: VideoFormat, kind: decode::Backend) -> Result<Measurement> {
    let (data, packets, codec) = vectors::vector(format);
    let mut catalog = hang::catalog::VideoConfig::new(codec.parse::<hang::catalog::VideoCodec>()?);
    catalog.coded_width = Some(WIDTH as u32);
    catalog.coded_height = Some(HEIGHT as u32);
    let mut options = decode::Config::new();
    options.backend = kind;
    let mut decoder = decode::Decoder::new(&catalog, &options)?;
    #[cfg(target_os = "macos")]
    let mut presenter = metal::Readback::new()?;
    let mut count = 0;
    let clock = Instant::now();
    let mut verify = |frame: Frame| -> Result<()> {
        ensure!(
            count < DECODE_FRAMES
                && frame.size() == Size::new(WIDTH as u32, HEIGHT as u32)
                && frame.timestamp == timestamp(count)?,
            "unexpected picture order or geometry"
        );
        #[cfg(target_os = "macos")]
        presenter.verify(&frame, count)?;
        #[cfg(not(target_os = "macos"))]
        {
            let rgba = frame.surface.to_rgba(&Default::default())?;
            verify_pixels(rgba.data(), rgba.stride(), count)?;
        }
        count += 1;
        Ok(())
    };
    for (i, &(start, len)) in packets.iter().enumerate() {
        let packet = data[start..start + len].to_vec().into();
        decoder.decode(&packet, timestamp(i)?, i == 0)?;
        while let Some(frame) = decoder.receive()? {
            verify(frame)?;
        }
    }
    let execution = decoder.execution();
    let adapter = decoder.adapter_id();
    decoder.flush()?;
    while let Some(frame) = decoder.receive()? {
        verify(frame)?;
    }
    ensure!(
        count == DECODE_FRAMES,
        "decoded {count} of {DECODE_FRAMES} reference pictures"
    );
    let mut m = Measurement::new(
        decoder.name().into(),
        catalog.codec.to_string(),
        count,
        clock.elapsed(),
        packets.iter().map(|&(_, len)| len as u64).sum(),
        None,
    );
    set_execution(
        &mut m,
        decoder.execution().or(execution),
        decoder.adapter_id().or(adapter),
    );
    Ok(m)
}

fn set_execution(m: &mut Measurement, execution: Option<&str>, adapter: Option<String>) {
    m.execution = match execution {
        Some("hardware") => Some(Execution::Hardware),
        Some("software") => Some(Execution::Software),
        _ => None,
    };
    m.device = adapter.map(|id| current_device(&id).unwrap_or(DeviceIdentity { id, driver: None }));
}

pub(super) fn verify_pixels(data: &[u8], stride: usize, index: usize) -> Result<()> {
    ensure!(
        stride >= WIDTH * 4 && data.len() >= stride * HEIGHT,
        "incomplete visible image"
    );
    // Neutral chroma: all RGB components must reproduce the reference's limited-range luma.
    let luma = |x: usize, y: usize| {
        let start = y * stride + x * 4;
        ((u32::from(data[start]) + u32::from(data[start + 1]) + u32::from(data[start + 2])) * 219
            / (255 * 3)
            + 16) as i32
    };
    let left = 80 + 224 * index;
    for x in 0..WIDTH {
        if x.abs_diff(left) > 4 && x.abs_diff(left + 160) > 4 {
            ensure!(
                (luma(x, 540) >= 128) == (left..left + 160).contains(&x),
                "horizontal reference edge mismatch at {x}"
            );
        }
    }
    for y in 0..HEIGHT {
        if y.abs_diff(460) > 4 && y.abs_diff(620) > 4 {
            ensure!(
                (luma(left + 80, y) >= 128) == (460..620).contains(&y),
                "vertical reference edge mismatch at {y}"
            );
        }
    }
    for cell in 0..8 {
        let mut sum = 0;
        for y in 532..548 {
            for x in 152 + 224 * cell..168 + 224 * cell {
                sum += luma(x, y);
            }
        }
        let expected = if cell == index { 212 } else { 36 };
        ensure!(
            (sum / 256 - expected).abs() <= 16,
            "wrong reference block {cell} in frame {index}"
        );
    }
    Ok(())
}

pub(crate) fn check(
    format: VideoFormat,
    direction: Direction,
    requested: Option<Execution>,
) -> Outcome {
    let result = match direction {
        Direction::Share => {
            let kind = requested.map(Execution::encoder).unwrap_or_default();
            if !encode::is_integrated(format.sdk_codec(), &kind) {
                return Outcome::NotIntegrated;
            }
            encode_motion(format, kind)
        }
        Direction::Watch => {
            let kind = requested.map(Execution::decoder).unwrap_or_default();
            if !decode::is_integrated(format.decoder_codec(), &kind) {
                return Outcome::NotIntegrated;
            }
            decode_vector(format, kind)
        }
    };
    match result {
        Ok(m) => {
            if requested.is_some() && requested != m.execution {
                Outcome::Unverified(m)
            } else {
                Outcome::Measured(m)
            }
        }
        Err(e)
            if matches!(
                e.downcast_ref::<moq_video::Error>(),
                Some(
                    moq_video::Error::NoEncoder(_)
                        | moq_video::Error::NoDecoder(_)
                        | moq_video::Error::UnsupportedCodec(_)
                )
            ) =>
        {
            Outcome::Unavailable(e.to_string())
        }
        Err(e)
            if matches!(
                e.downcast_ref::<moq_video::Error>(),
                Some(moq_video::Error::EncoderBusy(_))
            ) =>
        {
            Outcome::Interrupted(Interruption::Busy(e.to_string()))
        }
        Err(e) => Outcome::Interrupted(Interruption::Incomplete(format!("{e:#}"))),
    }
}

#[cfg(all(test, target_os = "windows", feature = "software-codecs"))]
#[test]
fn windows_auto_prefers_media_foundation_for_vp9_and_av1() -> Result<()> {
    let native = decode::Backend::Named("mediafoundation".into());
    assert!(!decode::is_integrated(decode::Codec::Vp8, &native));
    for (format, fallback) in [(VideoFormat::Vp9, "vpx"), (VideoFormat::Av1, "libaom")] {
        assert!(decode::is_integrated(format.decoder_codec(), &native));
        let software = decode_vector(format, decode::Backend::Software)?;
        assert_eq!(software.backend, fallback);
        assert_eq!(software.execution, Some(Execution::Software));

        let (_, _, codec) = vectors::vector(format);
        let catalog = hang::catalog::VideoConfig::new(codec.parse::<hang::catalog::VideoCodec>()?);
        let mut options = decode::Config::new();
        options.backend = decode::Backend::Hardware;
        let expected = match decode::Decoder::new(&catalog, &options) {
            Ok(decoder) => {
                assert_eq!(decoder.name(), "mediafoundation");
                "mediafoundation"
            }
            Err(moq_video::Error::NoDecoder(_)) => fallback,
            Err(error) => return Err(error.into()),
        };
        options.backend = decode::Backend::Auto;
        let automatic = decode::Decoder::new(&catalog, &options)?;
        assert_eq!(automatic.name(), expected);
    }
    Ok(())
}

#[cfg(all(test, target_os = "windows", feature = "software-codecs"))]
#[test]
#[ignore = "requires working D3D11 decoders for both VP9 and AV1"]
fn media_foundation_decodes_vp9_and_av1_reference_pictures() -> Result<()> {
    for format in [VideoFormat::Vp9, VideoFormat::Av1] {
        let native = decode_vector(format, decode::Backend::Hardware)?;
        assert_eq!(native.backend, "mediafoundation");
    }
    Ok(())
}
