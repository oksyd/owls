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

- **Quick controls** — Open **Settings → Quick controls** to reorder the tray panel or hide individual controls. Select a control’s label to open settings for that device. Hidden controls stay available in **All tools**. After a change, open **All tools → Last change** to compare requested settings with the values the controller reported. Owls keeps only the latest manual result in memory.
- **Power profiles** — Choose which current settings to save, edit a profile, or copy its TOML. Saving a profile leaves the hardware unchanged. Apply it separately after reviewing the changes. On Linux, a ThinkPad with independently addressable batteries can store different charging thresholds for each slot.
- **Automation** — Create rules in the tray for AC power, battery level, or CPU temperature. You can disable a rule without deleting it. Disabling the last enabled rule turns off automation. To start it again, enable a rule and then enable automation. If you manually change a setting managed by a rule, the preview warns you that automation will pause for 15 minutes. You can resume it early. Unrelated changes leave the rules running.
- **Display and lighting** — Fine-tune brightness in the review panel on supported displays and keyboards. For RGB lighting, use the color sliders or enter a hex value. Review the result before applying it.
- **Hardware monitoring** — Track CPU and GPU temperatures, fan speeds, and battery health. Run `owls status --json` for a snapshot you can use in scripts.

## Getting started

Download the x86-64 build for your system, launch Owls, and click the owl icon in the system tray. Launching Owls again in the same desktop session and at the same privilege level opens the existing panel.

Owls follows your system language by default. You can switch between English and Simplified Chinese under **Settings → Language**. For the command line, set `OWLS_LANG` to `en` or `zh`. Commands, flags, and `--json` output stay the same in both languages.

On Windows, choose **Reopen Owls as administrator** in the tray on a supported ThinkPad or ROG laptop. Select a control and review the change before applying it. The elevated tray manages temporary full charge and Optimized graphics. Owls warns you before quitting and asks you to end these tasks before installing an in-app update. On Linux, install the package and choose **Start Owls service** to use hardware controls. Starting the service from the tray does not enable it at boot.

Use **Settings → App updates** to check GitHub Releases or configure an HTTP proxy for updates. Daily checks are optional. Proxy edits, including clearing the address, take effect when you select **Save**. Choose **Revert** to keep the saved proxy. You can cancel a download and retry it without checking for a release again.

Open **All tools → Diagnostics** or run `owls doctor` to see which controls are available and how to resolve common issues. Use `owls capabilities` for individual devices. On some ROG models the firmware accepts commands without reporting the result. Owls labels those controls **No readback**. XG Mobile detection does not include connecting or disconnecting the external GPU.

To share a diagnostic report, run `owls doctor --export report.zip`. The archive includes hardware models, OS information and control availability. It omits control values, custom profile names and raw event logs. Keep the more detailed `owls doctor --json` output local.

For system-level controls and automation, see the service setup guide for [Windows](.github/packaging/windows/README.md) or [Linux](.github/packaging/linux/README.md). If the service disconnects while you edit a profile or rule, the tray keeps the draft in memory on the same PC. Reconnect and preview it again before saving. The service reloads configuration changes automatically. Invalid settings suspend automation until corrected. After editing active rules or their target profiles outside Owls, review the changes in the tray and resume automation.

Run `owls --help` for the command list or `owls gpu --help` for graphics options. Hardware commands with `--json` include an `outcome` field. Only `verified` confirms the requested state. For `pending_reboot`, restart and check again. For `accepted_without_readback` or `uncertain`, check the device before retrying. Existing exit codes are unchanged.

## Share PC specs and DDR5 memory details

Open **All tools → Share specs** to copy your system or memory specs as text or save a 1200 × 1200 PNG. Memory cards show the firmware-reported speed in MT/s. On Linux, Owls can also show XMP or EXPO timings when DDR5 SPD data is available. Manual entries such as SK hynix A-die appear as user notes.

Owls generates cards locally and excludes serial numbers, hostnames, and network addresses. Switching windows keeps your notes until you leave the sharing page. From card options, use **Back** to review the card with your notes. Saved images go to **Pictures → Owls**. Use **Open folder** or **Copy path** to find the most recent PNG.

## License

Owls is licensed under the [Apache License 2.0](LICENSE). The bundled Lucide icons retain their [original license notices](src/ui/assets/icons/LICENSE). The bundled subset of Noto Sans CJK SC is licensed under the [SIL Open Font License 1.1](src/ui/assets/fonts/LICENSE).
