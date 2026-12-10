//! Access to HID devices, shared by every vendor protocol.

use crate::device::from_wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;

/// A HID interface that is plugged in.
pub struct Interface {
    /// Lower-case path, used as an identifier.
    pub path: String,
    wide: Vec<u16>,
}

impl Interface {
    /// USB vendor and product ids, read from the path.
    pub fn ids(&self) -> Option<(u16, u16)> {
        let hex = |tag: &str| {
            let i = self.path.find(tag)? + tag.len();
            u16::from_str_radix(self.path.get(i..i + 4)?, 16).ok()
        };
        Some((hex("vid_")?, hex("pid_")?))
    }
}

pub fn interfaces() -> Vec<Interface> {
    let mut found = Vec::new();
    unsafe {
        let mut guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let mut len = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut len, &guid, null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != 0 {
            return found;
        }
        let mut list = vec![0u16; len as usize + 1];
        if CM_Get_Device_Interface_ListW(&guid, null(), list.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != 0 {
            return found;
        }
        for wide in list.split(|c| *c == 0).filter(|s| !s.is_empty()) {
            let path = String::from_utf16_lossy(wide).to_lowercase();
            found.push(Interface { path, wide: wide.iter().copied().chain(Some(0)).collect() });
        }
    }
    found
}

pub struct Hid {
    file: HANDLE,
    event: HANDLE,
    data: PHIDP_PREPARSED_DATA,
    pub caps: HIDP_CAPS,
}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            if self.data != 0 {
                HidD_FreePreparsedData(self.data);
            }
            CloseHandle(self.file);
            CloseHandle(self.event);
        }
    }
}

impl Hid {
    pub fn open(interface: &Interface) -> Option<Hid> {
        unsafe {
            let create = |access| {
                CreateFileW(
                    interface.wide.as_ptr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                )
            };
            let mut file = create(GENERIC_READ | GENERIC_WRITE);
            if file == INVALID_HANDLE_VALUE {
                // Windows keeps mice and keyboards to itself, but still allows feature reports.
                file = create(0);
            }
            if file == INVALID_HANDLE_VALUE {
                return None;
            }
            let event = CreateEventW(null(), 1, 0, null());
            let mut hid = Hid { file, event, data: 0, caps: std::mem::zeroed() };
            if !HidD_GetPreparsedData(file, &mut hid.data) {
                hid.data = 0;
                return None;
            }
            HidP_GetCaps(hid.data, &mut hid.caps);
            Some(hid)
        }
    }

    /// Reads or writes one report, cancelled after `ms`.
    pub fn io(&self, buf: &mut [u8], write: bool, ms: u32) -> bool {
        unsafe {
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = self.event;
            let len = buf.len() as u32;
            let ok = if write {
                WriteFile(self.file, buf.as_ptr(), len, null_mut(), &mut ov)
            } else {
                ReadFile(self.file, buf.as_mut_ptr(), len, null_mut(), &mut ov)
            };
            if ok == 0 {
                if GetLastError() != ERROR_IO_PENDING {
                    return false;
                }
                if WaitForSingleObject(self.event, ms) != WAIT_OBJECT_0 {
                    CancelIoEx(self.file, &ov);
                }
            }
            let mut n = 0;
            // Wait for the I/O to really end: `ov` and `buf` must outlive it.
            GetOverlappedResult(self.file, &ov, &mut n, 1) != 0
        }
    }

    /// The first byte of `buf` is the report id.
    pub fn set_feature(&self, buf: &[u8]) -> bool {
        unsafe { HidD_SetFeature(self.file, buf.as_ptr() as _, buf.len() as u32) }
    }

    pub fn get_feature(&self, buf: &mut [u8]) -> bool {
        unsafe { HidD_GetFeature(self.file, buf.as_mut_ptr() as _, buf.len() as u32) }
    }

    /// Product name given by the device.
    pub fn name(&self) -> String {
        let mut buf = [0u16; 128];
        unsafe {
            // One element is kept back so that the text always ends with a zero.
            if !HidD_GetProductString(self.file, buf.as_mut_ptr() as _, 254) {
                return String::new();
            }
            from_wide(buf.as_ptr()).trim().to_string()
        }
    }

    /// Battery level of devices following the HID standard ("Battery Strength" usage).
    pub fn standard_battery(&self) -> Option<u8> {
        for kind in [HidP_Feature, HidP_Input] {
            unsafe {
                let mut caps: HIDP_VALUE_CAPS = std::mem::zeroed();
                let mut count = 1u16;
                let status = HidP_GetSpecificValueCaps(kind, 0x06, 0, 0x20, &mut caps, &mut count, self.data);
                if status != HIDP_STATUS_SUCCESS || count == 0 || caps.LogicalMax <= caps.LogicalMin {
                    continue;
                }
                let len = if kind == HidP_Feature { self.caps.FeatureReportByteLength } else { self.caps.InputReportByteLength };
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u8; len as usize];
                buf[0] = caps.ReportID;
                let ok = if kind == HidP_Feature {
                    self.get_feature(&mut buf)
                } else {
                    HidD_GetInputReport(self.file, buf.as_mut_ptr() as _, len as u32)
                };
                let mut value = 0;
                if !ok
                    || HidP_GetUsageValue(kind, 0x06, 0, 0x20, &mut value, self.data, buf.as_mut_ptr() as _, len as u32)
                        != HIDP_STATUS_SUCCESS
                {
                    continue;
                }
                let (min, max) = (caps.LogicalMin as i64, caps.LogicalMax as i64);
                let percent = (value as i64 - min) * 100 / (max - min);
                if (1..=100).contains(&percent) {
                    return Some(percent as u8);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_from_path() {
        let i = |p: &str| Interface { path: p.into(), wide: vec![0] }.ids();
        assert_eq!(i("hid#vid_1532&pid_00b7&mi_00#8&1"), Some((0x1532, 0x00b7)));
        assert_eq!(i("hid#vid_1532"), None);
        assert_eq!(i("hid#pentablet"), None);
    }
}
