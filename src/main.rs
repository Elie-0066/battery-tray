#![windows_subsystem = "windows"]
//! Shows the battery level of wireless devices in the taskbar.
//! Everything is event-driven: when idle, the process sleeps in GetMessage.

mod bluetooth;
mod config;
mod device;
mod draw;
mod hid;
mod logitech;
mod razer_ble;
mod settings;
mod vendors;

use config::Config;
use device::{wide, Device, Kind};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::SeqCst};
use std::sync::Mutex;
use windows_sys::core::w;
use windows_sys::Win32::Devices::DeviceQuery::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_RESULT: u32 = WM_APP + 1; // a scan is waiting in RESULT
const WM_CHANGED: u32 = WM_APP + 2; // some Bluetooth state changed
const WM_REPORT: u32 = WM_APP + 3; // a report is waiting in REPORT
const TIMER_DEBOUNCE: usize = 1;
const TIMER_POLL: usize = 2;
const TIMER_RETRY: usize = 3;
/// Only while a device that must be asked for its battery is present.
const POLL_MS: u32 = 5 * 60 * 1000;
/// A silent device is asked again sooner, a few times.
const RETRY_MS: u32 = 20 * 1000;
const MAX_RETRIES: u8 = 4;
/// Missed reads before a sleeping device is considered off.
const MAX_MISSES: u8 = 6;

const CMD_REFRESH: usize = 1;
const CMD_STARTUP: usize = 2;
const CMD_QUIT: usize = 3;
const CMD_SETTINGS: usize = 4;
const CMD_REPORT: usize = 5;

const RUN_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const THEME_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const APP_NAME: *const u16 = w!("BatteryTray");

static MAIN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static SCANNING: AtomicBool = AtomicBool::new(false);
/// Never passed through the message itself: any program can post us a message.
static RESULT: Mutex<Option<Scan>> = Mutex::new(None);

struct Scan {
    bluetooth: Vec<Device>,
    polled: Vec<Device>,
    silent: Vec<String>,
    /// False when a slower read is still under way.
    last: bool,
}

