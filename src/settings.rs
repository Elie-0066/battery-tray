//! The settings window, drawn by hand in the Windows 11 style.
//! Changes apply immediately.

use crate::config::*;
use crate::draw::*;
use crate::{CONFIG, DEVICES};
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

type Rect = [f32; 4];

/// Everything that can be clicked.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Id {
    Toggle(usize),
    Slider(usize),
    Swatch(usize),
    Startup,
    Reset,
    /// The color picker: its background, then its parts.
    Panel,
    Square,
    Hue,
    Preset(usize),
}

impl Id {
    fn in_picker(self) -> bool {
        matches!(self, Id::Panel | Id::Square | Id::Hue | Id::Preset(_))
    }
}

const PRESETS: [u32; 8] =
    [0xff6b60, 0xff9f43, 0xf2c94c, 0x6ccb5f, 0x2dd4bf, 0x4cc2ff, 0xb48cff, 0xff7eb6];

const WIDTH: f32 = 400.0;
const MARGIN: f32 = 16.0;
const INNER: f32 = WIDTH - 2.0 * MARGIN;
const DEVICE: f32 = 60.0;
const ROW: f32 = 44.0;
const TITLE: f32 = 32.0;
const PANEL: (f32, f32) = (232.0, 214.0);
const MAX_DEVICES: usize = 4;

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
    static TARGETS: RefCell<Vec<(Id, Rect)>> = const { RefCell::new(Vec::new()) };
    static HOVER: Cell<Option<Id>> = const { Cell::new(None) };
    static DRAG: Cell<Option<Id>> = const { Cell::new(None) };
    /// Keyboard focus, only shown once the keyboard is used.
    static FOCUS: Cell<Option<Id>> = const { Cell::new(None) };
    /// Entry whose color is being picked, and the picker's position.
    static PICKING: Cell<Option<usize>> = const { Cell::new(None) };
    static HSV: Cell<(f32, f32, f32)> = const { Cell::new((0.0, 0.0, 0.0)) };
    static HEX: RefCell<String> = const { RefCell::new(String::new()) };
}

// ---------------------------------------------------------------- window

pub unsafe fn open() {
    let current = WINDOW.get();
    if !current.is_null() {
        SetForegroundWindow(current);
        return;
    }
    let instance = GetModuleHandleW(null());
    let wc = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: w!("BatteryTraySettings"),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc); // harmless when already registered
    // Owned by the hidden main window, so that no taskbar button appears.
    let owner = crate::MAIN.load(std::sync::atomic::Ordering::SeqCst);
    let window = CreateWindowExW(
        WS_EX_DLGMODALFRAME, w!("BatteryTraySettings"), w!("BatteryTray"), WS_CAPTION | WS_SYSMENU,
        0, 0, 100, 100, owner, null_mut(), instance, null(),
    );
    if window.is_null() {
        return;
    }
    WINDOW.set(window);
    FOCUS.set(None);
    HOVER.set(None);
    PICKING.set(None);
    apply_theme(window);
    place(window);
    ShowWindow(window, SW_SHOW);
    SetForegroundWindow(window);
}

/// Called when the devices change.
pub unsafe fn refresh() {
    let window = WINDOW.get();
    if !window.is_null() {
        place(window);
        InvalidateRect(window, null(), 0);
    }
}

fn rows_y() -> f32 {
    let n = DEVICES.with_borrow(|d| d.len()).clamp(1, MAX_DEVICES);
    TITLE + n as f32 * DEVICE + TITLE + 4.0
}

