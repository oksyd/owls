# Owls — Hardware control and monitoring for Windows and Linux

[![Rust 1.100.1+](https://img.shields.io/badge/Rust-1.100.1%2B-B7410E?logo=rust&logoColor=white&labelColor=292929)](Cargo.toml#L5 "Minimum supported Rust version")

Owls brings GPU switching, battery charge limits, and fan control to the system tray. Built with **Rust** and Slint, it supports selected ASUS ROG laptops, Lenovo ThinkPads, and ROG STRIX motherboards.

[Download Owls](https://github.com/oksyd/owls/releases) · [Changelog](CHANGELOG.md) · [Report an issue](https://github.com/oksyd/owls/issues)

## Supported hardware

| Device | Windows and Linux | Additional Linux controls |
| --- | --- | --- |
| ASUS ROG laptops, including Zephyrus | Eco, Hybrid, and Discrete GPU modes, keyboard backlight, panel overdrive, Mini LED | Battery charge limits and a one-time charge to 100% |
| Lenovo ThinkPad laptops | Hybrid and discrete graphics, selected BIOS settings | Battery charge thresholds, PrivacyGuard, TrackPoint scrolling on KDE Wayland |
| ASUS ROG STRIX motherboards | Temperature and fan monitoring, RGB lighting via OpenRGB | Fan and AIO pump control on select NCT6798 boards |

Available controls depend on the model, firmware, and drivers. On Windows, STRIX sensor readings come from LibreHardwareMonitor. Owls can also read system sensors on other PCs.

## System tray and command line

- **Power profiles** — Switch performance modes or apply a saved profile when you plug in or switch to battery power.
- **Display settings** — Adjust screen brightness and refresh rate.
- **Hardware monitoring** — Track CPU and GPU temperatures, fan speeds, and battery health. Run `owls status --json` for a snapshot you can use in scripts.

## Getting started

Download the x86-64 build for your system, launch Owls, and click the owl icon in the system tray.

Owls follows your system language by default. Choose **English** or **简体中文** under **Settings → Language**. For the command line, set `OWLS_LANG` to `en` or `zh`. Commands, flags, and `--json` output stay the same in both languages.

On a supported ROG laptop running Windows, open **Graphics mode → Reopen Owls as administrator** in the tray. Choose an available mode, review the change, and confirm. This works with the portable build too. Keep Owls running for Optimized mode. Switching to or from Ultimate requires AC power and a restart.

For system-level controls and automation, see the service setup guide for [Windows](.github/packaging/windows/README.md) or [Linux](.github/packaging/linux/README.md).

## Share PC specs and DDR5 memory details

Open **All tools → Share specs** to copy your system or memory specs as text or save a 1200 × 1200 PNG. Memory cards show the firmware-reported speed in MT/s. On Linux, Owls can also show XMP or EXPO timings when DDR5 SPD data is available. Manual entries such as SK hynix A-die appear as user notes.

Owls generates cards locally and excludes serial numbers, hostnames, and network addresses.

## License

Owls is licensed under the [Apache License 2.0](LICENSE). The bundled Lucide icons retain their [original license notices](src/ui/assets/icons/LICENSE).
