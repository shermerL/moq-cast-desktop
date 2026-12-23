//! Low-delay libaom/libvpx sessions, using the submit/receive codec contract.
use crate::color::{Matrix, Range};
use crate::{Color, Error, Frame, I420, Size, Surface, decode, encode};
use bytes::Bytes;
use moq_net::Timestamp;
use std::{
	borrow::Cow,
	collections::VecDeque,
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
		let ctx = NonNull::new(ctx).ok_or_else(|| Error::Codec(format!("{name} initialization failed")))?;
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
	ready: VecDeque<encode::Encoded>,
}
impl Encoder {
	pub(crate) fn open(config: &encode::Config) -> Result<Box<dyn encode::backend::Backend>, Error> {
		let family = match config.codec {
			encode::Codec::Av1 => 0,
			encode::Codec::Vp8 => 1,
			encode::Codec::Vp9 => 2,
			_ => return Err(Error::Unsupported("software encoder codec".into())),
		};
		if config.qp != encode::Qp::default() {
			return Err(Error::UnsupportedConfig(
				"software shim does not implement explicit QP bounds".into(),
			));
		}
		let color = config.resolved_color();
		// The C shim signals a single, standard SDR matrix/primaries/transfer pairing.
		// Refuse the new API's other combinations instead of silently mislabelling pixels.
		let paired = match color.matrix {
			Matrix::Bt709 => Color::BT709,
			Matrix::Bt601 => Color::BT601,
			_ => {
				return Err(Error::Unsupported(format!("software encoder cannot signal {color:?}")));
			}
		};
		if color != paired.with_range(color.range) {
			return Err(Error::Unsupported(format!("software encoder cannot signal {color:?}")));
		}
		let rate =
			|n| i32::try_from(n).map_err(|_| Error::Unsupported("Software encoder framerate exceeds i32".into()));
		let ctx = unsafe {
			desktop_encoder(
				family,
				config.width,
				config.height,
				rate(config.framerate.numerator())?,
				rate(config.framerate.denominator())?,
				kbps(config.resolved_bitrate().as_bps())?,
				config.keyframe_interval(),
				if color.matrix == Matrix::Bt709 { 1 } else { 6 },
				(color.range == Range::Full).into(),
			)
		};
		Ok(Box::new(Self {
			session: Session::new(ctx, family)?,
			index: 0,
			vp8: family == 1,
			color,
			ready: VecDeque::new(),
		}))
	}
}
impl encode::backend::Backend for Encoder {
	fn encode(&mut self, frame: &Frame, cut: bool) -> Result<(), Error> {
		// VP8 specifies BT.601 studio range, independently of the capture's space.
		let input = if self.vp8 && frame.surface.color().unwrap_or(self.color) != Color::BT601 {
			let mut conversion = crate::convert::Config::new();
			conversion.color = Some(frame.surface.color().unwrap_or(self.color));
			let rgba = frame.surface.to_rgba(&conversion)?;
			Cow::Owned(I420::from_rgba(
				rgba.data(),
				rgba.stride() as u32,
				frame.size(),
				Color::BT601,
			)?)
		} else {
			frame.surface.to_i420()?
		};
		let mut packet = Packet::default();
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
			return Err(Error::Codec(format!(
				"{} failed to encode frame {}",
				self.session.name, self.index
			)));
		}
		self.index += 1;
		if packet.size != 0 {
			// Copy the library-owned packet before the next submission.
			let payload = Bytes::copy_from_slice(unsafe { slice::from_raw_parts(packet.data, packet.size) });
			self.ready
				.push_back(encode::Encoded::new(frame.timestamp, payload, packet.key != 0));
		}
		Ok(())
	}
	fn receive(&mut self) -> Result<Option<encode::Encoded>, Error> {
		Ok(self.ready.pop_front())
	}
	fn flush(&mut self) -> Result<(), Error> {
		// Both C encoders are configured with zero lag; ready output remains available.
		Ok(())
	}
	fn set_bitrate(&mut self, bits: u64) -> Result<(), Error> {
		if unsafe { desktop_bitrate(self.session.ctx.as_ptr(), kbps(bits)?) } != 0 {
			return Err(Error::Codec(format!("{} refused bitrate {bits}", self.session.name)));
		}
		Ok(())
	}
	fn can_cut(&self) -> bool {
		true
	}
	fn name(&self) -> &'static str {
		self.session.name
	}
}

pub(crate) struct Decoder {
	session: Session,
	ready: VecDeque<Frame>,
}
impl Decoder {
	pub(crate) fn open(
		stream: &decode::backend::Stream,
		_: &decode::Config,
	) -> Result<Box<dyn decode::backend::Backend>, Error> {
		if stream.codec != decode::Codec::Av1 {
			return Err(Error::UnsupportedCodec(format!("{:?}", stream.codec)));
		}
		Ok(Box::new(Self {
			session: Session::new(unsafe { desktop_av1_decoder() }, 0)?,
			ready: VecDeque::new(),
		}))
	}
}
impl decode::backend::Backend for Decoder {
	fn decode(&mut self, data: Bytes, timestamp: Timestamp, _: bool) -> Result<(), Error> {
		if data.is_empty() {
			return Err(Error::Codec("empty AV1 access unit".into()));
		}
		let size =
			u32::try_from(data.len()).map_err(|_| Error::Codec("access unit exceeds codec size limit".into()))?;
		let status = unsafe { desktop_decode(self.session.ctx.as_ptr(), data.as_ptr(), size) };
		if status != 0 {
			return Err(Error::Codec(format!("libaom decode failed ({status})")));
		}
		let mut iter = ptr::null();
		loop {
			let mut pic = Picture::default();
			match unsafe { desktop_picture(self.session.ctx.as_ptr(), &mut iter, &mut pic) } {
				0 => break,
				1 => {}
				_ => {
					return Err(Error::UnsupportedCodec("libaom requires 8-bit I420 output".into()));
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
					return Err(Error::Codec(format!("invalid libaom plane {i}")));
				}
				for y in 0..height {
					packed.extend_from_slice(unsafe { slice::from_raw_parts(pic.planes[i].add(y * stride), width) });
				}
			}
			self.ready.push_back(Frame::new(
				timestamp,
				Surface::I420(I420::new(size, packed)?.with_color(color)),
			));
		}
		Ok(())
	}
	fn receive(&mut self) -> Result<Option<decode::backend::Picture>, Error> {
		Ok(self.ready.pop_front().map(Into::into))
	}
	fn flush(&mut self) -> Result<(), Error> {
		Ok(())
	}
	fn name(&self) -> &str {
		self.session.name
	}
}
fn picture_color(matrix: c_int, full: bool, size: Size) -> Result<Color, Error> {
	let color = match matrix {
		1 => Color::BT709,
		2 => Color::infer(size),
		5 | 6 => Color::BT601,
		_ => {
			return Err(Error::UnsupportedCodec(format!(
				"unsupported AV1 matrix coefficients {matrix}"
			)));
		}
	};
	Ok(color.with_range(if full { Range::Full } else { Range::Limited }))
}
#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn av1_uses_declared_matrix_and_range() {
		let sd = Size::new(320, 240);
		let hd = Size::new(1920, 1080);
		assert_eq!(picture_color(1, false, sd).unwrap(), Color::BT709);
		assert_eq!(
			picture_color(6, true, hd).unwrap(),
			Color::BT601.with_range(Range::Full)
		);
		assert_eq!(
			picture_color(2, true, sd).unwrap(),
			Color::BT601.with_range(Range::Full)
		);
		assert!(picture_color(9, false, hd).is_err());
	}
}
