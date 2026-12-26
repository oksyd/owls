//! A short action list for the operator. The full local sample stays in --json.
use std::collections::{BTreeMap, BTreeSet};

use super::{Write, cells, io, label, message, notice, plain, term, text};
use crate::core::{control::Control, guidance::Reason};
use serde_json::Value;

pub(super) fn write(out: &mut dyn Write, report: &Value, quiet: bool) -> io::Result<()> {
    if report["service"] == "unavailable" {
        writeln!(out, "{}", notice(&report["message"]))?;
        writeln!(out, "  owls service status")?;
        writeln!(out, "  owls service start")?;
    } else {
        writeln!(
            out,
            "Owls {}   {} {}   {}   {} {}",
            plain(&report["owls_version"]),
            plain(&report["device"]["vendor"]),
            plain(&report["device"]["model"]),
            plain(&report["device"]["os"]),
            text("Service", "服务"),
            term(&report["service"]),
        )?;
        summary(out, report, quiet)?;
    }
    if let Some(path) = report.get("export") {
        writeln!(
            out,
            "{} {}",
            text("Saved redacted hardware report to", "已保存脱敏硬件报告至"),
            plain(path)
        )?;
    }
    Ok(())
}

// Wrap between complete names so a slot stays next to its control.
fn group(out: &mut dyn Write, title: &str, names: BTreeSet<String>) -> io::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    writeln!(out, "{title}")?;
    let mut width = 0;
    for name in names {
        let size = cells(&name);
        if width > 0 && width + 2 + size > 80 {
            writeln!(out)?;
            width = 0;
        }
        write!(out, "{}{name}", if width == 0 { "  " } else { ", " })?;
        width += 2 + size;
    }
    writeln!(out)
}

fn summary(out: &mut dyn Write, report: &Value, quiet: bool) -> io::Result<()> {
    let mut writable = BTreeSet::new();
    let mut commands = BTreeSet::new();
    let mut read_only = BTreeSet::new();
    let mut blocked = BTreeMap::<&str, BTreeSet<String>>::new();
    let channels = report["capabilities"].as_array().into_iter().flatten();
    let mut counts = BTreeMap::new();
    for kind in channels.clone().filter_map(|c| c["kind"].as_str()) {
        *counts.entry(kind).or_insert(0) += 1;
    }
    for item in channels {
        let Some(kind) = item["kind"].as_str() else {
            continue;
        };
        let mut name = label(kind).replace(char::is_control, " ").replace('_', " ");
        if counts[kind] > 1 && item["device"].as_str().is_some_and(|d| !d.is_empty()) {
            name.push_str(&format!(" ({})", plain(&item["device"])));
        }
        let group = match item["guidance"].as_str() {
            Some(reason) => blocked.entry(reason).or_default(),
            None if !Control::supports(kind) => continue,
            None if item["access"] == "writable" => &mut writable,
            None if item["access"] == "command" => &mut commands,
            None => &mut read_only,
        };
        group.insert(name);
    }
    if writable.is_empty() && commands.is_empty() {
        writeln!(
            out,
            "{}",
            text(
                "No adjustable controls detected.",
                "未检测到可调节的控制项。"
            )
        )?;
        if !read_only.is_empty()
            && report["simulated"] != true
            && matches!(report["service"].as_str(), Some("ready" | "degraded"))
        {
            writeln!(
                out,
                "{}",
                text(
                    "If you started owls daemon manually, check its --allow-writes option.",
                    "如果是手动启动的 owls daemon，请检查其 --allow-writes 选项。"
                )
            )?;
        }
    }
    for (reason, items) in blocked {
        group(out, &message(reason), items)?;
        if reason == Reason::StartService.message() {
            writeln!(out, "  owls service start")?;
        } else if reason == Reason::GraphicsConflict.message() {
            writeln!(out, "  owls gpu status")?;
            writeln!(out, "  owls gpu processes")?;
        } else if reason == Reason::RestoreCharge.message() {
            writeln!(out, "  owls battery list")?;
        }
    }
    group(out, text("Adjustable", "可调节"), writable)?;
    group(out, text("No readback", "无法回读"), commands)?;
    group(out, text("Read-only", "只读"), read_only)?;
    if !quiet {
        writeln!(
            out,
            "{}  owls capabilities",
            text("Device details", "设备详情")
        )?;
        writeln!(out, "{}  owls probe", text("Scan again", "重新检测"))?;
    }
    Ok(())
}
