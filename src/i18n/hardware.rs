//! Chinese equivalents of provider and firmware diagnostics. Preserve all
//! hardware identifiers in messages that include a device or setting name.
use std::borrow::Cow;

pub(super) fn translate(source: &str) -> Option<Cow<'_, str>> {
    Some(Cow::Borrowed(match source {
        "Check the ROG identity, power source, driver limits and pending reboot." => {
            "请检查 ROG 机型、供电状态、驱动限制及待重启的更改。"
        }
        "Driver power profile setting. Actual hardware limits are not measured." => {
            "显示驱动中的功耗设置，未测量硬件实际限制。"
        }
        "Apply all stored ASUS fan curves. Restoring automatic cooling preserves the curves." => {
            "启用全部已保存的华硕风扇曲线。恢复自动散热会保留这些曲线。"
        }
        "Keyboard color follows the LED driver's RGB channel order." => {
            "键盘颜色遵循 LED 驱动的 RGB 通道顺序。"
        }
        "ASUS device access denied" => "无权访问华硕设备",
        "ASUS device rejected the command" => "华硕设备拒绝了该命令",
        "Laptop identity changed" => "笔记本设备信息已更改",
        "Laptop control access denied" => "无权调节笔记本硬件",
        "Request accepted. Hardware readback unavailable." => "设备已接收请求，无法回读硬件状态。",
        "Review this hardware control individually" => "请单独预览并确认此项硬件调节",
        "Fan mode is not verified for this device" => "此设备的风扇模式尚未验证",
        "Start temporary full charge in the Owls tray so thresholds can be restored" => {
            "请在 Owls 托盘中启动临时满充，以便恢复原充电阈值"
        }
        "A process is using the discrete GPU. Close GPU applications and try again" => {
            "有进程正在使用独显，请关闭占用独显的应用后重试"
        }
        "ASUS GPU readback mismatch. Check GPU status before retrying" => {
            "华硕显卡的回读值与设置不符，请检查显卡状态后重试"
        }
        "ASUS MUX change accepted. Restart to activate it" => "华硕 MUX 切换请求已接受，重启后生效",
        "ASUS System Control Interface access denied" => {
            "没有权限访问 ASUS System Control Interface"
        }
        "ASUS firmware interface access denied" => "没有权限访问华硕固件接口。",
        crate::core::safety::ROG_UNCONFIRMED => "固件未确认支持此模式，设置可能不生效。",
        "Using the alternate ASUS performance interface." => "使用华硕备用性能接口。",
        "No ASUS GPU interface found. Check ATKACPI and ASUS WMI availability." => {
            "未找到华硕显卡控制接口，请检查 ATKACPI 和华硕 WMI 是否可用。"
        }
        "Could not open the ASUS firmware interface. Close other hardware tools and retry." => {
            "无法打开华硕固件接口，请关闭其他硬件控制工具后重试。"
        }
        "ASUS firmware interface changed. Preview again" => "华硕固件接口已变化，请重新预览。",
        "ROG notebook or firmware identity could not be verified." => {
            "无法确认 ROG 笔记本型号或固件信息。"
        }
        "ASUS firmware reports no GPU switching modes" => "华硕固件没有提供可切换的显卡模式。",
        "Could not read the ASUS GPU MUX state" => "无法读取华硕显卡 MUX 状态，暂时无法切换模式。",
        "Could not read the ASUS Eco state" => "无法读取华硕 Eco 状态，暂时无法切换模式。",
        "Run Owls as administrator on the active Windows desktop" => {
            "请在本机 Windows 桌面以管理员身份运行 Owls。"
        }
        "Owls could not reopen as administrator" => "未能以管理员身份重新打开 Owls。",
        "Another display operation is in progress" => "正在调整显示设置，请稍后再试。",
        "Select Optimized in the Owls tray to follow power changes" => {
            "请在 Owls 托盘中选择自动模式，以便随供电状态切换显卡。"
        }
        "ASUS control access denied" => "没有权限访问华硕控制项",
        "ASUS control changed since probe" => "华硕控制项在上次检测后发生了变化",
        "ASUS control readback failed" => "无法回读华硕控制项",
        "ASUS control write failed" => "写入华硕控制项失败",
        "ASUS device identity changed" => "华硕设备身份已变化",
        "ASUS firmware rejected the GPU change" => "华硕固件拒绝了显卡变更",
        "ASUS graphics control write failed" => "写入华硕显卡控制项失败",
        "ASUS graphics state is unverified or pending reboot" => {
            "华硕显卡状态尚未验证或正在等待重启"
        }
        "ASUS hardware or firmware changed since the last probe" => {
            "华硕硬件或固件在上次检测后发生了变化"
        }
        "ASUS setting changed or expired. Preview again" => "华硕设置已变化或过期，请重新预览",
        "ASUS setting could not be verified. Check the hardware before retrying" => {
            "无法验证华硕设置，请检查硬件后重试"
        }
        "ASUS setting is read-only" => "此华硕设置为只读",
        "Access Denied" => "访问被拒绝",
        "Access to ASUS graphics control was denied" => "没有权限调整华硕显卡设置",
        "An external display is attached or the active internal panel is unverified" => {
            "检测到外接显示器，或无法确认内屏已启用"
        }
        "BIOS authentication is configured or unknown. Owls does not accept passwords" => {
            "BIOS 已设置身份验证或验证状态未知。Owls 不接受密码。"
        }
        "Backlight access denied" => "没有权限调节背光",
        "Backlight driver rejected the setting" => "背光驱动拒绝了该设置",
        "Battery channel changed" => "电池通道已变化",
        "Battery charge behaviour access denied" => "没有权限调整电池充电方式",
        "Battery charge behaviour readback mismatch" => "电池充电方式的回读值与设置不符",
        "Battery control disabled" => "电池控制已禁用",
        "Battery driver rejected the charge behaviour" => "电池驱动拒绝了该充电方式",
        "Battery driver rejected the threshold" => "电池驱动拒绝了该充电阈值",
        "Battery identity and charge limits require device verification" => {
            "需在设备上验证电池身份和充电上限"
        }
        "Battery identity or charging configuration changed" => "电池身份或充电配置已变化",
        "Battery or charge behaviour changed" => "电池或充电方式已变化",
        "Battery removed" => "电池已移除",
        "Battery threshold access denied" => "没有权限调整电池充电阈值",
        "Battery threshold readback mismatch" => "电池充电阈值的回读值与设置不符",
        "Battery, addressing or thresholds changed" => "电池、寻址方式或充电阈值已变化",
        "CPU boost policy readback is inconsistent" => "CPU 加速策略的回读值不一致",
        "CPU boost state could not be verified" => "无法验证 CPU 加速状态",
        "CPU sensor offline. Automatic control retained." => "CPU 传感器已离线，已保留自动控制。",
        "Cannot distinguish integrated and discrete GPUs" => "无法区分集显和独显",
        "Cannot prove independent battery addressing with identical thresholds" => {
            "电池的充电阈值相同，无法确认能否分别控制各块电池"
        }
        "Cannot save the original STRIX curve" => "无法保存 STRIX 原始风扇曲线",
        "Cannot verify BIOS commit. Check firmware after restarting before retrying" => {
            "无法确认 BIOS 变更是否已保存。请重启后核对固件设置再重试。"
        }
        "Cannot verify GPU clients" => "无法确认哪些进程正在使用显卡",
        "Cannot verify GPU devices or inspect all GPU users" => {
            "无法验证显卡设备或检查所有占用显卡的进程"
        }
        "Cannot verify GPU identities" => "无法验证显卡身份",
        "Cannot verify GPU users. Check process access permissions" => {
            "无法确认哪些进程正在使用显卡，请检查进程访问权限"
        }
        "Cannot verify discrete GPU runtime state" => "无法验证独显的运行状态",
        "Cannot verify one internal display. Disconnect external displays and check the active console" => {
            "无法确认当前仅启用内屏。请断开外接显示器并检查当前控制台。"
        }
        "Cannot verify the ASUS firmware response. Check GPU status" => {
            "无法验证华硕固件的响应。请检查显卡状态。"
        }
        "Cannot verify the ThinkPad keyboard backlight" => "无法验证 ThinkPad 键盘背光状态",
        "Cannot verify the active ASUS internal display route" => {
            "无法确认华硕笔记本当前的内屏输出方式"
        }
        "Cannot verify the discrete display route" => "无法确认显示器是否由独显直接驱动",
        "Cannot verify the graphics adapters, driver state and GPU clients through DXCore" => {
            "无法通过 DXCore 验证显卡、驱动状态和占用显卡的进程"
        }
        "Cannot verify the new brightness" => "无法验证新的亮度设置",
        "Cannot verify the power source" => "无法确认当前供电方式",
        "Charge behaviour is unavailable, unrecognized or set to forced discharge" => {
            "无法获取或识别充电方式，或电池已设为强制放电"
        }
        "Charger mode reported by firmware. This is not a battery charge limit." => {
            "固件报告的是充电器模式，与电池充电上限无关。"
        }
        "Check for a pending firmware restart or an external GPU." => {
            "请检查是否有等待重启的固件变更，或是否接入了外接显卡。"
        }
        "Check the ROG thermal profile, curve channels and independent fan overrides." => {
            "请检查 ROG 散热模式、曲线通道和各风扇的独立控制设置。"
        }
        "Check the STRIX header, speed, temperature source and original fan curve" => {
            "请检查 STRIX 风扇接口、转速、温度来源和原始风扇曲线"
        }
        "Check the active console, internal display and HDR mode before retrying" => {
            "请检查当前控制台、内屏和 HDR 模式后重试"
        }
        "Check the active power plan. Windows policy readback did not match" => {
            "Windows 电源策略的回读值与设置不符，请检查当前电源计划"
        }
        "Check the notebook identity, driver choices, pending reboot and active LED trigger." => {
            "请确认笔记本型号、驱动选项、待重启状态和当前的 LED 触发器。"
        }
        "Close other BIOS tools. Save commits all staged changes. Restart required" => {
            "请关闭其他 BIOS 工具。保存时会同时提交所有暂存的变更，重启后生效。"
        }
        "Configure button scrolling in the desktop's pointing stick settings." => {
            "请在桌面环境的指点杆设置中配置按键滚动。"
        }
        "Configured timeout. Zero disables the watchdog." => {
            "看门狗超时时间。设为 0 可禁用看门狗。"
        }
        "Confirm AIO pump compatibility and minimum RPM in the service configuration" => {
            "请在服务配置中确认一体式水泵的兼容性和最低转速"
        }
        "Conflicting MUX and discrete GPU state" => "MUX 与独显状态冲突",
        "Connect AC power before changing ThinkPad BIOS settings" => {
            "更改 ThinkPad BIOS 设置前请接通电源"
        }
        "Connect AC power before changing the ThinkPad graphics mode" => {
            "更改 ThinkPad 显卡模式前请接通电源"
        }
        "Connect AC power before starting temporary charging" => "临时充电前请接通电源",
        "Connect AC power before switching the GPU MUX" => "切换显卡 MUX 前请接通电源",
        "Connect AC power, disconnect external displays and select ThinkPad LCD as the boot display. Restart to apply the firmware setting." => {
            "请接通电源，断开外接显示器，并将启动显示器设为 ThinkPad LCD。重启后固件设置生效。"
        }
        "Connect external power before changing the MUX" => "切换 MUX 前请接通外部电源",
        "Control is not writable" => "此控制项不可写",
        "Controller changed since probe" => "控制器在上次检测后发生了变化",
        "Could not access the monitor provider" => "无法访问显示器管理接口",
        "Could not verify the ThinkPad internal display route" => {
            "无法确认 ThinkPad 的内屏输出方式"
        }
        "Could not verify the staged ThinkPad graphics change" => {
            "无法验证已暂存的 ThinkPad 显卡变更"
        }
        "Disable Windows Advanced Color and HDR before changing Mini LED" => {
            "更改 Mini LED 设置前，请关闭 Windows 高级颜色和 HDR"
        }
        "Disabled, locked" => "已禁用并锁定",
        "Disconnect XG Mobile and verify external GPU status" => {
            "请断开 XG Mobile 并确认外接显卡状态"
        }
        "Disconnect the external GPU first" => "请先断开外接显卡",
        "Driver curve buffer, PWM 0–255. Independent failsafe unverified." => {
            "驱动缓存的曲线，PWM 范围为 0–255。尚未验证独立故障保护机制。"
        }
        "Driver setting. Cached while firmware manages the fan." => {
            "驱动设置值。固件控制风扇时显示缓存值。"
        }
        "Driver-cached value" => "驱动缓存值",
        "Driver-reported setting only. Hardware readback unavailable." => {
            "仅显示驱动报告的设置，无法从硬件回读。"
        }
        "Enable power saving on the embedded microcontroller." => "启用嵌入式微控制器的节能功能。",
        "Enabled, locked" => "已启用并锁定",
        "Expected a PrivacyGuard switch" => "请提供 PrivacyGuard 防窥屏的开关状态",
        "Expected a charge pause flag" => "请指定是否暂停充电",
        "Expected a firmware choice" => "请选择一个固件选项",
        "External display depends on GPU" => "外接显示器依赖此显卡",
        "Fan stopped. Automatic control retained." => "风扇已停转，已保留自动控制。",
        "Firmware curve (simulated)" => "固件曲线（模拟）",
        "Firmware dGPU power state. True means D0 active, false means D3 cold." => {
            "固件报告的独显供电状态。true 表示 D0 工作状态，false 表示 D3cold 断电状态。"
        }
        "Firmware has locked PrivacyGuard." => "固件已锁定 PrivacyGuard 防窥屏。",
        "Firmware reports Full HD when enabled, UHD when disabled. Display routing is unverified." => {
            "固件在启用时报告 Full HD，禁用时报告 UHD。尚未验证显示输出方式。"
        }
        "Firmware state only. Display routing and application ownership are unverified." => {
            "仅显示固件状态。尚未验证显示输出方式和应用占用情况。"
        }
        "GPU MUX request accepted. Restart to verify the display route" => {
            "显卡 MUX 切换请求已接受，请重启后确认显示输出方式"
        }
        "GPU checks were too slow. Retry after checking the driver" => {
            "显卡检查超时，请检查驱动后重试"
        }
        "GPU client enumeration unavailable through DXCore" => "无法通过 DXCore 列出占用显卡的进程",
        "GPU in use" => "显卡正在使用中",
        "GPU inventory does not match Eco mode" => "检测到的显卡与 Eco 模式不符",
        "GPU mode or power source changed. Preview again" => "显卡模式或供电方式已变化，请重新预览",
        "GPU preflight expired before the change" => "执行变更前显卡预检结果已过期",
        "GPU switching requires the active local desktop session" => {
            "请在当前本机桌面会话中切换显卡"
        }
        "GPU, controller or power state changed since the preview" => {
            "显卡、控制器或供电状态在预览后发生了变化"
        }
        "Graphics controller changed or is busy" => "显卡控制器已变化或正忙",
        "Graphics setting failed" => "更改显卡设置失败",
        "Hardware write failed" => "写入硬件失败",
        "Hardware writes disabled" => "硬件写入已禁用",
        "Hybrid mode requires an internal GPU driving the panel and one discrete GPU. Check Optimus mode" => {
            "混合模式需要集显驱动内屏，并配有一块独显。请检查 Optimus 模式。"
        }
        "Internal panel routing changed during preflight" => "内屏输出方式在预检期间发生了变化",
        "Invalid ASUS setting value" => "华硕设置值无效",
        "Invalid Parameter" => "参数无效",
        "Invalid ThinkPad graphics mode" => "ThinkPad 显卡模式无效",
        "Invalid ThinkPad setting" => "ThinkPad 设置无效",
        "Invalid battery charge behaviour" => "电池充电方式无效",
        "Invalid battery charge threshold" => "电池充电阈值无效",
        "Invalid brightness" => "亮度值无效",
        "Invalid temporary charge target" => "临时充电目标无效",
        "Invalid value type" => "值的类型无效",
        "Item is show only, inaccessible" => "该设置仅供显示，无法访问",
        "Keep another built-in pointer enabled at startup" => {
            "开机时请保留另一种内置指针设备处于启用状态"
        }
        "Keep one built-in pointer enabled" => "请至少启用一种内置指针设备",
        "Kernel denied ThinkPad setting" => "内核拒绝了 ThinkPad 设置请求",
        "Kernel rejected control" => "内核拒绝了控制请求",
        "Keyboard RGB is write-only. Cannot verify or restore its state." => {
            "键盘 RGB 灯效仅支持写入，无法验证或恢复其状态。"
        }
        "Keyboard lighting changed. Preview again" => "键盘灯光已变化，请重新预览",
        "Legacy ASUS WMI polling can stop fans. Numeric reads are disabled" => {
            "轮询旧版华硕 WMI 可能导致风扇停转，已禁用数值读取"
        }
        "Lenovo BIOS accepted the change. Restart to verify the setting" => {
            "联想 BIOS 已接受变更，请重启后验证设置"
        }
        "Lenovo BIOS authorization unavailable. Passwords are not accepted" => {
            "无法取得联想 BIOS 授权。Owls 不接受密码。"
        }
        "Lenovo BIOS is busy. Restart before another change" => {
            "联想 BIOS 正忙，请重启后再更改设置"
        }
        "Lenovo BIOS rejected this setting" => "联想 BIOS 拒绝了该设置",
        "Lenovo BIOS state, AC power or selections changed. Probe again" => {
            "联想 BIOS 状态、供电状态或可选项已变化，请重新检测"
        }
        "Lenovo WMI is unavailable" => "联想 WMI 不可用",
        "Limit changed externally" => "充电上限已被外部修改",
        "Mini LED readback is unreliable on older asus-armoury drivers. Requires stable Linux 7.0.11 or newer." => {
            "旧版 asus-armoury 驱动的 Mini LED 回读值不可靠。需要 Linux 7.0.11 或更高版本的稳定内核。"
        }
        "Monitor or brightness changed. Preview again" => "显示器或亮度已变化，请重新预览",
        "No supported curve raises this header's duty" => "此接口支持的曲线均无法提高占空比",
        "No verified native control for this device" => "此设备没有经过验证的原生控制方式",
        "Not Supported" => "不支持",
        "Not a ThinkPad graphics controller" => "此控制器并非 ThinkPad 显卡控制器",
        "Not a graphics control" => "此控制项不适用于显卡",
        "Only automatic firmware cooling is supported" => "仅支持固件自动散热",
        "Only firmware fan control can be restored" => "仅支持恢复固件对风扇的控制",
        "Original curve applied. Could not remove the recovery record" => {
            "已应用原始曲线，但无法移除恢复记录"
        }
        "Panel configuration changed" => "内屏配置已变化",
        "Partial threshold change. Could not safely restore the original values" => {
            "部分阈值已更改，无法安全恢复原始值"
        }
        "Pause charging on AC power. Resume returns to automatic charging with the existing thresholds" => {
            "接通电源时暂停充电。恢复后将按现有阈值自动充电。"
        }
        "Play the firmware POST sound at startup." => "开机时播放固件自检提示音。",
        "Power scheme, supply or boost policy changed. Preview again" => {
            "电源计划、供电方式或 CPU 加速策略已变化，请重新预览"
        }
        "Power source unavailable" => "无法获取供电状态",
        "ROG notebook, graphics driver or firmware identity could not be verified." => {
            "无法验证 ROG 笔记本型号、显卡驱动或固件信息。"
        }
        "Raise duty only at existing Smart Fan IV points" => {
            "仅提高现有 Smart Fan IV 曲线节点的占空比"
        }
        "Required firmware control is unavailable" => "所需的固件控制功能不可用",
        "Requires an active Smart Fan IV PWM curve and healthy feedback" => {
            "需要启用 Smart Fan IV 的 PWM 曲线，且转速反馈正常"
        }
        "Requires an active internal panel and no external displays. Close discrete GPU applications before leaving Hybrid. MUX changes require external power and a restart." => {
            "请启用内屏并断开外接显示器。退出混合模式前，请先关闭占用独显的应用。切换 MUX 需要接通电源并重启。"
        }
        "Requires matching DRM and ThinkPad LCD shadow states." => {
            "DRM 和 ThinkPad 内屏报告的防窥状态必须一致。"
        }
        "Restore firmware control of all ASUS fans. Preserve stored curves. Readback reports driver mode." => {
            "将所有华硕风扇交还固件控制，并保留已保存的曲线。回读值显示驱动模式。"
        }
        "Restore the recorded Smart Fan IV curve" => "恢复已保存的 Smart Fan IV 曲线",
        "Restoring automatic cooling requires a verified non-emergency manual level." => {
            "恢复自动散热需要确认风扇处于非紧急的手动档位。"
        }
        "Resume the notebook when the lid opens." => "打开上盖时唤醒笔记本。",
        "Run Owls in the active local console" => "请在当前本机控制台运行 Owls",
        "STRIX curve change stopped. Verify the header and saved curve before further changes" => {
            "STRIX 曲线更改已停止。请核对接口和已保存的曲线后再继续。"
        }
        "STRIX header monitoring only" => "此 STRIX 接口仅支持监控",
        "Saved curve differs from the active controller. Verify in UEFI" => {
            "已保存的曲线与当前控制器的曲线不符，请在 UEFI 中核对"
        }
        "Set all AIO pump curve targets to 100%. Check actual PWM and RPM separately" => {
            "将一体式水泵曲线的所有目标值设为 100%。请分别检查实际 PWM 占空比和转速。"
        }
        "Shared PWM, single tachometer" => "共享 PWM 控制信号，仅有一个转速传感器",
        "Simulated device timeout" => "模拟设备超时",
        "Simulated fan controller failure" => "模拟风扇控制器故障",
        "Single ASUS WMI sample. Polling can stop fans. Check the sample timestamp" => {
            "仅采集一次华硕 WMI 读数。轮询可能导致风扇停转，请核对采样时间。"
        }
        "Single battery. Readback uses the driver cache. Firmware telemetry unavailable." => {
            "单电池。回读值来自驱动缓存，无法获取固件遥测数据。"
        }
        "Stale capability" => "设备功能信息已过期",
        "Stale or unknown control" => "控制项已过期或未知",
        "Stale or unverified GPU control" => "显卡控制项已过期或未经验证",
        "Start 0–99%, end 1–100%, start must be below end" => {
            "起充阈值为 0–99%，停充阈值为 1–100%，起充阈值必须低于停充阈值"
        }
        "Switch to Hybrid before changing between Eco and Discrete" => {
            "在 Eco 和独显直连模式之间切换时，请先切换到混合模式"
        }
        "Switch to Hybrid first" => "请先切换到混合模式",
        "System Busy" => "系统正忙",
        "The discrete GPU is in use. Check GPU processes and close the applications first" => {
            "独显正在使用中。请查看占用独显的进程并先关闭相关应用。"
        }
        "The driver does not advertise inhibit-charge" => {
            "驱动未声明支持暂停充电（inhibit-charge）"
        }
        "ThinkPad firmware control is unavailable" => "ThinkPad 固件控制功能不可用",
        "ThinkPad graphics change accepted. Restart to activate it" => {
            "ThinkPad 已接受显卡变更，重启后生效"
        }
        "ThinkPad graphics control changed" => "ThinkPad 显卡控制项已变化",
        "ThinkPad graphics control is read-only" => "ThinkPad 显卡控制为只读",
        "ThinkPad or power driver changed. Probe again" => {
            "ThinkPad 设备或电源驱动已变化，请重新检测"
        }
        "ThinkPad setting failed" => "更改 ThinkPad 设置失败",
        "ThinkPad setting is read-only" => "此 ThinkPad 设置为只读",
        "ThinkPad setting or device changed" => "ThinkPad 设置或设备已变化",
        "ThinkPad setting readback failed" => "无法回读 ThinkPad 设置",
        "Unable to verify ASUS graphics state after the change" => "无法验证变更后的华硕显卡状态",
        "Unknown ASUS graphics mode" => "未知的华硕显卡模式",
        "Unknown limit" => "充电上限未知",
        "Unknown simulation" => "未知的模拟场景",
        "Unsupported ThinkPad graphics mode" => "不支持此 ThinkPad 显卡模式",
        "Unsupported brightness" => "不支持此亮度设置",
        "Unsupported hardware curve" => "不支持此硬件曲线",
        "Use the active user's local console for power changes" => {
            "请在当前用户的本机控制台更改电源设置"
        }
        "Use the internal display only before changing its settings" => {
            "更改内屏设置前，请断开外接显示器，仅使用内屏"
        }
        "Wait for the discrete GPU to enter runtime suspend" => "请等待独显进入运行时挂起状态",
        "Windows power policy access denied" => "没有权限更改 Windows 电源策略",
        "Windows rejected the power policy update" => "Windows 拒绝更新电源策略",
        _ => return with_identifier(source).map(Cow::Owned),
    }))
}

