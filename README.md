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

Switch performance modes and adjust brightness directly in the tray. Drag the slider or click the percentage to enter an exact value. For settings with a switch, click the switch to review a change or the label to see details. Select **Graphics mode** to see its presets. Choose **…** for details or press **Esc** to close the presets.

- **Quick controls** — Open **All tools → Quick controls** to choose what appears in the panel and tray menu. You can also star a setting in search results or on its device page.
- **Graphics** — If an app blocks a GPU switch, open **GPU processes** to see which apps use each GPU. Pin the panel to keep the list open while you close those apps. Press **F5** to check again, then retry the switch when ready.
- **Lighting** — On supported ROG Strix motherboards, Owls controls the onboard lights and RGB/ARGB headers together over USB HID. No Armoury Crate or separate lighting service is required.
- **Profiles** — Open **All tools → Profiles** to review which settings will change and which already match before applying a profile.
- **Automation** — Switch profiles on power, battery, or temperature events. Disable individual rules without deleting them.
- **Monitoring** — Open **All tools → Monitoring** for temperatures, fan speeds, and resource usage. Check battery health under **Battery**.

Start typing a setting, device name, or refresh rate in the quick panel to search. Press **Ctrl+K** to browse all tools with the arrow keys. Press **Enter** to open the selection or **Ctrl+D** to toggle a search result’s star. Searching and starring leave your hardware settings unchanged.

In **Quick controls**, press **Ctrl+↑** or **Ctrl+↓** to move the focused control. Use **Ctrl+Z** to undo a layout change and **Ctrl+Shift+Z** to redo it. Leaving the editor clears the layout history.

Press **Ctrl+Enter** to preview a profile, an imported TOML file, or an automation rule. Saving requires a separate confirmation.

**Alt+Left** goes back one page. **Alt+Home** returns to quick controls. In the tray, either shortcut closes the open presets. If the hardware service disconnects, search still finds settings, updates, and recent changes. Press **F5** to retry without clearing your search.

In the custom level editor, type an exact supported value or use the arrow keys to step between levels. Press **Esc** during a drag to restore the value you had before dragging. In an editor, this keeps your draft open. When **Undo** appears, press **Ctrl+Z** to restore the previous level.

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
