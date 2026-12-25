use std::io::{self, Write};

use crate::core::SCHEMA_VERSION;
use crate::i18n::{is_zh, message, text};
use serde_json::{Value, json};

mod zh;

pub fn envelope(mut obj: Value, code: u8, message: &str) -> Value {
    obj["schema_version"] = json!(SCHEMA_VERSION);
    obj["code"] = json!(code);
    obj["success"] = json!(code == 0);
    obj["message"] = json!(message);
    obj
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) if !s.is_empty() => s.replace(char::is_control, " "),
        Value::Null | Value::String(_) => "—".into(),
        Value::Number(n) if n.is_f64() => format!("{:.1}", n.as_f64().unwrap_or_default()),
        Value::Array(items) if items.is_empty() => "—".into(),
        Value::Array(items) => items.iter().map(plain).collect::<Vec<_>>().join(", "),
        _ => v.to_string(),
    }
}

fn label(key: &str) -> &str {
    if is_zh() { zh::label(key) } else { key }
}

// Rust's string padding counts characters. Our translated labels use full-width Han glyphs.
fn column(s: &str, width: usize) -> String {
    let extra = s
        .chars()
        .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
        .count();
    let width = width.saturating_sub(extra);
    format!("{s:<width$}")
}

fn term(v: &Value) -> String {
    match v {
        Value::String(s) if is_zh() && !s.is_empty() => zh::value(s).replace(char::is_control, " "),
        _ => plain(v),
    }
}

fn notice(v: &Value) -> String {
    match v {
        Value::String(s) if !s.is_empty() => message(s).replace(char::is_control, " "),
        _ => plain(v),
    }
}

fn sensor_name(v: &Value) -> String {
    let name = plain(v);
    if is_zh() {
        return message(zh::sensor(&name)).into_owned();
    }
    name
}

// Translate only values defined by the protocol. In particular, a profile named
// "quiet" is a user choice, while a performance mode named "quiet" is an enum.
fn property(key: &str, v: &Value) -> String {
    if !is_zh() {
        return plain(v);
    }
    match v {
        Value::Bool(true) => "是".into(),
        Value::Bool(false) => "否".into(),
        Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(|x| property(key, x))
            .collect::<Vec<_>>()
            .join("，"),
        Value::Object(fields) => fields
            .iter()
            .map(|(k, x)| {
                let name = label(k).replace(char::is_control, " ");
                format!("{name} {}", property(k, x))
            })
            .collect::<Vec<_>>()
            .join("，"),
        _ => match key {
            "state" | "status" | "type" | "service" | "mode" | "command" | "alert"
            | "persistence" => term(v),
            "alerts" | "history" | "warning" | "error" | "condition" => notice(v),
            "kind" => label(&plain(v)).into(),
            _ => plain(v),
        },
    }
}

fn setting(item: &Value, key: &str) -> String {
    let value = &item[key];
    if is_zh()
        && let Some(enabled) = value.as_bool()
    {
        return if enabled { "开启" } else { "关闭" }.into();
    }
    match item["kind"].as_str() {
        Some(
            "performance_profile"
            | "gpu_switch"
            | "gpu_policy"
            | "gpu_pending"
            | "fan_mode"
            | "pump_mode"
            | "rgb_effect",
        ) => term(value),
        Some("fan_curve")
            if value == "auto"
                || (item["verified"] == false
                    && matches!(
                        value.as_str(),
                        Some(
                            "full_speed"
                                | "manual"
                                | "thermal_cruise"
                                | "speed_cruise"
                                | "smart_fan"
                                | "unknown"
                        )
                    )) =>
        {
            term(value)
        }
        _ => property(key, value),
    }
}

fn measurement(v: &Value, unit: &str) -> String {
    if matches!(unit.trim(), "V" | "A")
        && let Some(n) = v.as_f64()
    {
        return format!("{n:.3}{unit}");
    }
    if v.is_number() {
        format!("{}{}", plain(v), unit)
    } else {
        plain(v)
    }
}

fn usage(item: &Value) -> String {
    format!(
        "{}   {}   {}",
        measurement(&item["utilization_percent"], "%"),
        measurement(&item["temperature_celsius"], " °C"),
        measurement(&item["power_watts"], " W")
    )
}

pub(super) const GPU_WARNING: &str = "Save your work and close GPU applications. The display may go blank. Keep your Windows BitLocker recovery key available if encryption is enabled.";

