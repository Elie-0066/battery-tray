//! Wireless mice and keyboards of other brands, through their USB receiver or cable.
//! Only battery queries are ever sent, and only to the vendors that understand them.
//!
//! Protocols learned from OpenRazer, openrazer-win, rivalcfg, traymouse, whiskerd and
//! mouse-battery-tray. Thank you!

use crate::device::{Device, Kind};
use crate::hid::{interfaces, Hid, Interface};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq)]
enum Answer {
    Level(u8, bool),
    /// The right device, but asleep or turned off.
    Asleep,
    /// Not a device we can ask.
    Unknown,
}

fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

/// Returns the devices read, plus the ids present but silent (asleep).
pub fn scan() -> (Vec<Device>, Vec<String>) {
    let mut found: Vec<Device> = Vec::new();
    let mut silent: Vec<String> = Vec::new();
    for i in interfaces() {
        let Some((vid, pid)) = i.ids() else { continue };
        // A device has several interfaces: one answer is enough.
        let id = format!("usb#{vid:04x}:{pid:04x}");
        if vid == 0x046d || found.iter().any(|d| d.id == id) {
            continue; // Logitech is handled separately
        }
        let Some(hid) = Hid::open(&i) else { continue };
        let answer = match ask(&i, &hid, vid, pid) {
            Answer::Unknown => hid.standard_battery().map_or(Answer::Unknown, |p| Answer::Level(p, false)),
            a => a,
        };
        match answer {
            Answer::Level(percent, charging) => {
                let name = match hid.name() {
                    n if vid == SONIX && n == "2.4G Dongle" => "Wireless keyboard".into(),
                    n if n.is_empty() => "Wireless device".into(),
                    n => n,
                };
                let kind = Kind::from_text(&name).unwrap_or(match vid {
                    STEELSERIES | LAMZU | WLMOUSE | COMPX | ENDGAME | SHARKOON => Kind::Mouse,
                    _ => Kind::Other,
                });
                silent.retain(|s| *s != id);
                found.push(Device { id, name, kind, percent, charging });
            }
            Answer::Asleep if !silent.contains(&id) => silent.push(id),
            _ => {}
        }
    }
    (found, silent)
}

/// What every HID interface looks like, without any serial number.
pub fn report() -> String {
    let mut out = String::new();
    for i in interfaces() {
        let Some((vid, pid)) = i.ids() else { continue };
        let part = i.path.find("&mi_").and_then(|n| i.path.get(n + 1..n + 6)).unwrap_or("-");
        let Some(hid) = Hid::open(&i) else {
            out += &format!("{vid:04x}:{pid:04x} {part} cannot open\n");
            continue;
        };
        let c = &hid.caps;
        TRACE.lock().unwrap().clear();
        let answer = if vid == 0x046d { Answer::Unknown } else { ask(&i, &hid, vid, pid) };
        out += &format!(
            "{vid:04x}:{pid:04x} {part} \"{}\" usage={:04x}/{:04x} in={} out={} feature={} {answer:?} standard={:?}\n",
            hid.name(), c.UsagePage, c.Usage, c.InputReportByteLength, c.OutputReportByteLength,
            c.FeatureReportByteLength, hid.standard_battery(),
        );
        out += &TRACE.lock().unwrap();
    }
    out
}

const RAZER: u16 = 0x1532;
const STEELSERIES: u16 = 0x1038;
const LAMZU: u16 = 0x373e;
const WLMOUSE: u16 = 0x36a7;
const COMPX: u16 = 0x248a;
const ENDGAME: u16 = 0x3367;
const SONIX: u16 = 0x0c45;
/// Shared by many inexpensive mice.
const SHARKOON: u16 = 0x1ea7;

/// Answers that were not understood, for the diagnostic report.
static TRACE: Mutex<String> = Mutex::new(String::new());

fn trace(r: &[u8]) {
    let mut t = TRACE.lock().unwrap();
    if t.len() < 600 {
        let hex: String = r.iter().take(9).map(|b| format!("{b:02x} ")).collect();
        *t += &format!("    got {hex}\n");
    }
}

