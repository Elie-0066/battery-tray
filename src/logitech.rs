//! Wireless Logitech devices (USB receiver or cable) over HID++ 2.0.
//! They are not Bluetooth: Windows ignores their battery, so we have to ask them.

use crate::device::{from_wide, Device, Kind};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;

const LONG_REPORT: u8 = 0x11;
const LEN: usize = 20;
const SOFTWARE_ID: u8 = 0x0b;

struct Hid {
    file: HANDLE,
    event: HANDLE,
}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.file);
            CloseHandle(self.event);
        }
    }
}

impl Hid {
    /// Opens the interface if it is the "long" HID++ collection.
    unsafe fn open(path: *const u16) -> Option<Hid> {
        let file = CreateFileW(
            path,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        let hid = Hid { file, event: CreateEventW(null(), 1, 0, null()) };
        let mut data: PHIDP_PREPARSED_DATA = 0;
        if !HidD_GetPreparsedData(file, &mut data) {
            return None;
        }
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        HidP_GetCaps(data, &mut caps);
        HidD_FreePreparsedData(data);
        (caps.UsagePage >= 0xff00
            && caps.InputReportByteLength as usize == LEN
            && caps.OutputReportByteLength as usize == LEN)
            .then_some(hid)
    }

    /// Reads or writes one report, cancelled after `ms`.
    unsafe fn io(&self, buf: &mut [u8; LEN], write: bool, ms: u32) -> bool {
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = self.event;
        let ok = if write {
            WriteFile(self.file, buf.as_ptr(), LEN as u32, null_mut(), &mut ov)
        } else {
            ReadFile(self.file, buf.as_mut_ptr(), LEN as u32, null_mut(), &mut ov)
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
        // Wait for the I/O to really end: `ov` and `buf` live on the stack.
        GetOverlappedResult(self.file, &ov, &mut n, 1) != 0
    }

    fn call(&self, dev: u8, feature: u8, func: u8, params: &[u8]) -> Option<[u8; 16]> {
        let tag = func << 4 | SOFTWARE_ID;
        let mut msg = [0u8; LEN];
        msg[..4].copy_from_slice(&[LONG_REPORT, dev, feature, tag]);
        msg[4..4 + params.len()].copy_from_slice(params);
        unsafe {
            if !self.io(&mut msg, true, 500) {
                return None;
            }
            let end = std::time::Instant::now() + std::time::Duration::from_millis(600);
            loop {
                let left = end.saturating_duration_since(std::time::Instant::now()).as_millis() as u32;
                let mut r = [0u8; LEN];
                if left == 0 || !self.io(&mut r, false, left) {
                    return None;
                }
                if r[0] != LONG_REPORT || r[1] != dev {
                    continue;
                }
                if r[2] == 0xff && r[3] == feature && r[4] == tag {
                    return None; // HID++ error
                }
                if r[2] == feature && r[3] == tag {
                    return r[4..].try_into().ok();
                }
            }
        }
    }

    /// Index of feature `id` on this device. `Err`: it does not answer.
    fn feature(&self, dev: u8, id: u16) -> Result<Option<u8>, ()> {
        let r = self.call(dev, 0, 0, &id.to_be_bytes()).ok_or(())?;
        Ok(Some(r[0]).filter(|&i| i != 0))
    }

    /// Percentage, and whether it is charging.
    fn battery(&self, dev: u8) -> Option<(u8, bool)> {
        if let Some(f) = self.feature(dev, 0x1004).ok()? {
            let r = self.call(dev, f, 1, &[])?;
            // Some models only report a coarse level.
            let pct = match (r[0], r[1]) {
                (p @ 1.., _) => p.min(100),
                (_, 8..) => 100,
                (_, 4..=7) => 60,
                (_, 2 | 3) => 20,
                _ => 5,
            };
            return Some((pct, matches!(r[2], 1..=3)));
        }
        if let Some(f) = self.feature(dev, 0x1001).ok()? {
            let r = self.call(dev, f, 0, &[])?;
            return Some((percent_from_mv(u16::from_be_bytes([r[0], r[1]])), r[2] & 0x80 != 0));
        }
        let f = self.feature(dev, 0x1000).ok()??;
        let r = self.call(dev, f, 0, &[])?;
        Some((r[0].min(100), matches!(r[2], 1..=4)))
    }

    fn describe(&self, dev: u8) -> (String, Kind) {
        let Ok(Some(f)) = self.feature(dev, 0x0005) else {
            return ("Logitech".into(), Kind::Other);
        };
        let len = self.call(dev, f, 0, &[]).map_or(0, |r| r[0] as usize);
        let mut name = Vec::new();
        while name.len() < len {
            let Some(r) = self.call(dev, f, 1, &[name.len() as u8]) else { break };
            name.extend_from_slice(&r[..(len - name.len()).min(16)]);
        }
        let kind = match self.call(dev, f, 2, &[]).map(|r| r[0]) {
            Some(0 | 2) => Kind::Keyboard,
            Some(3..=5) => Kind::Mouse,
            Some(8) => Kind::Headset,
            _ => Kind::Other,
        };
        (String::from_utf8_lossy(&name).trim_matches(['\0', ' ']).to_string(), kind)
    }
}

/// Usual Li-Po discharge curve of Logitech mice.
fn percent_from_mv(mv: u16) -> u8 {
    const CURVE: [(u16, u8); 13] = [
        (4186, 100), (4067, 90), (3989, 80), (3922, 70), (3859, 60), (3811, 50), (3778, 40),
        (3751, 30), (3717, 20), (3671, 10), (3646, 5), (3579, 2), (3500, 0),
    ];
    if mv >= CURVE[0].0 {
        return 100;
    }
    for w in CURVE.windows(2) {
        let ((hv, hp), (lv, lp)) = (w[0], w[1]);
        if mv >= lv {
            return lp + ((mv - lv) as u32 * (hp - lp) as u32 / (hv - lv) as u32) as u8;
        }
    }
    0
}

/// Returns the devices read, plus the ids present but silent (asleep).
pub fn scan() -> (Vec<Device>, Vec<String>) {
    let (mut found, mut silent) = (Vec::new(), Vec::new());
    unsafe {
        let mut guid = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let mut len = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut len, &guid, null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != 0 {
            return (found, silent);
        }
        let mut list = vec![0u16; len as usize + 1];
        if CM_Get_Device_Interface_ListW(&guid, null(), list.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != 0 {
            return (found, silent);
        }
        let mut p = list.as_ptr();
        while *p != 0 {
            let path = from_wide(p);
            let cur = p;
            p = p.add(path.encode_utf16().count() + 1);
            let low = path.to_lowercase();
            let Some(pid) = low.find("vid_046d&pid_").and_then(|i| low.get(i + 13..i + 17)) else { continue };
            let Some(hid) = Hid::open(cur) else { continue };
            // 0xff = the device itself; 1..n = devices behind a receiver.
            let indexes = match pid {
                "c52b" | "c532" | "c548" => 1..=6,
                _ if pid.starts_with("c5") => 1..=1,
                _ => 0xff..=0xff,
            };
            for dev in indexes {
                let id = format!("{low}#{dev}");
                match hid.battery(dev) {
                    Some((percent, charging)) => {
                        let (name, kind) = hid.describe(dev);
                        found.push(Device { id, name, kind, percent, charging });
                    }
                    None => silent.push(id),
                }
            }
        }
    }
    (found, silent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltage_curve() {
        assert_eq!(percent_from_mv(4300), 100);
        assert_eq!(percent_from_mv(4067), 90);
        assert_eq!(percent_from_mv(3811), 50);
        assert_eq!(percent_from_mv(3000), 0);
        for v in 3400..4300 {
            assert!(percent_from_mv(v) <= percent_from_mv(v + 1));
        }
    }

    /// Prints what is plugged in: `cargo test -- --nocapture`.
    #[test]
    fn print_devices() {
        println!("{:#?}", scan());
    }
}