fn with_identifier(source: &str) -> Option<String> {
    if let Some(setting) = source.strip_prefix("BIOS ") {
        if let Some(key) = setting.strip_suffix(" verified after restart") {
            return Some(format!("重启后已验证 BIOS 设置 {key}"));
        }
        if let Some(key) = setting.strip_suffix(" did not match the requested value after restart")
        {
            return Some(format!("重启后 BIOS 设置 {key} 与请求值不符"));
        }
    }
    if let Some(device) =
        source.strip_suffix(" curve or controller changed. Review the STRIX recovery record")
    {
        return Some(format!(
            "{device} 的曲线或控制器已变化，请检查 STRIX 恢复记录"
        ));
    }
    if let Some(battery) = source.strip_suffix(" charge settings changed externally") {
        return Some(format!("{battery} 的充电设置已被外部修改"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::translate;

    #[test]
    fn keeps_firmware_keys_and_channel_ids_intact() {
        for (source, expected) in [
            (
                "BIOS WakeOnLAN verified after restart",
                "重启后已验证 BIOS 设置 WakeOnLAN",
            ),
            (
                "BIOS TrackPoint did not match the requested value after restart",
                "重启后 BIOS 设置 TrackPoint 与请求值不符",
            ),
            (
                "chassis-fan-1 curve or controller changed. Review the STRIX recovery record",
                "chassis-fan-1 的曲线或控制器已变化，请检查 STRIX 恢复记录",
            ),
            (
                "BAT0 charge settings changed externally",
                "BAT0 的充电设置已被外部修改",
            ),
            ("Hardware writes disabled", "硬件写入已禁用"),
        ] {
            assert_eq!(translate(source).as_deref(), Some(expected));
        }
        assert!(translate("ROG STRIX B550-I GAMING").is_none());
        assert!(translate("BIOS WakeOnLAN").is_none());
    }
}
