# Windows 单程序安装

`owls.exe` 提供命令行、本机服务和可选桌面界面。Windows 10/11 x86_64 下，从仓库根目录构建默认启用 `desktop` 的版本。如只需命令行和服务，可在构建命令中追加 `--no-default-features`。

```powershell
cargo build --release --locked
```

## 安装服务

在目标机器上，使用管理员权限的 64 位 PowerShell 和可信的本机构建执行以下命令。

```powershell
.\.github\packaging\windows\install.ps1 -SourceDirectory .\target\release
Get-Service -Name 'Owls Service'
```

安装脚本将唯一的程序复制到 `%ProgramFiles%\Owls\owls.exe`，普通用户只获得读取和执行权限。服务注册名为 `Owls Service`。服务控制管理器使用带引号的完整程序路径和 `daemon --service` 参数启动服务，脚本在启动前核对路径与 LocalSystem 帐户。程序默认随系统启动，服务失败时按递增间隔重试。

系统配置位于 `%ProgramData%\Owls\config.toml`。安装脚本限制目录仅供 SYSTEM 和管理员访问。如程序目录已存在，安装脚本将拒绝覆盖。再次安装时只核验原有配置目录的所有者和权限，权限不符合预期时会停止安装，已有文件与权限保持不变。

## 使用与便携分发

注册服务在会话 0 中运行，只读探测。电源计划、ThinkPad 固件及背光和 ROG 显卡写入需要在本机活动桌面中启动授权前台服务。

从普通用户的 PowerShell 会话访问已安装的本机服务。桌面构建中，直接运行 `owls.exe` 默认在任务栏附近打开托盘面板。加上 `ui` 可忽略启动时仅显示托盘图标的偏好，直接显示同一面板。

```powershell
& "$env:ProgramFiles\Owls\owls.exe" status
& "$env:ProgramFiles\Owls\owls.exe"
& "$env:ProgramFiles\Owls\owls.exe" ui
```

也可以直接运行便携目录中的 `owls.exe` 连接已安装的服务。打包便携版本时将两个 PowerShell 脚本和项目根目录的 `LICENSE` 放在 `owls.exe` 旁，含图形界面的版本一并放入 `src/ui/assets/icons/LICENSE` 并命名为 `icons.LICENSE`。此时可省略安装参数 `-SourceDirectory`。安装不会修改系统 PATH。

## 卸载与升级

从托盘菜单退出 Owls，并结束正在使用安装目录内程序的命令行进程。随后在管理员权限的 64 位 PowerShell 中运行以下脚本。升级前先卸载现有服务。

```powershell
.\.github\packaging\windows\uninstall.ps1
```

脚本核对已注册服务的程序路径，最多等待 20 秒让服务停止，然后移除服务注册、已安装的程序和附带的项目与图标许可文件。系统配置、用户配置和便携目录中的文件均会保留。