thread_local! {
    static WIDGET: Cell<HWND> = const { Cell::new(null_mut()) };
    static TRAY: Cell<HWND> = const { Cell::new(null_mut()) };
    static HOOK: Cell<HWINEVENTHOOK> = const { Cell::new(null_mut()) };
    static EXTENT: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    static HOVER: Cell<bool> = const { Cell::new(false) };
    static RETRIES: Cell<u8> = const { Cell::new(0) };
    static RESCAN: Cell<bool> = const { Cell::new(false) };
    static DEVICES: RefCell<Vec<Device>> = const { RefCell::new(Vec::new()) };
    static POLLED: RefCell<Vec<(Device, u8)>> = const { RefCell::new(Vec::new()) };
    static CONFIG: Cell<Config> = const { Cell::new(Config::DEFAULT) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

fn main() {
    unsafe {
        CreateMutexW(null(), 0, w!("Local\\BatteryTray"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let instance = GetModuleHandleW(null());
        let classes: [(_, WindowProc); 2] =
            [(w!("BatteryTrayMain"), main_proc), (w!("BatteryTrayWidget"), widget_proc)];
        for (name, proc) in classes {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: name,
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
        }
        CONFIG.set(Config::load());
        allow_dark_menus();
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        // Hidden, but not message-only: those do not receive system broadcasts.
        let main = CreateWindowExW(
            WS_EX_TOOLWINDOW, w!("BatteryTrayMain"), APP_NAME, WS_POPUP,
            0, 0, 0, 0, null_mut(), null_mut(), instance, null(),
        );
        if main.is_null() {
            return;
        }
        MAIN.store(main, SeqCst);
        attach();
        bluetooth::watch(Some(on_bluetooth));
        start_scan();

        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn on_bluetooth(_: HDEVQUERY, _: *const c_void, _: *const DEV_QUERY_RESULT_ACTION_DATA) {
    PostMessageW(MAIN.load(SeqCst), WM_CHANGED, 0, 0);
}

// ---------------------------------------------------------------- reading

/// Reads batteries on a short-lived thread: a slow read must never block this one,
/// whose input queue is attached to the taskbar's.
fn start_scan() {
    if SCANNING.swap(true, SeqCst) {
        RESCAN.set(true);
        return;
    }
    std::thread::spawn(|| {
        let (bluetooth, unknown) = bluetooth::scan();
        let (mut polled, mut silent) = logitech::scan();
        let others = vendors::scan();
        polled.extend(others.0);
        silent.extend(others.1);

        let headsets: Vec<_> = unknown.into_iter().filter(razer_ble::is_candidate).collect();
        if !headsets.is_empty() {
            // Reading these takes seconds: show the rest first.
            let waiting = headsets.iter().map(|h| h.id.clone());
            let silent = silent.iter().cloned().chain(waiting).collect();
            publish(Scan { bluetooth: bluetooth.clone(), polled: polled.clone(), silent, last: false });
        }
        for h in &headsets {
            match razer_ble::read(h) {
                Some(d) => polled.push(d),
                None => silent.push(h.id.clone()),
            }
        }
        publish(Scan { bluetooth, polled, silent, last: true });
    });
}

static REPORT: Mutex<Option<String>> = Mutex::new(None);

/// Describes the connected devices, to find out why one is missing.
fn start_report() {
    std::thread::spawn(|| {
        let mut out = format!("BatteryTray {}\n\n[Bluetooth]\n", env!("CARGO_PKG_VERSION"));
        out += &bluetooth::report();
        let (known, unknown) = bluetooth::scan();
        out += &format!("battery known: {}, unknown: {}\n\n[Razer headset]\n", known.len(), unknown.len());
        for h in unknown.iter().filter(|h| razer_ble::is_candidate(h)) {
            out += &razer_ble::report(h);
        }
        out += "\n[USB]\n";
        out += &vendors::report();
        *REPORT.lock().unwrap() = Some(out);
        unsafe { PostMessageW(MAIN.load(SeqCst), WM_REPORT, 0, 0) };
    });
}

unsafe fn copy(text: &str) -> bool {
    let chars = wide(&text.replace('\n', "\r\n"));
    if OpenClipboard(MAIN.load(SeqCst)) == 0 {
        return false;
    }
    let mut ok = false;
    let memory = GlobalAlloc(GMEM_MOVEABLE, chars.len() * 2);
    let p = if memory.is_null() { null_mut() } else { GlobalLock(memory) as *mut u16 };
    if !p.is_null() {
        std::ptr::copy_nonoverlapping(chars.as_ptr(), p, chars.len());
        GlobalUnlock(memory);
        EmptyClipboard();
        // On success the clipboard owns the memory.
        ok = !SetClipboardData(CF_UNICODETEXT as u32, memory).is_null();
    }
    if !ok && !memory.is_null() {
        GlobalFree(memory);
    }
    CloseClipboard();
    ok
}

fn publish(scan: Scan) {
    let last = scan.last;
    *RESULT.lock().unwrap() = Some(scan);
    if unsafe { PostMessageW(MAIN.load(SeqCst), WM_RESULT, 0, 0) } == 0 && last {
        SCANNING.store(false, SeqCst);
    }
}

unsafe fn on_result(scan: Scan) {
    if scan.last {
        SCANNING.store(false, SeqCst);
    }
    let main = MAIN.load(SeqCst);
    let devices = POLLED.with_borrow_mut(|known| {
        // A sleeping mouse does not answer: keep its last value for a while.
        known.retain_mut(|(d, misses)| {
            *misses += scan.last as u8;
            scan.silent.contains(&d.id) && *misses < MAX_MISSES
        });
        known.extend(scan.polled.into_iter().map(|d| (d, 0)));
        let mut all = scan.bluetooth;
        all.extend(known.iter().map(|(d, _)| d.clone()));
        all.sort_by(|a, b| (a.kind as u8, &a.id).cmp(&(b.kind as u8, &b.id)));
        if known.is_empty() && scan.silent.is_empty() {
            KillTimer(main, TIMER_POLL);
        } else {
            let retries = if scan.silent.is_empty() { 0 } else { RETRIES.get() + scan.last as u8 };
            RETRIES.set(retries.min(MAX_RETRIES + 1));
            let soon = (1..=MAX_RETRIES).contains(&retries);
            let ms = if soon { RETRY_MS } else { POLL_MS };
            SetCoalescableTimer(main, TIMER_POLL, ms, None, ms / 10);
        }
        all
    });
    if DEVICES.with_borrow(|d| *d != devices) {
        DEVICES.set(devices);
        redraw();
        settings::refresh();
    }
    if scan.last && RESCAN.take() {
        start_scan();
    }
}

// ---------------------------------------------------------------- taskbar

/// Creates the widget as a child of the taskbar, so it follows it (full screen,
/// auto-hide...) without us having to watch anything.
unsafe fn attach() {
    let main = MAIN.load(SeqCst);
    let hook = HOOK.replace(null_mut());
    if !hook.is_null() {
        UnhookWinEvent(hook);
    }
    let old = WIDGET.replace(null_mut());
    if !old.is_null() && IsWindow(old) != 0 {
        DestroyWindow(old);
    }
    HOVER.set(false);
    let bar = FindWindowW(w!("Shell_TrayWnd"), null());
    let tray = if bar.is_null() { null_mut() } else { FindWindowExW(bar, null_mut(), w!("TrayNotifyWnd"), null()) };
    let widget = if tray.is_null() {
        null_mut()
    } else {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE, w!("BatteryTrayWidget"), APP_NAME, WS_CHILD,
            0, 0, 1, 1, bar, null_mut(), GetModuleHandleW(null()), null(),
        )
    };
    if widget.is_null() {
        SetTimer(main, TIMER_RETRY, 2000, None); // Explorer is not ready yet
        return;
    }
    KillTimer(main, TIMER_RETRY);
    WIDGET.set(widget);
    TRAY.set(tray);
    let mut pid = 0;
    let tid = GetWindowThreadProcessId(tray, &mut pid);
    HOOK.set(SetWinEventHook(
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, null_mut(),
        Some(on_moved), pid, tid, WINEVENT_OUTOFCONTEXT,
    ));
    redraw();
}

unsafe extern "system" fn on_moved(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    if hwnd == TRAY.get() {
        place();
    }
}

/// Places the widget just left of the notification area.
unsafe fn place() {
    let (widget, tray) = (WIDGET.get(), TRAY.get());
    if widget.is_null() {
        return;
    }
    let (mut b, mut t) = (RECT::default(), RECT::default());
    if GetWindowRect(GetParent(widget), &mut b) == 0 || GetWindowRect(tray, &mut t) == 0 {
        return;
    }
    let (w, h) = EXTENT.get();
    SetWindowPos(
        widget, HWND_TOP, t.left - b.left - w, (b.bottom - b.top - h) / 2, w, h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

unsafe fn reg_dword(key: *const u16, value: *const u16) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    let err = RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_DWORD, null_mut(), &mut v as *mut _ as _, &mut n);
    (err == 0).then_some(v)
}

unsafe fn font(px: i32, face: *const u16) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0,
        ANTIALIASED_QUALITY as u32, 0, face,
    )
}

struct Item {
    glyph: [u16; 1],
    text: Vec<u16>,
    color: u32, // 0xRRGGBB
}

/// Draws the widget. Only called when a value, a color, the theme or the scale changes.
unsafe fn redraw() {
    let widget = WIDGET.get();
    if widget.is_null() {
        return;
    }
    let dpi = GetDpiForWindow(GetParent(widget)).max(96) as i32;
    let px = |v: i32| v * dpi / 96;
    let light = reg_dword(THEME_KEY, w!("SystemUsesLightTheme")) == Some(1);
    let theme = if light { 0x1a1a1a } else { 0xffffff };
    let config = CONFIG.get();
    let item = |kind: Kind, text: &str, color| Item { glyph: [kind.glyph()], text: text.encode_utf16().collect(), color };
    let mut items: Vec<Item> = DEVICES.with_borrow(|d| {
        d.iter()
            .map(|d| {
                let color = config.color(d.percent, d.charging, theme);
                item(d.kind, &format!("{}%", d.percent), color)
            })
            .collect()
    });
    if items.is_empty() {
        // Nothing to show: a discreet icon keeps the menu reachable.
        items.push(item(Kind::Other, "–", 0x8a8a8a));
    }

    let dc = CreateCompatibleDC(null_mut());
    let icons = font(px(16), w!("Segoe Fluent Icons"));
    let text = font(px(13), w!("Segoe UI"));
    let old_font = SelectObject(dc, icons);
    let measure = |f: HFONT, s: &[u16]| {
        SelectObject(dc, f);
        let mut z = SIZE::default();
        GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32, &mut z);
        (z.cx, z.cy)
    };
    let (pad, gap) = (px(6), px(5));
    let sizes: Vec<_> = items.iter().map(|i| (measure(icons, &i.glyph), measure(text, &i.text))).collect();
    let width: i32 = sizes.iter().map(|(g, t)| pad + g.0 + gap + t.0 + pad).sum();
    let height = px(32);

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
    let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if !bmp.is_null() {
        let old_bmp = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0xffffff);
        let mut x = 0;
        let mut spans = Vec::new();
        for (i, (g, t)) in items.iter().zip(&sizes) {
            let start = x;
            x += pad;
            SelectObject(dc, icons);
            TextOutW(dc, x, (height - g.1) / 2, i.glyph.as_ptr(), 1);
            x += g.0 + gap;
            SelectObject(dc, text);
            TextOutW(dc, x, (height - t.1) / 2, i.text.as_ptr(), i.text.len() as i32);
            x += t.0 + pad;
            spans.push((start as usize, x as usize, i.color));
        }
        GdiFlush();
        // White text on black acts as a mask: coverage becomes premultiplied alpha.
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (width * height) as usize);
        // Rounded highlight under the pointer, like the other taskbar items.
        let area = [0.0, 0.0, width as f32, height as f32];
        let highlight = match (HOVER.get(), light) {
            (false, _) => 0.0,
            (true, false) => 24.0,
            (true, true) => 140.0,
        };
        for (y, row) in pixels.chunks_exact_mut(width as usize).enumerate() {
            for &(a, b, color) in &spans {
                for (x, p) in row.iter_mut().enumerate().take(b).skip(a) {
                    let cov = *p & 0xff;
                    let inside = draw::coverage(x as f32 + 0.5, y as f32 + 0.5, area, px(4) as f32);
                    let back = (highlight * inside) as u32 * (255 - cov) / 255;
                    let mul = |shift: u32| ((color >> shift & 0xff) * cov / 255 + back) << shift;
                    // Alpha of at least 1, so the whole surface stays clickable.
                    *p = (cov + back).max(1) << 24 | mul(16) | mul(8) | mul(0);
                }
            }
        }
        EXTENT.set((width, height));
        place();
        let size = SIZE { cx: width, cy: height };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(widget, null_mut(), null(), &size, dc, &src, 0, &blend, ULW_ALPHA);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
    }
    SelectObject(dc, old_font);
    DeleteObject(icons);
    DeleteObject(text);
    DeleteDC(dc);
}