/// Sizes the window and anchors it above the notification area.
unsafe fn place(window: HWND) {
    let scale = scale(window);
    let height = rows_y() + ROW * ENTRIES as f32 + 12.0 + ROW + 12.0 + 32.0 + MARGIN;
    let mut r = RECT { left: 0, top: 0, right: (WIDTH * scale) as i32, bottom: (height * scale) as i32 };
    AdjustWindowRectExForDpi(&mut r, WS_CAPTION | WS_SYSMENU, 0, WS_EX_DLGMODALFRAME, GetDpiForWindow(window));
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let mut area = RECT::default();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut _ as _, 0);
    let gap = (12.0 * scale) as i32;
    let y = (area.bottom - h - gap).max(area.top);
    SetWindowPos(window, null_mut(), area.right - w - gap, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
}

unsafe fn scale(window: HWND) -> f32 {
    GetDpiForWindow(window).max(96) as f32 / 96.0
}

struct Theme {
    dark: bool,
    back: u32,
    card: u32,
    border: u32,
    text: u32,
    dim: u32,
    track: u32,
    accent: u32,
}

unsafe fn theme() -> Theme {
    let accent = swap(crate::reg_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
        .unwrap_or(0xd47800) & 0xffffff);
    if crate::reg_dword(crate::THEME_KEY, w!("AppsUseLightTheme")) == Some(0) {
        Theme {
            dark: true, back: 0x202020, card: 0x2b2b2b, border: 0x383838, text: 0xffffff, dim: 0xa8a8a8,
            track: 0x5a5a5a, accent: mix(accent, 0xffffff, 0.35),
        }
    } else {
        Theme {
            dark: false, back: 0xf3f3f3, card: 0xfdfdfd, border: 0xe3e3e3, text: 0x1a1a1a, dim: 0x646464,
            track: 0xb8b8b8, accent,
        }
    }
}

/// Matches the title bar to the window.
unsafe fn apply_theme(window: HWND) {
    let t = theme();
    let set = |attribute: i32, value: u32| {
        DwmSetWindowAttribute(window, attribute as u32, &value as *const _ as _, 4);
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, t.dark as u32);
    set(DWMWA_CAPTION_COLOR, swap(t.back));
}

// ---------------------------------------------------------------- drawing

unsafe fn paint(window: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(window, &mut ps);
    let mut r = RECT::default();
    GetClientRect(window, &mut r);
    if let Some(mut c) = Canvas::new(r.right, r.bottom, scale(window)) {
        let targets = draw(&mut c, &theme());
        c.present(dc);
        TARGETS.set(targets);
    }
    EndPaint(window, &ps);
}

