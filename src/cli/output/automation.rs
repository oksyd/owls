//! Show the global scheduler and each individual rule separately.
use super::{Write, io, message, text};
use crate::core::{
    AutomationStatus,
    policy::{Rule, Trigger},
};

fn condition(rule: &Rule) -> String {
    let (label, unit) = match rule.event {
        Trigger::AcConnected => return text("Plugged in", "接通电源").into(),
        Trigger::AcDisconnected => return text("On battery", "使用电池").into(),
        Trigger::BatteryBelow => (text("Battery below", "电量低于"), "%"),
        Trigger::CpuAbove => (text("CPU above", "CPU 温度高于"), " °C"),
    };
    let (Some(at), Some(reset)) = (rule.threshold, rule.restore_threshold) else {
        return label.into();
    };
    format!(
        "{label} {at}{unit} · {} {reset}{unit}",
        text("reset at", "恢复阈值")
    )
}

pub(super) fn write(out: &mut dyn Write, status: &AutomationStatus, now: u64) -> io::Result<()> {
    let state = if !status.enabled {
        text("Disabled", "已禁用")
    } else if status.paused {
        text("Paused", "已暂停")
    } else if status.override_until.is_some() {
        text("Manual override", "手动覆盖")
    } else {
        text("Enabled", "已启用")
    };
    writeln!(out, "{}  {state}", text("Automation", "自动化"))?;
    if status.enabled
        && !status.paused
        && let Some(until) = status.override_until
    {
        let seconds = until.saturating_sub(now).div_ceil(1000);
        writeln!(
            out,
            "  {} {:02}:{:02}  ·  owls automation resume",
            text("Resumes in", "自动恢复倒计时"),
            seconds / 60,
            seconds % 60
        )?;
    }
    let clean = |s: &str| s.replace(char::is_control, " ");
    if let Some(reason) = &status.config_error {
        writeln!(out, "  {}", clean(&message(reason)))?;
    }
    if status.rule_details.is_empty() {
        if status.rules.is_empty() {
            writeln!(out, "  {}", text("No rules configured.", "未配置规则。"))?;
        }
        for name in &status.rules {
            writeln!(out, "  {}", clean(name))?;
        }
        return Ok(());
    }
    for detail in &status.rule_details {
        let rule = &detail.rule;
        let state = if rule.disabled {
            text("Disabled", "已禁用")
        } else if detail.error.is_some() {
            text("Unavailable", "不可用")
        } else if status.active_rule.as_ref() == Some(&rule.name) {
            text("Active", "运行中")
        } else {
            text("Enabled", "已启用")
        };
        writeln!(out, "  {}  [{state}]", clean(&rule.name))?;
        write!(out, "    {} → {}", condition(rule), clean(&rule.profile))?;
        for (label, ms) in [
            (text("hold", "持续"), rule.duration_ms),
            (text("cooldown", "冷却"), rule.cooldown_ms),
        ] {
            if let Some(ms) = ms {
                write!(out, " · {label} {} s", ms as f64 / 1000.)?;
            }
        }
        writeln!(out)?;
        if let Some(error) = &detail.error {
            writeln!(out, "    {}", clean(&message(error)))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules_separate_scheduler_state_from_each_rule_and_keep_exact_values() {
        let status:AutomationStatus=serde_json::from_value(json!({
            "enabled":true,"override_until":61_500,
            "rule_details":[
                {"rule":{"name":"disabled","profile":"quiet","event":"cpu_above","threshold":84.75,"restore_threshold":75,"cooldown_ms":6500}},
                {"rule":{"name":"enabled","profile":"low","event":"ac_disconnected","disabled":true}}
            ]
        })).unwrap();
        let mut out = Vec::new();
        write(&mut out, &status, 1_000).unwrap();
        let shown = String::from_utf8(out).unwrap();
        for marker in [
            "01:01",
            "owls automation resume",
            "84.75 °C",
            "75 °C",
            "6.5 s",
            "→ quiet",
            "→ low",
        ] {
            assert!(shown.contains(marker), "{shown}");
        }
        assert!(shown.contains("enabled  [Disabled]") || shown.contains("enabled  [已禁用]"));
    }
}
