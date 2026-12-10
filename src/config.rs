//! User colors, stored as one string in HKCU\Software\BatteryTray.

use crate::device::wide;
use std::ptr::null_mut;
use windows_sys::core::w;
use windows_sys::Win32::System::Registry::*;

const KEY: *const u16 = w!("Software\\BatteryTray");
const VALUE: *const u16 = w!("Colors");

/// The first entries are "at or below N%" rules, followed by these two.
pub const RULES: usize = 5;
pub const NORMAL: usize = RULES;
pub const CHARGING: usize = RULES + 1;
pub const ENTRIES: usize = RULES + 2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Entry {
    pub on: bool,
    /// Only meaningful for rules.
    pub percent: u8,
    /// 0xRRGGBB
    pub color: u32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Config(pub [Entry; ENTRIES]);

const fn entry(on: bool, percent: u8, color: u32) -> Entry {
    Entry { on, percent, color }
}

impl Config {
    pub const DEFAULT: Config = Config([
        entry(true, 20, 0xff6b60),
        entry(false, 40, 0xff9f43),
        entry(false, 60, 0xf2c94c),
        entry(false, 80, 0xa3d65c),
        entry(false, 100, 0x6ccb5f),
        entry(false, 0, 0xffffff),
        entry(true, 0, 0x4caf50),
    ]);

    /// `theme` is used when nothing else applies.
    pub fn color(&self, percent: u8, charging: bool, theme: u32) -> u32 {
        let e = &self.0;
        if charging && e[CHARGING].on {
            return e[CHARGING].color;
        }
        // The tightest matching rule wins, whatever the order they were entered in.
        let rule = e[..RULES].iter().filter(|r| r.on && percent <= r.percent).min_by_key(|r| r.percent);
        match rule {
            Some(r) => r.color,
            None if e[NORMAL].on => e[NORMAL].color,
            None => theme,
        }
    }

    fn to_text(self) -> String {
        self.0.map(|e| format!("{},{},{:06x}", e.on as u8, e.percent, e.color)).join(";")
    }

    /// Anything malformed is rejected as a whole.
    fn from_text(s: &str) -> Option<Config> {
        let mut out = Config::DEFAULT;
        let mut parts = s.split(';');
        for e in &mut out.0 {
            let mut f = parts.next()?.split(',');
            e.on = f.next()? == "1";
            e.percent = f.next()?.parse().ok().filter(|p| *p <= 100)?;
            e.color = u32::from_str_radix(f.next()?, 16).ok().filter(|c| *c <= 0xffffff)?;
        }
        Some(out)
    }

    pub fn load() -> Config {
        let mut buf = [0u16; 256];
        let mut size = size_of_val(&buf) as u32;
        let err = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, KEY, VALUE, RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut size)
        };
        if err != 0 {
            return Config::DEFAULT;
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Config::from_text(&String::from_utf16_lossy(&buf[..len])).unwrap_or(Config::DEFAULT)
    }

    pub fn save(self) {
        let v = wide(&self.to_text());
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, KEY, VALUE, REG_SZ, v.as_ptr() as _, v.len() as u32 * 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_tightest_rule() {
        let mut c = Config::DEFAULT;
        c.0[0] = entry(true, 50, 0x111111);
        c.0[1] = entry(true, 10, 0x222222);
        assert_eq!(c.color(5, false, 9), 0x222222);
        assert_eq!(c.color(10, false, 9), 0x222222);
        assert_eq!(c.color(50, false, 9), 0x111111);
        assert_eq!(c.color(51, false, 9), 9);
        assert_eq!(c.color(5, true, 9), c.0[CHARGING].color);
        c.0[CHARGING].on = false;
        assert_eq!(c.color(5, true, 9), 0x222222);
        c.0[NORMAL] = entry(true, 0, 0x333333);
        assert_eq!(c.color(99, false, 9), 0x333333);
    }

    #[test]
    fn text_roundtrip_and_rejection() {
        let d = Config::DEFAULT;
        assert_eq!(Config::from_text(&d.to_text()), Some(d));
        assert!(d.to_text().len() < 255);
        for bad in ["", "1,20", "1,101,ffffff", &d.to_text().replace("ff6b60", "1ff6b60"), "x;y;z"] {
            assert_eq!(Config::from_text(bad), None, "{bad}");
        }
    }
}
