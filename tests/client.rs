//! Exercises the real CLI entry point without a hardware service.
use std::process::Command;

use serde_json::Value;

#[test]
fn language_changes_human_output_only() {
    let run = |lang: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_owls"))
            .env("OWLS_LANG", lang)
            .env("OWLS_SESSION", "1")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .args(args)
            .output()
            .unwrap()
    };
    for (locale, usage, error, preview) in [
        ("zh-CN", "用法：owls", "错误：", "重启"),
        ("en_GB.UTF-8", "Usage: owls", "error:", "Would restart"),
    ] {
        let help = run(locale, &["battery", "--help"]);
        assert!(help.status.success());
        assert!(String::from_utf8_lossy(&help.stdout).contains(usage));
        let bad = run(locale, &["unknown-command"]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&bad.stderr).starts_with(error));
        let dry = run(locale, &["service", "restart", "--dry-run"]);
        assert!(dry.status.success());
        assert!(String::from_utf8_lossy(&dry.stdout).contains(preview));
    }
    for args in [
        &["--json", "--help"][..],
        &["--json", "unknown-command"],
        &["--json", "service", "restart", "--dry-run"],
        &["__complete", "ba"],
    ] {
        let en = run("en", args);
        let zh = run("zh", args);
        assert_eq!(en.status.code(), zh.status.code());
        assert_eq!(en.stdout, zh.stdout, "{args:?}");
        assert_eq!(en.stderr, zh.stderr, "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn detects_system_language_and_falls_back_to_english() {
    for (locale, usage) in [
        ("zh_CN.UTF-8", "用法：owls"),
        ("de_DE.UTF-8", "Usage: owls"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_owls"))
            .env_remove("OWLS_LANG")
            .env_remove("LANGUAGE")
            .env("LC_ALL", locale)
            .arg("--help")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains(usage));
    }
}

fn json(args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_owls"))
        .env("OWLS_SESSION", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema_version"], 1);
    assert_eq!(result["success"], code == 0);
    assert_eq!(result["code"], code);
    result
}

#[test]
fn parser_and_local_errors_are_json_too() {
    json(&["battery", "threshold", "90", "80"], 2);
    json(&["monitor", "--interval", "0"], 2);
    json(&["--version"], 0);
    assert!(
        json(&["--help"], 0)["message"]
            .as_str()
            .unwrap()
            .contains("Usage")
    );
}

#[test]
fn completions_and_service_preview_are_local() {
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let script = json(&["completions", shell], 0);
        assert!(
            script["script"]
                .as_str()
                .unwrap()
                .contains("owls __complete")
        );
    }
    json(&["service", "restart", "--dry-run"], 0);
}

#[test]
fn completion_uses_the_compiled_commands_and_never_executes_them() {
    let candidates = |words: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_owls"))
            .arg("__complete")
            .args(words)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let root = candidates(&[]);
    assert_eq!(root.lines().any(|s| s == "ui"), cfg!(feature = "desktop"));
    assert!(
        candidates(&["fan", "--device", "cpu-fan", "curve"])
            .lines()
            .any(|s| s == "apply")
    );
    assert!(
        candidates(&["daemon", "--mock"])
            .lines()
            .any(|s| s == "rog")
    );
    assert!(!candidates(&["daemon"]).contains("--dry-run"));
    assert!(candidates(&["profile", "export", "quiet", "--output"]).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn offline_service_is_distinct_from_invalid_input() {
    json(&["status"], 5);
    let report = json(&["doctor"], 5);
    assert_eq!(report["service"], "unavailable");
    assert!(!report.to_string().contains("/dev/null"));
}

#[test]
fn one_entry_point_exposes_the_compiled_modes() {
    let help = json(&["--help"], 0);
    let commands = help["message"].as_str().unwrap();
    let has = |name: &str| {
        commands
            .lines()
            .any(|line| line.split_whitespace().next() == Some(name))
    };
    assert!(has("status") && has("daemon"));
    assert_eq!(has("ui"), cfg!(feature = "desktop"));
    let daemon = json(&["daemon", "--help"], 0);
    let options = daemon["message"].as_str().unwrap();
    assert!(options.contains("--mock"));
    assert!(!options.contains("--dry-run"));
    json(&["daemon", "--mock", "rog", "--allow-writes"], 2);
    json(&["daemon", "--mock", "rog", "--dry-run"], 2);
}

#[cfg(target_os = "linux")]
#[test]
fn headless_default_and_explicit_queries_stay_in_the_mock_session() {
    let output = Command::new(env!("CARGO_BIN_EXE_owls"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("OWLS_SESSION", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    json(&[], 5);
    json(&["probe"], 5);
    json(&["service", "status"], 5);
}