// ---------------------------------------------------------------- menu

unsafe fn startup_enabled() -> bool {
    RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, APP_NAME, RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0
}

unsafe fn toggle_startup() {
    if startup_enabled() {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, APP_NAME);
    } else if let Ok(exe) = std::env::current_exe() {
        let v = wide(&format!("\"{}\"", exe.display()));
        RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, APP_NAME, REG_SZ, v.as_ptr() as _, v.len() as u32 * 2);
    }
}

/// Device names come from the devices: drop control characters and bound the length.
fn clean(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// Lets menus follow the dark theme. Undocumented, but used by most modern Windows apps.
unsafe fn allow_dark_menus() {
    let dll = LoadLibraryExW(w!("uxtheme.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
    if dll.is_null() {
        return;
    }
    if let Some(f) = GetProcAddress(dll, 135 as _) {
        let set_preferred_app_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set_preferred_app_mode(1); // allow dark
    }
}

unsafe fn show_menu() {
    let main = MAIN.load(SeqCst);
    let menu = CreatePopupMenu();
    for d in DEVICES.with_borrow(|d| d.clone()) {
        let charging = if d.charging { " (charging)" } else { "" };
        let line = wide(&format!("{}: {}%{charging}", clean(&d.name).replace('&', "&&"), d.percent));
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, line.as_ptr());
    }
    if GetMenuItemCount(menu) == 0 {
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("No device detected"));
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, CMD_REFRESH, w!("Refresh"));
    AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("Settings..."));
    AppendMenuW(menu, MF_STRING, CMD_REPORT, w!("Copy diagnostic report"));
    let check = if startup_enabled() { MF_CHECKED } else { 0 };
    AppendMenuW(menu, MF_STRING | check, CMD_STARTUP, w!("Start with Windows"));
    AppendMenuW(menu, MF_STRING, CMD_QUIT, w!("Quit"));
    let mut p = POINT::default();
    GetCursorPos(&mut p);
    SetForegroundWindow(main); // otherwise the menu ignores outside clicks
    let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RIGHTALIGN;
    let cmd = TrackPopupMenu(menu, flags, p.x, p.y, 0, main, null());
    DestroyMenu(menu);
    match cmd as usize {
        CMD_REFRESH => {
            razer_ble::retry();
            start_scan();
        }
        CMD_REPORT => start_report(),
        CMD_SETTINGS => settings::open(),
        CMD_STARTUP => toggle_startup(),
        CMD_QUIT => {
            DestroyWindow(WIDGET.replace(null_mut()));
            PostQuitMessage(0);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- messages

unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_RBUTTONUP => show_menu(),
        WM_LBUTTONUP => settings::open(),
        WM_MOUSEMOVE => {
            if !HOVER.replace(true) {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                redraw();
            }
        }
        WM_MOUSELEAVE => {
            HOVER.set(false);
            redraw();
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_RESULT => {
            let scan = RESULT.lock().unwrap().take();
            if let Some(scan) = scan {
                on_result(scan);
            }
        }
        WM_REPORT => {
            let report = REPORT.lock().unwrap().take();
            if let Some(report) = report {
                let text = if copy(&report) {
                    w!("The report is in the clipboard: paste it where you need it.\n\nIt lists your devices, without addresses or serial numbers.")
                } else {
                    w!("The report could not be copied. Please try again.")
                };
                MessageBoxW(hwnd, text, APP_NAME, MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
            }
        }
        // Bursts of events are merged into a single read.
        WM_CHANGED => {
            SetTimer(hwnd, TIMER_DEBOUNCE, 400, None);
        }
        WM_DEVICECHANGE => {
            SetTimer(hwnd, TIMER_DEBOUNCE, 1500, None);
        }
        WM_POWERBROADCAST if wp == PBT_APMRESUMEAUTOMATIC as usize => {
            SetTimer(hwnd, TIMER_DEBOUNCE, 3000, None);
        }
        WM_TIMER => match wp {
            TIMER_DEBOUNCE => {
                KillTimer(hwnd, TIMER_DEBOUNCE);
                start_scan();
            }
            TIMER_POLL => start_scan(),
            TIMER_RETRY => attach(),
            _ => {}
        },
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => redraw(),
        _ if msg != 0 && msg == TASKBAR_CREATED.get() => attach(), // Explorer restarted
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    1
}
