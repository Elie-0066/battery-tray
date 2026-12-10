#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Mouse,
    Headset,
    Keyboard,
    Gamepad,
    Other,
}

impl Kind {
    /// Glyph code in "Segoe Fluent Icons".
    pub fn glyph(self) -> u16 {
        match self {
            Kind::Mouse => 0xE962,
            Kind::Headset => 0xE7F6,
            Kind::Keyboard => 0xE92E,
            Kind::Gamepad => 0xE7FC,
            Kind::Other => 0xE702,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    /// Stable identifier (Bluetooth container or HID path).
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub percent: u8,
    pub charging: bool,
}

/// Reads a null-terminated UTF-16 string.
pub unsafe fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
