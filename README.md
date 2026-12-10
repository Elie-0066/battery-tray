# BatteryTray

(Was made for my GF but download it if u want)

Shows the battery level of your mouse, headset and other wireless devices in the
Windows 11 taskbar, just left of the notification area.

Click it for settings, right-click it for the menu.

## Colors

The settings window lets you choose:

- up to five "at or below N%" colors (the lowest matching percentage wins);
- the color used otherwise (the Windows theme by default);
- the color while charging (Logitech devices only).

Changes apply immediately and are stored in `HKCU\Software\BatteryTray`.

## Supported devices

| Type | Method | Wake-ups when idle |
| --- | --- | --- |
| Bluetooth classic and LE | Battery level known by Windows, through `DevCreateObjectQuery` | None: Windows notifies changes |
| Wireless Logitech (receiver or cable) | HID++ 2.0 | One read every 5 minutes |

A Bluetooth device only appears if Windows itself knows its battery level.
Wireless headsets using a proprietary USB receiver are not supported.

## Install

Download `battery-tray.exe` from the releases, move it to a permanent folder and run it.
The "Start with Windows" option records that location. The exe is not code-signed, so
SmartScreen may warn on first launch.

## Build

Requires [Rust](https://rustup.rs) and the Visual Studio C++ build tools.

```powershell
cargo build --release
```

The result is `target\release\battery-tray.exe`. If linking fails with `LNK1104`, the
project path is too long: set `CARGO_TARGET_DIR` to a short folder.

## Source

- `src/main.rs`: taskbar widget, drawing, menu
- `src/settings.rs`: settings window
- `src/draw.rs`: antialiased drawing
- `src/config.rs`: color rules and storage
- `src/bluetooth.rs`: Bluetooth batteries
- `src/logitech.rs`: Logitech HID++ batteries

## License

[MIT](LICENSE)
