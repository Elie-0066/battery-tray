//! Razer Bluetooth headsets (Kraken Kitty V2 BT...) that do not give Windows their battery.
//! They also expose a Bluetooth LE service, which answers battery queries.
//!
//! Protocol learned from openrazer-win. Windows Runtime is only loaded if such a headset
//! is connected. Nothing but battery queries is ever sent.

use crate::bluetooth::Connected;
use crate::device::{Device, Kind};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{Result, RuntimeType, GUID};
use windows::Devices::Bluetooth::Advertisement::*;
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::{BluetoothAddressType, BluetoothCacheMode, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows_future::{AsyncStatus, IAsyncOperation};

const SERVICE: GUID = GUID::from_u128(0x416d656c_2d52_617a_6572_424c4501f40a);
const WRITE: GUID = GUID::from_u128(0x416d0000_2d52_617a_6572_424c4501f40a);
const NOTIFY: GUID = GUID::from_u128(0x416d0001_2d52_617a_6572_424c4501f40a);
/// Razer's company id in Bluetooth advertisements.
const COMPANY: u16 = 0x068e;
/// First half of the Bluetooth addresses seen on these headsets.
const PREFIX: u64 = 0x445ecd;

const GET_BATTERY: u8 = 0x21;
const GET_CHARGING: u8 = 0x29;
const ANSWER: u8 = 1;

/// An LE address, with its type (public or random) above its 48 bits.
type LeAddress = u64;

/// LE address found last time, to avoid scanning again, and the classic address it belongs to.
static LE_ADDRESS: AtomicU64 = AtomicU64::new(0);
static OWNER: AtomicU64 = AtomicU64::new(0);
/// Reads failed in a row.
static FAILURES: AtomicU32 = AtomicU32::new(0);

/// What happened last time, for the diagnostic report.
static LOG: Mutex<String> = Mutex::new(String::new());

fn note(text: String) {
    if let Ok(mut log) = LOG.lock() {
        *log += &text;
        log.push('\n');
    }
}

/// Forgets past failures, so that the next read really tries.
pub fn retry() {
    FAILURES.store(0, SeqCst);
}

/// Reads again and explains every step.
pub fn report(d: &Connected) -> String {
    retry();
    LOG.lock().unwrap().clear();
    let result = read(d).map(|d| (d.percent, d.charging));
    format!("{}result: {result:?}\n", std::mem::take(&mut *LOG.lock().unwrap()))
}

pub fn is_candidate(d: &Connected) -> bool {
    let name = d.name.to_lowercase();
    d.address >> 24 == PREFIX || name.contains("razer") || name.contains("kraken")
}

/// Blocks for up to a minute.
pub fn read(d: &Connected) -> Option<Device> {
    // A headset that never answers is only asked again now and then.
    let failures = FAILURES.load(SeqCst);
    if failures >= 3 && !failures.is_multiple_of(6) {
        FAILURES.store(failures.wrapping_add(1), SeqCst);
        return None;
    }
    LOG.lock().unwrap().clear();
    let known = if OWNER.load(SeqCst) == d.address { LE_ADDRESS.load(SeqCst) } else { 0 };
    let le = if known != 0 { Some(known) } else { find(d.address) };
    match le.and_then(battery) {
        Some((percent, charging)) => {
            LE_ADDRESS.store(le.unwrap_or(0), SeqCst);
            OWNER.store(d.address, SeqCst);
            FAILURES.store(0, SeqCst);
            Some(Device { id: d.id.clone(), name: d.name.clone(), kind: Kind::Headset, percent, charging })
        }
        None => {
            OWNER.store(0, SeqCst);
            FAILURES.store(failures.wrapping_add(1), SeqCst);
            None
        }
    }
}

/// Waits for a Windows Runtime operation, but never forever.
fn wait<T: RuntimeType + 'static>(op: Result<IAsyncOperation<T>>) -> Option<T> {
    let op = op.ok()?;
    let end = Instant::now() + Duration::from_secs(8);
    while op.Status().ok()? == AsyncStatus::Started {
        if Instant::now() > end {
            let _ = op.Cancel();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    op.GetResults().ok()
}

fn bytes(buffer: &IBuffer) -> Result<Vec<u8>> {
    let mut v = vec![0; buffer.Length()? as usize];
    DataReader::FromBuffer(buffer)?.ReadBytes(&mut v)?;
    Ok(v)
}

/// The advertisement contains the product id, then the classic address backwards.
fn advertised_address(data: &[u8]) -> Option<u64> {
    let address = data.get(3..9)?;
    Some(address.iter().rev().fold(0, |a, b| a << 8 | *b as u64))
}

/// Looks for the LE address of the headset whose classic address is given.
fn find(classic: u64) -> Option<LeAddress> {
    let (tx, rx) = channel();
    let watcher = BluetoothLEAdvertisementWatcher::new().ok()?;
    watcher.SetScanningMode(BluetoothLEScanningMode::Active).ok()?;
    let handler = TypedEventHandler::<BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementReceivedEventArgs>::new(
        move |_, args| {
            let args = args.ok()?;
            for m in args.Advertisement()?.GetManufacturerDataByCompanyId(COMPANY)? {
                let exact = advertised_address(&bytes(&m.Data()?)?) == Some(classic);
                let kind = args.BluetoothAddressType()?.0 as u64;
                let _ = tx.send((args.BluetoothAddress()? | kind << 48, exact));
            }
            Ok(())
        },
    );
    watcher.Received(&handler).ok()?;
    if let Err(e) = watcher.Start() {
        note(format!("scan refused: {:x}", e.code().0));
        return None;
    }
    let end = Instant::now() + Duration::from_secs(8);
    let mut seen: Vec<u64> = Vec::new();
    let mut found = None;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let Ok((address, exact)) = rx.recv_timeout(left) else { break };
        if exact {
            found = Some(address);
            break;
        }
        if !seen.contains(&address) {
            seen.push(address);
        }
    }
    let _ = watcher.Stop();
    note(format!("scan: exact match {}, other Razer devices {}", found.is_some(), seen.len()));
    // Without an exact match, a lone Razer device nearby is most likely the right one.
    found.or(if seen.len() == 1 { seen.pop() } else { None })
}

fn battery(address: LeAddress) -> Option<(u8, bool)> {
    let kind = BluetoothAddressType((address >> 48) as i32);
    let device = wait(BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(address & 0xffff_ffff_ffff, kind));
    note(format!("device opened: {}, address type {}", device.is_some(), kind.0));
    let device = device?;

    // Nothing is connected until something is asked: this makes Windows establish the link.
    let session = device.BluetoothDeviceId().ok().and_then(|id| wait(GattSession::FromDeviceIdAsync(&id)));
    if let Some(s) = &session {
        let held = s.SetMaintainConnection(true).is_ok();
        note(format!("session: {held}"));
    }

    let connected = || device.ConnectionStatus().is_ok_and(|s| s.0 == 1);
    let end = Instant::now() + Duration::from_secs(5);
    while !connected() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }

    let mut result = None;
    for attempt in 0..5 {
        // Until the link is up, Windows successfully answers that there is nothing.
        let mode = if attempt == 1 { BluetoothCacheMode::Cached } else { BluetoothCacheMode::Uncached };
        let found = wait(device.GetGattServicesWithCacheModeAsync(mode));
        let status = found.as_ref().and_then(|f| f.Status().ok()).map(|s| s.0);
        let services: Vec<_> = found.and_then(|f| f.Services().ok()).into_iter().flatten().collect();
        note(format!("connected: {}, status {status:?}, {} services", connected(), services.len()));
        // The dedicated service is tried first.
        let (first, others): (Vec<_>, Vec<_>) = services.iter().partition(|s| s.Uuid() == Ok(SERVICE));
        result = first.into_iter().chain(others).find_map(query);
        for s in &services {
            let _ = s.Close();
        }
        if result.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(800));
    }
    if let Some(s) = session {
        let _ = s.SetMaintainConnection(false);
        let _ = s.Close();
    }
    let _ = device.Close(); // frees the headset for other apps
    result
}