unsafe fn draw(c: &mut Canvas, t: &Theme) -> Vec<(Id, Rect)> {
    let mut targets = Vec::new();
    let config = CONFIG.get();
    let hover = HOVER.get();
    c.round([-9.0, -9.0, WIDTH + 18.0, 2000.0], 0.0, t.back);

    // Devices
    c.text([MARGIN, 0.0, INNER, TITLE], "Devices", Font::Strong, t.text, DT_LEFT);
    let mut y = TITLE;
    let devices = DEVICES.with_borrow(|d| d.clone());
    if devices.is_empty() {
        c.card([MARGIN, y, INNER, DEVICE - 4.0], 8.0, t.card, t.border);
        c.text([MARGIN, y, INNER, DEVICE - 4.0], "No device detected", Font::Body, t.dim, DT_CENTER);
    }
    for d in devices.iter().take(MAX_DEVICES) {
        c.card([MARGIN, y, INNER, DEVICE - 4.0], 8.0, t.card, t.border);
        let glyph = String::from_utf16_lossy(&[d.kind.glyph()]);
        c.text([MARGIN + 4.0, y, 44.0, DEVICE - 4.0], &glyph, Font::Icon, t.text, DT_CENTER);
        let x = MARGIN + 50.0;
        let width = INNER - 66.0;
        c.text([x, y + 6.0, width - 120.0, 24.0], &crate::clean(&d.name), Font::Body, t.text, DT_LEFT);
        let state = if d.charging { format!("Charging  {}%", d.percent) } else { format!("{}%", d.percent) };
        c.text([x + width - 116.0, y + 6.0, 116.0, 24.0], &state, Font::Strong, t.text, DT_RIGHT);
        c.round([x, y + 37.0, width, 6.0], 3.0, t.border);
        let filled = width * d.percent as f32 / 100.0;
        if d.percent > 0 {
            c.round([x, y + 37.0, filled.max(6.0), 6.0], 3.0, config.color(d.percent, d.charging, t.text));
        }
        y += DEVICE;
    }

    // Colors
    let y = rows_y();
    c.text([MARGIN, y - TITLE - 2.0, 100.0, TITLE], "Colors", Font::Strong, t.text, DT_LEFT);
    c.text([MARGIN + 100.0, y - TITLE - 2.0, INNER - 100.0, TITLE], "The lowest matching level wins",
        Font::Caption, t.dim, DT_RIGHT);
    c.card([MARGIN, y, INNER, ROW * ENTRIES as f32], 8.0, t.card, t.border);
    for (i, e) in config.0.iter().enumerate() {
        let y = y + ROW * i as f32;
        if i > 0 {
            c.round([MARGIN + 1.0, y, INNER - 2.0, 1.0], 0.0, t.border);
        }
        toggle(c, t, &mut targets, Id::Toggle(i), e.on, y);
        let x = MARGIN + 66.0;
        let ink = if e.on { t.text } else { t.dim };
        match i {
            NORMAL => {
                c.text([x, y, 130.0, ROW], "Other levels", Font::Body, ink, DT_LEFT);
                if !e.on {
                    c.text([x + 100.0, y, 130.0, ROW], "Windows theme color", Font::Caption, t.dim, DT_LEFT);
                }
            }
            CHARGING => c.text([x, y, 200.0, ROW], "While charging", Font::Body, ink, DT_LEFT),
            _ => {
                c.text([x, y, 60.0, ROW], &format!("\u{2264} {}%", e.percent), Font::Body, ink, DT_LEFT);
                slider(c, t, &mut targets, i, e, y);
            }
        }
        let r = [MARGIN + INNER - 56.0, y + 10.0, 44.0, 24.0];
        let id = Id::Swatch(i);
        let edge = if hover == Some(id) || PICKING.get() == Some(i) { t.text } else { t.border };
        c.card(r, 6.0, if e.on { e.color } else { mix(e.color, t.card, 0.6) }, edge);
        targets.push((id, r));
    }

    // Startup and reset
    let y = y + ROW * ENTRIES as f32 + 12.0;
    c.card([MARGIN, y, INNER, ROW], 8.0, t.card, t.border);
    toggle(c, t, &mut targets, Id::Startup, crate::startup_enabled(), y);
    c.text([MARGIN + 66.0, y, 250.0, ROW], "Start with Windows", Font::Body, t.text, DT_LEFT);
    let r = [MARGIN, y + ROW + 12.0, 120.0, 32.0];
    let fill = if hover == Some(Id::Reset) { mix(t.card, t.text, 0.08) } else { t.card };
    c.card(r, 5.0, fill, t.border);
    c.text(r, "Reset colors", Font::Body, t.text, DT_CENTER);
    targets.push((Id::Reset, r));

    if let Some(i) = PICKING.get() {
        picker(c, t, &mut targets, i);
    }
    if let Some((_, r)) = targets.iter().find(|(id, _)| FOCUS.get() == Some(*id)) {
        outline(c, inset(*r, -3.0), t.text);
    }
    targets
}

/// A hollow rounded rectangle made of four bars.
fn outline(c: &mut Canvas, [x, y, w, h]: Rect, color: u32) {
    for r in [[x, y, w, 2.0], [x, y + h - 2.0, w, 2.0], [x, y, 2.0, h], [x + w - 2.0, y, 2.0, h]] {
        c.round(r, 1.0, color);
    }
}

