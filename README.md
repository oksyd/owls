# Owls — Hardware control and monitoring for Windows and Linux

[![Rust 1.100.1+](https://img.shields.io/badge/Rust-1.100.1%2B-B7410E?logo=rust&logoColor=white&labelColor=292929)](Cargo.toml#L5 "Minimum supported Rust version")

Owls brings GPU switching, battery charge limits, and fan control to the system tray. Built with **Rust** and Slint, it supports selected ASUS ROG laptops, Lenovo ThinkPads, and ROG STRIX motherboards.

[Download Owls](https://github.com/oksyd/owls/releases) · [Changelog](CHANGELOG.md) · [Report an issue](https://github.com/oksyd/owls/issues)

## Supported hardware

| Device | Windows | Linux |
| --- | --- | --- |
| ASUS ROG laptops, including Flow X13 and Zephyrus M16 | GPU modes, charge limits, thermal presets, power limits, keyboard lighting and display controls | GPU modes, charge limits, temporary full charge, power limits, stored fan curves, keyboard lighting and display controls |
| Lenovo ThinkPad laptops | Single-battery charge thresholds and temporary full charge, keyboard backlight, BIOS graphics and input settings | Charge thresholds, charging pause, temporary full charge, keyboard lighting, PrivacyGuard, TrackPoint, BIOS graphics and input settings |
| ASUS ROG STRIX motherboards | Sensor readings via LibreHardwareMonitor and RGB via OpenRGB | Sensors, OpenRGB lighting and selected NCT6798 fan and pump controls |

Available controls depend on the model, firmware, and drivers. On Windows, STRIX sensor readings come from LibreHardwareMonitor. Owls can also read system sensors on other PCs.

## System tray and command line

- **Power profiles** — Switch performance modes or apply a saved profile when you plug in or switch to battery power.
- **Display settings** — Adjust screen brightness and refresh rate.
- **Hardware monitoring** — Track CPU and GPU temperatures, fan speeds, and battery health. Run `owls status --json` for a snapshot you can use in scripts.

## Getting started

Download the x86-64 build for your system, launch Owls, and click the owl icon in the system tray.

Owls follows your system language by default. You can switch between English and Simplified Chinese under **Settings → Language**. For the command line, set `OWLS_LANG` to `en` or `zh`. Commands, flags, and `--json` output stay the same in both languages.

On Windows, choose **Reopen Owls as administrator** in the tray on a supported ThinkPad or ROG laptop. Select a control and review the change before applying it. Keep the elevated tray running for temporary full charge or Optimized graphics. On Linux, enable the packaged service for hardware controls.

Use `owls capabilities` to see what your machine exposes. On some ROG models the firmware accepts commands without reporting the result. Owls labels those controls **No readback**. XG Mobile detection does not include connecting or disconnecting the external GPU.

For system-level controls and automation, see the service setup guide for [Windows](.github/packaging/windows/README.md) or [Linux](.github/packaging/linux/README.md).

## Share PC specs and DDR5 memory details

Open **All tools → Share specs** to copy your system or memory specs as text or save a 1200 × 1200 PNG. Memory cards show the firmware-reported speed in MT/s. On Linux, Owls can also show XMP or EXPO timings when DDR5 SPD data is available. Manual entries such as SK hynix A-die appear as user notes.

Owls generates cards locally and excludes serial numbers, hostnames, and network addresses.

## License

Owls is licensed under the [Apache License 2.0](LICENSE). The bundled Lucide icons retain their [original license notices](src/ui/assets/icons/LICENSE). The bundled subset of Noto Sans CJK SC is licensed under the [SIL Open Font License 1.1](src/ui/assets/fonts/LICENSE).
