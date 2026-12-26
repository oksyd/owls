use std::ffi::{OsStr, OsString};

use osarg::{Arg, Parser};

use super::*;
use crate::{cli::completions::SHELLS, providers::mock::SCENARIOS};

#[derive(Debug)]
pub(crate) enum Message {
    Help(&'static str),
    Version,
    Invalid {
        path: &'static str,
        en: String,
        zh: String,
    },
}

impl From<osarg::Error> for Message {
    fn from(error: osarg::Error) -> Self {
        use osarg::ErrorKind::*;
        let reason = match error.kind() {
            UnexpectedArgument => "无法识别的参数",
            UnexpectedPositional => "多余的位置参数",
            MissingArgument => "缺少必填参数",
            MissingValue => "缺少参数值",
            UnexpectedValue => "此选项不接受参数值",
            InvalidValue => "参数值无效",
            InvalidUtf8 => "参数不是有效的 UTF-8 文本",
            InvalidOptionName => "选项名无效或不符合 UTF-8 编码",
            ValueUnavailable => "无法读取参数值",
            _ => "参数错误",
        };
        let zh = match error.argument() {
            Some(arg) => format!("{reason}：{}", arg.display()),
            None => reason.into(),
        };
        Self::invalid(error.to_string(), zh)
    }
}

impl Message {
    pub(super) fn invalid(en: impl Into<String>, zh: impl Into<String>) -> Self {
        Self::Invalid {
            path: "",
            en: en.into(),
            zh: zh.into(),
        }
    }

    fn missing_command() -> Self {
        Self::invalid("Choose a subcommand", "请指定子命令")
    }

    // Keep the command path from the same scan that produced the error.
    // JSON always uses the English protocol even if --json came last.
    pub(in crate::cli) fn render(self, chinese: bool) -> std::result::Result<String, String> {
        match self {
            Self::Help(path) => Ok(usage::help(path, chinese)),
            Self::Version => Ok(concat!("owls ", env!("CARGO_PKG_VERSION"), "\n").into()),
            Self::Invalid { path, en, zh } => Err(usage::diagnostic(
                path,
                if chinese { &zh } else { &en },
                chinese,
            )),
        }
    }
}

type Result<T> = std::result::Result<T, Message>;

#[derive(Default)]
struct Arguments {
    path: &'static str,
    help: bool,
    values: Vec<OsString>,
    flags: Vec<(&'static str, OsString)>,
    pending: Option<&'static str>,
}

fn text(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| Message::invalid("Expected UTF-8 text", "请输入 UTF-8 文本"))
}

fn number<T>(name: &str, value: &str, min: T, max: T) -> Result<T>
where
    T: Copy + Ord + std::str::FromStr + std::fmt::Display,
{
    value
        .parse()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| {
            Message::invalid(
                format!("Expected an integer from {min} to {max} for {name}, got '{value}'"),
                format!("请为 {name} 输入 {min} 到 {max} 之间的整数，当前输入为“{value}”"),
            )
        })
}

