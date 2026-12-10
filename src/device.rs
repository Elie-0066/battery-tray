#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Mouse,
    Headset,
    Keyboard,
    Gamepad,
    Other,
}

impl Kind {
    /// Guess from a Windows category ("Input.Mouse", "Audio.Headset"...) or a product name.
    pub fn from_text(s: &str) -> Option<Kind> {
        let s = s.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
        if has(&["mouse", "deathadder", "viper", "basilisk", "naga", "mamba", "lancehead", "orochi", "cobra",
            "atheris", "pro click", "aerox", "rival", "sensei"]) {
            Some(Kind::Mouse)
        } else if has(&["audio", "head", "earbud", "earphone", "buds", "pods", "kraken", "barracuda", "blackshark"]) {
            Some(Kind::Headset)
        } else if has(&["keyboard", "blackwidow", "deathstalker", "huntsman", "ornata", "pro type", "joro"]) {
            Some(Kind::Keyboard)
        } else if has(&["gaming", "controller", "gamepad"]) {
            Some(Kind::Gamepad)
        } else {
            None
        }
    }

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