fn toggle(c: &mut Canvas, t: &Theme, targets: &mut Vec<(Id, Rect)>, id: Id, on: bool, y: f32) {
    let r = [MARGIN + 12.0, y + 12.0, 40.0, 20.0];
    if on {
        c.round(r, 10.0, t.accent);
        c.round([r[0] + 23.0, r[1] + 3.0, 14.0, 14.0], 7.0, if t.dark { 0x000000 } else { 0xffffff });
    } else {
        c.card(r, 10.0, t.card, t.track);
        c.round([r[0] + 4.0, r[1] + 4.0, 12.0, 12.0], 6.0, t.track);
    }
    targets.push((id, r));
}

fn slider(c: &mut Canvas, t: &Theme, targets: &mut Vec<(Id, Rect)>, i: usize, e: &Entry, y: f32) {
    let r = [MARGIN + 134.0, y + 10.0, 160.0, 24.0];
    let at = slider_x(r, e.percent);
    let color = if e.on { t.accent } else { t.track };
    c.round([r[0], y + 20.0, r[2], 4.0], 2.0, t.track);
    c.round([r[0], y + 20.0, at - r[0], 4.0], 2.0, color);
    c.card([at - 9.0, y + 13.0, 18.0, 18.0], 9.0, t.card, t.track);
    let dot = if HOVER.get() == Some(Id::Slider(i)) { 6.0 } else { 5.0 };
    c.round([at - dot, y + 22.0 - dot, dot * 2.0, dot * 2.0], dot, color);
    targets.push((Id::Slider(i), r));
}

/// The handle stays inside the slider's rectangle.
fn slider_x(r: Rect, percent: u8) -> f32 {
    r[0] + 9.0 + (r[2] - 18.0) * percent as f32 / 100.0
}

fn picker(c: &mut Canvas, t: &Theme, targets: &mut Vec<(Id, Rect)>, i: usize) {
    let (w, h) = PANEL;
    let row = rows_y() + ROW * i as f32;
    // Below the row when there is room, above it otherwise.
    let y = if i < 4 { row + ROW - 4.0 } else { row + 4.0 - h };
    let x = MARGIN + INNER - w;
    let panel = [x, y, w, h];
    c.round(inset(panel, -2.0), 10.0, mix(t.back, 0, 0.35));
    c.card(panel, 8.0, t.back, t.track);
    targets.push((Id::Panel, panel));

    let (hue, sat, val) = HSV.get();
    let square = [x + 12.0, y + 12.0, 180.0, 120.0];
    c.shade(square, 4.0, |u, v| from_hsv(hue, u, 1.0 - v));
    let (px, py) = (square[0] + sat * square[2], square[1] + (1.0 - val) * square[3]);
    c.round([px - 7.0, py - 7.0, 14.0, 14.0], 7.0, 0x000000);
    c.round([px - 6.0, py - 6.0, 12.0, 12.0], 6.0, 0xffffff);
    c.round([px - 4.0, py - 4.0, 8.0, 8.0], 4.0, from_hsv(hue, sat, val));
    targets.push((Id::Square, square));

    let bar = [x + 204.0, y + 12.0, 16.0, 120.0];
    c.shade(bar, 8.0, |_, v| from_hsv(v, 1.0, 1.0));
    let py = bar[1] + hue * bar[3];
    c.round([bar[0] - 3.0, py - 4.0, 22.0, 8.0], 4.0, 0x000000);
    c.round([bar[0] - 2.0, py - 3.0, 20.0, 6.0], 3.0, 0xffffff);
    targets.push((Id::Hue, bar));

    for (j, color) in PRESETS.iter().enumerate() {
        let r = [x + 12.0 + 26.6 * j as f32, y + 144.0, 22.0, 22.0];
        if HOVER.get() == Some(Id::Preset(j)) {
            c.round(inset(r, -2.0), 13.0, t.text);
        }
        c.round(r, 11.0, *color);
        targets.push((Id::Preset(j), r));
    }

    let field = [x + 12.0, y + 176.0, 90.0, 28.0];
    c.card(field, 5.0, t.card, t.border);
    let typed = HEX.with_borrow(|s| s.clone());
    let hex = if typed.is_empty() { format!("#{:06X}", from_hsv(hue, sat, val)) } else { format!("#{typed}_") };
    c.text([field[0] + 8.0, field[1], 80.0, 28.0], &hex, Font::Body, t.text, DT_LEFT);
    c.text([field[0] + 98.0, field[1], 112.0, 28.0], "Type a hex code", Font::Caption, t.dim, DT_LEFT);
}