fn ask(i: &Interface, hid: &Hid, vid: u16, pid: u16) -> Answer {
    let (page, usage) = (hid.caps.UsagePage, hid.caps.Usage);
    let feature = hid.caps.FeatureReportByteLength;
    let (input, output) = (hid.caps.InputReportByteLength, hid.caps.OutputReportByteLength);
    match (vid, pid) {
        (RAZER, _) if feature == 91 => razer(hid),
        (STEELSERIES, _) if i.path.contains("&mi_03") => steelseries(hid, pid),
        (LAMZU | WLMOUSE, _) if page == 0xffff && usage == 0 && feature >= 65 => lamzu(hid, feature as usize),
        (COMPX, 0x5b2f | 0x5b2e) if i.path.contains("&mi_01") && feature == 33 => compx(hid),
        (ENDGAME, 0x1970 | 0x1968 | 0x1982 | 0x1972 | 0x1984) if page == 0xff01 && usage == 2 && feature == 64 => {
            endgame(hid, pid != 0x1970)
        }
        (SONIX, 0xfdfd | 0xfefe) if (page, usage) == (0xff60, 0x61) && input == 33 && output == 33 => sonix(hid),
        (SHARKOON, 0x0066 | 0x0064) if (page, usage) == (0xffb5, 1) && input == 8 && output == 8 => sharkoon(hid),
        _ => Answer::Unknown,
    }
}

// ---------------------------------------------------------------- Razer

fn razer(hid: &Hid) -> Answer {
    let mut asleep = false;
    // The transaction id depends on the model.
    for transaction in [0x1f, 0x9f, 0x3f, 0xff] {
        match razer_get(hid, transaction, 0x80) {
            Ok(0) => asleep = true,
            Ok(level) => {
                let charging = razer_get(hid, transaction, 0x84) == Ok(1);
                return Answer::Level(((level as u32 * 100 + 127) / 255) as u8, charging);
            }
            Err(RAZER_TIMEOUT) => asleep = true,
            Err(_) => {}
        }
    }
    if asleep { Answer::Asleep } else { Answer::Unknown }
}

const RAZER_BUSY: u8 = 1;
const RAZER_SUCCESS: u8 = 2;
const RAZER_TIMEOUT: u8 = 4;

/// Report id, then Razer's 90-byte report: a "power" query.
fn razer_request(transaction: u8, command: u8) -> [u8; 91] {
    let mut r = [0u8; 91];
    r[2] = transaction;
    r[6] = 2; // data size
    r[7] = 0x07; // class: power
    r[8] = command;
    r[89] = r[3..89].iter().fold(0, |c, b| c ^ b);
    r
}

/// `Err` holds the status reported by the device.
fn razer_get(hid: &Hid, transaction: u8, command: u8) -> Result<u8, u8> {
    let request = razer_request(transaction, command);
    if !hid.set_feature(&request) {
        return Err(0);
    }
    for _ in 0..4 {
        pause(60);
        let mut r = [0u8; 91];
        if !hid.get_feature(&mut r) {
            return Err(0);
        }
        match r[1] {
            RAZER_SUCCESS if r[7..9] == request[7..9] => return Ok(r[10]),
            RAZER_BUSY => {}
            status => return Err(status),
        }
    }
    Err(RAZER_BUSY)
}

// ---------------------------------------------------------------- SteelSeries

fn steelseries(hid: &Hid, pid: u16) -> Answer {
    // Rival 3 family, then Aerox and Prime through their receiver, then on their cable.
    let command: &[u8] = match pid {
        0x1830 | 0x1872 => &[0xaa, 0x01],
        0x1838 | 0x1878 | 0x1852 | 0x185c | 0x1860 | 0x1858 | 0x1874 | 0x1840 | 0x1848 => &[0xd2],
        0x183a | 0x187a | 0x1854 | 0x185e | 0x1862 | 0x185a | 0x1876 | 0x1842 | 0x184a => &[0x92],
        _ => return Answer::Unknown,
    };
    let (out, input) = (hid.caps.OutputReportByteLength as usize, hid.caps.InputReportByteLength as usize);
    if out <= command.len() || input < 4 {
        return Answer::Unknown;
    }
    let mut msg = vec![0u8; out];
    msg[1..1 + command.len()].copy_from_slice(command);
    if !hid.io(&mut msg, true, 500) {
        return Answer::Unknown;
    }
    for _ in 0..4 {
        let mut r = vec![0u8; input];
        if !hid.io(&mut r, false, 200) {
            break;
        }
        if let Some((percent, charging)) = steelseries_parse(command, &r) {
            return Answer::Level(percent, charging);
        }
    }
    Answer::Asleep
}

