//! Show what was requested separately from any confirmed readback. Every
//! transport uses the same row for a dry run, a prompt and the final result.
use super::{Value, Write, column, graphics_label, io, label, notice, plain, setting, term, text};

fn gpu_change(out: &mut dyn Write, item: &Value) -> io::Result<()> {
    let mode = |v| graphics_label(v, item["gpu_firmware"] == true);
    let preview = item["status"] == "preview";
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
    // The row carries the policy before the switch. Only the refreshed
    // graphics snapshot can say which policy is active afterwards.
    if preview && item["policy"].is_string() {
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
    if preview && item["desired"] == "auto" {
        writeln!(
            out,
            "  {}",
            text(
                "Standard on AC power, Eco on battery. Select a manual mode to stop automatic switching.",
                "接通电源时使用标准模式，使用电池时切换到节能模式。手动选择模式即可停止自动切换。"
            )
        )?;
    }
    if item["reboot"] == true && (preview || item["status"] == "pending_reboot") {
        writeln!(
            out,
            "  {}",
            text(
                "Keep AC power connected. Restart to apply the new display route.",
                "请保持外接电源连接，重启后新的显示输出路径才会生效。"
            )
        )?;
    }
    if !preview {
        writeln!(
            out,
            "  {}{}   {} {}",
            column(text("Result", "结果"), 15),
            term(&item["status"]).replace('_', " "),
            text("actual", "实际模式"),
            mode(&item["actual"])
        )?;
    }
    Ok(())
}

fn preview(out: &mut dyn Write, item: &Value) -> io::Result<()> {
    let mut warn = |value: &str| writeln!(out, "    {value}");
    if item["command"] == true {
        warn(text(
            "The device cannot report the result. Check the hardware after applying.",
            "设备无法回读结果，应用后请检查硬件。",
        ))?;
        if item["kind"] == "thermal_profile" {
            warn(text(
                "Changing this preset may replace custom fan curves.",
                "切换散热模式可能会覆盖自定义风扇曲线。",
            ))?;
        }
    }
    if item["kind"] == "fan_mode" && item["desired"] == "custom" {
        warn(text(
            "Apply all stored ASUS fan curves. Restoring automatic cooling preserves the curves.",
            "启用全部已保存的华硕风扇曲线。恢复自动散热会保留这些曲线。",
        ))?;
    }
    if item["save_all_bios"] == true {
        warn(text(
            "Close other BIOS tools and restart before making changes. Lenovo saves all staged BIOS changes together.",
            "请关闭其他 BIOS 工具并重启后再修改。联想会一并保存所有待提交的 BIOS 更改。",
        ))?;
    }
    if item["reboot"] == true && item["kind"] != "gpu_switch" {
        warn(text(
            "Restart required for this change to take effect.",
            "此更改需重启后才会生效。",
        ))?;
    }
    if item["driver_cached"] == true {
        warn(text(
            "Only the driver cache can be checked.",
            "仅能核对驱动缓存。",
        ))?;
    }
    if item["kind"] == "trackpoint_scroll" {
        warn(text(
            "Saved in your KDE user settings",
            "保存在当前用户的 KDE 设置中",
        ))?;
    }
    if item["thresholds"].is_number() {
        writeln!(
            out,
            "    {} {}% {}",
            text("limit", "上限"),
            plain(&item["thresholds"]),
            text("(driver cache)", "（驱动缓存）")
        )?;
    } else if let Some([start, end]) = item["thresholds"].as_array().map(Vec::as_slice) {
        writeln!(
            out,
            "    {} {}–{}%",
            text("thresholds", "阈值"),
            plain(start),
            plain(end)
        )?;
    }
    Ok(())
}

fn setting_change(out: &mut dyn Write, item: &Value) -> io::Result<()> {
    let kind = label(&plain(&item["kind"])).replace('_', " ");
    write!(out, "  {}  {kind}   ", plain(&item["device"]))?;
    let command = item["command"] == true;
    if !command && !item["previous"].is_null() {
        write!(out, "{} → ", setting(item, "previous"))?;
    }
    write!(out, "{}", setting(item, "desired"))?;
    if item["outcome"] == "accepted_without_readback" {
        return writeln!(
            out,
            "   {}",
            text("accepted without readback", "命令已接受，无法回读")
        );
    }
    let preview = item["status"] == "preview";
    // A display preview can include the exact current frequency, which
    // may differ slightly from the nominal integer selection.
    if let Some(hz) = item["actual_hz"].as_f64() {
        let title = if preview {
            text("current", "当前")
        } else {
            text("actual", "实际")
        };
        write!(out, "   {title} {hz} Hz")?;
    } else if !command && !preview && item["status"] != "skipped" && !item["actual"].is_null() {
        let source = if item["driver_cached"] == true {
            text("driver cache", "驱动缓存")
        } else {
            text("actual", "实际")
        };
        write!(out, "   {source} {}", setting(item, "actual"))?;
    }
    writeln!(out, "   {}", term(&item["status"]).replace('_', " "))?;
    for point in item["pwm_points"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "    {} °C    PWM {} → {}",
            plain(&point["temperature_celsius"]),
            plain(&point["previous"]),
            plain(&point["desired"])
        )?;
    }
    Ok(())
}