impl Arguments {
    // Incomplete input is also useful to shell completion. Only finish() can
    // turn it into a command, after validating required values and conflicts.
    fn scan(&mut self, args: impl Iterator<Item = OsString>) -> Result<()> {
        let mut parser = Parser::new(args);
        while let Some(arg) = parser.next()? {
            match arg {
                Arg::Short('h') | Arg::Long("help") => {
                    parser.check_flag()?;
                    return Err(Message::Help(self.path));
                }
                Arg::Short('V') | Arg::Long("version") if self.path.is_empty() => {
                    parser.check_flag()?;
                    return Err(Message::Version);
                }
                Arg::Long(name) => {
                    let Some((name, label, _)) = usage::options(self.path).find(|o| o.0 == name)
                    else {
                        return Err(arg.unexpected().into());
                    };
                    if self.has(name) {
                        return Err(Message::invalid(
                            format!("Option --{name} cannot be used twice"),
                            format!("选项 --{name} 不能重复使用"),
                        ));
                    }
                    let value = if label.is_empty() {
                        parser.check_flag()?;
                        OsString::new()
                    } else if let Some(value) = parser.os_string_opt()? {
                        if value.is_empty() {
                            return Err(Message::invalid(
                                format!("Option --{name} requires {label}"),
                                format!("请为选项 --{name} 指定 {label}"),
                            ));
                        }
                        value
                    } else {
                        self.pending = Some(name);
                        break;
                    };
                    self.flags.push((name, value));
                }
                Arg::Value(value) => {
                    if usage::children(self.path).next().is_some() {
                        let word = value.to_str()?;
                        if word == "help" && !self.help {
                            self.help = true;
                            continue;
                        }
                        let child = usage::child(self.path, word).ok_or_else(|| {
                            if let Some(candidate) = usage::suggestion(self.path, word) {
                                return Message::invalid(
                                    format!(
                                        "Unknown command '{word}'. Did you mean '{candidate}'?"
                                    ),
                                    format!("未知命令“{word}”。您要输入的是“{candidate}”吗？"),
                                );
                            }
                            Message::invalid(
                                format!("Unknown command '{word}'"),
                                format!("未知命令“{word}”"),
                            )
                        })?;
                        self.path = child;
                    } else if self.help {
                        return Err(value.unexpected().into());
                    } else {
                        self.values.push(value.to_os_string());
                    }
                }
                other => return Err(other.unexpected().into()),
            }
        }
        Ok(())
    }

    fn flag(&self, name: &str) -> Option<&OsStr> {
        self.flags
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, v)| v.as_os_str())
    }

    fn has(&self, name: &str) -> bool {
        self.flag(name).is_some()
    }

    fn option(&self, name: &str) -> Result<Option<&str>> {
        self.flag(name).map(text).transpose()
    }

    fn integer(&self, name: &str, max: u64) -> Result<Option<u64>> {
        self.option(name)?
            .map(|s| number(&format!("--{name}"), s, 1, max))
            .transpose()
    }

    fn sampling(&self) -> Result<Sampling> {
        Ok(Sampling {
            interval: self.integer("interval", 86400)?.unwrap_or(1),
            count: self.integer("count", u64::MAX)?,
        })
    }

    fn daemon(&self) -> Result<crate::daemon::Options> {
        let mock = self.option("mock")?;
        if mock.is_some_and(|s| !SCENARIOS.contains(&s)) {
            return Err(Message::invalid(
                "Unknown simulation. See 'owls daemon --help' for scenarios",
                "未知模拟场景。运行 'owls daemon --help' 查看可用场景",
            ));
        }
        if mock.is_some() && self.has("allow-writes") {
            return Err(Message::invalid(
                "--mock conflicts with --allow-writes",
                "--mock 与 --allow-writes 不能同时使用",
            ));
        }
        #[cfg(windows)]
        if self.has("service") && self.flags.len() != 1 {
            return Err(Message::invalid(
                "--service cannot be combined with other options",
                "--service 不能与其他选项同时使用",
            ));
        }
        Ok(crate::daemon::Options {
            mock: mock.map(str::to_owned),
            allow_writes: self.has("allow-writes"),
            config: self.flag("config").map(PathBuf::from),
            #[cfg(windows)]
            service: self.has("service"),
        })
    }

    fn output(&self) -> Result<PathBuf> {
        self.flag("output").map(PathBuf::from).ok_or_else(|| {
            Message::invalid(
                "Expected --output <FILE>",
                "请用 --output <FILE> 指定输出文件",
            )
        })
    }

    fn quantity<T: Copy + Ord + std::str::FromStr + std::fmt::Display>(
        &self,
        index: usize,
        min: T,
        max: T,
    ) -> Result<T> {
        let label = usage::entry(self.path)
            .1
            .split_ascii_whitespace()
            .nth(index)
            .expect("registered operand");
        number(label, self.value(index)?, min, max)
    }

    fn limit(&self) -> Result<Option<u16>> {
        match self.value(0)? {
            "default" => Ok(None),
            _ => self.quantity(0, 0, u16::MAX).map(Some),
        }
    }

    fn value(&self, i: usize) -> Result<&str> {
        text(&self.values[i])
    }

    fn toggle(&self) -> Result<Toggle> {
        match self.value(0)? {
            "status" => Ok(Toggle::Status),
            "enable" => Ok(Toggle::Enable),
            "disable" => Ok(Toggle::Disable),
            _ => Err(Message::invalid(
                "Expected status, enable or disable",
                "请选择 status、enable 或 disable",
            )),
        }
    }

    fn optional_value(&self) -> Result<Option<&str>> {
        self.values.first().map(|s| text(s)).transpose()
    }

    fn group(&self) -> Result<Option<Group>> {
        match self.optional_value()? {
            None => Ok(None),
            Some("cpu") => Ok(Some(Group::Cpu)),
            Some("gpu") => Ok(Some(Group::Gpu)),
            Some("memory") => Ok(Some(Group::Memory)),
            _ => Err(Message::invalid(
                "Expected cpu, gpu or memory",
                "请选择 cpu、gpu 或 memory",
            )),
        }
    }

    fn finish(self) -> Result<Cli> {
        if let Some(name) = self.pending {
            return Err(Message::invalid(
                format!("Missing value for --{name}"),
                format!("选项 --{name} 缺少参数值"),
            ));
        }
        if self.help {
            return Err(Message::Help(self.path));
        }
        // Client flags may precede a command. Recheck their scope now that
        // daemon and ui are known, including explicitly supplied defaults.
        if self
            .flags
            .iter()
            .any(|(name, _)| !usage::options(self.path).any(|o| o.0 == *name))
        {
            return Err(Message::invalid(
                "Client options cannot be used with daemon or ui",
                "daemon 和 ui 不支持客户端选项",
            ));
        }
        if self.has("quiet") && self.has("verbose") {
            return Err(Message::invalid(
                "--quiet conflicts with --verbose",
                "--quiet 与 --verbose 不能同时使用",
            ));
        }
        let options = Options {
            json: self.has("json"),
            quiet: self.has("quiet"),
            verbose: self.has("verbose"),
            dry_run: self.has("dry-run"),
            device: self.option("device")?.map(str::to_owned),
            timeout: self.integer("timeout", 300)?.unwrap_or(5),
            yes: self.has("yes"),
        };
        let command = if self.path.is_empty() {
            None
        } else {
            Some(decode(&self)?)
        };
        Ok(Cli { command, options })
    }
}

