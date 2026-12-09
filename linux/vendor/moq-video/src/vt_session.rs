//! Read evidence from the actual VideoToolbox session owning the compressed stream.
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFBoolean, CFNumber, CFRetained, CFString, CFType};
use objc2_video_toolbox::{VTSession, VTSessionCopyProperty};

fn property(session: &VTSession, key: &CFString) -> Option<CFRetained<CFType>> {
	let mut value: *mut CFType = ptr::null_mut();
	let status = unsafe { VTSessionCopyProperty(session, key, None, (&raw mut value).cast()) };
	NonNull::new(value)
		.filter(|_| status == 0)
		.map(|value| unsafe { CFRetained::from_raw(value) })
}

pub(crate) fn execution(session: &VTSession, key: &CFString) -> Option<&'static str> {
	let value = property(session, key)?;
	Some(if value.downcast_ref::<CFBoolean>()?.value() {
		"hardware"
	} else {
		"software"
	})
}

pub(crate) fn adapter_id(session: &VTSession, key: &CFString) -> Option<String> {
	let value = property(session, key)?;
	let id = u64::try_from(value.downcast_ref::<CFNumber>()?.as_i64()?).ok()?;
	(id != 0).then(|| format!("metal:{id}"))
}
