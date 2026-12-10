//! Bluetooth (classic and LE) battery levels, as already known by Windows.
//! The DevQuery API wakes us when a value changes, so nothing is polled.

use crate::device::{from_wide, wide, Device, Kind};
use std::ptr::{null, null_mut};
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceQuery::*;
use windows_sys::Win32::Devices::Properties::*;
use windows_sys::Win32::Foundation::DEVPROPKEY;

const fn key(fmtid: u128, pid: u32) -> DEVPROPKEY {
    DEVPROPKEY { fmtid: GUID::from_u128(fmtid), pid }
}
const BATTERY: DEVPROPKEY = key(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5, 2);
const CONNECTED: DEVPROPKEY = key(0x83da6326_97a6_4088_9453_a1923f573b29, 15);
const PRESENT: DEVPROPKEY = key(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2, 5);
const CLASS_OF_DEVICE: DEVPROPKEY = key(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a, 10);

const fn comp(k: DEVPROPKEY) -> DEVPROPCOMPKEY {
    DEVPROPCOMPKEY { Key: k, Store: DEVPROP_STORE_SYSTEM, LocaleName: null() }
}
fn requested() -> [DEVPROPCOMPKEY; 7] {
    [
        BATTERY,
        CONNECTED,
        PRESENT,
        CLASS_OF_DEVICE,
        DEVPKEY_Device_ContainerId,
        DEVPKEY_Device_FriendlyName,
        DEVPKEY_NAME,
    ]
    .map(comp)
}

/// Nodes exposing a battery level OR a Bluetooth connection state.
fn filter() -> [DEVPROP_FILTER_EXPRESSION; 4] {
    let mut f = [DEVPROP_FILTER_EXPRESSION::default(); 4];
    f[0].Operator = DEVPROP_OPERATOR_OR_OPEN;
    f[1].Operator = DEVPROP_OPERATOR_EXISTS;
    f[1].Property.CompKey = comp(BATTERY);
    f[2].Operator = DEVPROP_OPERATOR_EXISTS;
    f[2].Property.CompKey = comp(CONNECTED);
    f[3].Operator = DEVPROP_OPERATOR_OR_CLOSE;
    f
}

/// Starts watching; `callback` runs on a Windows thread-pool thread.
pub fn watch(callback: PDEV_QUERY_RESULT_CALLBACK) -> bool {
    let (keys, f) = (requested(), filter());
    let mut query: HDEVQUERY = null_mut();
    unsafe {
        DevCreateObjectQuery(
            DevObjectTypeDevice,
            DevQueryFlagUpdateResults as u32,
            keys.len() as u32,
            keys.as_ptr(),
            f.len() as u32,
            f.as_ptr(),
            callback,
            null(),
            &mut query,
        ) >= 0
    }
}

unsafe fn find<'a>(props: &'a [DEVPROPERTY], k: &DEVPROPKEY, ty: u32, min: u32) -> Option<&'a DEVPROPERTY> {
    props.iter().find(|p| {
        let c = &p.CompKey.Key;
        c.pid == k.pid
            && guid_u128(&c.fmtid) == guid_u128(&k.fmtid)
            && p.Type == ty
            && p.BufferSize >= min
            && !p.Buffer.is_null()
    })
}

/// Text of a string property, bounded by its declared size.
unsafe fn text(p: &DEVPROPERTY) -> String {
    let bytes = std::slice::from_raw_parts(p.Buffer as *const u8, p.BufferSize as usize);
    let chars: Vec<u16> = bytes.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    String::from_utf16_lossy(&chars).trim_end_matches('\0').to_string()
}

fn guid_u128(g: &GUID) -> u128 {
    ((g.data1 as u128) << 96)
        | ((g.data2 as u128) << 80)
        | ((g.data3 as u128) << 64)
        | u64::from_be_bytes(g.data4) as u128
}

fn guid_string(g: u128) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:04x}-{:012x}}}",
        (g >> 96) as u32,
        (g >> 80) as u16,
        (g >> 64) as u16,
        (g >> 48) as u16,
        g & 0xffff_ffff_ffff
    )
}

#[derive(Default)]
struct Group {
    container: u128,
    percent: Option<u8>,
    connected: Option<bool>,
    class: u32,
    name: String,
    name_is_main: bool,
    address: u64,
}

/// A connected device whose battery Windows does not know.
pub struct Connected {
    pub address: u64,
    pub id: String,
    pub name: String,
}