impl Cli {
    pub(crate) fn try_parse_from(
        args: impl IntoIterator<Item = impl Into<OsString>>,
    ) -> Result<Self> {
        let mut input = Arguments::default();
        let scanned = input.scan(args.into_iter().skip(1).map(Into::into));
        let command = input.path;
        scanned
            .and_then(|()| input.finish())
            .map_err(|mut message| {
                if let Message::Invalid { path, .. } = &mut message {
                    *path = command;
                }
                message
            })
    }
}

pub(in crate::cli) fn complete(args: impl Iterator<Item = OsString>) -> Vec<String> {
    let mut input = Arguments::default();
    if input.scan(args).is_err() {
        return Vec::new();
    };
    if let Some(name) = input.pending {
        return if name == "mock" {
            SCENARIOS.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
    }
    if input.path == "profile import" && input.values.is_empty() {
        return Vec::new();
    }
    let mut words: Vec<_> = usage::command_names(input.path)
        .map(str::to_owned)
        .collect();
    if input.help {
        return words;
    }
    if !words.is_empty() {
        words.push("help".into());
    }
    if input.values.is_empty() {
        words.extend(usage::choices(input.path).iter().map(|s| s.to_string()));
    }
    words.extend(
        usage::options(input.path)
            .filter(|o| !input.has(o.0))
            .map(|o| format!("--{}", o.0)),
    );
    words.push("--help".into());
    if input.path.is_empty() {
        words.push("--version".into());
    }
    words
}

// Keep argument counts, help and completion in sync with each command.
// Only optional operands use brackets. Required operands use angle brackets.
macro_rules! commands {
    ($a:ident; $($(#[$attr:meta])* $path:literal, $usage:literal, $en:literal, $zh:literal => $command:expr;)*) => {
        pub(super) const COMMANDS: &[usage::Row] = &[
            $($(#[$attr])* ($path, $usage, ($en, $zh)),)*
        ];

        fn decode($a: &Arguments) -> Result<Command> {
            let (_, usage, _) = usage::entry($a.path);
            let maximum = usage.split_ascii_whitespace().count();
            let minimum = if usage.starts_with('[') || usage == "<COMMAND>" { 0 } else { maximum };
            if !(minimum..=maximum).contains(&$a.values.len()) {
                let received = $a.values.len();
                return Err(if received < minimum {
                    let missing = usage.split_ascii_whitespace().skip(received).collect::<Vec<_>>().join(" ");
                    Message::invalid(format!("Missing {missing}"), format!("缺少参数 {missing}"))
                } else {
                    let extra = $a.values[maximum].to_string_lossy();
                    Message::invalid(format!("Unexpected argument '{extra}'"), format!("多余的参数“{extra}”"))
                });
            }
            Ok(match $a.path {
                $($(#[$attr])* $path => $command,)*
                _ => unreachable!("only known commands can be selected"),
            })
        }
    };
}

macro_rules! sub {
    ($name:ident, $action:expr) => {
        Command::$name {
            action: Some($action),
        }
    };
}

commands! { a;
    "status", "", "Show an overview of this machine", "查看本机概览" => Command::Status;
    #[cfg(feature = "desktop")]
    "ui", "", "Open the desktop app", "打开托盘面板" => Command::Ui;
    "daemon", "", "Run the background service in this process (read-only by default)", "在当前进程运行后台服务（默认只读）" => Command::Daemon(a.daemon()?);
    "info", "", "Show hardware and firmware information", "查看硬件和固件信息" => Command::Info;
    "devices", "", "List detected devices", "列出已检测到的设备" => Command::Devices;
    "capabilities", "", "List capabilities, permissions and allowed values", "列出可用功能、权限和允许的取值" => Command::Capabilities;
    "probe", "", "Rediscover devices", "重新检测设备" => Command::Probe;
    "monitor", "[GROUP]", "Stream live measurements until interrupted", "持续显示实时读数，直到手动停止" => Command::Monitor { group: a.group()?, sampling: a.sampling()? };
    "sensors", "", "Inspect sensor readings", "查看传感器读数" => Command::Sensors { action: None };
    "sensors list", "", "List sensors, optionally filtered by type", "列出传感器，可按类型筛选" => sub!(Sensors, Sensors::List { kind: a.option("type")?.map(str::to_owned) });
    "sensors watch", "", "Stream sensor readings", "持续显示传感器读数" => sub!(Sensors, Sensors::Watch(a.sampling()?));
    "board", "", "Inspect board and controllers", "查看主板和控制器" => Command::Board { action: None };
    "board info", "", "Show board information", "查看主板信息" => sub!(Board, Board::Info);
    "board sensors", "", "List board sensors", "列出主板传感器" => sub!(Board, Board::Sensors);
    "board controllers", "", "Show hardware controllers", "查看硬件控制器" => sub!(Board, Board::Controllers);
    "board fans", "", "List board fans", "列出主板风扇" => sub!(Board, Board::Fans);
    "board voltages", "", "Show voltage readings", "查看电压读数" => sub!(Board, Board::Voltages);
    "board firmware", "", "Inspect board firmware", "查看主板固件" => sub!(Board, Board::Firmware);
    "system", "", "Inspect or change native notebook settings", "查看或更改笔记本原生设置" => Command::System { action: None };
    "system list", "", "List supported settings", "列出支持的设置" => sub!(System, System::List);
    "system thermal", "<MODE>", "Set the ROG thermal profile (silent, balanced, turbo)", "选择 ROG 散热模式（silent、balanced、turbo）" => sub!(System, System::Thermal(a.value(0)?.into()));
    "system boot-sound", "<ACTION>", "Firmware startup sound", "控制开机音效" => sub!(System, System::BootSound { action: a.toggle()? });
    "system mcu-powersave", "<ACTION>", "Embedded controller power saving", "控制嵌入式控制器节能模式" => sub!(System, System::McuPowersave { action: a.toggle()? });
    "system lid-resume", "<ACTION>", "Resume when opening the lid", "控制开盖唤醒" => sub!(System, System::LidResume { action: a.toggle()? });
    "mode", "[MODE]", "Select a mode or Windows scheme ID reported by 'owls mode list'", "选择 'owls mode list' 列出的模式或 Windows 电源计划 ID" => Command::Mode { mode: a.optional_value()?.map(mode_name).transpose()? };
    "cpu", "", "Inspect CPU state or manage boost", "查看 CPU 状态或管理加速功能" => Command::Cpu { action: None };
    "cpu info", "", "Show CPU information", "查看 CPU 信息" => sub!(Cpu, Cpu::Info);
    "cpu power", "", "Show CPU power readings", "查看 CPU 功耗" => sub!(Cpu, Cpu::Power);
    "cpu limit", "<WATTS|default>", "Set a CPU power limit selected with --device", "设置 --device 指定的 CPU 功耗限制" => sub!(Cpu, Cpu::Limit(a.limit()?));
    "cpu limits", "", "Inspect CPU limits", "查看 CPU 限制" => sub!(Cpu, Cpu::Limits);
    "cpu boost", "<ACTION>", "Control CPU boost", "控制 CPU 加速" => sub!(Cpu, Cpu::Boost { action: a.toggle()? });
    "cpu reset", "", "Restore the default CPU boost policy", "恢复默认 CPU 加速策略" => sub!(Cpu, Cpu::Reset);
    "gpu", "", "Inspect graphics devices or select a mode", "查看显卡或选择显卡模式" => Command::Gpu { action: None };
    "gpu list", "", "List graphics adapters and supported controls", "列出显卡和支持的调节功能" => sub!(Gpu, Gpu::List);
    "gpu status", "", "Show active mode, switching policy and pending restart", "查看当前模式、切换策略和待重启的更改" => sub!(Gpu, Gpu::Status);
    "gpu processes", "", "List processes using the GPU (requires authorization)", "列出正在使用 GPU 的进程（需要授权）" => sub!(Gpu, Gpu::Processes);
    "gpu eco", "", "Integrated graphics only. Leave Ultimate via Standard first", "仅使用集显。从独显直连切换前，请先切回混合模式" => sub!(Gpu, Gpu::Eco);
    "gpu hybrid", "", "Use integrated and discrete graphics (alias: standard)", "同时使用集显和独显（别名 standard）" => sub!(Gpu, Gpu::Hybrid);
    "gpu discrete", "", "Connect AC power and restart (alias: ultimate)", "启用独显直连，需接通外部电源并重启（别名 ultimate）" => sub!(Gpu, Gpu::Discrete);
    "gpu auto", "", "Standard on AC power and Eco on battery (alias: optimized)", "接通电源时使用混合模式，电池供电时仅使用集显（别名 optimized）" => sub!(Gpu, Gpu::Auto);
    "gpu limit", "<WATTS|default>", "Set a GPU power limit selected with --device", "设置 --device 指定的 GPU 功耗限制" => sub!(Gpu, Gpu::Limit(a.limit()?));
    "gpu temperature", "<CELSIUS|default>", "Set the GPU temperature target", "设置 GPU 目标温度" => sub!(Gpu, Gpu::Temperature(a.limit()?));
    "gpu power", "", "Show GPU power readings", "查看 GPU 功耗" => sub!(Gpu, Gpu::Power);
    "fan", "", "Inspect fans, apply curves or return to automatic control", "查看风扇、应用转速曲线或恢复自动控制" => Command::Fan { action: None };
    "fan list", "", "List fans", "列出风扇" => sub!(Fan, Fan::List);
    "fan status", "", "Show fan status", "查看风扇状态" => sub!(Fan, Fan::Status);
    "fan custom", "", "Activate verified ASUS fan curves stored by the driver", "启用驱动中已验证的华硕风扇曲线" => sub!(Fan, Fan::Custom);
    "fan auto", "", "Restore automatic fan control", "恢复风扇自动控制" => sub!(Fan, Fan::Auto);
    "fan curve", "<COMMAND>", "Manage fan curves", "管理风扇曲线" => return Err(Message::missing_command());
    "fan curve list", "", "List fan curves", "列出风扇曲线" => sub!(Fan, Fan::Curve(Curve::List));
    "fan curve show", "<NAME>", "Show a fan curve", "查看风扇曲线" => sub!(Fan, Fan::Curve(Curve::Show { name: a.value(0)?.into() }));
    "fan curve apply", "<NAME>", "Apply a fan curve", "应用风扇曲线" => sub!(Fan, Fan::Curve(Curve::Apply { name: a.value(0)?.into() }));
    "fan curve reset", "", "Restore automatic control", "恢复自动控制" => sub!(Fan, Fan::Curve(Curve::Reset));
    "pump", "[VIEW]", "Inspect a pump or control a verified STRIX AIO header", "查看水泵状态或调节已验证的 STRIX 一体式水冷接口" => Command::Pump { view: match a.optional_value()? {
        None => None, Some("list") => Some(Pump::List), Some("status") => Some(Pump::Status),
        Some("boost") => Some(Pump::Boost), Some("auto") => Some(Pump::Auto),
        _ => return Err(Message::invalid("Expected list, status, boost or auto", "请选择 list、status、boost 或 auto")),
    } };
    "battery", "", "Inspect batteries and manage charge limits", "查看电池并管理充电限制" => Command::Battery { action: None };
    "battery list", "", "List batteries", "列出电池" => sub!(Battery, Battery::List);
    "battery health", "", "Show battery health", "查看电池健康状况" => sub!(Battery, Battery::Health);
    "battery limit", "<END>", "Set the upper charge limit in percent (1–100)", "设置充电上限百分比（1–100）" => sub!(Battery, Battery::Limit { end: a.quantity(0, 1, 100)? });
    "battery threshold", "<START> <END>", "Charge below START and stop at END, in percent", "电量低于 START 时开始充电，达到 END 时停止（百分比）" => sub!(Battery, Battery::Threshold {
        start: a.quantity(0, 0, 99)?, end: a.quantity(1, 1, 100)?,
    });
    "battery pause", "", "Inhibit charging without forcing a discharge", "暂停充电，不强制放电" => sub!(Battery, Battery::Pause);
    "battery resume", "", "Restore automatic charging", "恢复自动充电" => sub!(Battery, Battery::Resume);
    "battery full", "", "Temporarily allow a full charge", "临时允许充满电" => sub!(Battery, Battery::Full);
    "battery restore", "", "Cancel a temporary full charge", "取消临时充满电" => sub!(Battery, Battery::Restore);
    "light", "", "Manage supported lighting channels", "管理支持的灯光通道" => Command::Light { action: None };
    "light list", "", "List lighting channels", "列出灯光通道" => sub!(Light, Light::List);
    "light thinklight", "<ACTION>", "Switch the ThinkPad keyboard lamp", "开关 ThinkPad 键盘照明灯" => sub!(Light, Light::Thinklight { action: a.toggle()? });
    "light bar", "<ACTION>", "Switch a supported ASUS light bar", "开关受支持的华硕灯条" => sub!(Light, Light::Bar { action: a.toggle()? });
    "light on", "", "Switch the light on", "打开灯光" => sub!(Light, Light::On);
    "light off", "", "Switch the light off", "关闭灯光" => sub!(Light, Light::Off);
    "light brightness", "<LEVEL>", "Select an advertised brightness level", "选择设备支持的亮度档位" => sub!(Light, Light::Brightness { level: a.quantity(0, 0, u16::MAX)? });
    "light effect", "<NAME>", "Select a lighting effect", "选择灯效" => sub!(Light, Light::Effect { name: a.value(0)?.into() });
    "light color", "<RGB>", "Set RGB color (--device keyboard or motherboard)", "设置 RGB 颜色（--device keyboard 或 motherboard）" => sub!(Light, Light::Color { rgb: a.value(0)?.into() });
    "display", "", "Inspect displays or select a refresh rate", "查看显示设备或选择刷新率" => Command::Display { action: None };
    "display list", "", "List displays", "列出显示设备" => sub!(Display, Display::List);
    "display brightness", "<PERCENT>", "Set internal panel brightness (1–100)", "设置内置屏幕亮度（1–100）" => sub!(Display, Display::Brightness { percent: a.quantity(0, 1, 100)? });
    "display refresh", "<HZ>", "Select a rate. Native desktops require a second confirmation", "选择刷新率，在原生桌面环境下需再次确认" => sub!(Display, Display::Refresh { hz: a.quantity(0, 0, u16::MAX)? });
    "display overdrive", "<ACTION>", "Control panel overdrive", "控制面板响应加速" => sub!(Display, Display::Overdrive { action: a.toggle()? });
    "display privacy-guard", "<ACTION>", "Control the ThinkPad privacy screen", "控制 ThinkPad 防窥屏" => sub!(Display, Display::PrivacyGuard { action: a.toggle()? });
    "display auto-brightness", "<ACTION>", "Control automatic brightness", "控制自动亮度" => sub!(Display, Display::AutoBrightness { action: a.toggle()? });
    "display mini-led", "<MODE>", "Select a panel mode (0–2)", "选择面板模式（0–2）" => sub!(Display, Display::MiniLed { mode: a.quantity(0, 0, 2)? });
    "input", "", "Inspect or manage pointing devices", "查看或管理指向设备" => Command::Input { action: None };
    "input list", "", "List pointing devices", "列出指向设备" => sub!(Input, Input::List);
    "input touchpad", "<ACTION>", "Control the touchpad", "控制触控板" => sub!(Input, Input::Touchpad { action: a.toggle()? });
    "input trackpoint", "<COMMAND>", "Manage the TrackPoint", "管理 TrackPoint 指点杆" => return Err(Message::missing_command());
    "input trackpoint status", "", "Show TrackPoint status", "查看指点杆状态" => sub!(Input, Input::Trackpoint(TrackPoint::Status));
    "input trackpoint enable", "", "Enable the TrackPoint", "启用指点杆" => sub!(Input, Input::Trackpoint(TrackPoint::Enable));
    "input trackpoint disable", "", "Disable the TrackPoint", "禁用指点杆" => sub!(Input, Input::Trackpoint(TrackPoint::Disable));
    "input trackpoint sensitivity", "<LEVEL>", "Set sensitivity", "设置灵敏度" => sub!(Input, Input::Trackpoint(TrackPoint::Sensitivity { level: a.quantity(0, 0, u8::MAX)? }));
    "input trackpoint speed", "<LEVEL>", "Set speed", "设置速度" => sub!(Input, Input::Trackpoint(TrackPoint::Speed { level: a.quantity(0, 0, u8::MAX)? }));
    "input trackpoint press-to-select", "<ACTION>", "Control press-to-select", "控制按压选择" => sub!(Input, Input::Trackpoint(TrackPoint::PressToSelect { action: a.toggle()? }));
    "input trackpoint scroll", "<ACTION>", "Control middle-button scrolling in Plasma Wayland", "控制 Plasma Wayland 下的中键滚动" => sub!(Input, Input::Trackpoint(TrackPoint::Scroll { action: a.toggle()? }));
    "profile", "", "Manage hardware profiles", "管理硬件配置方案" => Command::Profile { action: None };
    "profile list", "", "List profiles", "列出配置方案" => sub!(Profile, Profile::List);
    "profile show", "<NAME>", "Show a profile", "查看配置方案" => sub!(Profile, Profile::Show { name: a.value(0)?.into() });
    "profile apply", "<NAME>", "Apply a profile", "应用配置方案" => sub!(Profile, Profile::Apply { name: a.value(0)?.into() });
    "profile export", "<NAME>", "Save a profile to a file", "将配置方案保存到文件" => sub!(Profile, Profile::Export { name: a.value(0)?.into(), output: a.output()? });
    "profile import", "<FILE>", "Import a profile from a file", "从文件导入配置方案" => sub!(Profile, Profile::Import { file: PathBuf::from(&a.values[0]) });
    "profile delete", "<NAME>", "Delete a profile", "删除配置方案" => sub!(Profile, Profile::Delete { name: a.value(0)?.into() });
    "automation", "", "Inspect or change automatic profile selection", "查看或更改配置方案的自动切换设置" => Command::Automation { action: None };
    "automation status", "", "Show automation status", "查看自动化状态" => sub!(Automation, Automation::Status);
    "automation list", "", "List rules", "列出规则" => sub!(Automation, Automation::List);
    "automation enable", "", "Enable automation", "启用自动化" => sub!(Automation, Automation::Enable);
    "automation disable", "", "Disable automation", "禁用自动化" => sub!(Automation, Automation::Disable);
    "automation pause", "", "Pause automation", "暂停自动化" => sub!(Automation, Automation::Pause);
    "automation resume", "", "Resume automation", "恢复自动化" => sub!(Automation, Automation::Resume);
    "automation history", "", "Show rule history", "查看规则执行历史" => sub!(Automation, Automation::History);
    "alert", "", "Inspect alerts or test notifications", "查看告警或测试通知" => Command::Alert { action: None };
    "alert list", "", "List alerts", "列出告警" => sub!(Alert, Alert::List);
    "alert history", "", "Show alert history", "查看告警历史" => sub!(Alert, Alert::History);
    "alert status", "", "Show alert status", "查看告警状态" => sub!(Alert, Alert::Status);
    "alert test", "", "Test notifications", "测试通知" => sub!(Alert, Alert::Test);
    "firmware", "", "Inspect firmware and request supported changes", "查看固件并请求更改支持的设置" => Command::Firmware { action: None };
    "firmware info", "", "Inspect firmware information", "查看固件信息" => sub!(Firmware, Firmware::Info);
    "firmware list", "", "List supported settings", "列出支持的设置" => sub!(Firmware, Firmware::List);
    "firmware pending", "", "Show pending changes", "查看待生效的更改" => sub!(Firmware, Firmware::Pending);
    "firmware get", "<KEY>", "Inspect a setting", "查看指定设置" => sub!(Firmware, Firmware::Get { key: a.value(0)?.into() });
    "firmware export", "", "Save settings to a file", "将设置保存到文件" => sub!(Firmware, Firmware::Export { output: a.output()? });
    "firmware set", "<KEY> <VALUE>", "Request a change with interactive confirmation", "在交互确认后更改设置" => sub!(Firmware, Firmware::Set { key: a.value(0)?.into(), value: a.value(1)?.into() });
    "service", "", "Check or manage the system service", "查看或管理系统服务" => Command::Service { action: None };
    "service status", "", "Show service status", "查看服务状态" => sub!(Service, Service::Status);
    "service start", "", "Start the service", "启动服务" => sub!(Service, Service::Start);
    "service stop", "", "Stop the service", "停止服务" => sub!(Service, Service::Stop);
    "service restart", "", "Restart the service", "重启服务" => sub!(Service, Service::Restart);
    "completions", "<SHELL>", "Generate a shell completion script", "生成 Shell 补全脚本" => Command::Completions { shell: SHELLS.iter().copied().find(|s| a.values[0] == *s).ok_or_else(|| {
        let shells = SHELLS.join(", ");
        Message::invalid(format!("Expected one of {shells}"), format!("请选择以下任一 Shell：{shells}"))
    })? };
    "doctor", "", "Diagnose hardware controls or export a redacted ZIP", "诊断硬件调节功能或导出脱敏 ZIP 报告" => Command::Doctor { export: a.flag("export").map(PathBuf::from) };
}
