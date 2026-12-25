# Linux 离线打包

Owls 以单个程序 `/usr/bin/owls` 提供命令行、本机服务和可选图形界面。服务单元 `owlsd.service` 执行 `owls daemon`。桌面入口执行 `owls`，默认打开托盘面板。没有托盘时直接显示同一面板，失去焦点时保持可见。

## 构建与打包

在可信的 x86_64 Linux 构建环境中从仓库根目录执行。依赖已缓存时可在 Cargo 命令中加入 `--offline`。

```sh
cargo build --release --locked
FORMAT=both sh .github/packaging/linux/package.sh target/release dist
(cd dist && sha256sum -c SHA256SUMS)
```

默认启用 `desktop` 功能。如需在无图形环境中仅部署命令行和守护进程，可另行构建。

```sh
cargo build --release --locked --no-default-features
sh .github/packaging/linux/package.sh target/release dist-headless
```

脚本的两个位置参数分别是二进制目录和输出目录。默认使用 `$CARGO_TARGET_DIR/release`（未设置时为仓库的 `target/release`）和仓库的 `target/dist`。打包过程中只运行输入程序的 `--help` 和 `completions`，不安装包或启停服务。

- 默认 `FORMAT=tar` 生成 `owls-<版本>-linux-x86_64.tar.gz`，需要 POSIX shell、GNU coreutils、GNU tar、gzip、awk 和 binutils。
- `FORMAT=deb` 生成 `owls_<版本>_amd64.deb`。需要 Debian 系发行版的 `dpkg-deb` 和 `dpkg-shlibdeps`（dpkg-dev）。脚本按 ELF 依赖计算系统库最低版本，建议在目标发行版的构建容器中打包。
- `FORMAT=both` 同时生成上述两个文件。每次打包都会生成 `SHA256SUMS`。图形版和无图形版使用相同包名和文件名，请选择不同的输出目录。

版本取自根 `Cargo.toml` 的 `[package]` 段。归档时间可由 `SOURCE_DATE_EPOCH` 指定。内部测试包的维护者标签默认为 Owls，正式分发前应设置 `DEB_MAINTAINER` 为真实维护者姓名与邮箱，并完成项目许可及第三方授权检查。

## 包内容

每个包只包含一个程序，另附 Bash、Zsh 和 Fish 补全、systemd 单元、系统 D-Bus 访问策略和 Polkit 操作定义。Apache 2.0 许可证位于 `/usr/share/doc/owls/copyright`。当 `owls --help` 包含 `ui` 子命令时，还会附带 `owls.desktop`、应用图标及 `/usr/share/doc/owls/icons/LICENSE`。

以下命令只读取包内容。归档目录下的 `usr/` 子树对应安装布局，解包本身不会启用服务。

```sh
cd dist
tar -tzf owls-*.tar.gz
dpkg-deb --info owls_*.deb
dpkg-deb --contents owls_*.deb
```

## 服务与权限

独显切换需要完整的进程占用检查和相应驱动接口的写权限，默认服务保持只读。

在目标机器上通过包管理器安装 DEB 后，由管理员显式启动服务。图形版可从桌面菜单打开。执行 `owls ui` 可忽略启动时仅显示托盘图标的偏好，直接显示面板。

```sh
sudo systemctl enable --now owlsd.service
owls service status
owls capabilities
```

- systemd 将 `/etc/owls/` 设为受限的可写配置目录。服务保存 `config.toml` 和最近有效的备份，日志写入 journal。硬件探测默认只读，服务单元不传 `--allow-writes`，并启用内核参数保护。
- 只有 root 可以在系统总线上注册 `org.owls.Daemon1`。客户端向 `/org/owls/Daemon1` 发送 `org.owls.Control1.Execute`。服务端单独检查硬件控制、策略管理和固件修改的授权，对应 `org.owls.control`、`org.owls.policy`、`org.owls.firmware`。
- 服务允许 root 和已获相应授权的调用方执行受限请求。默认 Polkit 策略要求管理员授权，服务不会主动弹出认证对话框。策略授权不能绕过硬件能力校验。
- 升级会重载单元并尝试重启原本运行的服务。移除 DEB 会停止服务并取消自启动，保留系统配置。使用 TAR.GZ 手动部署时，应在移除清单内的文件前先执行 `systemctl disable --now owlsd.service`，移除后执行 `systemctl daemon-reload`。
