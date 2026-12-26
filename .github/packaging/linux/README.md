# Linux packaging

Owls ships a single executable, `/usr/bin/owls`, with a CLI, a local service, and an optional desktop interface. The systemd unit `owlsd.service` runs `owls daemon --allow-writes`. The desktop launcher runs `owls`, which opens the tray panel by default. On desktops without a system tray, the same panel stays visible when it loses focus.

## Build and package

Run these commands from the repository root in a trusted x86_64 Linux build environment. For an offline build, cache the dependencies first and add `--offline` to the Cargo command.

```sh
cargo build --release --locked
FORMAT=both sh .github/packaging/linux/package.sh target/release dist
(cd dist && sha256sum -c SHA256SUMS)
```

The default build enables the `desktop` feature. For a headless package with just the CLI and daemon, use a separate output directory. Both variants use the same package name and filenames.

```sh
cargo build --release --locked --no-default-features
sh .github/packaging/linux/package.sh target/release dist-headless
```

`package.sh` accepts the binary directory and output directory as positional arguments. It looks for the binary in `$CARGO_TARGET_DIR/release` or, if `CARGO_TARGET_DIR` is unset, in `target/release`. The default output directory is `target/dist`. The script runs the supplied binary only for `--help` and `completions`. It leaves installed packages and running services untouched.

| Format | Output | Requirements |
| --- | --- | --- |
| `FORMAT=tar` (default) | `owls-<version>-linux-x86_64.tar.gz` | POSIX shell, GNU coreutils, GNU tar, gzip, awk, and binutils |
| `FORMAT=deb` | `owls_<version>_amd64.deb` | A Debian-based environment with `dpkg-deb` and `dpkg-shlibdeps` (provided by `dpkg-dev`) |
| `FORMAT=both` | Both packages | Tools for both formats |

Every run produces `SHA256SUMS`. For Debian packages, `dpkg-shlibdeps` derives minimum library versions from the executable's ELF dependencies. Build in a container matching the target distribution to keep those requirements compatible.

The script reads the version from the `[package]` section of the root `Cargo.toml`. Set `SOURCE_DATE_EPOCH` to control archive timestamps. The maintainer field defaults to `Owls` for internal test packages. Before distribution, set `DEB_MAINTAINER` to the maintainer's name and email address and review the project and third-party licenses.

## Inspect the packages

Each package includes the executable, Bash, Zsh, and Fish completions, a systemd unit, a system D-Bus policy, and Polkit action definitions. The Apache 2.0 license is installed at `/usr/share/doc/owls/copyright`. If `owls --help` lists the `ui` command, the package also includes `owls.desktop`, the application icon, and the license notices at `/usr/share/doc/owls/icons/LICENSE` and `/usr/share/doc/owls/fonts/LICENSE`.

These commands list the package contents without installing anything. The archive's `usr/` subtree mirrors the installation layout. Extracting the archive alone does not enable the service.

```sh
cd dist
tar -tzf owls-*.tar.gz
dpkg-deb --info owls_*.deb
dpkg-deb --contents owls_*.deb
```

## Service setup and permissions

After installing the Debian package with your package manager, enable and start the service explicitly.

```sh
sudo systemctl enable --now owlsd.service
owls service status
owls capabilities
```

Launch the desktop build from the applications menu. Run `owls ui` to open the panel even when Owls is set to start minimized.

The packaged unit enables writes to supported driver controls. Running `owls daemon` directly without `--allow-writes` keeps hardware access read-only. The unit retains `ProtectKernelTunables` with writable paths for the hardware drivers. It grants `CAP_DAC_READ_SEARCH` and `CAP_SYS_PTRACE` for checking which processes use the discrete GPU before switching. If a driver appeared after service startup, restart `owlsd.service` and check `owls capabilities` again.

On ROG systems, `owls cpu limits` and `owls gpu` show available power controls. Use the reported device ID, range and step. For example, `owls cpu limit 35 --device ppt_pl1_spl --dry-run` previews a supported setting. Use `default` in place of a number to request a driver-provided default. The readback is the requested driver setting, not a measurement of power draw. `nv_tgp` is an offset above base TGP.

`owls fan custom` activates complete, validated curves already stored in the ASUS driver. `owls fan auto` restores firmware control. On supported ThinkPads, automatic control can also be restored from a non-emergency manual level.

systemd creates `/etc/owls/` as a restricted, writable configuration directory. The service stores `config.toml` and its last known good backup there and logs to the systemd journal.

Only root can own `org.owls.Daemon1` on the system bus. Clients call `org.owls.Control1.Execute` on `/org/owls/Daemon1`. The service authorizes each category separately.

| Operation | Polkit action |
| --- | --- |
| Hardware control | `org.owls.control` |
| System profiles and automation | `org.owls.policy` |
| Firmware changes | `org.owls.firmware` |

The service accepts restricted requests from root and authorized callers. The default Polkit policy requires administrator authorization for active sessions. The tray and interactive terminal can request a prompt through the desktop Polkit agent. Status and ordinary setting previews do not request a prompt. Noninteractive clients need prior authorization. Hardware capability checks still apply to authorized requests.

## Upgrades and removal

Debian package upgrades reload the systemd units and try to restart the service if it was running. Removing the package stops and disables the service and preserves the system configuration.

For a manual installation from the tar archive, run `systemctl disable --now owlsd.service` as root before deleting the files listed in the archive. Then run `systemctl daemon-reload`.
