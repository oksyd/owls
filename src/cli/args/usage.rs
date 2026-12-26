use super::parse::COMMANDS;
use crate::{cli::completions::SHELLS, providers::mock::SCENARIOS};
use std::fmt::Write;

type Description = (&'static str, &'static str);
pub(super) type Row = (&'static str, &'static str, Description);

const CLIENT: &[Row] = &[
    (
        "json",
        "",
        (
            "Emit versioned JSON, one object per reading",
            "输出带版本号的 JSON，每次读数对应一个对象",
        ),
    ),
    (
        "quiet",
        "",
        ("Suppress nonessential text", "仅显示必要信息"),
    ),
    (
        "verbose",
        "",
        (
            "Include total elapsed time on stderr",
            "在标准错误流中显示总耗时",
        ),
    ),
    ("no-color", "", ("Disable terminal colors", "禁用终端颜色")),
    (
        "dry-run",
        "",
        (
            "Preview the change without applying or exporting it",
            "预览更改，不执行也不导出",
        ),
    ),
    (
        "device",
        "<ID>",
        (
            "Select a device by its reported identifier",
            "按设备报告的标识符选择设备",
        ),
    ),
    (
        "timeout",
        "<SECONDS>",
        (
            "Request timeout (1–300, default 5)",
            "请求超时秒数（1–300，默认 5）",
        ),
    ),
    (
        "yes",
        "",
        (
            "Accept optional prompts. Firmware and manual-only controls still require a terminal",
            "自动接受可选提示。固件及仅限手动调节的项目仍需在终端确认",
        ),
    ),
];

const DAEMON: &[Row] = &[
    (
        "mock",
        "<SCENARIO>",
        (
            "Use a simulation on the session bus (OWLS_SESSION=1 for clients)",
            "在会话总线上使用模拟设备（客户端需设置 OWLS_SESSION=1）",
        ),
    ),
    (
        "allow-writes",
        "",
        (
            "Allow authorized writes to verified hardware controls",
            "允许向已验证的硬件控制项执行经授权的写入",
        ),
    ),
    (
        "config",
        "<FILE>",
        (
            "Service configuration. Mock sessions default to memory only",
            "指定服务配置文件。模拟会话默认仅在内存中保存配置",
        ),
    ),
    #[cfg(windows)]
    (
        "service",
        "",
        (
            "Run under the Windows Service Control Manager",
            "由 Windows 服务控制管理器运行",
        ),
    ),
];

pub(super) fn options(path: &str) -> impl Iterator<Item = Row> {
    let local: &[Row] = match path {
        "daemon" => DAEMON,
        "monitor" | "sensors watch" => &[
            (
                "interval",
                "<SECONDS>",
                (
                    "Seconds between readings (1–86400, default 1)",
                    "采样间隔秒数（1–86400，默认 1）",
                ),
            ),
            ("count", "<N>", ("Stop after N readings", "采样 N 次后停止")),
        ],
        "sensors list" => &[(
            "type",
            "<TYPE>",
            (
                "Filter by sensor type, e.g. temperature, voltage or power",
                "按传感器类型筛选，如 temperature、voltage 或 power",
            ),
        )],
        "profile export" | "firmware export" => &[(
            "output",
            "<FILE>",
            ("Destination file (required)", "输出文件（必填）"),
        )],
        "doctor" => &[(
            "export",
            "<FILE>",
            (
                "New ZIP with hardware models and control status. Local --json output includes details",
                "将硬件型号与调节状态保存到新 ZIP 文件。本地 --json 输出包含完整详情",
            ),
        )],
        _ => &[],
    };
    let global = if matches!(path, "daemon" | "ui") {
        &[]
    } else {
        CLIENT
    };
    local.iter().chain(global).copied()
}

pub(super) fn entry(path: &str) -> Row {
    if path.is_empty() {
        return (
            "",
            "",
            ("Monitor and control local hardware", "监控和调节本机硬件"),
        );
    }
    *COMMANDS
        .iter()
        .find(|c| c.0 == path)
        .expect("known command")
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once(' ').unwrap_or(("", path))
}