/// The first byte is the report id.
fn steelseries_parse(command: &[u8], r: &[u8]) -> Option<(u8, bool)> {
    if command[0] == 0xaa {
        return (1..=100).contains(&r[1]).then_some((r[1], r[3] != 0));
    }
    let steps = r[2] & 0x7f;
    (r[1] == command[0] && (2..=21).contains(&steps)).then(|| ((steps - 1) * 5, r[2] & 0x80 != 0))
}

// ---------------------------------------------------------------- Lamzu, WLMouse

fn lamzu(hid: &Hid, len: usize) -> Answer {
    let mut msg = vec![0u8; len];
    (msg[3], msg[4], msg[6]) = (2, 2, 0x83);
    if !hid.set_feature(&msg) {
        return Answer::Unknown;
    }
    pause(100);
    let mut r = vec![0u8; len];
    if hid.get_feature(&mut r) { lamzu_parse(&r) } else { Answer::Unknown }
}

fn lamzu_parse(r: &[u8]) -> Answer {
    if r[1] != 0xa1 || r[4] != 2 || r[6] != 0x83 || r[8] > 100 {
        Answer::Unknown
    } else if r[8] == 0 {
        Answer::Asleep
    } else {
        Answer::Level(r[8], r[7] == 1)
    }
}

// ---------------------------------------------------------------- Compx (Ajazz, Delux, Genesis...)

fn compx(hid: &Hid) -> Answer {
    for sequence in 1..=3 {
        let mut msg = [0u8; 33];
        msg[..5].copy_from_slice(&[0x0c, 0x01, 0x20, 0x00, sequence]);
        if !hid.set_feature(&msg) {
            return Answer::Unknown;
        }
        pause(50);
        let mut r = [0u8; 33];
        r[0] = 0x0c;
        if hid.get_feature(&mut r) && r[2] == 0x20 && r[6] != 0 && (1..=100).contains(&r[0x12]) {
            return Answer::Level(r[0x12], matches!(r[0x13], 1 | 2));
        }
    }
    Answer::Asleep
}

// ---------------------------------------------------------------- Endgame Gear

fn endgame(hid: &Hid, cable: bool) -> Answer {
    let mut msg = [0u8; 64];
    msg[..2].copy_from_slice(&[0xa1, 0xb4]);
    if !hid.set_feature(&msg) {
        return Answer::Unknown;
    }
    for ms in [200, 300, 400] {
        pause(ms);
        let mut r = [0u8; 64];
        r[0] = 0xa1;
        if !hid.get_feature(&mut r) {
            return Answer::Unknown;
        }
        match r[1] {
            0x01 if r[16] <= 100 => return Answer::Level(r[16], cable),
            0x03 => {} // busy
            _ => break,
        }
    }
    Answer::Asleep
}

// ---------------------------------------------------------------- SONiX keyboards (Ajazz AK820 Pro...)

/// Sends a report, then waits for the first answer that `parse` understands.
fn exchange(hid: &Hid, msg: &mut [u8], ms: u64, parse: impl Fn(&[u8]) -> Option<u8>) -> Option<u8> {
    let mut r = vec![0u8; hid.caps.InputReportByteLength as usize];
    if !hid.io(msg, true, 500) {
        trace(b"");
        return None;
    }
    let end = Instant::now() + Duration::from_millis(ms);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        r.fill(0);
        if !hid.io(&mut r, false, left.as_millis() as u32) {
            break;
        }
        if let Some(v) = parse(&r) {
            return Some(v);
        }
        trace(&r);
    }
    None
}

/// Report id, then 32 bytes, the last of which is their sum.
fn sonix_request() -> [u8; 33] {
    let mut msg = [0u8; 33];
    (msg[1], msg[2]) = (0x20, 0x01);
    msg[32] = msg[1..32].iter().fold(0u8, |s, b| s.wrapping_add(*b));
    msg
}

