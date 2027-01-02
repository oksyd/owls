# Owls for Windows

Owls ships as a single executable for 64-bit Windows 10 and 11. The desktop build includes the tray panel, command line, and an optional Windows service.

## Run the portable build

Extract the release ZIP and run `owls.exe` to open the tray panel near the taskbar. Run `owls.exe ui` to open the panel even if you have enabled **Start minimized**. The portable executable connects to the local Owls service if one is installed.

Enable **Settings → Run as administrator at startup** to request administrator access each time the tray starts, including at login. This setting is off by default and takes effect after you quit and reopen Owls. Cancel the Windows prompt to run with standard access for that session. Portable updates can only be installed with standard access.

Owls saves tray preferences in `%APPDATA%\Owls\config.toml`. A portable update uses `%LOCALAPPDATA%\Owls\Cache\updates` for the download and rollback copy. If the cache is on a different volume, Owls tries the system temporary directory on the same volume as the executable. If neither location works, use GitHub Releases. Only the executable is replaced in its original folder.

## Laptop controls

For one session, select **Reopen Owls as administrator** in the tray on the active Windows desktop. Both portable and installed builds can use this path with or without the monitoring service. Approving the Windows prompt leaves hardware settings unchanged. Review each change in the panel or use `owls.exe capabilities` in an elevated terminal.

- ThinkPad charge limits require the Lenovo PM Device driver and one identifiable internal battery. Keep the elevated tray running to restore the previous thresholds after a full charge or four hours. If the tray exits, restoration waits until it runs again. BIOS settings require AC power, a supported unlocked firmware interface and a restart. TrackPoint and TouchPad BIOS settings control startup behavior.
- On ROG laptops, supported ASUS System Control Interface commands include charge limits of 60%, 80% and 100%, thermal presets and model-specific AC power limits. Keyboard brightness and static RGB depend on the keyboard controller. Selecting a thermal preset can replace custom fan settings.
- A control marked **No readback** requires an individual preview and confirmation. When the driver accepts a command without providing its resulting value, the CLI reports `unverified` with exit code 12. Check the hardware before retrying. Profiles and automation cannot apply these commands.

## Switch graphics modes on ROG laptops

Both the portable and installed builds can switch graphics modes from the active Windows desktop. You can leave the Windows service running.

1. Disconnect external displays and external GPUs. Close apps that use the discrete GPU.
2. Open **Graphics mode → Reopen Owls as administrator** in the tray and approve the Windows prompt. Granting access leaves the current mode unchanged.
3. Select an available mode, review the change, and confirm.

Owls probes the `ATKACPI` device directly. When the device is absent, Owls checks for the `AsusAtkWmi_WMNB` interface in Windows WMI. The firmware determines which modes appear. Armoury Crate and G-Helper are optional. If neither interface is available, check the ASUS System Control Interface driver for your model.

- **Eco** disables the discrete GPU to save power.
- **Standard** uses hybrid graphics. Select it before switching between Eco and Ultimate.
- **Ultimate** uses the discrete GPU to drive the laptop screen. Connect AC power before entering or leaving Ultimate, then restart Windows. Reopen Owls as administrator to verify which GPU drives the screen.
- **Optimized** uses Standard on AC power and Eco on battery. Keep the tray app running for automatic switching.

## Install the optional service

The Windows service monitors hardware in session 0. To change power plans, ThinkPad firmware settings, or backlight levels, run an authorized foreground daemon in the active desktop session.

From the extracted ZIP, open 64-bit PowerShell as administrator and run the following commands.

```powershell
.\install.ps1
Get-Service -Name 'Owls Service'
```

The installer copies `owls.exe` to `%ProgramFiles%\Owls` and gives standard users read and execute access. It refuses to overwrite an existing installation. The system `PATH` stays unchanged.

The installer registers `Owls Service` for automatic startup. Before starting the service, it verifies the quoted executable path, the `daemon --service` arguments, and the LocalSystem account. The configured restart delays for successive service failures are 10 seconds, 1 minute, and 1 hour.

Owls stores system settings in `%ProgramData%\Owls\config.toml`. Only SYSTEM and administrators can access the configuration directory. If the directory already exists, the installer checks its owner and permissions. A mismatch stops installation and leaves existing files and permissions intact.

Use a regular PowerShell session to check the service or open the installed app.

```powershell
& "$env:ProgramFiles\Owls\owls.exe" status
& "$env:ProgramFiles\Owls\owls.exe"
& "$env:ProgramFiles\Owls\owls.exe" ui
```

## Uninstall or upgrade

Exit Owls from the tray menu and close any command-line processes running the installed executable. From the extracted ZIP, run the uninstaller in an elevated 64-bit PowerShell session.

```powershell
.\uninstall.ps1
```

The script checks the registered executable path, waits up to 20 seconds for the service to stop, and removes the service registration, installed binary, and license files. It preserves system settings, user settings, and the portable files. To upgrade, run the installer from the new ZIP after uninstalling the previous version.

## Build and package from source

Run the build from the repository root. For a command-line and service build without the tray, add `--no-default-features`.

```powershell
cargo build --release --locked
```

To install a local build, run these commands in an elevated 64-bit PowerShell session from the repository root.

```powershell
.\.github\packaging\windows\install.ps1 -SourceDirectory .\target\release
Get-Service -Name 'Owls Service'
```

To remove that installation, run `.\.github\packaging\windows\uninstall.ps1` from the same directory.

For a portable ZIP, place `install.ps1`, `uninstall.ps1`, this guide, and the repository's `LICENSE` alongside `owls.exe`. For desktop builds, also copy `src/ui/assets/icons/LICENSE` as `icons.LICENSE` and `src/ui/assets/fonts/LICENSE` as `fonts.LICENSE`.
