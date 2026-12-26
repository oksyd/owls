//! Diagnostics shared by the service, client and CLI. Keep commands, device
//! identifiers and details returned by the operating system intact.
use std::borrow::Cow;

pub(super) fn translate(source: &str) -> Option<Cow<'_, str>> {
    fixed(source)
        .map(Cow::Borrowed)
        .or_else(|| dynamic(source).map(Cow::Owned))
}

fn fixed(source: &str) -> Option<&'static str> {
    Some(match source {
        "Use either battery or batteries in a profile" => {
            "同一方案中不能同时使用 battery 和 batteries"
        }
        "Specify a device for each battery in the profile" => "请在方案中为每块电池指定设备",
        // Shared hardware recovery guidance
        "Restart the computer to finish the pending change." => "重启电脑以完成待生效的更改。",
        "Reopen Owls as administrator on the active Windows desktop." => {
            "在当前 Windows 桌面上以管理员身份重新打开 Owls。"
        }
        "Start the Owls service and refresh." => "启动 Owls 服务并刷新。",
        "Check access permissions for the hardware controller." => "检查硬件控制器的访问权限。",
        "Check the device driver and scan again." => "检查设备驱动并重新检测。",
        "Check external displays, GPU activity and pending restarts." => {
            "检查外接显示器、显卡占用及待重启的更改。"
        }
        "Check which other application controls this device." => {
            "检查是否有其他应用正在控制此设备。"
        }
        "Connect AC power and refresh." => "接通交流电源并刷新。",
        "Check the power source and refresh." => "检查供电状态并刷新。",
        "Refresh to retry the hardware query." => "刷新以重新读取硬件状态。",
        "Check the current setting and scan again." => "确认当前设置后重新检测。",
        "Review the device requirements before retrying." => "检查设备的操作要求后重试。",
        "The device exposes no supported control for this setting." => {
            "设备没有提供受支持的调节接口。"
        }
        // Service control and IPC
        "OK" => "成功",
        "Verified" => "已验证",
        "Unchanged" => "未更改",
        "Preview only" => "仅预览",
        "Readback mismatch" => "回读值不符",
        "Readback unavailable" => "无法回读",
        "Driver cache matched" => "驱动缓存值一致",
        "Pending reboot" => "等待重启",
        "Access denied" => "访问被拒绝",
        "Access denied by service manager" => "服务管理器拒绝了访问请求",
        "D-Bus disconnected" => "D-Bus 连接已断开",
        "missing sender" => "缺少发送方",
        "Invalid request" => "请求无效",
        "Invalid session request" => "会话请求无效",
        "Invalid or incompatible service response" => "服务响应无效或不兼容",
        "Unsupported protocol version" => "不支持此协议版本",
        "This endpoint only permits queries" => "此接口仅允许查询",
        "Request too large" => "请求过大",
        "Response exceeds protocol limits" => "响应超出协议限制",
        "Request timed out. Check status before retrying." => "请求超时。请先检查状态再重试。",
        "Hardware timeout. Check actual state before retrying." => {
            "硬件响应超时。请先检查实际状态再重试。"
        }
        "Service busy" => "服务繁忙",
        "Service manager timed out. Check service status" => "服务管理器响应超时。请检查服务状态",
        "A service command cannot target a device" => "服务命令不能指定设备",
        "Expected a lifecycle command" => "请指定启动、停止或重启命令",
        "Missing SystemRoot" => "缺少 SystemRoot 环境变量",
        "System service management disabled in session mode" => "会话模式下已禁用系统服务管理",
        "Cannot reach the Owls service. Hardware diagnostics unavailable" => {
            "无法连接 Owls 服务，硬件诊断不可用"
        }
        "Starting local IPC" => "正在启动本地进程间通信",
        "Stopping Owls service" => "正在停止 Owls 服务",
        "Hardware worker unavailable" => "硬件工作线程不可用",
        "Hardware worker stopped" => "硬件工作线程已停止",
        "Timed out stopping hardware worker" => "停止硬件工作线程超时",
        "Could not start local reader" => "无法启动本地读取器",
        "Local reader stopped" => "本地读取器已停止",
        "Local reader unavailable" => "本地读取器不可用",
        "Local hardware query timed out" => "本地硬件查询超时",
        "Initial read-only detection complete" => "首次只读检测已完成",
        "Provider stopped unexpectedly" => "硬件模块意外停止",
        "Provider timed out. Restart the service to probe again." => {
            "硬件模块响应超时。请重启服务以重新检测。"
        }
        "Provider unavailable" => "硬件模块不可用",

        // Requests, capability checks and confirmation
        "Unexpected query" => "查询类型不符",
        "Missing state in response" => "响应中缺少状态信息",
        "Expected START < END" => "起始阈值 START 必须小于结束阈值 END",
        "Expected a boolean" => "需要布尔值",
        "Unknown device identifier" => "未知的设备标识符",
        "The firmware key and --device disagree" => "固件设置项与 --device 指定的设备不一致",
        "This operation cannot target a single device" => "此操作不能指定单个设备",
        "Ambiguous target. Specify --device" => "存在多个匹配目标。请用 --device 指定设备",
        "No matching capability on this device" => "此设备没有匹配的功能",
        "Device or capability not supported" => "不支持此设备或功能",
        "Device or current value changed" => "设备或当前值已发生变化",
        "Settings changed after preview. Review the current values." => {
            "预览后设置已发生变化。请核对当前值。"
        }
        "No verified control path" => "没有已验证的控制方式",
        "Unsupported control channel" => "不支持此控制通道",
        "Duplicate control channel" => "控制通道重复",
        "Channel has not been verified" => "此通道尚未验证",
        "Another controller owns this channel" => "其他控制器正在使用此通道",
        "Hardware access denied" => "硬件访问被拒绝",
        "Hardware control is disabled or unavailable" => "硬件控制已禁用或不可用",
        "Missing hardware limits" => "缺少硬件限制信息",
        "Current setting is unknown" => "当前设置未知",
        "Value outside supported range or choices" => "该值超出支持范围或不在可选项中",
        "Driver does not provide a CPU boost default" => "驱动未提供 CPU 睿频的默认设置",
        "Confirmation required. Review with --dry-run and use an interactive terminal" => {
            "需要确认。请先用 --dry-run 预览，再在交互式终端中确认"
        }
        "Explicit confirmation required for graphics or firmware changes" => {
            "更改显卡或固件设置需要明确确认"
        }
        "GPU preflight did not verify the requested mode" => "GPU 预检未能验证请求的模式",
        "Display preflight did not verify this refresh rate" => "显示预检未能验证此刷新率",
        "Review the GPU change with --dry-run, then confirm interactively or with --yes" => {
            "请先用 --dry-run 预览 GPU 更改，再交互确认或使用 --yes 确认"
        }
        "Review the STRIX PWM points with --dry-run before using --yes or confirming interactively" => {
            "请先用 --dry-run 核对 STRIX 的 PWM 控制点，再使用 --yes 或交互确认"
        }
        "Review with --dry-run, confirm interactively or with --yes, then confirm in the desktop countdown" => {
            "请先用 --dry-run 预览，交互确认或使用 --yes 确认后，再在桌面倒计时结束前确认"
        }
        "ThinkPad graphics uses the BIOS. Review the preview and confirm in an interactive terminal" => {
            "ThinkPad 通过 BIOS 切换显卡。请核对预览内容并在交互式终端中确认"
        }

        // Configuration, profiles and automation
        "Missing settings directory" => "找不到设置目录",
        "Missing parent directory" => "找不到上级目录",
        "Unsupported UI configuration version" => "不支持此界面配置版本",
        "Invalid settings file" => "设置文件无效",
        "Invalid settings" => "设置无效",
        "Invalid UI settings" => "界面设置无效",
        "Invalid theme or language" => "主题或语言设置无效",
        "Unknown setting" => "未知的设置项",
        "Cannot read service config.toml" => "无法读取服务的 config.toml",
        "Cannot replace configuration. Check file permissions and TOML" => {
            "无法替换配置。请检查文件权限和 TOML 格式"
        }
        "Cannot encode configuration" => "无法编码配置",
        "Cannot encode curve" => "无法编码风扇曲线",
        "Cannot encode profile" => "无法编码配置方案",
        "Unsupported config version or too many entries" => "配置版本不受支持或条目过多",
        "Unsupported version or invalid profile name" => "版本不受支持或配置方案名称无效",
        "Invalid profile TOML or unknown fields" => "配置方案的 TOML 格式无效或包含未知字段",
        "Expected a readable profile file" => "请提供可读取的配置方案文件",
        "Missing profile data" => "缺少配置方案数据",
        "Profile is unchanged" => "配置方案没有变化",
        "Empty profile" => "配置方案为空",
        "Profile exceeds 64 KiB" => "配置方案超过 64 KiB",
        "Profile name already exists" => "配置方案名称已存在",
        "Profile unavailable for this device" => "此设备无法使用该配置方案",
        "Only user profiles can be deleted" => "只能删除用户创建的配置方案",
        "Remove rules that use this profile before deleting it" => {
            "请先移除使用该配置方案的规则，再删除此方案"
        }
        "Apply STRIX headers and desktop lighting separately from profiles" => {
            "STRIX 接口和桌面灯效需在配置方案之外单独设置"
        }
        "ThinkPad BIOS changes cannot be applied through a profile" => {
            "无法通过配置方案更改 ThinkPad BIOS 设置"
        }
        "Unknown automation command" => "未知的自动化命令",
        "Add a rule before enabling automation" => "请先添加规则，再启用自动化",
        "Enable a rule before enabling automation" => "请先启用至少一条规则，再启用自动化。",
        "Enable automation before pausing or resuming" => "请先启用自动化，再暂停或恢复运行",
        "Rule not found" => "找不到该规则",
        "Preview and confirm the rule change" => "请预览并确认规则更改",
        "Service settings changed. Reopen the rule and review it again" => {
            "服务设置已更改，请重新打开规则并检查"
        }
        "Service configuration changed on disk. Review the current settings" => {
            "服务配置文件已更改，请检查当前设置"
        }
        "Automation settings changed. Review the rules before resuming" => {
            "自动化设置已更改，请检查规则后恢复运行"
        }
        "Applied settings changed externally. Automation paused." => {
            "已应用的设置被外部修改。自动化已暂停。"
        }
        "Automation paused after failed action" => "操作失败，自动化已暂停",
        "Duplicate, empty rule or unknown profile" => "规则重复、为空或引用了未知配置方案",
        "Missing rule thresholds" => "缺少规则阈值",
        "Invalid hysteresis thresholds" => "滞回阈值无效",
        "Duplicate alert sensor" => "告警传感器重复",
        "Invalid alert channel or recovery threshold" => "告警通道或恢复阈值无效",

        // Fans, power and temporary charging
        "Invalid fan configuration" => "风扇配置无效",
        "Invalid STRIX pump identity or minimum RPM" => "STRIX 水泵标识或最低转速无效",
        "Invalid or duplicate fan curve" => "风扇曲线无效或重复",
        "Too many fan curves" => "风扇曲线过多",
        "Use either cooling.mode or individual fans (up to 32)" => {
            "请使用 cooling.mode 或单独设置各个风扇（最多 32 个），两者不能同时使用"
        }
        "Use per-fan curves" => "请为每个风扇单独设置曲线",
        "Curve unavailable" => "风扇曲线不可用",
        "Only verified firmware fan control can be restored" => "只能恢复已验证的固件风扇控制",
        "Confirm a STRIX header independently from profiles or rules" => {
            "请单独确认 STRIX 接口，不能通过配置方案或规则确认"
        }
        "Select a verified STRIX header using --device" => "请用 --device 选择已验证的 STRIX 接口",
        "Review the STRIX header and PWM points before confirming" => {
            "请核对 STRIX 接口和 PWM 控制点后再确认"
        }
        "Cannot verify the current power source" => "无法验证当前供电来源",
        "Connect AC power before changing charge behavior" => "请先接通外部电源再更改充电方式",
        "Unsupported battery control" => "不支持此电池控制功能",
        "Battery identity unavailable" => "无法获取电池标识",
        "Charge thresholds could not be read back" => "无法回读充电阈值",
        "Battery or temporary charge readback mismatch" => "电池或临时充电设置的回读值不符",
        "Battery or charge policy changed. Check battery status" => {
            "电池或充电策略已发生变化。请检查电池状态"
        }
        "Cannot verify independent battery addressing with identical thresholds" => {
            "充电阈值相同，无法验证各电池能否独立控制"
        }
        "Cannot verify temporary charge record. Check the service configuration directory" => {
            "无法验证临时充电记录。请检查服务配置目录"
        }
        "Check battery identity and apply charge settings manually" => {
            "请核对电池标识并手动应用充电设置"
        }
        "Overlapping charge settings for one battery" => "同一电池的充电设置存在冲突",
        "Temporary charging unavailable" => "临时充电不可用",
        "Allow a full charge for up to four hours" => "临时允许充满电，最长 4 小时",
        "Already configured for full charging" => "已设置为允许充满电",
        "Temporary upper limit for up to four hours. Driver cache only, check after restarting" => {
            "临时充电上限最长生效 4 小时。仅能读取驱动缓存，重启后请检查"
        }
        "Restore temporary full charge first" => "请先结束临时满充并恢复原设置",
        "Resume normal charging and restore temporary thresholds first" => {
            "请先恢复正常充电并撤销临时阈值"
        }
        "Waiting for the original battery. No thresholds were changed" => {
            "正在等待原电池接入，未更改任何阈值"
        }
        "temporary charge recovery needs the original pack and an authorized service" => {
            "恢复临时充电设置需要原电池和已授权的服务"
        }
        "thresholds changed externally. Temporary charge cancelled" => {
            "充电阈值已被外部修改，临时充电已取消"
        }
        "original charge thresholds restored" => "已恢复原充电阈值",

        // Firmware and graphics
        "Awaiting a readable Lenovo BIOS interface for verification" => {
            "正在等待联想 BIOS 接口可读，以便验证"
        }
        "Cannot verify the pending BIOS change. Check the service state directory" => {
            "无法验证待生效的 BIOS 更改。请检查服务状态目录"
        }
        "Firmware change pending. Check the setting after reboot" => {
            "固件更改待生效。请在重启后检查设置"
        }
        "Firmware did not confirm a pending change" => "固件未确认有待生效的更改",
        "Verify the pending firmware change before another BIOS write" => {
            "请先验证待生效的固件更改，再次写入 BIOS"
        }
        "No matching firmware graphics control" => "没有匹配的固件显卡控制项",
        "This ThinkPad firmware offers only Hybrid and Discrete modes" => {
            "此 ThinkPad 固件仅提供混合显卡（Hybrid）和独显（Discrete）模式"
        }
        "ThinkPad graphics requires a firmware preview and confirmation" => {
            "切换 ThinkPad 显卡模式需要先预览并确认固件更改"
        }
        "No native graphics control available" => "没有可用的原生显卡控制功能",
        "No verified graphics control path" => "没有已验证的显卡控制方式",
        "Graphics mode unavailable on this device" => "此设备不支持显卡模式切换",
        "Graphics controller, permissions or mode changed externally" => {
            "显卡控制器、权限或模式已被外部修改"
        }
        "GPU process enumeration unavailable" => "无法列出使用 GPU 的进程",
        "GPU mode readback unavailable" => "无法回读 GPU 模式",
        "GPU mode readback mismatch. Check graphics status before retrying" => {
            "GPU 模式回读值不符。请先检查显卡状态再重试"
        }
        "Cannot verify the active display route" => "无法验证当前显示输出路径",
        "Cannot verify the active graphics mode" => "无法验证当前显卡模式",
        "Cannot verify the display route after restart. Check drivers and run owls probe" => {
            "重启后无法验证显示输出路径。请检查驱动并运行 owls probe"
        }
        "Cannot verify the pending GPU change. Check the service state directory and boot identity" => {
            "无法验证待生效的 GPU 更改。请检查服务状态目录和系统启动标识"
        }
        "No verified alternative display output" => "没有已验证的备用显示输出",
        "Confirm a graphics mode separately from profiles and rules" => {
            "请单独确认显卡模式，不能通过配置方案或规则确认"
        }
        "Switch to Hybrid before changing graphics mode" => {
            "请先切换到混合显卡（Hybrid）模式再更改显卡模式"
        }
        "Preview and confirm the graphics change" => "请预览并确认显卡更改",
        "Restart to verify the requested graphics mode" => "请重启以验证所选显卡模式",
        "Graphics mode verified after restart" => "重启后已验证显卡模式",
        "Graphics mode did not change after restart. Check firmware and drivers" => {
            "重启后显卡模式未改变。请检查固件和驱动"
        }

        // Desktop session
        "No verified internal panel with automatic display recovery is available" => {
            "没有已验证且支持自动恢复显示模式的内置屏幕"
        }
        "The active display mode could not be verified" => "无法验证当前显示模式",
        "The display configuration changed. Preview again" => "显示配置已发生变化。请重新预览",
        "The original refresh rate was restored" => "已恢复原刷新率",
        "Unsupported refresh rate" => "不支持此刷新率",
        "Could not arm automatic display recovery" => "无法启用显示模式自动恢复",
        "Could not verify the display recovery process" => "无法验证显示模式恢复进程",
        "GNOME rejected the refresh rate or the display configuration changed" => {
            "GNOME 拒绝了此刷新率，或显示配置已发生变化"
        }
        "GNOME will restore the previous mode unless you confirm in the desktop countdown" => {
            "请在桌面倒计时结束前确认，否则 GNOME 将恢复原显示模式"
        }
        "Keep the new mode within 15 seconds or Owls will restore the original refresh rate" => {
            "请在 15 秒内确认保留新模式，否则 Owls 将恢复原刷新率"
        }
        "Preview and confirm the display change" => "请预览并确认显示设置更改",
        "TrackPoint scrolling belongs to the desktop session" => "请在桌面会话中设置指点杆滚动",
        "KWin Wayland is required" => "需要 KWin Wayland 环境",
        "KWin did not confirm the new TrackPoint scrolling setting" => {
            "KWin 未确认新的指点杆滚动设置"
        }
        "KWin rejected the TrackPoint preference" => "KWin 拒绝了此指点杆设置",
        "KWin request timed out. Check the setting before retrying" => {
            "KWin 请求超时。请先检查设置再重试"
        }
        "KWin saves this preference in the current user's KDE settings" => {
            "KWin 会将此偏好保存在当前用户的 KDE 设置中"
        }
        "Middle-button scrolling requires an active KWin Wayland user session and a verified built-in ThinkPad TrackPoint" => {
            "中键滚动需要活动的 KWin Wayland 用户会话和已验证的 ThinkPad 内置指点杆"
        }
        "TrackPoint or KWin configuration changed. Preview again" => {
            "指点杆或 KWin 配置已发生变化。请重新预览"
        }
        "Check the middle button, scroll lock and other scrolling methods in KDE settings" => {
            "请在 KDE 设置中检查中键、滚动锁定和其他滚动方式"
        }
        "Motherboard lighting belongs to the user session" => "请在用户会话中调节主板灯效",
        "Cannot reach the local OpenRGB SDK server on 127.0.0.1:6742" => {
            "无法连接本地 OpenRGB SDK 服务器 127.0.0.1:6742"
        }
        "Invalid or oversized OpenRGB SDK response" => "OpenRGB SDK 响应无效或过大",
        "Multiple OpenRGB motherboard controllers" => "检测到多个 OpenRGB 主板控制器",
        "OpenRGB SDK protocol 3 or later is required" => "需要 OpenRGB SDK 协议 3 或更高版本",
        "Local OpenRGB SDK query timed out" => "本地 OpenRGB SDK 查询超时",
        "Unsupported Aura lighting setting" => "不支持此 Aura 灯效设置",
        "Invalid RGB value" => "RGB 值无效",
        "Requires one ASUS Aura USB motherboard with a fixed Aura Mainboard zone on a ROG STRIX desktop" => {
            "ROG STRIX 台式机上需有且仅有一块带固定 Aura Mainboard 分区的华硕 Aura USB 主板"
        }
        "Start a trusted local OpenRGB SDK server and set OWLS_OPENRGB=1 in your user session" => {
            "请启动可信的本地 OpenRGB SDK 服务器，并在用户会话中设置 OWLS_OPENRGB=1"
        }
        "OpenRGB controller or lighting changed. Preview again" => {
            "OpenRGB 控制器或灯效已发生变化。请重新预览"
        }
        "OpenRGB may have applied the change. Check its state before retrying" => {
            "OpenRGB 可能已应用更改。请先检查状态再重试"
        }
        "OpenRGB software state only. Changes affect all populated zones on this controller" => {
            "仅反映 OpenRGB 的软件状态。更改将影响此控制器上所有已连接灯珠的分区"
        }
        "Uniform mode color" => "当前模式的统一颜色",
        "Stored Static color, currently inactive" => "已保存的静态颜色，当前未启用",
        _ => return None,
    })
}

