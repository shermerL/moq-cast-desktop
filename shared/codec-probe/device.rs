//! Resolve an identifier reported by the active codec, independently of the UI renderer.
use super::DeviceIdentity;

#[cfg(target_os = "macos")]
pub(crate) fn current_device(id: &str) -> Option<DeviceIdentity> {
    use std::ffi::{CStr, c_char, c_void};
    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IORegistryEntryIDMatching(entry_id: u64) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IOObjectRelease(object: u32) -> i32;
    }
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            oldlen: *mut usize,
            new: *mut c_void,
            newlen: usize,
        ) -> i32;
    }
    let number = id.strip_prefix("metal:")?.parse().ok()?;
    // The matching call consumes the dictionary; release the retained service after lookup.
    unsafe {
        let matching = IORegistryEntryIDMatching(number);
        if matching.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return None;
        }
        IOObjectRelease(service);
    }
    // macOS ships VideoToolbox and its graphics drivers with the OS.
    let mut bytes = [0u8; 128];
    let mut len = bytes.len();
    let result = unsafe {
        sysctlbyname(
            c"kern.osversion".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    let driver = if result == 0 {
        bytes
            .get(..len)
            .and_then(|b| CStr::from_bytes_until_nul(b).ok())
            .and_then(|s| s.to_str().ok())
            .map(str::to_owned)
    } else {
        None
    };
    Some(DeviceIdentity {
        id: id.into(),
        driver,
    })
}

#[cfg(target_os = "windows")]
pub(crate) fn current_device(id: &str) -> Option<DeviceIdentity> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};
    use windows::core::Interface;
    let luid = u64::from_str_radix(id.strip_prefix("dxgi:")?, 16).ok()?;
    // DXGI owns each COM reference and does not create a codec or a D3D device here.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    for i in 0.. {
        let adapter = unsafe { factory.EnumAdapters1(i) }.ok()?;
        let Ok(description) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let actual = description.AdapterLuid;
        if (u64::from(actual.HighPart as u32) << 32 | u64::from(actual.LowPart)) == luid {
            let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }
                .ok()
                .map(|v| format!("{v:016x}"));
            return Some(DeviceIdentity {
                id: id.into(),
                driver,
            });
        }
    }
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn current_device(id: &str) -> Option<DeviceIdentity> {
    use std::fs;
    let uuid = id.strip_prefix("cuda:")?;
    for entry in fs::read_dir("/proc/driver/nvidia/gpus").ok()?.flatten() {
        let Ok(info) = fs::read_to_string(entry.path().join("information")) else {
            continue;
        };
        let present = info
            .lines()
            .filter_map(|line| line.split_once(':'))
            .any(|(key, value)| {
                key.trim() == "GPU UUID"
                    && value
                        .trim()
                        .strip_prefix("GPU-")
                        .is_some_and(|v| v.replace('-', "").eq_ignore_ascii_case(uuid))
            });
        if present {
            let driver = fs::read_to_string("/sys/module/nvidia/version")
                .ok()
                .map(|v| v.trim().to_owned());
            return Some(DeviceIdentity {
                id: id.into(),
                driver,
            });
        }
    }
    None
}