pub(super) fn gpu_warning() -> &'static str {
    text(
        GPU_WARNING,
        "请先保存工作并关闭使用显卡的应用。切换时屏幕可能短暂变黑。如已启用 Windows BitLocker，请备好恢复密钥。",
    )
}

fn graphics_label(v: &Value, firmware: bool) -> String {
    match v.as_str() {
        Some("hybrid") if firmware => text("Hybrid", "混合显卡").into(),
        Some("discrete") if firmware => text("Discrete", "独显直连").into(),
        Some("eco") => text("Eco (integrated only)", "节能（仅核显）").into(),
        Some("hybrid") => text("Standard (hybrid)", "标准（混合显卡）").into(),
        Some("discrete") => text("Ultimate (discrete only)", "极致（独显直连）").into(),
        Some("auto") => text("Optimized (automatic)", "优化（自动切换）").into(),
        Some("manual") => text("Manual", "手动").into(),
        _ => plain(v),
    }
}

fn graphics(out: &mut dyn Write, body: &Value) -> io::Result<()> {
    let mode = |v| graphics_label(v, body["gpu_firmware"] == true);
    if let Some(current) = body.get("gpu_mode") {
        writeln!(
            out,
            "  {}{}",
            column(text("GPU mode", "显卡模式"), 15),
            mode(current)
        )?;
        if body["gpu_policy"].is_string() {
            writeln!(
                out,
                "  {}{}",
                column(text("GPU policy", "切换策略"), 15),
                mode(&body["gpu_policy"])
            )?;
        }
        if body["gpu_policy_reason"].is_string() {
            writeln!(
                out,
                "  {}{}",
                column(text("Waiting", "等待原因"), 15),
                notice(&body["gpu_policy_reason"])
            )?;
        }
        if body["gpu_reboot_required"] == true {
            writeln!(
                out,
                "  {}{} {}",
                column(text("After restart", "重启后"), 15),
                mode(&body["gpu_pending"]),
                text("(restart required)", "（需要重启）")
            )?;
        } else if body["gpu_pending"].is_string() || body["gpu_pending_reason"].is_string() {
            writeln!(
                out,
                "  {}{}   {}",
                column(text("Unverified", "未经验证"), 15),
                mode(&body["gpu_pending"]),
                notice(&body["gpu_pending_reason"])
            )?;
        }
    }
    Ok(())
}

pub(super) fn gpu_change(out: &mut dyn Write, item: &Value) -> io::Result<()> {
    let mode = |v| graphics_label(v, item["gpu_firmware"] == true);
    writeln!(
        out,
        "  {}{} → {}",
        column(text("GPU request", "请求模式"), 15),
        mode(&item["previous"]),
        mode(&item["desired"])
    )?;
    if let Some(target) = item.get("target") {
        writeln!(
            out,
            "  {}{}",
            column(text("Target mode", "目标模式"), 15),
            mode(target)
        )?;
    }
    if item["policy"].is_string() {
        let next = if item["desired"] == "auto" {
            text("Optimized (automatic)", "优化（自动切换）")
        } else {
            text("Manual", "手动")
        };
        writeln!(
            out,
            "  {}{} → {next}",
            column(text("Policy", "切换策略"), 15),
            mode(&item["policy"])
        )?;
    }
    if item["desired"] == "auto" {
        writeln!(
            out,
            "  {}",
            text(
                "Standard on AC power, Eco on battery. Select a manual mode to stop automatic switching.",
                "接通电源时使用标准模式，使用电池时切换到节能模式。手动选择模式即可停止自动切换。"
            )
        )?;
    }
    if item["reboot"] == true && (item["status"] == "preview" || item["status"] == "pending_reboot")
    {
        writeln!(
            out,
            "  {}",
            text(
                "Keep AC power connected. Restart to apply the new display route.",
                "请保持外接电源连接，重启后新的显示输出路径才会生效。"
            )
        )?;
    }
    if item["status"] != "preview" {
        writeln!(
            out,
            "  {}{}   {} {}",
            column(text("Result", "结果"), 15),
            term(&item["status"]),
            text("actual", "实际模式"),
            mode(&item["actual"])
        )?;
    }
    if let Some(error) = item.get("error") {
        writeln!(out, "  {}", notice(error))?;
    }
    Ok(())
}