// ---------------------------------------------------------------- actions

fn hit(x: f32, y: f32) -> Option<(Id, Rect)> {
    TARGETS.with_borrow(|t| {
        t.iter().rev().find(|(_, r)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).copied()
    })
}

unsafe fn apply(config: Config) {
    if CONFIG.replace(config) != config {
        crate::redraw();
    }
}

unsafe fn set_color(color: u32) {
    if let Some(i) = PICKING.get() {
        let mut config = CONFIG.get();
        config.0[i] = Entry { on: true, color, ..config.0[i] };
        apply(config);
    }
}

unsafe fn set_hsv(hsv: (f32, f32, f32)) {
    HSV.set(hsv);
    HEX.set(String::new());
    set_color(from_hsv(hsv.0, hsv.1, hsv.2));
}

unsafe fn set_percent(i: usize, percent: f32) {
    let mut config = CONFIG.get();
    config.0[i].percent = percent.round().clamp(0.0, 100.0) as u8;
    config.0[i].on = true;
    apply(config);
}

/// A click, or Space / Enter on the focused item.
unsafe fn activate(id: Id) {
    match id {
        Id::Toggle(i) => {
            let mut config = CONFIG.get();
            config.0[i].on = !config.0[i].on;
            apply(config);
        }
        Id::Swatch(i) => {
            HSV.set(to_hsv(CONFIG.get().0[i].color));
            HEX.set(String::new());
            PICKING.set(Some(i));
        }
        Id::Preset(i) => set_hsv(to_hsv(PRESETS[i])),
        Id::Startup => crate::toggle_startup(),
        Id::Reset => apply(Config::DEFAULT),
        Id::Slider(_) | Id::Panel | Id::Square | Id::Hue => {}
    }
    CONFIG.get().save();
}

unsafe fn press(window: HWND, x: f32, y: f32) {
    FOCUS.set(None);
    let target = hit(x, y).map(|(id, _)| id);
    if !target.is_some_and(Id::in_picker) {
        // Clicking elsewhere closes the picker; clicking the same swatch only does that.
        if let Some(i) = PICKING.take() {
            if target == Some(Id::Swatch(i)) {
                return;
            }
        }
    }
    let Some(id) = target else { return };
    if matches!(id, Id::Slider(_) | Id::Square | Id::Hue) {
        DRAG.set(Some(id));
        SetCapture(window);
        drag(id, x, y);
    } else {
        activate(id);
    }
}

unsafe fn drag(id: Id, x: f32, y: f32) {
    let Some((_, r)) = TARGETS.with_borrow(|t| t.iter().find(|(i, _)| *i == id).copied()) else { return };
    let (u, v) = (((x - r[0]) / r[2]).clamp(0.0, 1.0), ((y - r[1]) / r[3]).clamp(0.0, 1.0));
    let (hue, sat, val) = HSV.get();
    match id {
        Id::Slider(i) => set_percent(i, (x - r[0] - 9.0) / (r[2] - 18.0) * 100.0),
        Id::Square => set_hsv((hue, u, 1.0 - v)),
        Id::Hue => set_hsv((v, sat, val)),
        _ => {}
    }
}

