//! Apply one reviewed plan, then reconcile automation against the final state.
use super::{
    Change, Control, Engine, Failure, Operation, Outcome, Receipt, Response, Result, Value, json,
    note, now_ms, profiles, safety,
};

fn cached(op: &Operation) -> bool {
    matches!(
        (
            op.capability.controller.as_str(),
            op.capability.kind.as_str()
        ),
        ("asus-wmi", "battery_charge_limit" | "battery_full")
            | ("asus_custom_fan_curve", "fan_mode")
            | (
                "asus-armoury",
                "cpu_power_limit" | "gpu_power_limit" | "gpu_temperature_target"
            )
            | ("asus::kbd_backlight", "rgb_color")
            | (
                "psmouse",
                "trackpoint_sensitivity" | "trackpoint_speed" | "trackpoint_press_to_select"
            )
    )
}

impl Engine {
    fn describe_change(&self, op: &Operation, preview: bool) -> Value {
        let cap = &op.capability;
        let mut row = json!({
            "kind":cap.kind, "device":cap.device,
            "previous":cap.current, "desired":op.desired(), "actual":cap.current,
            "reboot":cap.reboot, "driver_cached":cached(op),
            "status":if preview {"preview"} else {"skipped"}
        });
        if safety::manual_only(op) {
            row["manual_only"] = json!(true);
            row["command"] = json!(safety::asus_command(cap));
            row["unit"] = json!(cap.unit);
            row["confirmation"] = json!(cap.condition);
        }
        if safety::strix_header(cap) {
            row["confirmation"] = json!(cap.condition);
            if let Some(points) = self
                .state
                .capabilities
                .iter()
                .find(|c| {
                    c.device == cap.device
                        && c.kind.ends_with("_curve_points")
                        && c.source == "nct6775"
                })
                .and_then(|c| c.current.as_array())
                && let Control::FanCurve(name) | Control::PumpMode(name) = &op.control
            {
                row["pwm_points"] = json!(
                    points
                        .iter()
                        .map(|p| json!({
                            "temperature_celsius":p["temperature_celsius"],
                            "previous":p["pwm"],"desired":p["targets"][name]
                        }))
                        .collect::<Vec<_>>()
                );
            }
        }
        if cap.kind == "firmware" && cap.controller == "Lenovo BIOS WMI" {
            row["save_all_bios"] = json!(true);
        }
        row
    }

    pub(super) fn apply(
        &mut self,
        ops: Vec<Operation>,
        name: Option<&str>,
        preview: bool,
        confirmed: bool,
        automatic: bool,
    ) -> Response {
        if let Err(error) = crate::core::profile::check_batch(&ops, self.state.simulated, automatic)
        {
            return Response::new(error.code, error.message);
        }
        let header = ops.iter().any(|op| safety::strix_header(&op.capability));
        if header && (automatic || name.is_some() || ops.len() != 1) {
            return Response::new(
                6,
                "Confirm a STRIX header independently from profiles or rules",
            );
        }
        let individual = ops.iter().any(safety::manual_only);
        if individual && (automatic || name.is_some() || ops.len() != 1) {
            return Response::new(6, "Review this hardware control individually");
        }
        let risky = header
            || individual
            || ops
                .iter()
                .any(|op| op.capability.reboot || op.capability.kind == "firmware");
        let review = risky && (!confirmed || automatic);
        let mut rows: Vec<_> = ops
            .iter()
            .map(|op| self.describe_change(op, preview || review))
            .collect();
        let manual = !automatic && self.overrides_rules(&ops);
        // One warning for the entire plan, derived from the same decision
        // used at commit. A preview must never start or extend the timer.
        if (preview || review)
            && manual
            && let Some(first) = rows.first_mut()
        {
            first["override_minutes"] = json!(crate::core::policy::MANUAL_OVERRIDE_MINUTES);
        }
        let mut r = Response::new(
            0,
            if preview {
                "Preview only"
            } else if ops.iter().any(cached) {
                "Driver cache matched"
            } else {
                "Verified"
            },
        );
        if !preview && review {
            r = Response::new(
                11,
                if header {
                    "Review the STRIX header and PWM points before confirming"
                } else if individual {
                    "Review this hardware control individually"
                } else {
                    "Explicit confirmation required for graphics or firmware changes"
                },
            );
        } else if !preview {
            // Intermediate probes can reflect half of a new profile. Suspend
            // drift detection until the whole batch or its rollback finishes.
            let previous = std::mem::take(&mut self.applied);
            let mut written = Vec::new();
            match self.write_batch(&ops, &mut rows, &mut written) {
                Ok(Receipt::Verified) => (),
                Ok(pending) => r = pending.report(),
                Err(e) => {
                    r = Response::new(if written.is_empty() { e.code } else { 10 }, e.message);
                    self.rollback(&ops, &mut rows, &written);
                    note(&mut self.alerts, &r.message);
                }
            }
            for (op, row) in ops.iter().zip(&mut rows) {
                row["actual"] = if self.sampled.is_some() {
                    self.current(op)
                } else {
                    Value::Null
                };
            }
            self.applied = previous;
            let target = name.unwrap_or_else(|| {
                ops.first()
                    .map(|op| op.capability.kind.as_str())
                    .unwrap_or("change")
            });
            let event = format!("{target} — {}", r.message);
            tracing::info!(code = r.code, "{event}");
            note(&mut self.history, &event);
            if r.success {
                if manual {
                    self.policy.manual(now_ms());
                }
                if let Some(name) = name {
                    self.applied.record(name, ops, automatic);
                }
            }
            if self.sampled.is_some() {
                self.reconcile_profiles(!r.success);
            }
        }
        r.data = Value::Array(rows);
        r
    }

