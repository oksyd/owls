use std::io::{self, Write};

use crate::core::SCHEMA_VERSION;
use crate::i18n::{is_zh, message, text};
use serde_json::{Value, json};

mod automation;
mod changes;
mod doctor;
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
fn cells(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if ('\u{3400}'..='\u{9fff}').contains(&c) {
                2
            } else {
                1
            }
        })
        .sum()
}

fn column(s: &str, width: usize) -> String {
    let extra = cells(s) - s.chars().count();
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
    if item["kind"] == "firmware"
        && let Some(current) = value.get("current")
    {
        return if let Some(pending) = value.get("pending").filter(|v| !v.is_null()) {
            format!(
                "{} ({} {})",
                plain(current),
                text("pending", "待生效"),
                plain(pending)
            )
        } else {
            plain(current)
        };
    }
    if item["kind"] == "battery_charge_threshold"
        && let Some([start, end]) = value.as_array().map(Vec::as_slice)
    {
        return format!("{}–{}%", plain(start), plain(end));
    }
    if value.is_number() {
        let unit = item["unit"]
            .as_str()
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| match item["kind"].as_str() {
                Some("battery_charge_limit" | "display_brightness") => "%",
                Some("display_refresh_rate") => "Hz",
                Some("cpu_power_limit" | "gpu_power_limit") => "W",
                Some("gpu_temperature_target") => "°C",
                _ => "",
            });
        if !unit.is_empty() {
            let space = if unit == "%" { "" } else { " " };
            return format!(
                "{}{space}{}",
                plain(value),
                unit.replace(char::is_control, " ")
            );
        }
    }
    if let Some(enabled) = value.as_bool() {
        return if enabled {
            text("on", "开启")
        } else {
            text("off", "关闭")
        }
        .into();
    }
    match item["kind"].as_str() {
        Some(
            "performance_profile"
            | "thermal_profile"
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

pub(super) fn review(out: &mut dyn Write, response: &crate::core::Response) -> io::Result<()> {
    if response
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.simulated)
    {
        writeln!(out, "{}", text("[Simulated hardware]", "[模拟硬件]"))?;
    }
    writeln!(
        out,
        "{}",
        message(&response.message).replace(char::is_control, " ")
    )?;
    if let Some(rows) = response.data.as_array() {
        if rows.iter().any(|change| change["kind"] == "gpu_switch") {
            writeln!(out, "{}", gpu_warning())?;
        }
        for change in rows {
            row(out, "data", change)?;
        }
    } else if !response.data.is_null() {
        row(out, "data", &response.data)?;
    }
    Ok(())
}

fn row(out: &mut dyn Write, key: &str, item: &Value) -> io::Result<()> {
    match key {
        "data" if item.get("desired").is_some() => changes::write(out, item),
        "data" if item["pid"].is_number() && item["device"].is_string() => writeln!(
            out,
            "  PID {:<8}  {:<18}  {}",
            plain(&item["pid"]),
            plain(&item["device"]),
            plain(&item["name"])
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
            let status = match item["access"].as_str() {
                Some("writable") => text("writable", "可写入").to_owned(),
                Some("command") => text("no readback", "无法回读").to_owned(),
                Some("read_only") => text("read-only", "只读").to_owned(),
                Some("blocked") if item["status"] == "available" => {
                    text("blocked", "已阻止").to_owned()
                }
                _ => term(&item["status"]),
            };
            writeln!(
                out,
                "  {:<18}  {}  {}  {}  {}",
                plain(&item["device"]),
                column(label(&plain(&item["kind"])), 25),
                column(&status, 18),
                column(&current, 14),
                choices
            )?;
            if let Some(hint) = item["condition"].as_str().filter(|s| !s.is_empty()) {
                writeln!(out, "    {}", message(hint).replace(char::is_control, " "))?;
            }
            if item["guidance"].is_string() && item["condition"] != item["guidance"] {
                writeln!(out, "    {}", notice(&item["guidance"]))?;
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

/// The current sample can answer a user's next question without making
/// another request or changing the fields returned to JSON clients.
pub(super) enum Context {
    Plain,
    Targets(Vec<String>),
    Rules(Box<crate::core::AutomationStatus>),
}

impl Context {
    pub(super) fn from_reply(
        command: &super::Command,
        kind: Option<&str>,
        reply: &crate::core::Response,
    ) -> Self {
        use super::args::{Automation, Command};
        let Some(state) = &reply.snapshot else {
            return Self::Plain;
        };
        if reply.success
            && matches!(
                command,
                Command::Automation {
                    action: None | Some(Automation::List | Automation::Status)
                }
            )
        {
            return Self::Rules(Box::new(state.automation.clone()));
        }
        let Some(kind) = kind else { return Self::Plain };
        if !matches!(
            (reply.code, reply.message.as_str()),
            (2, "Ambiguous target. Specify --device") | (3, "Device or capability not supported")
        ) {
            return Self::Plain;
        }
        let mut names = state
            .capabilities
            .iter()
            .filter(|cap| {
                cap.kind == kind
                    && !cap.device.is_empty()
                    && !cap.device.chars().any(char::is_control)
            })
            .map(|cap| cap.device.clone())
            .collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        if names.is_empty() {
            Self::Plain
        } else {
            Self::Targets(names)
        }
    }
}

pub(super) fn human(
    out: &mut dyn Write,
    v: &Value,
    quiet: bool,
    context: &Context,
) -> io::Result<()> {
    let changes = v["data"].as_array().is_some_and(|rows| {
        !rows.is_empty() && rows.iter().all(|row| row.get("desired").is_some())
    });
    if v["simulated"] == true {
        writeln!(out, "{}", text("[Simulated hardware]", "[模拟硬件]"))?;
    }
    if v.get("owls_version").is_some() && v.get("service").is_some() {
        return doctor::write(out, v, quiet);
    }
    if !quiet
        && !changes
        && let Some(time) = v["timestamp"].as_u64()
    {
        writeln!(out, "{} {time} ms (Unix)", text("Sample", "采样时间"))?;
    }
    if v.get("mode").is_some() && v.get("device").is_some() {
        return overview(out, v);
    }
    if let Some(script) = v["script"].as_str() {
        return write!(out, "{script}");
    }
    let repeated = changes
        && v["data"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["error"] == v["message"] || row["confirmation"] == v["message"])
        });
    if !repeated
        && (v["success"] == false || !quiet)
        && v["message"].as_str().is_some_and(|m| !m.is_empty())
    {
        writeln!(out, "{}", notice(&v["message"]))?;
    }
    if let Context::Rules(state) = context {
        return automation::write(out, state, v["timestamp"].as_u64().unwrap_or_default());
    }
    if let Context::Targets(devices) = context {
        writeln!(
            out,
            "  {}  {}",
            text("Device IDs for --device", "可用于 --device 的设备标识符"),
            devices.join(", ")
        )?;
    } else if !quiet
        && v["code"] == 3
        && matches!(
            v["message"].as_str(),
            Some(
                "Unknown device identifier"
                    | "No matching capability on this device"
                    | "Device or capability not supported"
                    | "Hardware control is disabled or unavailable"
            )
        )
    {
        writeln!(out, "  owls devices")?;
        writeln!(out, "  owls doctor")?;
    }
    if let Some(path) = v.get("export") {
        return writeln!(out, "{} {}", text("Saved", "已保存至"), plain(path));
    }
    graphics(out, v)?;
    if changes {
        if v["warning"] == GPU_WARNING {
            writeln!(out, "{}", gpu_warning())?;
        }
        for item in v["data"].as_array().into_iter().flatten() {
            changes::write(out, item)?;
        }
        return Ok(());
    }
    if let Some(fields) = v.as_object() {
        for (key, value) in fields {
            match key.as_str() {
                "schema_version"
                | "success"
                | "outcome"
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
                "pending" if value.is_array() => changes::firmware(out, value)?,

                "capabilities" if value.as_array().is_some_and(Vec::is_empty) => {
                    writeln!(
                        out,
                        "{}",
                        text(
                            "No controls reported for this selection.",
                            "未检测到与当前选择匹配的控制项。"
                        )
                    )?;
                    if !quiet {
                        writeln!(out, "  owls devices")?;
                        writeln!(out, "  owls doctor")?;
                    }
                }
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
    fn review_preserves_warnings_and_does_not_claim_a_preview_was_applied() {
        let mut response = crate::core::Response::new(0, "Preview only");
        response.data = json!([
            {"kind":"firmware","device":"TrackPoint","previous":{"current":"Automatic","pending":null},
             "desired":"Enable","actual":"not a readback","save_all_bios":true,"reboot":true,"status":"preview"},
            {"kind":"gpu_power_limit","device":"gpu","desired":75,"unit":"W",
             "manual_only":true, "command":true,"confirmation":"AC only","status":"preview", "override_minutes":15}
        ]);
        let mut out = Vec::new();
        review(&mut out, &response).unwrap();
        let shown = String::from_utf8(out).unwrap();
        for key in ["Automatic → Enable", "75 W", "AC only", "BIOS", "15"] {
            assert!(shown.contains(key), "{shown}");
        }
        assert!(shown.contains("cannot report") || shown.contains("无法回读"));
        assert!(!shown.contains('{') && !shown.contains("not a readback"));
    }

    #[test]
    fn accepted_commands_and_driver_cache_are_distinct_from_verified_readback() {
        let mut out = Vec::new();
        let accepted = json!({"kind":"gpu_power_limit","device":"gpu","desired":75,"status":"unverified",
            "outcome":"accepted_without_readback","actual":"stale"});
        row(&mut out, "data", &accepted).unwrap();
        let cached = json!({"kind":"battery_charge_limit","device":"BAT0","previous":80,"desired":60,
            "actual":60,"status":"driver_readback","driver_cached":true});
        row(&mut out, "data", &cached).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("accepted without readback") || shown.contains("命令已接受"));
        assert!(shown.contains("driver cache") || shown.contains("驱动缓存"));
        assert!(shown.contains("80% → 60%") && !shown.contains("stale"));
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
        human(&mut output, &preview, false, &Context::Plain).unwrap();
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
        human(&mut output, &processes, false, &Context::Plain).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("PID 42") && text.contains("card1") && text.contains("test app"));
    }
}
