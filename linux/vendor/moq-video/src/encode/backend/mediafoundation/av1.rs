use super::Error;
use scuffle_av1::{ObuHeader, ObuType, seq::SequenceHeaderObu};

#[derive(Default)]
pub(super) struct Sequence {
	// An MFT may repeat the current header before an inter frame.
	header: Vec<u8>,
}

impl Sequence {
	/// One sized-OBU sample must carry one visible picture. A new subscriber
	/// needs both the sequence header and the keyframe in that same sample.
	pub(super) fn is_keyframe(&mut self, sample: &[u8]) -> Result<bool, Error> {
		let mut data = sample;
		let mut sequence = None;
		let mut keyframe = None;
		let mut separate_tiles = false;
		let mut tiles = false;
		while !data.is_empty() {
			let obu = data;
			let header = ObuHeader::parse(&mut data)
				.map_err(|e| Error::Codec(format!("Media Foundation AV1 OBU header: {e}")))?;
			let size = header
				.size
				.and_then(|n| u32::try_from(n).ok())
				.ok_or_else(|| Error::Codec("Media Foundation AV1 expected a sized OBU".into()))?;
			// scuffle-av1 stops at eight LEB128 bytes even if the size has no terminator.
			let header_len = obu.len() - data.len();
			if obu[header_len - 1] & 0x80 != 0 {
				return Err(Error::Codec("Media Foundation AV1 unterminated OBU size".into()));
			}
			let (payload, rest) = data
				.split_at_checked(size as usize)
				.ok_or_else(|| Error::Codec("Media Foundation AV1 truncated OBU".into()))?;
			data = rest;

			match header.obu_type {
				ObuType::TemporalDelimiter if obu.len() == sample.len() && payload.is_empty() => {}
				ObuType::Metadata if keyframe.is_none() => {}
				ObuType::Padding => {}
				ObuType::SequenceHeader if sequence.is_none() && keyframe.is_none() => {
					let mut reader = payload;
					let seq = SequenceHeaderObu::parse(header, &mut reader)
						.map_err(|e| Error::Codec(format!("Media Foundation AV1 sequence header: {e}")))?;
					if seq.still_picture
						|| seq.reduced_still_picture_header
						|| seq.seq_profile != 0
						|| seq.color_config.bit_depth != 8
						|| seq.color_config.mono_chrome
					{
						return Err(Error::Codec("Media Foundation expected AV1 Main 8-bit video".into()));
					}
					sequence = Some(payload);
				}
				ObuType::Frame | ObuType::FrameHeader if keyframe.is_none() => {
					let Some(&first) = payload.first() else {
						return Err(Error::Codec("Media Foundation AV1 empty frame header".into()));
					};
					// Non-still video starts with show_existing_frame, frame_type (2 bits), show_frame.
					let show_existing_frame = first & 0x80 != 0;
					let frame_type = (first >> 5) & 3;
					let show_frame = first & 0x10 != 0;
					if show_existing_frame || !show_frame {
						return Err(Error::Codec(
							"Media Foundation AV1 expected a new visible picture".into(),
						));
					}
					keyframe = Some(frame_type == 0);
					separate_tiles = header.obu_type == ObuType::FrameHeader;
					tiles = !separate_tiles && payload.len() > 1;
				}
				ObuType::TileGroup if separate_tiles && !payload.is_empty() => tiles = true,
				other => return Err(Error::Codec(format!("Media Foundation AV1 unexpected OBU: {other:?}"))),
			}
		}

		let Some(keyframe) = keyframe.filter(|_| tiles) else {
			return Err(Error::Codec("Media Foundation AV1 missing complete picture".into()));
		};
		if keyframe {
			let header =
				sequence.ok_or_else(|| Error::Codec("Media Foundation AV1 keyframe lacks a sequence header".into()))?;
			self.header.clear();
			self.header.extend_from_slice(header);
		} else if self.header.is_empty() || sequence.is_some_and(|header| header != self.header) {
			return Err(Error::Codec(
				"Media Foundation AV1 sequence must start with a keyframe".into(),
			));
		}
		Ok(keyframe)
	}
}