fn sonix_parse(r: &[u8]) -> Option<u8> {
    (r[1..4] == [0x20, 0x01, 0x00] && (1..=100).contains(&r[4])).then_some(r[4])
}

fn sonix(hid: &Hid) -> Answer {
    // After a while, the first request only wakes the radio up.
    for _ in 0..3 {
        if let Some(percent) = exchange(hid, &mut sonix_request(), 600, sonix_parse) {
            return Answer::Level(percent, false);
        }
    }
    Answer::Asleep
}

// ---------------------------------------------------------------- 1EA7 receivers (Fantech Raigor...)

/// The receiver sends its whole status page, 4 bytes at a time. It also announces the
/// level by itself when the mouse wakes up.
fn sharkoon_parse(r: &[u8]) -> Option<u8> {
    let level = match r {
        [0xb5, 0x05, 0x94, 0x04, _, _, level, _] => *level,
        [0xb5, 0x67, .., level] => *level,
        _ => return None,
    };
    (1..=100).contains(&level).then_some(level)
}

fn sharkoon(hid: &Hid) -> Answer {
    let mut msg = [0xb5, 0x05, 0, 0, 0, 0, 0, 0];
    match exchange(hid, &mut msg, 1200, sharkoon_parse) {
        Some(percent) => Answer::Level(percent, false),
        None => Answer::Asleep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sonix_messages() {
        assert_eq!((sonix_request()[0], sonix_request()[32]), (0, 0x21));
        let mut r = [0u8; 33];
        r[1..5].copy_from_slice(&[0x20, 1, 0, 85]);
        assert_eq!(sonix_parse(&r), Some(85));
        r[4] = 0xff;
        assert_eq!(sonix_parse(&r), None);
        r[1] = 0x05;
        assert_eq!(sonix_parse(&r), None);
    }

    #[test]
    fn sharkoon_messages() {
        assert_eq!(sharkoon_parse(&[0xb5, 5, 0x94, 4, 0x35, 9, 0x40, 0x38]), Some(64));
        assert_eq!(sharkoon_parse(&[0xb5, 5, 0x90, 4, 0x35, 9, 0x40, 0x38]), None);
        assert_eq!(sharkoon_parse(&[0xb5, 0x67, 1, 2, 3, 4, 9, 70]), Some(70));
        assert_eq!(sharkoon_parse(&[0xb5, 0x67, 1, 2, 3, 4, 9, 200]), None);
        assert_eq!(sharkoon_parse(&[0xb5]), None);
    }

    #[test]
    fn razer_checksum() {
        let r = razer_request(0x1f, 0x80);
        assert_eq!((r[2], r[6], r[7], r[8]), (0x1f, 2, 7, 0x80));
        assert_eq!(r[89], 2 ^ 7 ^ 0x80);
    }

    #[test]
    fn steelseries_answers() {
        assert_eq!(steelseries_parse(&[0xd2], &[0, 0xd2, 21, 0]), Some((100, false)));
        assert_eq!(steelseries_parse(&[0xd2], &[0, 0xd2, 0x80 | 11, 0]), Some((50, true)));
        assert_eq!(steelseries_parse(&[0xd2], &[0, 0x11, 21, 0]), None);
        assert_eq!(steelseries_parse(&[0xd2], &[0, 0xd2, 0, 0]), None);
        assert_eq!(steelseries_parse(&[0xaa, 1], &[0, 75, 0, 1]), Some((75, true)));
    }

    #[test]
    fn lamzu_answers() {
        assert_eq!(lamzu_parse(&[0, 0xa1, 0, 2, 2, 0, 0x83, 1, 64]), Answer::Level(64, true));
        assert_eq!(lamzu_parse(&[0, 0xa1, 0, 2, 2, 0, 0x83, 0, 0]), Answer::Asleep);
        assert_eq!(lamzu_parse(&[0; 9]), Answer::Unknown);
    }

    /// Prints what is plugged in: `cargo test -- --nocapture`.
    #[test]
    fn print_devices() {
        println!("{:#?}", scan());
    }
}