/// Battery, connection and name of each Bluetooth node, without any address.
pub fn report() -> String {
    let (keys, f) = (requested(), filter());
    let mut out = String::new();
    unsafe {
        let (mut count, mut objs) = (0u32, null_mut());
        let hr = DevGetObjects(
            DevObjectTypeDevice,
            DevQueryFlagNone as u32,
            keys.len() as u32,
            keys.as_ptr(),
            f.len() as u32,
            f.as_ptr(),
            &mut count,
            &mut objs,
        );
        if hr < 0 || objs.is_null() {
            return format!("query failed {hr:x}\n");
        }
        for o in std::slice::from_raw_parts(objs, count as usize) {
            let id = from_wide(o.pszObjectId).to_uppercase();
            if !id.starts_with("BTH") || o.pProperties.is_null() {
                continue;
            }
            let props = std::slice::from_raw_parts(o.pProperties, o.cPropertyCount as usize);
            let byte = |k, ty| find(props, k, ty, 1).map(|p| *(p.Buffer as *const u8));
            // "BTHENUM", then the service id or "DEV": the rest holds the address.
            let mut parts = id.split(['\\', '_']);
            let (bus, node) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let name = find(props, &DEVPKEY_Device_FriendlyName, DEVPROP_TYPE_STRING, 2)
                .or_else(|| find(props, &DEVPKEY_NAME, DEVPROP_TYPE_STRING, 2))
                .map_or(String::new(), |p| text(p));
            out += &format!(
                "{bus} {node} \"{name}\" present={:?} connected={:?} battery={:?}\n",
                byte(&PRESENT, DEVPROP_TYPE_BOOLEAN),
                byte(&CONNECTED, DEVPROP_TYPE_BOOLEAN),
                byte(&BATTERY, DEVPROP_TYPE_BYTE),
            );
        }
        DevFreeObjects(count, objs);
    }
    out
}

pub fn scan() -> (Vec<Device>, Vec<Connected>) {
    let (keys, f) = (requested(), filter());
    let mut groups: Vec<Group> = Vec::new();
    unsafe {
        let (mut count, mut objs) = (0u32, null_mut());
        let hr = DevGetObjects(
            DevObjectTypeDevice,
            DevQueryFlagNone as u32,
            keys.len() as u32,
            keys.as_ptr(),
            f.len() as u32,
            f.as_ptr(),
            &mut count,
            &mut objs,
        );
        if hr < 0 || objs.is_null() {
            return Default::default();
        }
        for o in std::slice::from_raw_parts(objs, count as usize) {
            if o.pProperties.is_null() {
                continue;
            }
            let props = std::slice::from_raw_parts(o.pProperties, o.cPropertyCount as usize);
            let byte = |k, ty| find(props, k, ty, 1).map(|p| *(p.Buffer as *const u8));
            let Some(c) = find(props, &DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID, 16) else {
                continue;
            };
            // An absent node keeps its last known battery level: skip it.
            if byte(&PRESENT, DEVPROP_TYPE_BOOLEAN) == Some(0) {
                continue;
            }
            let container = guid_u128(&(c.Buffer as *const GUID).read_unaligned());
            let i = groups.iter().position(|g| g.container == container).unwrap_or_else(|| {
                groups.push(Group { container, ..Default::default() });
                groups.len() - 1
            });
            let g = &mut groups[i];

            // Every node has a connection state, but only the main ones follow the radio link.
            let instance = from_wide(o.pszObjectId).to_uppercase();
            let main = instance.starts_with("BTHENUM\\DEV_") || instance.starts_with("BTHLE\\DEV_");
            let connected = byte(&CONNECTED, DEVPROP_TYPE_BOOLEAN).filter(|_| main).map(|b| b != 0);
            if let Some(b) = connected {
                g.connected = Some(g.connected.unwrap_or(false) || b);
            }
            if let Some(a) = classic_address(&instance) {
                // This node tells whether the device itself is connected.
                g.address = if connected == Some(true) { a } else { 0 };
            }
            if let Some(p) = byte(&BATTERY, DEVPROP_TYPE_BYTE) {
                if p <= 100 {
                    g.percent.get_or_insert(p);
                }
            }
            if let Some(p) = find(props, &CLASS_OF_DEVICE, DEVPROP_TYPE_UINT32, 4) {
                g.class = (p.Buffer as *const u32).read_unaligned();
            }
            // The main node's name wins over its services' names ("... Hands-Free").
            if g.name.is_empty() || (connected.is_some() && !g.name_is_main) {
                let name = find(props, &DEVPKEY_Device_FriendlyName, DEVPROP_TYPE_STRING, 2)
                    .or_else(|| find(props, &DEVPKEY_NAME, DEVPROP_TYPE_STRING, 2));
                if let Some(p) = name {
                    g.name = text(p);
                    g.name_is_main = connected.is_some();
                }
            }
        }
        DevFreeObjects(count, objs);
    }
    let mut unknown = Vec::new();
    let devices = groups
        .into_iter()
        .filter(|g| g.connected != Some(false))
        .filter_map(|g| {
            let id = guid_string(g.container);
            let Some(percent) = g.percent else {
                if g.address != 0 {
                    unknown.push(Connected { address: g.address, id, name: g.name });
                }
                return None;
            };
            let kind = kind_from_class(g.class)
                .or_else(|| Kind::from_text(&container_category(&id)))
                .or_else(|| Kind::from_text(&g.name))
                .unwrap_or(Kind::Other);
            Some(Device { id, name: g.name, kind, percent, charging: false })
        })
        .collect();
    (devices, unknown)
}