fn query(service: &GattDeviceService) -> Option<(u8, bool)> {
    let found = wait(service.GetCharacteristicsWithCacheModeAsync(BluetoothCacheMode::Uncached));
    let status = found.as_ref().and_then(|f| f.Status().ok()).map(|s| s.0);
    let all: Vec<_> = found.and_then(|f| f.Characteristics().ok()).into_iter().flatten().collect();
    note(format!("  service {:?}: status {status:?}, {} characteristics", service.Uuid().ok()?, all.len()));
    let characteristic = |id| all.iter().find(|c| c.Uuid() == Ok(id));
    let (write, notify) = (characteristic(WRITE)?, characteristic(NOTIFY)?);
    let (tx, rx) = channel();
    let handler = TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(move |_, args| {
        let _ = tx.send(bytes(&args.ok()?.CharacteristicValue()?)?);
        Ok(())
    });
    let token = notify.ValueChanged(&handler).ok()?;
    let enabled = wait(notify.WriteClientCharacteristicConfigurationDescriptorAsync(
        GattClientCharacteristicConfigurationDescriptorValue::Notify,
    ));
    note(format!("  notifications: {:?}", enabled.map(|e| e.0)));
    let mut result = None;
    if enabled == Some(GattCommunicationStatus::Success) {
        let percent = request(write, &rx, GET_BATTERY, 3);
        note(format!("  battery: {percent:?}"));
        if let Some(percent) = percent.filter(|p| *p <= 100) {
            let charging = request(write, &rx, GET_CHARGING, 1).is_some_and(|c| c != 0);
            result = Some((percent, charging));
        }
    }
    let _ = notify.RemoveValueChanged(token);
    result
}

