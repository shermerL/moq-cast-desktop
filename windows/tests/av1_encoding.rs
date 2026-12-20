#![cfg(all(target_os = "windows", feature = "software-codecs"))]

use moq_net::Timestamp;
use moq_video::encode::{self, Backend, Codec, Config, Encoder};
use moq_video::{Error, Frame, FrameRate, I420, Surface, decode};
use std::time::Duration;

#[test]
fn av1_prefers_media_foundation_and_only_auto_can_fall_back() -> Result<(), Error> {
    let mf = Backend::Named("mediafoundation".into());
    assert!(encode::is_integrated(Codec::Av1, &mf));
    assert!(!encode::is_integrated(Codec::Vp9, &mf));

    let mut config = Config::new(640, 360, FrameRate::new(30, 1).unwrap());
    config.codec = Codec::Av1;
    config.backend = Backend::Hardware;
    config.join = Duration::from_millis(400);
    // Only an absent hardware MFT exercises the no-device case. A transform
    // that enumerates but fails to configure or encode must fail the test.
    let expected = match Encoder::new(&config) {
        Ok(encoder) => {
            assert_eq!(encoder.name(), "mediafoundation");
            assert_eq!(encoder.execution(), Some("hardware"));
            ("mediafoundation", "hardware")
        }
        Err(Error::NoEncoder(reason)) if reason == "mediafoundation: no hardware encoder found" => {
            ("libaom", "software")
        }
        Err(error) => return Err(error),
    };
    config.backend = Backend::Auto;
    let mut encoder = Encoder::new(&config)?;
    assert_eq!(encoder.name(), expected.0);
    assert_eq!(encoder.execution(), Some(expected.1));
    check_join_points(&mut encoder, &config)
}

fn check_join_points(encoder: &mut Encoder, config: &Config) -> Result<(), Error> {
    const CUT: usize = 8;
    const FRAMES: usize = 26;
    let size = config.size();
    let timestamp = |i: usize| Timestamp::from_micros(i as u64 * 1_000_000 / 30);
    let mut packets = Vec::new();
    for i in 0..FRAMES {
        if i == CUT {
            encoder.cut()?;
        }
        let mut pixels = vec![128; I420::len(size)?];
        let luma = &mut pixels[..size.pixels() as usize];
        for row in luma.chunks_exact_mut(size.width as usize) {
            row[i * 16..i * 16 + 64].fill(220);
        }
        let surface = Surface::I420(I420::new(size, pixels)?);
        encoder.encode(&Frame::new(timestamp(i)?, surface))?;
        while let Some(packet) = encoder.receive()? {
            packets.push(packet);
        }
    }
    encoder.flush()?;
    while let Some(packet) = encoder.receive()? {
        packets.push(packet);
    }

    assert_eq!(packets.len(), FRAMES);
    for (i, packet) in packets.iter().enumerate() {
        assert_eq!(packet.timestamp, timestamp(i)?);
    }
    assert!(packets[0].keyframe);
    assert!(packets[1..CUT].iter().any(|p| !p.keyframe));
    assert!(packets[CUT].keyframe, "explicit cut");
    assert!(
        packets[CUT + 1..=CUT + 12].iter().any(|p| p.keyframe),
        "periodic join"
    );

    let initial = encode::packet_config(Codec::Av1, &packets[..1])?;
    assert!(initial.codec.to_string().starts_with("av01"));
    for packet in packets[CUT..].iter().filter(|p| p.keyframe) {
        // A late subscriber has no preceding sequence header or reference pictures.
        let catalog = encode::packet_config(Codec::Av1, std::slice::from_ref(packet))?;
        assert!(initial.same_identity(&catalog));
        let mut options = decode::Config::new();
        options.backend = decode::Backend::Software;
        let mut decoder = decode::Decoder::new(&catalog, &options)?;
        decoder.decode(&packet.payload, packet.timestamp, packet.keyframe)?;
        let frame = decoder
            .receive()?
            .expect("independently decodable AV1 keyframe");
        assert_eq!(frame.timestamp, packet.timestamp);
        assert_eq!(frame.size(), size);
    }
    Ok(())
}