fn overview(out: &mut dyn Write, v: &Value) -> io::Result<()> {
    let system = &v["device"];
    let board = &v["motherboard"];
    writeln!(
        out,
        "{} {}  ·  {}  ·  {}",
        plain(&system["vendor"]),
        plain(&system["model"]),
        term(&system["type"]),
        term(&v["service"])
    )?;
    writeln!(
        out,
        "  {}{} {}   BIOS {}",
        column(text("Board", "主板"), 10),
        plain(&board["vendor"]),
        plain(&board["model"]),
        plain(&board["bios"])
    )?;
    writeln!(
        out,
        "  CPU       {}   {}",
        plain(&v["cpu"]["model"]),
        usage(&v["cpu"])
    )?;
    writeln!(
        out,
        "  {}{}",
        column(text("Memory", "内存"), 10),
        measurement(&v["memory"]["utilization_percent"], "%")
    )?;
    for gpu in v["gpu"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "  GPU       {}   {}   {}",
            plain(&gpu["model"]),
            term(&gpu["state"]),
            usage(gpu)
        )?;
    }
    graphics(out, v)?;
    for battery in v["batteries"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "  {}{}   {}   {}   {} {}",
            column(text("Battery", "电池"), 10),
            plain(&battery["id"]),
            measurement(&battery["percent"], "%"),
            term(&battery["status"]),
            text("limit", "上限"),
            measurement(&battery["end"], "%")
        )?;
    }
    for key in ["fans", "pumps"] {
        for item in v["cooling"][key].as_array().into_iter().flatten() {
            writeln!(
                out,
                "  {}{}   {}   {}",
                column(text("Cooling", "散热"), 10),
                plain(&item["id"]),
                measurement(&item["rpm"], " RPM"),
                term(&item["status"])
            )?;
        }
    }
    let ac = match v["ac_connected"].as_bool() {
        Some(true) => text("AC", "外接电源"),
        Some(false) => text("Battery", "电池"),
        None => "—",
    };
    writeln!(
        out,
        "  {}{ac}   {} {}   {} {}",
        column(text("Power", "供电"), 10),
        text("mode", "模式"),
        term(&v["mode"]),
        text("profile", "方案"),
        plain(&v["profile"])
    )?;
    for alert in v["alerts"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "  {}{}",
            column(text("Alert", "告警"), 10),
            notice(alert)
        )?;
    }
    Ok(())
}

