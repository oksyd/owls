//! Owls keeps the original diagnostic text in the protocol. Translate only
//! known messages and their fixed surrounding text when presenting them.
use std::borrow::Cow;

#[path = "hardware.rs"]
mod hardware;
#[path = "service.rs"]
mod service;

pub(crate) fn translate(source: &str, chinese: bool) -> Cow<'_, str> {
    if !chinese {
        return Cow::Borrowed(source);
    }
    // The daemon prefixes history entries with the time in milliseconds.
    if let Some((time, event)) = source.split_once(' ')
        && time.len() == 13
        && time.bytes().all(|c| c.is_ascii_digit())
    {
        let localized = history(event);
        if localized != event {
            return Cow::Owned(format!("{time} {localized}"));
        }
    }
    history(source)
}

fn history(source: &str) -> Cow<'_, str> {
    if let Some(name) = source.strip_prefix("Rule ") {
        return format!("规则 {name}").into();
    }
    if let Some((sensor, value)) = source.split_once(" alert at ") {
        return format!("{sensor} 告警，当前值 {value}").into();
    }
    if let Some(sensor) = source.strip_suffix(" recovered") {
        return format!("{sensor} 已恢复正常").into();
    }
    for (marker, direction) in [(" high (", "过高"), (" low (", "过低")] {
        if let Some((sensor, threshold)) =
            source.strip_suffix(')').and_then(|s| s.split_once(marker))
        {
            return format!("{sensor} {direction}（阈值 {threshold}）").into();
        }
    }
    if let Some(mode) = source.strip_prefix("GPU Auto → ") {
        return format!("GPU 自动切换 → {mode}").into();
    }
    if let Some((target, result)) = source.split_once(" — ") {
        let target = match target {
            "GPU Auto waiting" => "GPU 自动切换等待中",
            "GPU Auto stopped" => "GPU 自动切换已停止",
            _ => target,
        };
        return format!("{target} — {}", diagnostic(result)).into();
    }
    diagnostic(source)
}

fn diagnostic(source: &str) -> Cow<'_, str> {
    if let Some(error) = source.strip_suffix(". Check the internal panel and run owls probe") {
        return format!("{}。请检查内置屏幕并运行 owls probe", lookup(error)).into();
    }
    let pack_number = |id: &str| id.strip_prefix("Battery ")?.parse::<usize>().ok();
    if let Some(number) = source.strip_prefix("Custom power plan ")
        && let Ok(number) = number.parse::<usize>()
    {
        return format!("自定义电源计划 {number}").into();
    }
    if let Some(number) = pack_number(source) {
        return format!("电池 {number}").into();
    }
    if let Some((id, kind)) = source.rsplit_once(' ')
        && (id.starts_with("BAT")
            || id.starts_with("battery-")
            || id == "Battery"
            || pack_number(id).is_some())
    {
        let label = match kind {
            "power" => "功耗",
            "health" => "健康度",
            "temperature" => "温度",
            "voltage" => "电压",
            _ => return lookup(source),
        };
        if id == "Battery" {
            return format!("电池{label}").into();
        }
        if let Some(number) = pack_number(id) {
            return format!("电池 {number} {label}").into();
        }
        return format!("{id} {label}").into();
    }
    Cow::Borrowed(match source {
        "level" => "级",
        "runtime" => "运行期间",
        "user" => "用户设置",
        "power_plan" => "电源计划",
        "temporary" => "临时",
        "session" => "当前会话",
        "SIM" => "模拟",
        "Test alert" => "测试告警",
        _ => return lookup(source),
    })
}

fn lookup(source: &str) -> Cow<'_, str> {
    hardware::translate(source)
        .or_else(|| service::translate(source))
        .unwrap_or(Cow::Borrowed(source))
}

#[cfg(test)]
mod tests {
    use super::translate;

    #[test]
    fn localizes_only_the_message_and_preserves_identifiers() {
        for (source, zh) in [
            ("BAT0 voltage", "BAT0 电压"),
            ("battery-42 health", "battery-42 健康度"),
            ("Battery 1", "电池 1"),
            ("Battery 2 temperature", "电池 2 温度"),
            ("Battery health", "电池健康度"),
            ("Test alert", "测试告警"),
            (
                "BAT0.capacity low (20 %)",
                "BAT0.capacity 过低（阈值 20 %）",
            ),
            (
                "GPU Auto stopped — Hardware writes disabled",
                "GPU 自动切换已停止 — 硬件写入已禁用",
            ),
            ("1700000000000 Rule Quiet", "1700000000000 规则 Quiet"),
            (
                "1700000000000 cpu.temp alert at 90 °C",
                "1700000000000 cpu.temp 告警，当前值 90 °C",
            ),
            ("BAT1 — Test alert", "BAT1 — 测试告警"),
            ("ROG STRIX Z790-E", "ROG STRIX Z790-E"),
        ] {
            assert_eq!(translate(source, false), source);
            assert_eq!(translate(source, true), zh);
        }
    }
}
