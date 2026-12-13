//! Packet-codec publication through the public container API.
//!
//! The upstream packet importers do not expose their writer/statistics handles.
//! Resolve their actual output in a private catalog, then retain our own writer
//! so demand, refresh and encoder statistics use the same live track.
use super::{Codec, Encoded};
use crate::Error;
use moq_mux::catalog::hang::CatalogExt;

type Writer = moq_mux::container::Producer<moq_mux::catalog::hang::Wire, hang::catalog::VideoConfig>;

pub(super) struct Publisher {
	writer: Writer,
	codec: Codec,
	expected: hang::catalog::VideoConfig,
}
impl Publisher {
	pub(super) fn new<E: CatalogExt>(
		codec: Codec,
		track: moq_net::track::Producer,
		reserved: moq_mux::catalog::Reserved<E>,
		config: hang::catalog::VideoConfig,
	) -> Result<Self, Error> {
		let wire = moq_mux::catalog::hang::Wire::try_from(&config)?;
		let writer = reserved.video(track, wire, Some(config.clone()))?;
		Ok(Self {
			writer,
			codec,
			expected: config,
		})
	}
	pub(super) fn track(&self) -> &moq_net::track::Producer {
		self.writer.track()
	}
	pub(super) fn decode(&mut self, encoded: &Encoded) -> Result<(), Error> {
		if encoded.keyframe {
			let actual = config(self.codec, std::slice::from_ref(encoded))?;
			// The SDK's automatic identity rotation is crate-private to moq-mux.
			// Refuse a changed identity rather than writing it under the old one.
			if !self.expected.same_identity(&actual) {
				return Err(Error::UnsupportedConfig(
					"packet encoder changed decoder identity; reopen publication".into(),
				));
			}
		}
		self.writer.write(
			moq_mux::container::Frame::new(encoded.timestamp, encoded.payload.clone()).with_keyframe(encoded.keyframe),
		)?;
		Ok(())
	}
	pub(super) fn discontinuity(&mut self) -> Result<(), Error> {
		Ok(self.writer.discontinuity()?)
	}
	pub(super) fn set_enabled(&mut self, enabled: bool) -> Result<(), Error> {
		let mut config = self.writer.modify()?;
		config.enabled = enabled;
		config.commit()?;
		Ok(())
	}
	pub(super) fn report_skipped(&self, frames: u64) {
		self.writer.report_skipped(frames);
	}
	pub(super) fn report_bitrate(&self, bitrate: moq_net::bandwidth::Rate) {
		self.writer.report_bitrate(bitrate);
	}
	pub(super) fn finish(
		self,
	) -> Result<moq_mux::container::Finished<moq_mux::catalog::hang::Wire, hang::catalog::VideoConfig>, Error> {
		Ok(self.writer.finish()?)
	}
}

/// Resolve compressed packets using the selected upstream importer's real parser.
pub fn config(codec: Codec, packets: &[Encoded]) -> Result<hang::catalog::VideoConfig, Error> {
	let mut broadcast = moq_net::broadcast::Info::new().produce();
	let catalog = moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default())?;
	let track = broadcast
		.create_track("probe", catalog.track_info(hang::catalog::PRIORITY.video))
		.ok_or(moq_net::Error::Duplicate)?;
	let reserved = catalog.reserve();
	let resolved = || {
		catalog
			.snapshot()
			.video
			.renditions
			.remove("probe")
			.ok_or_else(|| Error::Codec(format!("{codec:?} probe produced no decodable keyframe")))
	};
	match codec {
		Codec::H264 | Codec::H265 => {
			let annexb: Vec<u8> = packets
				.iter()
				.flat_map(|packet| packet.payload.iter().copied())
				.collect();
			return Ok(match codec {
				Codec::H264 => moq_mux::codec::h264::config(&annexb)?,
				_ => moq_mux::codec::h265::config(&annexb)?,
			});
		}
		Codec::Av1 => {
			let mut import = moq_mux::codec::av1::Import::new(track, reserved, Default::default())?;
			let mut split = moq_mux::codec::av1::Split::new();
			for packet in packets {
				let mut frames = split.decode(&packet.payload, Some(packet.timestamp))?;
				frames.extend(split.flush(Some(packet.timestamp))?);
				import.decode(frames)?;
			}
			resolved()
		}
		Codec::Vp8 => {
			let mut import = moq_mux::codec::vp8::Import::new(track, reserved, Default::default())?;
			for packet in packets {
				import.decode(packet.payload.clone(), Some(packet.timestamp))?;
			}
			resolved()
		}
		Codec::Vp9 => {
			let mut import = moq_mux::codec::vp9::Import::new(track, reserved, Default::default())?;
			for packet in packets {
				import.decode(packet.payload.clone(), Some(packet.timestamp))?;
			}
			resolved()
		}
	}
}