fn dynamic(source: &str) -> Option<String> {
    for (prefix, translated) in [
        ("Cannot read profile: ", "无法读取配置方案："),
        ("Cannot run service controller: ", "无法运行服务控制器："),
        ("Cannot run systemctl: ", "无法运行 systemctl："),
        ("Cannot reach the Owls service: ", "无法连接 Owls 服务："),
        ("Authorization required for ", "以下操作需要授权："),
    ] {
        if let Some(detail) = source.strip_prefix(prefix) {
            return Some(format!("{translated}{}", fixed(detail).unwrap_or(detail)));
        }
    }
    if let Some((path, error)) = source
        .strip_prefix("Cannot save ")
        .and_then(|s| s.split_once(": "))
    {
        return Some(format!("无法保存 {path}：{error}"));
    }
    if let Some(line) = source.strip_prefix("Invalid config.toml near line ") {
        return Some(format!("config.toml 第 {line} 行附近的配置无效"));
    }
    if let Some((panel, condition)) = source.rsplit_once(" Hz · ") {
        return Some(format!("{panel} Hz · {}", fixed(condition)?));
    }
    if let Some((color, scope)) = source.split_once(". Setting a color selects Static. ") {
        return Some(format!(
            "{}。设置颜色会切换到静态模式。{}",
            fixed(color)?,
            fixed(scope)?
        ));
    }
    if let Some((slot @ ("BAT0" | "BAT1" | "BATC" | "BATT"), event)) = source.split_once(' ') {
        if let Some(reason) = event.strip_prefix("charge recovery stopped. ") {
            return Some(format!(
                "{slot} 已停止恢复充电设置。{}",
                fixed(reason).unwrap_or(reason)
            ));
        }
        if let Some(message) = fixed(event) {
            return Some(format!("{slot} {message}"));
        }
        return charging(event).map(|s| format!("{slot} {s}"));
    }
    charging(source).or_else(|| service_control(source))
}