/// Bluetooth address in an id such as `BTHENUM\DEV_001122334455\...`
fn classic_address(id: &str) -> Option<u64> {
    let hex = id.to_uppercase().strip_prefix("BTHENUM\\DEV_")?.get(..12)?.to_string();
    u64::from_str_radix(&hex, 16).ok()
}

/// Classic Bluetooth "Class of Device".
fn kind_from_class(cod: u32) -> Option<Kind> {
    let (major, minor) = ((cod >> 8) & 0x1f, (cod >> 2) & 0x3f);
    match major {
        4 => Some(Kind::Headset),
        5 if matches!(minor & 0xf, 1 | 2) => Some(Kind::Gamepad),
        5 if minor & 0x20 != 0 => Some(Kind::Mouse),
        5 if minor & 0x10 != 0 => Some(Kind::Keyboard),
        _ => None,
    }
}

fn container_category(id: &str) -> String {
    let (wid, k) = (wide(id), comp(DEVPKEY_DeviceContainer_Category));
    let mut out = String::new();
    unsafe {
        let (mut n, mut props) = (0u32, null_mut());
        let hr = DevGetObjectProperties(DevObjectTypeDeviceContainer, wid.as_ptr(), 0, 1, &k, &mut n, &mut props);
        if hr >= 0 && !props.is_null() {
            let s = std::slice::from_raw_parts(props, n as usize);
            if let Some(p) = find(s, &DEVPKEY_DeviceContainer_Category, DEVPROP_TYPE_STRING_LIST, 2) {
                out = text(p);
            }
            DevFreeObjectProperties(n, props);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_of_device() {
        assert_eq!(kind_from_class(0x240404), Some(Kind::Headset));
        assert_eq!(kind_from_class(0x002580), Some(Kind::Mouse));
        assert_eq!(kind_from_class(0x002540), Some(Kind::Keyboard));
        assert_eq!(kind_from_class(0x002508), Some(Kind::Gamepad));
        assert_eq!(kind_from_class(0), None);
    }

    #[test]
    fn category_text() {
        assert_eq!(Kind::from_text("Input.Mouse\0Input\0"), Some(Kind::Mouse));
        assert_eq!(Kind::from_text("Audio.Headset"), Some(Kind::Headset));
        assert_eq!(Kind::from_text("Computer"), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(classic_address(r"BTHENUM\Dev_445ECD010203\9&1"), Some(0x445ecd010203));
        assert_eq!(classic_address(r"BTHENUM\{0000111e-0000}\x"), None);
        assert_eq!(classic_address(r"BTHENUM\DEV_12"), None);
    }

    #[test]
    fn guid_roundtrip() {
        let v = 0x83da6326_97a6_4088_9453_a1923f573b29;
        assert_eq!(guid_u128(&GUID::from_u128(v)), v);
        assert_eq!(guid_string(v), "{83da6326-97a6-4088-9453-a1923f573b29}");
    }

    /// Windows must accept the query, even with no device.
    #[test]
    fn query_is_valid() {
        unsafe extern "system" fn cb(_: HDEVQUERY, _: *const core::ffi::c_void, _: *const DEV_QUERY_RESULT_ACTION_DATA) {}
        assert!(watch(Some(cb)));
        println!("{:?}", scan().0);
    }
}
