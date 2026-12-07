//! Low-delay libaom/libvpx sessions owned by the SDK encoder or decoder worker.
use crate::{Color, Error, Frame, I420, Size, Surface, decode, encode};
use bytes::Bytes;
use moq_net::Timestamp;
use std::{
	borrow::Cow,
	ffi::{c_int, c_void},
	ptr::{self, NonNull},
	slice,
};

#[repr(C)]
#[derive(Default)]
struct Packet {
	data: *const u8,
	size: usize,
	key: c_int,
}
#[repr(C)]
#[derive(Default)]
struct Picture {
	planes: [*const u8; 3],
	strides: [c_int; 3],
	width: u32,
	height: u32,
	matrix: c_int,
	full: c_int,
}

unsafe extern "C" {
	fn desktop_encoder(
		codec: c_int,
		width: u32,
		height: u32,
		num: c_int,
		den: c_int,
		kbps: u32,
		interval: u32,
		matrix: c_int,
		full: c_int,
	) -> *mut c_void;
	fn desktop_av1_decoder() -> *mut c_void;
	fn desktop_codec_close(ctx: *mut c_void);
	fn desktop_bitrate(ctx: *mut c_void, kbps: u32) -> c_int;
	fn desktop_encode(ctx: *mut c_void, input: *const u8, index: i64, cut: c_int, out: *mut Packet) -> c_int;
	fn desktop_decode(ctx: *mut c_void, data: *const u8, size: u32) -> c_int;
	fn desktop_picture(ctx: *mut c_void, iter: *mut *const c_void, out: *mut Picture) -> c_int;
}

struct Session {
	ctx: NonNull<c_void>,
	name: &'static str,
}
impl Session {
	fn new(ctx: *mut c_void, family: c_int) -> Result<Self, Error> {
		let name = if family == 0 { "libaom" } else { "libvpx" };
		let ctx = NonNull::new(ctx).ok_or_else(|| Error::Codec(anyhow::anyhow!("{name} initialization failed")))?;
		Ok(Self { ctx, name })
	}
}
impl Drop for Session {
	fn drop(&mut self) {
		unsafe { desktop_codec_close(self.ctx.as_ptr()) };
	}
}
fn kbps(bits: u64) -> Result<u32, Error> {
	u32::try_from(bits.div_ceil(1000).max(1))
		.map_err(|_| Error::Unsupported("Software encoder bitrate exceeds u32 kbps".into()))
}

pub(crate) struct Encoder {
	session: Session,
	index: i64,
	vp8: bool,
	color: Color,
}
impl Encoder {
	pub(crate) fn open(config: &encode::Config) -> Result<Box<dyn encode::backend::Backend>, Error> {
		let family = match config.codec {
			encode::Codec::Av1 => 0,
			encode::Codec::Vp8 => 1,
			encode::Codec::Vp9 => 2,
			_ => return Err(Error::Unsupported("software encoder codec".into())),
		};
		let encode::Gop::Keyframe { interval } = config.gop;
		let rate = |value| {
			i32::try_from(value).map_err(|_| Error::Unsupported("Software encoder framerate exceeds i32".into()))
		};
		let color = config.resolved_color();
		let matrix = if matches!(color, Color::Bt709Limited | Color::Bt709Full) {
			1
		} else {
			6
		};
		let ctx = unsafe {
			desktop_encoder(
				family,
				config.width,
				config.height,
				rate(config.framerate.numerator())?,
				rate(config.framerate.denominator())?,
				kbps(config.resolved_bitrate().as_bps())?,
				interval,
				matrix,
				(!color.limited()).into(),
			)
		};
		Ok(Box::new(Self {
			session: Session::new(ctx, family)?,
			index: 0,
			vp8: family == 1,
			color,
		}))
	}
}
impl encode::backend::Backend for Encoder {
	fn encode(&mut self, frame: &Frame, cut: bool) -> Result<Vec<encode::Encoded>, Error> {
		// VP8 specifies BT.601 studio range. Capture may supply full range or BT.709.
		let input = if self.vp8 && frame.surface.color().unwrap_or(self.color) != Color::Bt601Limited {
			let mut conversion = crate::convert::Config::new();
			conversion.color = Some(frame.surface.color().unwrap_or(self.color));
			let rgba = frame.surface.to_rgba(&conversion)?;
			Cow::Owned(I420::from_rgba_in(
				rgba.data(),
				rgba.stride() as u32,
				frame.size(),
				Color::Bt601Limited,
			)?)
		} else {
			frame.surface.to_i420()?
		};
		let mut packet = Packet::default();
		// The front end checks frame size against the encoder. I420 owns packed even-sized planes.
		let status = unsafe {
			desktop_encode(
				self.session.ctx.as_ptr(),
				input.data().as_ptr(),
				self.index,
				cut.into(),
				&mut packet,
			)
		};
		if status != 0 {
			return Err(Error::Codec(anyhow::anyhow!(
				"{} failed to encode frame {}",
				self.session.name,
				self.index
			)));
		}
		self.index += 1;
		if packet.size == 0 {
			return Ok(Vec::new());
		}
		// Copy the library-owned packet before the next call on this session.
		let payload = Bytes::copy_from_slice(unsafe { slice::from_raw_parts(packet.data, packet.size) });
		Ok(vec![encode::Encoded::new(payload, frame.timestamp, packet.key != 0)])
	}
	fn set_bitrate(&mut self, bits: u64) -> Result<(), Error> {
		if unsafe { desktop_bitrate(self.session.ctx.as_ptr(), kbps(bits)?) } != 0 {
			return Err(Error::Codec(anyhow::anyhow!(
				"{} refused bitrate {bits}",
				self.session.name
			)));
		}
		Ok(())
	}
	// Zero lag delivers the encoded packets synchronously.
	fn flush(&mut self) -> Result<Vec<encode::Encoded>, Error> {
		Ok(Vec::new())
	}
	fn finish(&mut self) -> Result<Vec<encode::Encoded>, Error> {
		self.flush()
	}
	fn can_cut(&self) -> bool {
		true
	}
	fn name(&self) -> &'static str {
		self.session.name
	}
}

