#![cfg(all(target_os = "windows", feature = "software-codecs"))]

use moq_net::Timestamp;
use moq_video::encode::{self, Backend, Codec, Config, Encoder};
use moq_video::{Error, Frame, FrameRate, I420, Surface, decode};
use std::time::Duration;

// Exercise the MFT sample parser on Windows CI even without an AV1 encoder.
mod av1 {
    include!("../../linux/vendor/moq-video/src/encode/backend/mediafoundation/av1.rs");
}

fn reference_packets() -> (&'static [u8], &'static [u8]) {
    let ivf = include_bytes!("../../shared/codec-probe/vectors/motion-av1.ivf");
    let packet = |offset: usize| {
        let len = u32::from_le_bytes(ivf[offset..offset + 4].try_into().unwrap()) as usize;
        &ivf[offset + 12..offset + 12 + len]
    };
    let key = packet(32);
    let delta = packet(44 + key.len());
    // Temporal delimiter, then a 14-byte sequence header on the keyframe only.
    assert_eq!(&key[..4], &[0x12, 0, 0x0a, 14]);
    assert_eq!(&delta[..3], &[0x12, 0, 0x32]);
    (key, delta)
}

#[test]
fn repeated_header_keeps_the_current_group() -> Result<(), Error> {
    let (key, delta) = reference_packets();
    let repeated = [&key[..18], &delta[2..]].concat();
    let mut sequence = av1::Sequence::default();
    assert!(sequence.is_keyframe(key)?);
    let mut changed = repeated.clone();
    changed[7] ^= 0x08; // Change seq_level_idx in this vector's first operating point.
    assert!(sequence.is_keyframe(&changed).is_err());
    let starts_group = sequence.is_keyframe(&repeated)?;
    assert!(!starts_group);
    assert!(!sequence.is_keyframe(delta)?);

    let first = encode::Encoded::new(Timestamp::ZERO, key.to_vec().into(), true);
    let catalog = encode::packet_config(Codec::Av1, std::slice::from_ref(&first))?;
    let mut options = decode::Config::new();
    options.backend = decode::Backend::Software;
    let mut viewer = decode::Decoder::new(&catalog, &options)?;
    viewer.decode(&first.payload, first.timestamp, true)?;
    assert!(viewer.receive()?.is_some());
    let next = Timestamp::from_micros(33_333)?;
    let repeated = encode::Encoded::new(next, repeated.into(), starts_group);
    viewer.decode(&repeated.payload, next, repeated.keyframe)?;
    assert_eq!(viewer.receive()?.unwrap().timestamp, next);

    // Even with the repeated header, a new viewer lacks the reference picture.
    let mut newcomer = decode::Decoder::new(&catalog, &options)?;
    let joined = newcomer
        .decode(&repeated.payload, next, true)
        .and_then(|_| newcomer.receive());
    assert!(!matches!(joined, Ok(Some(_))));
    Ok(())
}

#[test]
fn only_a_shown_keyframe_with_its_own_header_can_start_a_group() {
    let (key, delta) = reference_packets();
    let (prefix, picture) = key.split_at(18);
    let mut sequence = av1::Sequence::default();
    assert!(sequence.is_keyframe(delta).is_err());
    assert!(
        sequence
            .is_keyframe(&[prefix, &delta[2..]].concat())
            .is_err()
    );
    assert!(sequence.is_keyframe(key).unwrap());
    assert!(sequence.is_keyframe(picture).is_err());
    let separate_tiles = [prefix, &[0x1a, 1, 0x10, 0x22, 1, 0]].concat();
    assert!(sequence.is_keyframe(&separate_tiles).unwrap());
    for first in [0x00, 0x20, 0x80] {
        let hidden_or_existing = [0x32, 2, first, 0];
        assert!(
            sequence
                .is_keyframe(&[prefix, &hidden_or_existing].concat())
                .is_err()
        );
    }
    for first in [0x30, 0x50, 0x70] {
        let non_key = [0x1a, 1, first, 0x22, 1, 0];
        assert!(!sequence.is_keyframe(&[prefix, &non_key].concat()).unwrap());
    }
    assert!(sequence.is_keyframe(key).unwrap());
}

#[test]
fn av1_samples_must_contain_one_complete_temporal_unit() {
    let (key, delta) = reference_packets();
    let (prefix, picture) = key.split_at(18);
    let mut sequence = av1::Sequence::default();
    assert!(sequence.is_keyframe(key).unwrap());
    let unterminated_size = [
        0x32, 0x82, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x10, 0,
    ];
    for invalid in [
        vec![],
        prefix.to_vec(),
        key[..5].to_vec(),
        key[..key.len() - 1].to_vec(),
        [key, delta].concat(),
        [key, &delta[2..]].concat(),
        [prefix, &[0x12, 0], picture].concat(),
        [prefix, &[0x1a, 1, 0x10]].concat(),
        [prefix, &[0x32, 0]].concat(),
        [prefix, &unterminated_size].concat(),
        [prefix, &[0x32, 0x80, 0x80, 0x80, 0x80, 0x10]].concat(),
        [key, &[0x22, 1, 0]].concat(),
        [prefix, &[0x30, 0x10, 0x00]].concat(),
        [delta, &[0x32, 2, 0]].concat(),
    ] {
        assert!(sequence.is_keyframe(&invalid).is_err());
    }
    assert!(!sequence.is_keyframe(delta).unwrap());
}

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
    let mut sequence = av1::Sequence::default();
    for (i, packet) in packets.iter().enumerate() {
        assert_eq!(packet.timestamp, timestamp(i)?);
        assert_eq!(sequence.is_keyframe(&packet.payload)?, packet.keyframe);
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
    for (index, packet) in packets.iter().enumerate().filter(|(_, p)| p.keyframe) {
        // A late subscriber has no preceding sequence header or reference pictures.
        let catalog = encode::packet_config(Codec::Av1, std::slice::from_ref(packet))?;
        assert!(initial.same_identity(&catalog));
        let mut options = decode::Config::new();
        options.backend = decode::Backend::Software;
        let mut decoder = decode::Decoder::new(&catalog, &options)?;
        for subsequent in &packets[index..] {
            decoder.decode(
                &subsequent.payload,
                subsequent.timestamp,
                subsequent.keyframe,
            )?;
            let frame = decoder
                .receive()?
                .expect("decodable AV1 picture after joining");
            assert_eq!(frame.timestamp, subsequent.timestamp);
            assert_eq!(frame.size(), size);
        }
    }
    Ok(())
}
