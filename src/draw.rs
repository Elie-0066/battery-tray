//! A tiny antialiased canvas: shapes are computed here, text is drawn by GDI.
//! This avoids loading Direct2D or GDI+. Coordinates are in 96-dpi units.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy)]
pub enum Font {
    Body,
    Strong,
    Caption,
    Icon,
}

/// How much of the pixel centered on (px, py) a rounded rectangle covers, from 0 to 1.
pub fn coverage(px: f32, py: f32, [x, y, w, h]: [f32; 4], radius: f32) -> f32 {
    let r = radius.min(w / 2.0).min(h / 2.0);
    let dx = (px - (x + w / 2.0)).abs() - (w / 2.0 - r);
    let dy = (py - (y + h / 2.0)).abs() - (h / 2.0 - r);
    let outside = dx.max(0.0).hypot(dy.max(0.0));
    (0.5 - (outside + dx.max(dy).min(0.0) - r)).clamp(0.0, 1.0)
}

/// Mixes two 0xRRGGBB colors.
pub fn mix(from: u32, to: u32, t: f32) -> u32 {
    let t = (t.clamp(0.0, 1.0) * 256.0) as u32;
    let ch = |s: u32| ((from >> s & 0xff) * (256 - t) + (to >> s & 0xff) * t) >> 8 << s;
    ch(16) | ch(8) | ch(0)
}

/// 0xRRGGBB <-> COLORREF (0xBBGGRR)
pub fn swap(c: u32) -> u32 {
    (c & 0xff) << 16 | c & 0xff00 | c >> 16 & 0xff
}

/// Every component goes from 0 to 1.
pub fn from_hsv(h: f32, s: f32, v: f32) -> u32 {
    let ch = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        let c = v - v * s * k.min(4.0 - k).clamp(0.0, 1.0);
        (c * 255.0).round() as u32
    };
    ch(5.0) << 16 | ch(3.0) << 8 | ch(1.0)
}

pub fn to_hsv(c: u32) -> (f32, f32, f32) {
    let [r, g, b] = [16, 8, 0].map(|s| (c >> s & 0xff) as f32 / 255.0);
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h / 6.0, if max == 0.0 { 0.0 } else { d / max }, max)
}

pub struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    old_font: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
    scale: f32,
    fonts: [HFONT; 4],
}