/// The write is not acknowledged, hence several attempts.
fn request(write: &GattCharacteristic, rx: &Receiver<Vec<u8>>, opcode: u8, attempts: u32) -> Option<u8> {
    for _ in 0..attempts {
        let writer = DataWriter::new().ok()?;
        writer.WriteBytes(&[opcode, 0, 0]).ok()?;
        wait(write.WriteValueWithOptionAsync(&writer.DetachBuffer().ok()?, GattWriteOption::WriteWithoutResponse))?;
        let end = Instant::now() + Duration::from_millis(1500);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let Ok(message) = rx.recv_timeout(left) else { break };
            if let Some(v) = answer(&message, opcode) {
                return Some(v);
            }
        }
    }
    None
}

/// Opcode, kind, length, payload.
fn answer(message: &[u8], opcode: u8) -> Option<u8> {
    match message {
        [op, ANSWER, length, value, ..] if *op == opcode && *length > 0 => Some(*value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers() {
        assert_eq!(answer(&[0x21, 1, 1, 0x57], 0x21), Some(87));
        assert_eq!(answer(&[0x29, 1, 1, 0], 0x21), None);
        assert_eq!(answer(&[0x21, 2, 1, 5], 0x21), None);
        assert_eq!(answer(&[0x21, 1, 0], 0x21), None);
        assert_eq!(answer(&[], 0x21), None);
    }

    /// Made-up address in the documented layout.
    #[test]
    fn advertisement() {
        let data = [0x05, 0x62, 0x00, 0x03, 0x02, 0x01, 0xcd, 0x5e, 0x44, 0x00];
        assert_eq!(advertised_address(&data), Some(0x445ecd010203));
        assert_eq!(advertised_address(&data[..8]), None);
    }

    #[test]
    fn candidates() {
        let d = |address, name: &str| Connected { address, id: String::new(), name: name.into() };
        assert!(is_candidate(&d(0x445ecd010203, "renamed")));
        assert!(is_candidate(&d(1, "Razer Kraken Kitty V2 BT")));
        assert!(!is_candidate(&d(1, "WH-1000XM4")));
    }

    /// Exercises the real Windows radio: no such headset, so nothing must be found.
    #[test]
    fn scan_without_headset() {
        assert_eq!(find(1), None);
    }
}