pub(super) fn children(path: &str) -> impl Iterator<Item = (&'static str, Row)> {
    COMMANDS.iter().filter_map(move |&row| {
        let (parent, word) = split(row.0);
        (path == parent).then_some((word, row))
    })
}

pub(super) fn command_names(path: &str) -> impl Iterator<Item = &'static str> {
    let aliases = if path == "gpu" { GPU_ALIASES } else { &[] };
    children(path)
        .map(|(name, _)| name)
        .chain(aliases.iter().map(|a| a.0))
}

// Suggest a single edit or a transposed pair only when the match is unique.
// Suggestions never affect argument decoding or execute a different command.
pub(super) fn suggestion(path: &str, word: &str) -> Option<&'static str> {
    if !word.is_ascii() || word.len() < 2 {
        return None;
    }
    let mut matches = command_names(path).filter(|candidate| {
        let prefix = word.bytes().zip(candidate.bytes()).take_while(|(a, b)| a == b).count();
        let a = &word.as_bytes()[prefix..];
        let b = &candidate.as_bytes()[prefix..];
        a.get(1..) == Some(b)
            || b.get(1..) == Some(a)
            || (!a.is_empty() && a.get(1..) == b.get(1..))
            || matches!((a,b), ([x,y,tail @ ..], [v,w,rest @ ..]) if x == w && y == v && tail == rest)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

const GPU_ALIASES: &[(&str, &str)] = &[
    ("standard", "hybrid"),
    ("ultimate", "discrete"),
    ("optimized", "auto"),
];

pub(super) fn child(path: &str, word: &str) -> Option<&'static str> {
    let word = if path == "gpu" {
        GPU_ALIASES
            .iter()
            .find(|alias| alias.0 == word)
            .map_or(word, |a| a.1)
    } else {
        word
    };
    COMMANDS
        .iter()
        .find(|c| split(c.0) == (path, word))
        .map(|c| c.0)
}

pub(super) fn choices(path: &str) -> &'static [&'static str] {
    match path {
        "completions" => SHELLS,
        "monitor" => &["cpu", "gpu", "memory"],
        "pump" => &["list", "status", "boost", "auto"],
        "mode" => super::MODES,
        "system thermal" => &["silent", "balanced", "turbo"],
        "display mini-led" => &["0", "1", "2"],
        _ if entry(path).1 == "<ACTION>" => &["status", "enable", "disable"],
        _ => &[],
    }
}

fn invocation(path: &str) -> String {
    format!("owls {path}").trim_end().to_owned()
}

fn operands(path: &str) -> String {
    let mut args = String::new();
    if matches!(path, "profile export" | "firmware export") {
        args.push_str(" --output <FILE>");
    }
    let operand = entry(path).1;
    if !operand.is_empty() {
        write!(args, " {operand}").unwrap();
    }
    args
}

fn synopsis(path: &str, chinese: bool) -> String {
    let mut args = operands(path);
    if args.is_empty() && children(path).next().is_some() {
        args.push_str(if chinese { " [命令]" } else { " [COMMAND]" });
    }
    let name = invocation(path);
    if chinese {
        format!("用法：{name} [选项]{args}")
    } else {
        format!("Usage: {name} [OPTIONS]{args}")
    }
}

pub(super) fn diagnostic(path: &str, reason: &str, chinese: bool) -> String {
    let mut out = reason.replace(char::is_control, " ");
    if !path.is_empty() {
        write!(out, "\n\n{}", synopsis(path, chinese)).unwrap();
        let choices = choices(path);
        if !choices.is_empty() {
            write!(out, "\n{}  {}", entry(path).1, choices.join(", ")).unwrap();
        } else {
            let commands = command_names(path).collect::<Vec<_>>();
            if !commands.is_empty() {
                let label = if chinese { "子命令" } else { "Commands" };
                write!(out, "\n{label}  {}", commands.join(", ")).unwrap();
            }
        }
    }
    let name = invocation(path);
    if chinese {
        write!(out, "\n\n运行 '{name} --help' 查看用法。").unwrap();
    } else {
        write!(out, "\n\nRun '{name} --help' for usage.").unwrap();
    }
    out
}

