# BatteryTray

(Was made for my GF but download it if u want)

Shows the battery level of your mouse, headset and other wireless devices in the
Windows 11 taskbar, just left of the notification area.

Click it for settings, right-click it for the menu.

## Colors

The settings window lets you choose:

- up to five "at or below N%" colors (the lowest matching percentage wins);
- the color used otherwise (the Windows theme by default);
- the color while charging (devices that report it).

Changes apply immediately and are stored in `HKCU\Software\BatteryTray`.

## Supported devices

| Type | Method | Wake-ups when idle |
| --- | --- | --- |
| Bluetooth classic and LE | Battery level known by Windows, through `DevCreateObjectQuery` | None: Windows notifies changes |
| Wireless Logitech (receiver or cable) | HID++ 2.0 | One read every 5 minutes |
| Razer Bluetooth headsets (Kraken Kitty V2 BT...) * | Razer's Bluetooth LE service | One read every 5 minutes |
| Razer wireless mice and keyboards * | Razer USB reports | One read every 5 minutes |
| SteelSeries Aerox, Prime and Rival 3 Wireless * | SteelSeries USB reports | One read every 5 minutes |
| Ajazz AK820 Pro keyboard (2.4 GHz receiver) * | Vendor USB reports | One read every 5 minutes |
| "2.4G Mouse" receivers 1EA7:0066 (Fantech Raigor...) * | Vendor USB reports | One read every 5 minutes |
| Lamzu, WLMouse, Endgame Gear, Ajazz AJ179P and similar * | Vendor USB reports | One read every 5 minutes |
| Other USB devices following the HID battery standard * | HID reports | One read every 5 minutes |

A Bluetooth device appears if Windows itself knows its battery level, or if it is one of
the Razer headsets above. Headsets using a proprietary USB receiver are not supported.

The entries marked * were written from public protocol information and have not been
tested on real hardware yet. Reports are welcome!

The code here was written from scratch. Protocols were learned from [Solaar](https://github.com/pwr-Solaar/Solaar),
[OpenRazer](https://github.com/openrazer/openrazer),
[openrazer-win](https://github.com/Ar4ikov/openrazer-win),
[rivalcfg](https://github.com/flozz/rivalcfg),
[traymouse](https://github.com/giannisBFMV/traymouse),
[whiskerd](https://github.com/Zamiul-rashid/whiskerd),
[ak820-rs](https://github.com/deddroid/ak820-rs),
[sonix-keyboard-studio](https://github.com/donglover69/sonix-keyboard-studio) and
[E-CN Wireless Device Battery Monitor](https://github.com/Elowyyn/E-CN-Wireless-Device-Battery-Monitor).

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
- `src/razer_ble.rs`: Razer Bluetooth headsets
- `src/logitech.rs`: Logitech HID++ batteries
- `src/vendors.rs`: other brands
- `src/hid.rs`: access to HID devices

## License

[MIT](LICENSE)
