use std::path::PathBuf;

mod parse;
mod usage;

pub(super) use parse::{Message, complete};

pub struct Cli {
    pub command: Option<Command>,
    pub options: Options,
}

pub struct Options {
    pub json: bool,
    pub quiet: bool,
    pub verbose: bool,
    pub dry_run: bool,
    pub device: Option<String>,
    pub timeout: u64,
    pub yes: bool,
}

const MODES: &[&str] = &[
    "list",
    "quiet",
    "balanced",
    "performance",
    "turbo",
    "custom",
    "low-power",
    "cool",
    "balanced-performance",
];

fn mode_name(name: &str) -> Result<String, Message> {
    if MODES.contains(&name)
        || name.strip_prefix("scheme-").is_some_and(|s| {
            s.len() == 32
                && s.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
    {
        Ok(name.to_owned())
    } else {
        Err(Message::invalid(
            "Choose a mode or Windows scheme ID reported by 'owls mode list'",
            "请选择 'owls mode list' 列出的模式或 Windows 电源计划 ID",
        ))
    }
}

#[derive(Default)]
pub enum Command {
    #[default]
    Status,
    #[cfg(feature = "desktop")]
    Ui,
    Daemon(crate::daemon::Options),
    Info,
    Devices,
    Capabilities,
    Probe,
    Monitor {
        group: Option<Group>,
        sampling: Sampling,
    },
    Sensors {
        action: Option<Sensors>,
    },
    Board {
        action: Option<Board>,
    },
    System {
        action: Option<System>,
    },
    Mode {
        mode: Option<String>,
    },
    Cpu {
        action: Option<Cpu>,
    },
    Gpu {
        action: Option<Gpu>,
    },
    Fan {
        action: Option<Fan>,
    },
    Pump {
        view: Option<Pump>,
    },
    Battery {
        action: Option<Battery>,
    },
    Light {
        action: Option<Light>,
    },
    Display {
        action: Option<Display>,
    },
    Input {
        action: Option<Input>,
    },
    Profile {
        action: Option<Profile>,
    },
    Automation {
        action: Option<Automation>,
    },
    Alert {
        action: Option<Alert>,
    },
    Firmware {
        action: Option<Firmware>,
    },
    Service {
        action: Option<Service>,
    },
    Completions {
        shell: &'static str,
    },
    Doctor {
        export: Option<PathBuf>,
    },
}

pub struct Sampling {
    pub interval: u64,
    pub count: Option<u64>,
}

#[derive(Clone, Copy)]
pub enum Group {
    Cpu,
    Gpu,
    Memory,
}

pub enum Sensors {
    List { kind: Option<String> },
    Watch(Sampling),
}

pub enum Board {
    Info,
    Sensors,
    Controllers,
    Fans,
    Voltages,
    Firmware,
}

pub enum Cpu {
    Info,
    Power,
    Limits,
    Limit(Option<u16>),
    Boost { action: Toggle },
    Reset,
}

#[derive(Clone, Copy)]
pub enum Toggle {
    Status,
    Enable,
    Disable,
}

pub enum Gpu {
    List,
    Status,
    Processes,
    Limit(Option<u16>),
    Temperature(Option<u16>),
    Eco,
    Hybrid,
    Discrete,
    Auto,
    Power,
}

pub enum Fan {
    List,
    Status,
    Auto,
    Custom,
    Curve(Curve),
}

pub enum Curve {
    List,
    Show { name: String },
    Apply { name: String },
    Reset,
}

#[derive(Clone, Copy)]
pub enum Pump {
    List,
    Status,
    Boost,
    Auto,
}

pub enum Battery {
    List,
    Health,
    Limit { end: u8 },
    Threshold { start: u8, end: u8 },
    Pause,
    Resume,
    Full,
    Restore,
}

pub enum Light {
    List,
    Thinklight { action: Toggle },
    Bar { action: Toggle },
    On,
    Off,
    Brightness { level: u16 },
    Effect { name: String },
    Color { rgb: String },
}

pub enum System {
    List,
    Thermal(String),
    BootSound { action: Toggle },
    McuPowersave { action: Toggle },
    LidResume { action: Toggle },
}

pub enum Display {
    List,
    Brightness { percent: u8 },
    Refresh { hz: u16 },
    Overdrive { action: Toggle },
    PrivacyGuard { action: Toggle },
    AutoBrightness { action: Toggle },
    MiniLed { mode: u8 },
}

pub enum Input {
    List,
    Trackpoint(TrackPoint),
    Touchpad { action: Toggle },
}

pub enum TrackPoint {
    Status,
    Enable,
    Disable,
    Sensitivity { level: u8 },
    Speed { level: u8 },
    PressToSelect { action: Toggle },
    Scroll { action: Toggle },
}

pub enum Profile {
    List,
    Show { name: String },
    Apply { name: String },
    Export { name: String, output: PathBuf },
    Import { file: PathBuf },
    Delete { name: String },
}

pub enum Automation {
    Status,
    List,
    Enable,
    Disable,
    Pause,
    Resume,
    History,
}

pub enum Alert {
    List,
    History,
    Status,
    Test,
}

pub enum Firmware {
    Info,
    List,
    Pending,
    Get { key: String },
    Export { output: PathBuf },
    Set { key: String, value: String },
}

pub enum Service {
    Status,
    Start,
    Stop,
    Restart,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_overview() {
        let cli = Cli::try_parse_from(["owls"]).unwrap();
        assert!(cli.command.is_none());
        assert!(!cli.options.yes);
        assert_eq!(cli.options.timeout, 5);
    }

    #[test]
    fn every_command_is_reachable_from_help_and_accepts_its_operands() {
        for &(path, operands, (en, zh)) in parse::COMMANDS {
            let mut args = vec!["owls"];
            args.extend(path.split_whitespace());
            for (chinese, title, usage) in [(false, en, "Usage: "), (true, zh, "用法：")] {
                let help = Cli::try_parse_from(args.iter().copied().chain(["--help"]))
                    .err()
                    .unwrap()
                    .render(chinese)
                    .unwrap();
                assert!(
                    help.starts_with(&format!("{title}\n\n{usage}owls {path} ")),
                    "{path}"
                );
            }
            if operands == "<COMMAND>" {
                assert!(Cli::try_parse_from(args).is_err());
                continue;
            }
            if path.ends_with(" export") {
                args.extend(["--output", "test.toml"]);
            }
            for operand in operands.split_whitespace() {
                args.push(match operand {
                    "<ACTION>" => "status",
                    "<SHELL>" => "bash",
                    "[GROUP]" => "cpu",
                    "[VIEW]" => "list",
                    "[MODE]" => "balanced",
                    "<END>" => "80",
                    _ => "1",
                });
            }
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
            args.push("extra");
            assert!(Cli::try_parse_from(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn translated_help_keeps_flags_paths_and_operands_intact() {
        let help = Cli::try_parse_from(["owls", "help", "profile", "export"])
            .err()
            .unwrap()
            .render(true)
            .unwrap();
        assert!(help.contains("用法：owls profile export [选项] --output <FILE> <NAME>"));
        assert!(help.contains("输出文件（必填）"));
        assert!(help.contains("--dry-run"));
        assert!(help.contains("预览更改"));
        assert_eq!(
            usage::help("gpu", false).lines().nth(2),
            Some("Usage: owls gpu [OPTIONS] [COMMAND]")
        );
        assert!(usage::help("gpu", true).contains("别名 ultimate"));
    }

    #[test]
    fn help_and_completion_share_operands_commands_and_choices() {
        for chinese in [false, true] {
            assert!(usage::help("battery", chinese).contains("threshold <START> <END>"));
            assert!(usage::help("profile", chinese).contains("export --output <FILE> <NAME>"));
            assert!(usage::help("fan", chinese).contains("curve <COMMAND>"));
            assert!(usage::help("gpu", chinese).contains("owls gpu eco --dry-run"));
        }
        let options = complete(["system", "thermal"].into_iter().map(Into::into));
        for mode in ["silent", "balanced", "turbo"] {
            assert!(options.iter().any(|name| name == mode));
            assert!(usage::help("system thermal", true).contains(mode));
        }
    }

    #[test]
    fn errors_are_local_to_the_failed_command_and_do_not_rewrite_input() {
        for (args, usage, hint) in [
            (
                "owls input trackpoint",
                "input trackpoint",
                "press-to-select",
            ),
            ("owls fan curve aply", "fan curve", "apply"),
            ("owls cpu boost", "cpu boost", "status, enable, disable"),
            ("owls battery threshold 80", "battery threshold", "<END>"),
            (
                "owls display brightness 105",
                "display brightness",
                "<PERCENT>",
            ),
            ("owls gpu eco --timeout 0", "gpu eco", "--timeout"),
            (
                "owls profile export conf",
                "profile export",
                "--output <FILE>",
            ),
        ] {
            for chinese in [false, true] {
                let error = Cli::try_parse_from(args.split_whitespace())
                    .err()
                    .unwrap()
                    .render(chinese)
                    .unwrap_err();
                assert!(error.contains(&format!("owls {usage} --help")), "{error}");
                assert!(
                    error.contains(hint) && !error.contains("owls --help"),
                    "{error}"
                );
            }
        }
        assert_eq!(usage::suggestion("", "gup"), Some("gpu"));
        assert_eq!(usage::suggestion("gpu", "optimzed"), Some("optimized"));
        assert_eq!(usage::suggestion("cpu", "limi"), Some("limit"));
        assert_eq!(usage::suggestion("gpu", "限功耗"), None);
        let error = Cli::try_parse_from(["owls", "gpu", "ec\x1b[0m"])
            .err()
            .unwrap()
            .render(false)
            .unwrap_err();
        assert!(!error.contains('\x1b'));
    }

    #[test]
    fn invalid_arguments_keep_their_original_values_in_both_languages() {
        for (args, en, zh) in [
            ("owls bad", "Unknown command 'bad'", "未知命令“bad”"),
            (
                "owls --bad",
                "unexpected argument: --bad",
                "无法识别的参数：--bad",
            ),
            (
                "owls --timeout 301",
                "Expected an integer from 1 to 300 for --timeout, got '301'",
                "请为 --timeout 输入 1 到 300 之间的整数，当前输入为“301”",
            ),
            (
                "owls --device",
                "Missing value for --device",
                "选项 --device 缺少参数值",
            ),
            ("owls battery limit", "Missing <END>", "缺少参数 <END>"),
        ] {
            for (chinese, expected) in [(false, en), (true, zh)] {
                let error = Cli::try_parse_from(args.split_whitespace())
                    .err()
                    .unwrap()
                    .render(chinese)
                    .unwrap_err();
                assert_eq!(error.lines().next(), Some(expected), "{args}");
            }
        }
    }

    #[test]
    fn attached_values_aliases_and_option_boundaries() {
        let cli =
            Cli::try_parse_from(["owls", "gpu", "--timeout=300", "ultimate", "--device=gpu0"])
                .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Gpu {
                action: Some(Gpu::Discrete)
            })
        ));
        assert_eq!(cli.options.timeout, 300);
        assert_eq!(cli.options.device.as_deref(), Some("gpu0"));
        let cli = Cli::try_parse_from(["owls", "profile", "show", "--", "--json"]).unwrap();
        assert!(!cli.options.json);
        assert!(
            matches!(cli.command, Some(Command::Profile {action: Some(Profile::Show {name})}) if name == "--json")
        );
    }

    #[cfg(unix)]
    #[test]
    fn profile_paths_preserve_non_utf8_bytes() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let path = OsString::from_vec(b"profile-\xff.toml".to_vec());
        let args = [
            "owls".into(),
            "profile".into(),
            "import".into(),
            path.clone(),
        ];
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(
            matches!(cli.command, Some(Command::Profile {action: Some(Profile::Import {file})}) if file.as_os_str() == path)
        );
    }

    #[test]
    fn globals_work_on_either_side_of_nested_commands() {
        let cli = Cli::try_parse_from([
            "owls",
            "--json",
            "fan",
            "curve",
            "apply",
            "silent",
            "--device",
            "cpu-fan",
            "--dry-run",
            "--timeout",
            "10",
        ])
        .unwrap();
        assert!(cli.options.json && cli.options.dry_run);
        assert_eq!(cli.options.timeout, 10);
        assert_eq!(cli.options.device.as_deref(), Some("cpu-fan"));
        assert!(matches!(
            cli.command,
            Some(Command::Fan {
                action: Some(Fan::Curve(Curve::Apply { .. }))
            })
        ));
    }

    #[test]
    fn reject_malformed_input_before_connecting() {
        for args in [
            "monitor --count 0",
            "sensors watch --interval 0",
            "battery limit 101",
            "battery threshold -10 80",
            "mode maximum",
            "mode scheme-01234",
            "fan curve apply",
            "profile import",
            "service exec",
            "firmware set",
            "status --timeout 0",
            "--quiet --verbose",
            "--timeout=301 status",
            "--json=false",
            "--device --dry-run",
            "--timeout 5 daemon",
            "daemon --mock invalid",
            "daemon --mock rog --allow-writes",
            "daemon --config --allow-writes",
            "daemon --json",
            "status --mock rog",
            "status --timeout 1 --timeout 2",
            "sensors --count 4",
            "profile export name",
            "profile import --output test",
            "firmware export --output=",
            "display refresh 65536",
            "monitor --interval 86401",
            "completions unknown",
        ] {
            let cli = Cli::try_parse_from(std::iter::once("owls").chain(args.split_whitespace()));
            assert!(cli.is_err(), "{args}");
        }
    }
}
