# Owls

[![Rust 1.101.0+](https://img.shields.io/badge/Rust-1.101.0%2B-B7410E?logo=rust&logoColor=white&labelColor=292929)](Cargo.toml#L5 "Minimum supported Rust version")

Owls is a **hardware control app for Windows and Linux** written in Rust. Switch GPU modes, set battery charge limits, adjust cooling, and share your hardware specs from the system tray.

[Download Owls](https://github.com/oksyd/owls/releases) · [Changelog](CHANGELOG.md) · [Report an issue](https://github.com/oksyd/owls/issues)

## Get started

Download the x86-64 build for your system.

- **Windows** — Extract the ZIP and run `owls.exe`. For controls that need elevated access, choose **Reopen Owls as administrator**. [Windows guide](.github/packaging/windows/README.md#run-the-portable-build)
- **Linux** — Install the desktop package and launch Owls from the applications menu. Choose **Start Owls service** to enable system controls. [Linux guide](.github/packaging/linux/README.md#service-setup-and-permissions)

Click the owl icon in the system tray. Open **All tools → Diagnostics** to see which controls your hardware, firmware, and drivers support.

## Adjust your hardware

- **Quick controls** — Reorder or hide controls for power, cooling, display brightness, and keyboard lighting.
- **Profiles** — Save settings together and review changes before applying them.
- **Automation** — Switch profiles when you plug in or unplug, when the battery runs low, or when the CPU gets hot.
- **Monitoring** — Check temperatures, fan speeds, and battery health.

After an adjustment, open **All tools → Last change** to compare the settings you requested with the values the device reported.

## Share hardware specs

Open **All tools → Share specs** to create a card with your CPU, GPU, motherboard, memory, storage, and operating system. Copy the specs as text, copy the image, or save a PNG.

Owls generates cards locally and omits serial numbers, device IDs, hostnames, and network addresses. **Hardware models remain visible.** Check the preview before sharing. You can hide the BIOS version in **Card options**.

## Command line

| Command | Purpose |
| --- | --- |
| `owls capabilities` | List controls and access requirements for each device. |
| `owls status --json` | Read a system snapshot from a script. |
| `owls doctor` | Diagnose unavailable controls. |
| `owls --help` | Browse all commands. |

## License

Owls is licensed under the [Apache License 2.0](LICENSE). Bundled assets include [Lucide icons](src/ui/assets/icons/LICENSE) and a [subset of Noto Sans CJK SC](src/ui/assets/fonts/LICENSE).