pub(crate) struct Decoder(Session);
impl Decoder {
	pub(crate) fn open(codec: decode::Codec, _: &decode::Config) -> Result<Box<dyn decode::backend::Backend>, Error> {
		if codec != decode::Codec::Av1 {
			return Err(Error::UnsupportedCodec(format!("{codec:?}")));
		}
		Ok(Box::new(Self(Session::new(unsafe { desktop_av1_decoder() }, 0)?)))
	}
}
impl decode::backend::Backend for Decoder {
	fn decode(&mut self, data: Bytes, timestamp: Timestamp, _: bool) -> Result<Vec<Frame>, Error> {
		if data.is_empty() {
			return Err(Error::Codec(anyhow::anyhow!("empty {} access unit", self.0.name)));
		}
		let size = u32::try_from(data.len())
			.map_err(|_| Error::Codec(anyhow::anyhow!("access unit exceeds codec size limit")))?;
		let status = unsafe { desktop_decode(self.0.ctx.as_ptr(), data.as_ptr(), size) };
		if status != 0 {
			return Err(Error::Codec(anyhow::anyhow!(
				"{} decode failed ({status})",
				self.0.name
			)));
		}
		let mut frames = Vec::new();
		let mut iter = ptr::null();
		loop {
			let mut pic = Picture::default();
			match unsafe { desktop_picture(self.0.ctx.as_ptr(), &mut iter, &mut pic) } {
				0 => break,
				1 => {}
				_ => {
					return Err(Error::UnsupportedCodec(format!(
						"{} requires 8-bit I420 output",
						self.0.name
					)));
				}
			}
			let size = Size::new(pic.width, pic.height);
			let color = picture_color(pic.matrix, pic.full != 0, size)?;
			let mut packed = Vec::with_capacity(I420::len(size)?);
			for i in 0..3 {
				let subsample = if i == 0 { 1 } else { 2 };
				let width = (pic.width / subsample) as usize;
				let height = (pic.height / subsample) as usize;
				let stride = usize::try_from(pic.strides[i]).unwrap_or(0);
				if pic.planes[i].is_null() || stride < width {
					return Err(Error::Codec(anyhow::anyhow!("invalid {} plane {i}", self.0.name)));
				}
				// Codec owns each padded plane until its next decode. Copy only the visible rows.
				for y in 0..height {
					packed.extend_from_slice(unsafe { slice::from_raw_parts(pic.planes[i].add(y * stride), width) });
				}
			}
			frames.push(Frame::new(
				Surface::I420(I420::new(size, packed)?.with_color(color)),
				timestamp,
			));
		}
		Ok(frames)
	}
	fn flush(&mut self) -> Result<Vec<Frame>, Error> {
		Ok(Vec::new())
	}
	fn name(&self) -> &str {
		self.0.name
	}
}

fn picture_color(matrix: c_int, full: bool, size: Size) -> Result<Color, Error> {
	let hd = match matrix {
		1 => true,
		2 => matches!(Color::infer(size), Color::Bt709Limited | Color::Bt709Full),
		5 | 6 => false,
		_ => {
			return Err(Error::UnsupportedCodec(format!(
				"unsupported AV1 matrix coefficients {matrix}"
			)));
		}
	};
	Ok(match (hd, full) {
		(true, true) => Color::Bt709Full,
		(true, false) => Color::Bt709Limited,
		(false, true) => Color::Bt601Full,
		(false, false) => Color::Bt601Limited,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn av1_uses_the_declared_matrix_and_range() {
		let sd = Size::new(320, 240);
		let hd = Size::new(1920, 1080);
		assert_eq!(picture_color(1, false, sd).unwrap(), Color::Bt709Limited);
		assert_eq!(picture_color(6, true, hd).unwrap(), Color::Bt601Full);
		assert_eq!(picture_color(2, true, sd).unwrap(), Color::Bt601Full);
		assert_eq!(picture_color(2, false, hd).unwrap(), Color::Bt709Limited);
		assert!(matches!(picture_color(9, false, hd), Err(Error::UnsupportedCodec(_))));
	}
}