fn service_control(source: &str) -> Option<String> {
    let verb = |s: &str| match s {
        "start" => Some("启动"),
        "stop" => Some("停止"),
        "restart" => Some("重启"),
        _ => None,
    };
    if let Some(action) = source
        .strip_prefix("Would ")
        .and_then(|s| s.strip_suffix(" the Owls system service"))
    {
        return Some(format!("将{} Owls 系统服务", verb(action)?));
    }
    if let Some(action) = source
        .strip_prefix("Service manager accepted the ")
        .and_then(|s| s.strip_suffix(" request"))
    {
        return Some(format!("服务管理器已接受{}请求", verb(action)?));
    }
    let failure = source.strip_prefix("Cannot ")?;
    if let Some((action, reason)) = failure.split_once(" the Owls service: ") {
        return Some(format!("无法{} Owls 服务：{reason}", verb(action)?));
    }
    let (action, code) = failure.strip_suffix(')')?.split_once(" Owls Service (")?;
    Some(format!("无法{} Owls 服务（{code}）", verb(action)?))
}

fn charging(source: &str) -> Option<String> {
    let limits = |s: &str| s.replace("% (driver cache)", "%（驱动缓存）");
    if let Some(value) = source
        .strip_prefix("Restore ")
        .and_then(|s| s.strip_suffix(" after full charge or timeout"))
    {
        return Some(format!("充满电或超时后恢复为 {}", limits(value)));
    }
    if let Some(value) = source
        .strip_prefix("charge settings changed. Previous setting was ")
        .and_then(|s| s.strip_suffix(". Keeping the current values"))
    {
        return Some(format!(
            "充电设置已更改。原设置为 {}，保留当前值",
            limits(value)
        ));
    }
    let (reason, rest) = source.split_once(". Previous setting ")?;
    let reason = match reason {
        "driver cache reset after restart" => "重启后驱动缓存已重置",
        "possible interrupted charge threshold change" => "充电阈值的更改可能已中断",
        _ => return None,
    };
    let (value, command) = rest.split_once(
        ". Automatic restore disabled. Check the battery before reviewing owls battery ",
    )?;
    Some(format!(
        "{reason}。原设置为 {}。已禁用自动恢复。请先检查电池，再运行 owls battery {command} 预览更改",
        limits(value)
    ))
}

#[cfg(test)]
mod tests {
    use super::translate;

    #[test]
    fn preserves_diagnostic_details() {
        for (source, expected) in [
            (
                "Invalid config.toml near line 42",
                "config.toml 第 42 行附近的配置无效",
            ),
            (
                "Cannot restart the Owls service: systemd error",
                "无法重启 Owls 服务：systemd error",
            ),
            (
                "Cannot stop Owls Service (1062)",
                "无法停止 Owls 服务（1062）",
            ),
            (
                "Restore 80% (driver cache) after full charge or timeout",
                "充满电或超时后恢复为 80%（驱动缓存）",
            ),
            (
                "BAT0 original charge thresholds restored",
                "BAT0 已恢复原充电阈值",
            ),
        ] {
            assert_eq!(translate(source).as_deref(), Some(expected));
        }
        assert_eq!(translate("BAT0 voltage"), None);
        assert_eq!(translate("Unknown device message"), None);
    }
}