    fn write_batch(
        &mut self,
        ops: &[Operation],
        rows: &mut [Value],
        written: &mut Vec<usize>,
    ) -> Result<Receipt> {
        for (i, (op, row)) in ops.iter().zip(rows.iter_mut()).enumerate() {
            if op.capability.current == op.desired() {
                row["status"] = json!("unchanged");
                continue;
            }
            match self.write(op) {
                Ok(Receipt::Verified) => {
                    row["status"] = json!(if cached(op) {
                        "driver_readback"
                    } else {
                        "verified"
                    });
                    written.push(i);
                }
                Ok(pending) => {
                    let (status, outcome) = match &pending {
                        Receipt::PendingReboot(_) => ("pending_reboot", Outcome::PendingReboot),
                        _ => ("unverified", Outcome::AcceptedWithoutReadback),
                    };
                    row["status"] = json!(status);
                    row["outcome"] = json!(outcome);
                    return Ok(pending);
                }
                Err(error) => {
                    row["status"] = json!(match error.code {
                        9 | 12 => "unverified",
                        _ => "failed",
                    });
                    row["error"] = json!(error.message);
                    return Err(error);
                }
            }
        }
        // A later controller command may reset an earlier setting, even
        // one we skipped because it already matched during preflight.
        if ops.len() > 1 {
            let mut mismatch = false;
            for (op, row) in ops.iter().zip(rows) {
                if !profiles::verified(&self.state, op) {
                    row["status"] = json!("unverified");
                    row["error"] = json!("Readback mismatch");
                    mismatch = true;
                }
            }
            if mismatch {
                return Err(Failure::new(12, "Readback mismatch"));
            }
        }
        Ok(Receipt::Verified)
    }

    fn rollback(&mut self, ops: &[Operation], rows: &mut [Value], written: &[usize]) {
        let mut restored = Vec::new();
        for &i in written.iter().rev() {
            let old = &ops[i];
            // Never overwrite a newer external value or a replacement device.
            if self.sampled.is_none() || !profiles::verified(&self.state, old) {
                rows[i]["status"] = json!("unverified");
                continue;
            }
            if !old.capability.restorable {
                continue;
            }
            // Rebuild the inverse through validation, including any new limits.
            rows[i]["status"] = json!("restore_failed");
            if let Ok(reverse) = safety::prepare(
                &self.state,
                &Change {
                    kind: old.capability.kind.clone(),
                    device: Some(old.capability.device.clone()),
                    value: old.capability.current.clone(),
                },
            ) && reverse.capability.id == old.capability.id
                && reverse.capability.source == old.capability.source
                && reverse.capability.controller == old.capability.controller
                && reverse.capability.current == old.desired()
                && matches!(self.write(&reverse), Ok(Receipt::Verified))
            {
                restored.push((i, reverse));
            }
        }
        // Restoring one setting can invalidate a previous restoration too.
        for (i, reverse) in restored {
            if self.sampled.is_some() && profiles::verified(&self.state, &reverse) {
                rows[i]["status"] = json!("restored");
            }
        }
    }
}
