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

- **Quick controls** — Click the star beside a setting to add it to the tray panel or remove it. Use **Edit quick controls** to change the order.
- **Graphics** — If an app blocks a GPU switch, open **GPU processes** to see which apps use each GPU. Pin the panel to keep the list open while you close those apps. Press **F5** to check again, then retry the switch when ready.
- **Profiles** — Review which settings will change and which already match before applying a profile.
- **Automation** — Switch profiles on power, battery, or temperature events. Disable individual rules without deleting them.
- **Monitoring** — Check temperatures, fan speeds, and battery health.

Press **Ctrl+K** to browse tools with the arrow keys, or type a setting, device name, or refresh rate to search. Press **Enter** to open the selection or **Ctrl+D** to toggle a search result’s star. Searching and starring leave your hardware settings unchanged.

In **Edit quick controls**, press **Ctrl+↑** or **Ctrl+↓** to move the focused control. Use **Ctrl+Z** to undo a layout change and **Ctrl+Shift+Z** to redo it. Leaving the editor clears the layout history.

Press **Ctrl+Enter** to preview a profile, an imported TOML file, or an automation rule. Saving requires a separate confirmation.

**Alt+Left** goes back one page. **Alt+Home** returns to quick controls. If the hardware service disconnects, search still finds settings, updates, and recent changes. Press **F5** to retry without clearing your search.

In the custom level editor, type an exact supported value or use the arrow keys to step between levels. Press **Esc** while dragging the brightness slider to cancel. When **Undo** appears, press **Ctrl+Z** to restore the previous level.

Open **All tools → Last change** to compare the previous value, your request, and the device reading. Use **Recent changes** and the arrow keys to browse the last ten manual adjustments. Select a setting marked with a chevron to reopen its controls. Opening a setting leaves the hardware unchanged. History stays in memory until you quit or switch devices.

## Share hardware specs

Open **All tools → Share specs** to create a card with your CPU, GPU, motherboard, memory, storage, and operating system. Press **Ctrl+C** to copy the current preview as an image or text, or **Ctrl+S** to save a PNG. **F5** rescans the hardware and keeps your card options.

Owls generates cards locally and omits serial numbers, device IDs, hostnames, and network addresses. Select the shield (**Essentials only**) to share just CPU, GPU, and memory specs, or memory specs alone on the **Memory** card. Both options hide manual notes. For finer control, **Card options** lets you hide the motherboard model and BIOS version independently. Check the preview before sharing.

## Command line

| Command | Purpose |
| --- | --- |
| `owls capabilities` | List controls and access requirements for each device. |
| `owls status --json` | Read a system snapshot from a script. |
| `owls doctor` | Diagnose unavailable controls. |
| `owls --help` | Browse all commands. |

## License

Owls is licensed under the [Apache License 2.0](LICENSE). Bundled assets include [Lucide icons](src/ui/assets/icons/LICENSE) and a [subset of Noto Sans CJK SC](src/ui/assets/fonts/LICENSE).