impl Canvas {
    pub unsafe fn new(width: i32, height: i32, scale: f32) -> Option<Canvas> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old_bitmap = SelectObject(dc, bitmap);
        SetBkMode(dc, TRANSPARENT as i32);
        let font = |size: f32, weight: u32, face| {
            CreateFontW(
                -(size * scale).round() as i32, 0, 0, 0, weight as i32, 0, 0, 0,
                DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, face,
            )
        };
        let ui = w!("Segoe UI Variable Text");
        let fonts = [
            font(14.0, FW_NORMAL, ui),
            font(14.0, FW_SEMIBOLD, ui),
            font(12.0, FW_NORMAL, ui),
            font(20.0, FW_NORMAL, w!("Segoe Fluent Icons")),
        ];
        let old_font = SelectObject(dc, fonts[0]);
        Some(Canvas { dc, bitmap, old_bitmap, old_font, bits: bits as *mut u32, width, height, scale, fonts })
    }

    pub unsafe fn present(&self, target: HDC) {
        BitBlt(target, 0, 0, self.width, self.height, self.dc, 0, 0, SRCCOPY);
    }

    /// Runs `f(x, y, old)` over the pixels of a rectangle, x and y being relative to the canvas.
    fn pixels(&mut self, [x, y, w, h]: [f32; 4], mut f: impl FnMut(f32, f32, u32) -> u32) {
        let s = self.scale;
        let clip = |v: f32, max: i32| (v as i32).clamp(0, max);
        let (x0, x1) = (clip((x * s).floor(), self.width), clip(((x + w) * s).ceil(), self.width));
        let (y0, y1) = (clip((y * s).floor(), self.height), clip(((y + h) * s).ceil(), self.height));
        unsafe {
            GdiFlush();
            for py in y0..y1 {
                for px in x0..x1 {
                    // In bounds: the coordinates were clipped to the bitmap above.
                    let p = self.bits.add((py * self.width + px) as usize);
                    *p = f(px as f32 + 0.5, py as f32 + 0.5, *p & 0xffffff);
                }
            }
        }
    }

    pub fn round(&mut self, r: [f32; 4], radius: f32, color: u32) {
        let s = self.scale;
        let scaled = r.map(|v| v * s);
        self.pixels(r, |x, y, old| mix(old, color, coverage(x, y, scaled, radius * s)));
    }

    /// A rounded rectangle with a one-unit border.
    pub fn card(&mut self, r: [f32; 4], radius: f32, fill: u32, border: u32) {
        self.round(r, radius, border);
        self.round(inset(r, 1.0), radius - 1.0, fill);
    }

    /// Fills a rectangle with a color computed from the position inside it (0 to 1).
    pub fn shade(&mut self, r: [f32; 4], radius: f32, color: impl Fn(f32, f32) -> u32) {
        let s = self.scale;
        let q = r.map(|v| v * s);
        self.pixels(r, |x, y, old| {
            let (u, v) = (((x - q[0]) / q[2]).clamp(0.0, 1.0), ((y - q[1]) / q[3]).clamp(0.0, 1.0));
            mix(old, color(u, v), coverage(x, y, q, radius * s))
        });
    }

    pub fn text(&mut self, [x, y, w, h]: [f32; 4], text: &str, font: Font, color: u32, align: DRAW_TEXT_FORMAT) {
        let s = self.scale;
        let mut r = RECT {
            left: (x * s) as i32,
            top: (y * s) as i32,
            right: ((x + w) * s) as i32,
            bottom: ((y + h) * s) as i32,
        };
        let chars: Vec<u16> = text.encode_utf16().collect();
        let format = align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        unsafe {
            SelectObject(self.dc, self.fonts[font as usize]);
            SetTextColor(self.dc, swap(color));
            DrawTextW(self.dc, chars.as_ptr(), chars.len() as i32, &mut r, format);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_font);
            SelectObject(self.dc, self.old_bitmap);
            for f in self.fonts {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub fn inset([x, y, w, h]: [f32; 4], d: f32) -> [f32; 4] {
    [x + d, y + d, w - 2.0 * d, h - 2.0 * d]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_roundtrip() {
        for c in [0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0xff6b60, 0x123456, 0x808080] {
            let (h, s, v) = to_hsv(c);
            assert_eq!(from_hsv(h, s, v), c, "{c:06x}");
        }
    }

    #[test]
    fn colors() {
        assert_eq!(swap(0x123456), 0x563412);
        assert_eq!(mix(0x000000, 0xffffff, 1.0), 0xffffff);
        assert_eq!(mix(0x102030, 0xffffff, 0.0), 0x102030);
    }

    #[test]
    fn rounded_coverage() {
        let r = [0.0, 0.0, 20.0, 20.0];
        assert_eq!(coverage(10.0, 10.0, r, 8.0), 1.0);
        assert_eq!(coverage(0.5, 0.5, r, 8.0), 0.0);
        assert_eq!(coverage(30.0, 10.0, r, 8.0), 0.0);
    }

    /// Shapes outside the bitmap must be clipped, not written out of bounds.
    #[test]
    fn clipping() {
        unsafe {
            let mut c = Canvas::new(10, 10, 1.5).unwrap();
            c.round([-50.0, -50.0, 500.0, 500.0], 4.0, 0xffffff);
            c.round([100.0, 100.0, 5.0, 5.0], 4.0, 0xffffff);
            c.text([-20.0, -20.0, 400.0, 400.0], "test", Font::Body, 0, DT_LEFT);
            assert!(Canvas::new(0, 10, 1.0).is_none());
        }
    }
}