unsafe fn key(window: HWND, vk: VIRTUAL_KEY) {
    let arrows = match vk {
        VK_LEFT => Some((-1.0, 0.0)),
        VK_RIGHT => Some((1.0, 0.0)),
        VK_UP => Some((0.0, 1.0)),
        VK_DOWN => Some((0.0, -1.0)),
        _ => None,
    };
    if vk == VK_TAB {
        let picking = PICKING.get().is_some();
        let ids: Vec<Id> = TARGETS.with_borrow(|t| {
            t.iter().map(|t| t.0).filter(|id| *id != Id::Panel && id.in_picker() == picking).collect()
        });
        let n = ids.len();
        if n == 0 {
            return;
        }
        let back = GetKeyState(VK_SHIFT as i32) < 0;
        let next = match ids.iter().position(|id| FOCUS.get() == Some(*id)) {
            Some(p) if back => (p + n - 1) % n,
            Some(p) => (p + 1) % n,
            None if back => n - 1,
            None => 0,
        };
        FOCUS.set(Some(ids[next]));
    } else if vk == VK_ESCAPE {
        match PICKING.take() {
            Some(i) => FOCUS.set(FOCUS.get().map(|_| Id::Swatch(i))),
            None => {
                DestroyWindow(window);
            }
        }
    } else if let Some((dx, dy)) = arrows {
        let (hue, sat, val) = HSV.get();
        match FOCUS.get() {
            Some(Id::Slider(i)) => set_percent(i, CONFIG.get().0[i].percent as f32 + dx + dy),
            Some(Id::Square) => {
                set_hsv((hue, (sat + dx * 0.02).clamp(0.0, 1.0), (val + dy * 0.02).clamp(0.0, 1.0)))
            }
            Some(Id::Hue) => set_hsv(((hue - (dx + dy) * 0.01).clamp(0.0, 1.0), sat, val)),
            _ => {}
        }
        CONFIG.get().save();
    } else if vk == VK_SPACE || vk == VK_RETURN {
        match FOCUS.get() {
            Some(id) => activate(id),
            None if vk == VK_RETURN => PICKING.set(None),
            None => {}
        }
    }
}

/// Typing a hex code while the picker is open.
unsafe fn typed(ch: u32) {
    if PICKING.get().is_none() {
        return;
    }
    let done = HEX.with_borrow_mut(|s| {
        match char::from_u32(ch) {
            Some('\u{8}') => {
                s.pop();
            }
            Some(c) if c.is_ascii_hexdigit() => s.push(c.to_ascii_uppercase()),
            _ => {}
        }
        if s.len() == 6 { u32::from_str_radix(s, 16).ok() } else { None }
    });
    if let Some(color) = done {
        set_hsv(to_hsv(color));
        CONFIG.get().save();
    }
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let s = scale(window);
    let (x, y) = ((lp & 0xffff) as i16 as f32 / s, (lp >> 16 & 0xffff) as i16 as f32 / s);
    match msg {
        WM_PAINT => {
            paint(window);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_LBUTTONDOWN => press(window, x, y),
        WM_MOUSEMOVE => match DRAG.get() {
            Some(id) => drag(id, x, y),
            None => {
                let id = hit(x, y).map(|t| t.0);
                if HOVER.replace(id) == id {
                    return 0;
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
        },
        WM_MOUSELEAVE => HOVER.set(None),
        WM_LBUTTONUP => {
            if DRAG.take().is_some() {
                ReleaseCapture();
                CONFIG.get().save();
            }
        }
        WM_CAPTURECHANGED => DRAG.set(None),
        WM_KEYDOWN => key(window, wp as VIRTUAL_KEY),
        WM_CHAR => typed(wp as u32),
        WM_SETTINGCHANGE => apply_theme(window),
        WM_DPICHANGED => place(window),
        WM_NCDESTROY => {
            WINDOW.set(null_mut());
            DRAG.set(None);
            return DefWindowProcW(window, msg, wp, lp);
        }
        _ => return DefWindowProcW(window, msg, wp, lp),
    }
    if WINDOW.get() == window {
        InvalidateRect(window, null(), 0);
    }
    0
}