pub(super) fn row(out: &mut dyn Write, key: &str, item: &Value) -> io::Result<()> {
    match key {
        "data" if item["kind"] == "gpu_switch" => gpu_change(out, item),
        "data" if item["pid"].is_number() && item["device"].is_string() => writeln!(
            out,
            "  PID {:<8}  {:<18}  {}",
            plain(&item["pid"]),
            plain(&item["device"]),
            plain(&item["name"])
        ),
        "data" if item["pwm_points"].is_array() => {
            writeln!(
                out,
                "  {}  {} → {}   {}",
                plain(&item["device"]),
                setting(item, "previous"),
                setting(item, "desired"),
                term(&item["status"])
            )?;
            for p in item["pwm_points"].as_array().into_iter().flatten() {
                writeln!(
                    out,
                    "    {} °C    PWM {} → {}",
                    plain(&p["temperature_celsius"]),
                    plain(&p["previous"]),
                    plain(&p["desired"])
                )?;
            }
            writeln!(out, "    {}", notice(&item["confirmation"]))
        }
        "data" if item["software_readback"] == true => {
            writeln!(
                out,
                "  {}  {} → {}   {} → {}   {}",
                plain(&item["device"]),
                setting(item, "previous"),
                setting(item, "desired"),
                term(&item["previous_effect"]),
                term(&item["desired_effect"]),
                term(&item["status"])
            )?;
            writeln!(out, "    {}", notice(&item["confirmation"]))
        }
        "data" if item["confirmation"].is_string() && item["kind"] == "display_refresh_rate" => {
            writeln!(
                out,
                "  {}   {} → {} Hz   {} {} Hz   {}",
                plain(&item["device"]),
                setting(item, "previous"),
                setting(item, "desired"),
                text("actual", "实际"),
                item["actual_hz"]
                    .as_f64()
                    .map_or_else(|| "—".into(), |hz| hz.to_string()),
                term(&item["status"])
            )?;
            if item["status"] == "preview" {
                writeln!(out, "    {}", notice(&item["confirmation"]))?;
            }
            Ok(())
        }
        "data" if item["thresholds"].is_number() => writeln!(
            out,
            "  {}  {}   {} → {}   {} {}% {}   {}",
            plain(&item["device"]),
            label(&plain(&item["kind"])),
            setting(item, "previous"),
            setting(item, "desired"),
            text("limit", "上限"),
            plain(&item["thresholds"]),
            text("(driver cache)", "（驱动缓存）"),
            term(&item["status"])
        ),
        "data" if item["thresholds"].is_array() => writeln!(
            out,
            "  {}  {}   {} → {}   {} {}–{}%   {}",
            plain(&item["device"]),
            label(&plain(&item["kind"])),
            setting(item, "previous"),
            setting(item, "desired"),
            text("thresholds", "阈值"),
            plain(&item["thresholds"][0]),
            plain(&item["thresholds"][1]),
            term(&item["status"])
        ),
        "data" if item.get("desired").is_some() => writeln!(
            out,
            "  {}  {}   {} → {}   {} {}   {}",
            plain(&item["device"]),
            label(&plain(&item["kind"])),
            setting(item, "previous"),
            setting(item, "desired"),
            text("actual", "实际"),
            setting(item, "actual"),
            term(&item["status"])
        ),
        "sensors" => writeln!(
            out,
            "  {}  {:>12}  {}  {}",
            column(&sensor_name(&item["name"]), 26),
            measurement(&item["value"], &plain(&item["unit"])),
            column(&term(&item["status"]), 12),
            plain(&item["id"])
        ),
        "capabilities" => {
            let current = if matches!(
                item["kind"].as_str(),
                Some("fan_curve_points" | "pump_curve_points")
            ) && let Some(points) = item["current"].as_array()
            {
                points
                    .iter()
                    .map(|p| {
                        format!(
                            "{}°C/{}",
                            plain(&p["temperature_celsius"]),
                            plain(&p["pwm"])
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("  ")
            } else {
                setting(item, "current")
            };
            let choices = if item["kind"] == "display_brightness"
                && item["choices"].as_array().is_some_and(|c| {
                    c.len() == 100
                        && c.iter()
                            .zip(1..=100)
                            .all(|(v, n)| v.as_str().and_then(|s| s.parse::<u8>().ok()) == Some(n))
                }) {
                "1..100 %".into()
            } else if item["min"].is_number() {
                format!(
                    "{}..{} {}",
                    plain(&item["min"]),
                    plain(&item["max"]),
                    message(item["unit"].as_str().unwrap_or_default())
                        .replace(char::is_control, " ")
                )
            } else {
                plain(&item["choices"])
            };
            writeln!(
                out,
                "  {:<18}  {}  {}  {}  {}",
                plain(&item["device"]),
                column(label(&plain(&item["kind"])), 25),
                column(&term(&item["status"]), 18),
                column(&current, 14),
                choices
            )?;
            if let Some(hint) = item["condition"].as_str().filter(|s| !s.is_empty()) {
                writeln!(out, "    {}", message(hint).replace(char::is_control, " "))?;
            }
            Ok(())
        }
        _ => {
            if let Some(fields) = item.as_object() {
                for (k, val) in fields {
                    let value = if k == "name" && matches!(key, "fans" | "pumps") {
                        sensor_name(val)
                    } else {
                        property(k, val)
                    };
                    writeln!(
                        out,
                        "  {}  {value}",
                        column(
                            &label(k).replace(char::is_control, " ").replace('_', " "),
                            24
                        ),
                    )?;
                }
                Ok(())
            } else {
                writeln!(out, "  {}", plain(item))
            }
        }
    }
}

pub fn human(out: &mut dyn Write, v: &Value, quiet: bool) -> io::Result<()> {
    if v["simulated"] == true {
        writeln!(out, "{}", text("[Simulated hardware]", "[模拟硬件]"))?;
    }
    if !quiet && let Some(time) = v["timestamp"].as_u64() {
        writeln!(out, "{} {time} ms (Unix)", text("Sample", "采样时间"))?;
    }
    if v.get("mode").is_some() && v.get("device").is_some() {
        return overview(out, v);
    }
    if let Some(script) = v["script"].as_str() {
        return write!(out, "{script}");
    }
    if v["success"] == false || (!quiet && !v["message"].as_str().unwrap_or_default().is_empty()) {
        writeln!(out, "{}", notice(&v["message"]))?;
    }
    if let Some(path) = v.get("export") {
        return writeln!(out, "{} {}", text("Saved", "已保存至"), plain(path));
    }
    graphics(out, v)?;
    if let Some(fields) = v.as_object() {
        for (key, value) in fields {
            match key.as_str() {
                "schema_version"
                | "success"
                | "code"
                | "message"
                | "simulated"
                | "timestamp"
                | "gpu_firmware"
                | "gpu_mode"
                | "gpu_policy"
                | "gpu_policy_reason"
                | "gpu_pending"
                | "gpu_pending_reason"
                | "gpu_reboot_required" => {
                    continue;
                }
                "data" if value.is_null() => continue,
                "data" if value.is_string() => {
                    for line in value.as_str().unwrap_or_default().lines() {
                        writeln!(out, "{}", line.replace(char::is_control, " "))?;
                    }
                }
                _ if value.is_object() => {
                    writeln!(out, "{}", label(key))?;
                    row(out, key, value)?;
                }
                _ if value
                    .as_array()
                    .is_some_and(|items| items.iter().any(Value::is_object)) =>
                {
                    writeln!(out, "{}", label(key))?;
                    for item in value.as_array().into_iter().flatten() {
                        row(out, key, item)?;
                    }
                }
                "warning" if value == GPU_WARNING => {
                    writeln!(out, "{}  {}", column(label(key), 15), gpu_warning())?
                }
                _ => writeln!(
                    out,
                    "{}  {}",
                    column(&label(key).replace('_', " "), 15),
                    property(key, value)
                )?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translated_columns_preserve_user_names_and_device_ids() {
        assert_eq!(column(zh::label("gpu"), 6), "显卡  ");
        assert_eq!(zh::label("battery_charge_limit"), "充电上限");
        assert_eq!(zh::value("quiet"), "安静");
        assert_eq!(property("profile", &json!("quiet")), "quiet");
        assert_eq!(property("device", &json!("active")), "active");
        let curve = json!({"kind":"fan_curve", "current":"quiet", "verified":false});
        assert_eq!(setting(&curve, "current"), "quiet");
        assert_eq!(sensor_name(&json!("active")), "active");
        assert_eq!(zh::sensor("CPU fan"), "CPU 风扇");
        assert_eq!(zh::label("vendor_feature"), "vendor_feature");
        assert_eq!(zh::value("custom-mode"), "custom-mode");
    }

    #[test]
    fn human_values_distinguish_absence_from_zero_and_sanitize_control_characters() {
        assert_eq!(measurement(&Value::Null, "W"), "—");
        assert_eq!(measurement(&json!(0), "W"), "0W");
        assert_eq!(measurement(&json!(1.168), "V"), "1.168V");
        assert_eq!(measurement(&json!(0.012), "A"), "0.012A");
        assert!(!plain(&json!("device\u{1b}[30m")).contains('\u{1b}'));
    }

    #[test]
    fn display_and_charge_previews_report_confirmation_and_readback_limits() {
        let mut out = Vec::new();
        let refresh = json!({
            "kind":"display_refresh_rate", "device":"internal", "status":"preview",
            "confirmation":"confirm during countdown", "previous":60, "desired":120, "actual_hz":59.94
        });
        let battery = json!({
            "kind":"battery_full", "device":"BATT", "previous":false, "desired":true,
            "thresholds":100, "status":"preview"
        });
        row(&mut out, "data", &refresh).unwrap();
        row(&mut out, "data", &battery).unwrap();
        let output = String::from_utf8(out).unwrap();
        assert!(output.contains("59.94 Hz"));
        assert!(output.contains("confirm during countdown"));
        assert!(output.contains("100% (driver cache)") || output.contains("100% （驱动缓存）"));
    }

    #[test]
    fn gpu_preview_and_processes_have_readable_output() {
        let mut output = Vec::new();
        let preview = json!({"gpu_mode":"hybrid", "gpu_policy":"auto", "gpu_policy_reason":"test GPU busy",
            "data":[{"kind":"gpu_switch", "previous":"hybrid", "desired":"discrete",
                "target":"discrete", "reboot":true, "status":"preview", "policy":"auto"}],
            "warning":GPU_WARNING});
        human(&mut output, &preview, false).unwrap();
        let text = String::from_utf8(output).unwrap();
        for (en, zh) in [
            ("Standard", "标准"),
            ("Optimized", "优化"),
            ("Ultimate", "极致"),
            ("Manual", "手动"),
            ("Restart", "重启"),
        ] {
            assert!(
                text.contains(en) || text.contains(zh),
                "{en}/{zh} absent from {text}"
            );
        }
        assert!(text.contains("GPU busy") && text.contains("BitLocker"));
        let mut output = Vec::new();
        let processes = json!({"data":[{"pid":42,"device":"card1","name":"test\napp"}]});
        human(&mut output, &processes, false).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("PID 42") && text.contains("card1") && text.contains("test app"));
    }
}