fn examples(path: &str) -> &'static [&'static str] {
    match path {
        "" => &[
            "owls status",
            "owls capabilities",
            "owls doctor",
            "owls help gpu",
            "owls mode balanced --dry-run",
        ],
        "doctor" => &["owls doctor", "owls doctor --export owls-diagnostic.zip"],
        "capabilities" => &["owls devices", "owls capabilities --device system"],
        "gpu" => &[
            "owls gpu status",
            "owls gpu processes",
            "owls gpu eco --dry-run",
        ],
        "battery" => &[
            "owls battery list",
            "owls battery threshold 40 80 --device BAT0 --dry-run",
        ],
        "fan" | "fan curve" => &[
            "owls fan list",
            "owls fan curve list",
            "owls fan auto --device cpu-fan --dry-run",
        ],
        "display" => &["owls display list", "owls display refresh 60 --dry-run"],
        "firmware" => &["owls firmware list", "owls firmware pending"],
        "profile" => &["owls profile list", "owls profile apply balanced --dry-run"],
        _ => &[],
    }
}

pub(super) fn help(path: &str, chinese: bool) -> String {
    let tr = |(en, zh): Description| if chinese { zh } else { en };
    let (_, label, about) = entry(path);
    let mut out = format!("{}\n\n{}", tr(about), synopsis(path, chinese));
    if children(path).next().is_some() {
        out.push_str(tr(("\n\nCommands:\n", "\n\n命令：\n")));
        let mut rows = children(path)
            .map(|(word, (key, _, about))| (format!("{word}{}", operands(key)), tr(about)))
            .collect::<Vec<_>>();
        rows.push((
            "help [COMMAND]".into(),
            tr(("Show help for a command", "查看指定命令的帮助")),
        ));
        let width = rows
            .iter()
            .map(|(command, _)| command.len())
            .max()
            .unwrap_or_default();
        for (command, description) in rows {
            writeln!(out, "  {command:width$}  {description}").unwrap();
        }
    } else {
        out.push('\n');
    }
    if !choices(path).is_empty() {
        writeln!(out, "\n{label}  {}", choices(path).join(", ")).unwrap();
    }
    if !examples(path).is_empty() {
        out.push_str(tr(("\nExamples:\n", "\n示例：\n")));
        for example in examples(path) {
            writeln!(out, "  {example}").unwrap();
        }
    }
    out.push_str(tr(("\nOptions:\n", "\n选项：\n")));
    for (name, label, help) in options(path) {
        let option = format!("--{name} {label}");
        writeln!(out, "      {option:24} {}", tr(help)).unwrap();
    }
    writeln!(
        out,
        "  -h, --help                   {}",
        tr(("Print help", "显示帮助"))
    )
    .unwrap();
    if path == "daemon" {
        writeln!(
            out,
            "\n{}{}",
            tr(("Scenarios: ", "模拟场景：")),
            SCENARIOS.join(", ")
        )
        .unwrap();
    }
    if path.is_empty() {
        writeln!(
            out,
            "  -V, --version                {}\n",
            tr(("Print version", "显示版本"))
        )
        .unwrap();
        out.push_str(if cfg!(feature = "desktop") {
            tr(("With no arguments, open the desktop app or show status in a headless session. Use 'owls status' for terminal output.\n",
                "不带参数时打开托盘面板，无图形界面时显示状态。运行 'owls status' 可在终端查看状态。\n"))
        } else {
            tr(("With no arguments, show a read-only overview. Use --dry-run to preview a change.\n",
                "不带参数时显示只读概览。使用 --dry-run 可预览更改。\n"))
        });
    }
    out
}
