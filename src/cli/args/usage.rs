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
            "Include request timing on stderr",
            "在标准错误流中显示请求耗时",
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
            "Accept optional prompts after preflight. Cannot grant access or confirm firmware changes",
            "预检后自动接受可选提示，不能代替授权或固件更改确认",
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
                "Destination ZIP file (must not exist)",
                "输出 ZIP 文件（须使用新文件名）",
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

pub(super) fn children(path: &str) -> impl Iterator<Item = (&'static str, Description)> {
    COMMANDS.iter().filter_map(move |&(key, _, about)| {
        let (parent, word) = split(key);
        (path == parent).then_some((word, about))
    })
}

pub(super) const GPU_ALIASES: &[(&str, &str)] = &[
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
        _ if entry(path).1 == "<ACTION>" => &["status", "enable", "disable"],
        _ => &[],
    }
}

pub(super) fn help(path: &str, chinese: bool) -> String {
    let tr = |(en, zh): Description| if chinese { zh } else { en };
    let (_, operands, about) = entry(path);
    let mut out = format!("{}\n\n{}owls", tr(about), tr(("Usage: ", "用法：")));
    if !path.is_empty() {
        write!(out, " {path}").unwrap();
    }
    out.push_str(tr((" [OPTIONS]", " [选项]")));
    if matches!(path, "profile export" | "firmware export") {
        out.push_str(" --output <FILE>");
    }
    if !operands.is_empty() {
        write!(out, " {operands}").unwrap();
    }
    if children(path).next().is_some() {
        if operands.is_empty() {
            out.push_str(tr((" [COMMAND]", " [命令]")));
        }
        out.push_str(tr(("\n\nCommands:\n", "\n\n命令：\n")));
        for (word, about) in children(path) {
            writeln!(out, "  {word:16} {}", tr(about)).unwrap();
        }
        writeln!(
            out,
            "  help             {}",
            tr(("Show help for a command", "查看指定命令的帮助"))
        )
        .unwrap();
    } else {
        out.push('\n');
    }
    if !choices(path).is_empty() {
        writeln!(out, "\n{operands}  {}", choices(path).join(", ")).unwrap();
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