pub(super) fn write(out: &mut dyn Write, item: &Value) -> io::Result<()> {
    let reviewing = item["status"] == "preview";
    if reviewing && let Some(warning) = crate::i18n::override_notice(item) {
        writeln!(out, "  {warning}")?;
    }
    if item["kind"] == "gpu_switch" {
        gpu_change(out, item)?;
    } else {
        setting_change(out, item)?;
    }
    if reviewing {
        preview(out, item)?;
    }
    if (reviewing || item["pwm_points"].is_array())
        && item["confirmation"].as_str().is_some_and(|v| !v.is_empty())
    {
        writeln!(out, "    {}", notice(&item["confirmation"]))?;
    }
    if item["error"].as_str().is_some_and(|v| !v.is_empty()) {
        writeln!(out, "    {}", notice(&item["error"]))?;
    }
    Ok(())
}

/// A stored BIOS intent can survive a restart without a successful
/// verification. Avoid prompting for another restart in that case.
pub(super) fn firmware(out: &mut dyn Write, pending: &Value) -> io::Result<()> {
    let Some(entries) = pending.as_array() else {
        return Ok(());
    };
    if entries.is_empty() {
        return writeln!(
            out,
            "{}",
            text(
                "No pending firmware changes reported.",
                "未检测到待生效的固件更改。"
            )
        );
    }
    let restart = text("Restart required", "需要重启");
    for item in entries {
        if item["kind"] == "firmware_pending_reboot" {
            writeln!(out, "  {}  {restart}", plain(&item["controller"]))?;
        } else {
            let current = &item["current"];
            let state = if item["reboot"] == true {
                restart
            } else {
                text("Unverified", "未经验证")
            };
            writeln!(
                out,
                "  {}  {} → {}   {state}",
                plain(&item["device"]),
                plain(&current["current"]),
                plain(&current["pending"])
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_failed_graphics_switch_does_not_announce_the_proposed_policy() {
        let mut row = json!({"kind":"gpu_switch","desired":"auto","policy":"manual","target":"eco",
            "actual":"hybrid","previous":"hybrid","status":"preview"});
        let mut out = Vec::new();
        write(&mut out, &row).unwrap();
        let policy = text("Policy", "切换策略");
        let explanation = text("Standard on AC power", "接通电源时使用标准模式");
        let preview = String::from_utf8(out).unwrap();
        assert!(preview.contains(policy) && preview.contains(explanation));

        row["status"] = json!("failed");
        row["error"] = json!("Switch rejected");
        let mut out = Vec::new();
        write(&mut out, &row).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("Switch rejected") && shown.contains(text("actual", "实际模式")));
        assert!(!shown.contains(policy) && !shown.contains(explanation));
    }

    #[test]
    fn report_readback_and_errors_even_when_the_failed_step_has_extra_fields() {
        let mut out = Vec::new();
        for item in [
            json!({"kind":"fan_curve","device":"cpu-fan","previous":"auto","desired":"airflow",
                "status":"restore_failed","actual":"silent","error":"Readback mismatch",
                "pwm_points":[{"temperature_celsius":45,"previous":50,"desired":90}]}),
            json!({"kind":"rgb_color","device":"motherboard","command":true,"desired":"#112233",
                "status":"unverified","actual":"#776655","error":"RGB\nwrite interrupted"}),
        ] {
            write(&mut out, &item).unwrap();
        }
        let shown = String::from_utf8(out).unwrap();
        for marker in [
            "45 °C    PWM 50 → 90",
            "silent",
            "#112233",
            "RGB write interrupted",
        ] {
            assert!(shown.contains(marker), "{shown}");
        }
        assert!(!shown.contains("#776655"));
        assert!(shown.contains("restore failed") || shown.contains("恢复失败"));
        assert!(shown.contains("Readback mismatch") || shown.contains("回读值不符"));
    }

    #[test]
    fn motherboard_lighting_previews_the_scope_and_only_acknowledges_the_send() {
        let mut row = json!({
            "kind":"rgb_color", "device":"motherboard", "command":true, "manual_only":true,
            "desired":"#112233", "status":"preview", "confirmation":"All lighting zones"
        });
        let mut out = Vec::new();
        write(&mut out, &row).unwrap();
        let preview = String::from_utf8(out).unwrap();
        assert!(preview.contains("#112233") && preview.contains("All lighting zones"));

        row["status"] = json!("unverified");
        row["outcome"] = json!("accepted_without_readback");
        let mut out = Vec::new();
        write(&mut out, &row).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains(text("accepted without readback", "命令已接受")));
        assert!(!shown.contains("All lighting zones") && !shown.contains('→'));
    }

    #[test]
    fn unverified_bios_targets_are_not_promised_after_another_restart() {
        let mut out = Vec::new();
        firmware(&mut out,&json!([
            {"kind":"firmware","device":"TrackPoint","current":{"current":null,"pending":"Automatic"},"reboot":false},
            {"kind":"firmware","device":"FnLock","current":{"current":"Disable","pending":"Enable"},"reboot":true},
        ])).unwrap();
        let shown = String::from_utf8(out).unwrap();
        let mut lines = shown.lines();
        let first = lines.next().unwrap();
        assert!(first.contains("TrackPoint  — → Automatic"));
        assert!(first.contains("Unverified") || first.contains("未经验证"));
        let second = lines.next().unwrap();
        assert!(second.contains("FnLock  Disable → Enable"));
        assert!(second.contains("Restart required") || second.contains("需要重启"));
    }

    #[test]
    fn preview_keeps_warnings_and_never_presents_a_cached_value_as_final() {
        let mut out = Vec::new();
        let row = json!({"kind":"battery_charge_limit","device":"BAT1","previous":60,"desired":80,
            "actual":90,"driver_cached":true,"status":"preview"});
        write(&mut out, &row).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("60% → 80%") && !shown.contains("90%"));
        assert!(shown.contains("driver cache") || shown.contains("驱动缓存"));
    }
}
