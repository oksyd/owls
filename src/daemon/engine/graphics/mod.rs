//! Explicitly confirmed GPU transitions and a session-scoped AC/battery policy.
//! Only providers perform hardware I/O. Auto never moves the MUX or kills clients.
mod pending;

use super::{
    Engine, Failure, Operation, Receipt, Response, Result, Snapshot, Value, json, note, safety,
};
use crate::core::{
    Capability, Change, Status,
    control::{Control, GraphicsMode},
};
use pending::Pending;
use std::{
    path::Path,
    time::{Duration, Instant},
};

struct Auto {
    controller: String,
    source: String,
    id: String,
    device: String,
    vendor: String,
    model: String,
    board: crate::core::Board,
    last: Value,
    power: Option<bool>,
    since: Instant,
    retry_after: Option<Instant>,
    reason: String,
}

pub(super) struct Graphics {
    pending: Pending,
    auto: Option<Auto>,
}

impl Graphics {
    pub fn new(config: Option<&Path>) -> Self {
        Self {
            pending: Pending::open(config),
            auto: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.auto.is_some()
    }

    pub fn allow_route_probe(&mut self) {
        self.pending.route_error = None;
    }

    pub fn decorate(&self, view: &mut Snapshot) {
        let Some(cap) = view
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "gpu_switch")
        else {
            return;
        };
        if !safety::supports_auto(cap) && self.auto.is_none() {
            return;
        }
        if cap.writable && !cap.choices.iter().any(|v| v == "auto") {
            cap.choices.push("auto".into());
        }
        view.capabilities.push(Capability {
            id: "owls.gpu.policy".into(),
            kind: "gpu_policy".into(),
            device: "system".into(),
            controller: "Owls".into(),
            source: "service".into(),
            current: json!(if self.enabled() { "auto" } else { "manual" }),
            status: Status::ReadOnly,
            readable: true,
            verified: true,
            condition: self
                .auto
                .as_ref()
                .map(|a| a.reason.clone())
                .unwrap_or_default(),
            persistence: "runtime".into(),
            updated_at: view.timestamp,
            ..Default::default()
        });
    }
}

impl Engine {
    pub(super) fn reconcile_graphics(&mut self, state: &mut Snapshot) {
        match self
            .graphics
            .pending
            .reconcile(state, self.provider.as_mut())
        {
            Some(true) => note(&mut self.history, "Graphics mode verified after restart"),
            Some(false) => note(
                &mut self.alerts,
                "Graphics mode did not change after restart. Check firmware and drivers",
            ),
            None => (),
        }
    }

    /// A mode switch must be the only write: a pending MUX cannot be rolled
    /// back as part of a profile, and a policy must not outlive a failed batch.
    pub(super) fn switch_graphics(
        &mut self,
        op: &Operation,
        preview: bool,
        confirmed: bool,
    ) -> Result<Response> {
        let cap = &op.capability;
        let Control::Graphics(mode) = op.control else {
            return Err(Failure::new(3, "No verified graphics control path"));
        };
        let target = json!(mode.target(self.state.ac_connected)?);
        let reboot = !self.state.simulated && safety::mux_change(&cap.current, &target);
        let auto = mode == GraphicsMode::Auto;
        let prior_auto = self.graphics.enabled();
        let mut row = json!({
            "kind": "gpu_switch", "device": cap.device, "previous": cap.current,
            "desired": op.desired(), "target": target, "actual": cap.current, "reboot": reboot,
            "policy": if prior_auto {"auto"} else {"manual"}, "status": "preview"
        });
        if safety::thinkpad_graphics(cap) {
            row["gpu_firmware"] = json!(true);
            if cap.controller == "Lenovo BIOS WMI" {
                row["save_all_bios"] = json!(true);
            }
        }
        if cap.current != target && !self.state.simulated {
            self.provider.check_gpu(cap, &target)?;
        }
        if preview || !confirmed {
            let mut reply = if preview {
                Response::new(0, "Preview only")
            } else {
                Response::new(11, "Preview and confirm the graphics change")
            };
            reply.data = json!([row]);
            return Ok(reply);
        }

        let changed = cap.current != target;
        if reboot {
            self.graphics.pending.stage(&self.state, cap, &target)?;
        }
        // Cancel any previous policy before touching the hardware, even if a
        // later readback fails. Never let a timer blindly repeat the write.
        self.graphics.auto = None;
        let outcome = if changed {
            self.apply_graphics(cap, &target, reboot)
        } else {
            Ok(Receipt::Verified)
        };
        let mut reply = match outcome {
            Ok(Receipt::Verified) => {
                if auto {
                    self.graphics.auto = Some(Auto {
                        controller: cap.controller.clone(),
                        source: cap.source.clone(),
                        id: cap.id.clone(),
                        device: cap.device.clone(),
                        vendor: self.state.device.vendor.clone(),
                        model: self.state.device.model.clone(),
                        board: self.state.motherboard.clone(),
                        last: target.clone(),
                        power: self.state.ac_connected,
                        since: Instant::now(),
                        retry_after: None,
                        reason: String::new(),
                    });
                }
                row["status"] = json!(if changed || auto != prior_auto {
                    "verified"
                } else {
                    "unchanged"
                });
                Response::new(0, "Verified")
            }
            Ok(pending) => {
                row["status"] = json!("pending_reboot");
                pending.report()
            }
            Err(failure) => {
                row["status"] = json!(match failure.code {
                    9 | 12 => "unverified",
                    _ => "failed",
                });
                row["error"] = json!(failure.message);
                Response::new(failure.code, failure.message)
            }
        };
        if prior_auto != self.graphics.enabled() {
            self.state.revision = self.state.revision.saturating_add(1);
        }
        row["actual"] = if self.sampled.is_some() {
            self.current(op)
        } else {
            Value::Null
        };
        reply.data = json!([row]);
        note(
            &mut self.history,
            &format!("GPU {} → {target} — {}", op.desired(), reply.message),
        );
        Ok(reply)
    }

    fn apply_graphics(
        &mut self,
        cap: &Capability,
        target: &Value,
        reboot: bool,
    ) -> Result<Receipt> {
        let result = self.provider.write(cap, target);
        if reboot
            && result
                .as_ref()
                .is_err_and(|e| matches!(e.code, 2 | 3 | 4 | 6))
        {
            // These codes mean the provider refused *before* issuing a command.
            // On a timeout or uncertain result keep the journal and inhibit retries.
            self.graphics.pending.clear();
        }
        let probe = self.refresh(true);
        if let Some(receipt) = Receipt::from_driver(result)? {
            return Ok(receipt);
        }
        if reboot {
            return Ok(Receipt::PendingReboot(
                "Restart to verify the requested graphics mode".into(),
            ));
        }
        probe.map_err(|_| Failure::new(12, "GPU mode readback unavailable"))?;
        if !self.state.capabilities.iter().any(|actual| {
            actual.kind == "gpu_switch"
                && actual.id == cap.id
                && actual.device == cap.device
                && actual.controller == cap.controller
                && actual.source == cap.source
                && actual.readable
                && actual.verified
                && actual.current == *target
        }) {
            return Err(Failure::new(
                12,
                "GPU mode readback mismatch. Check graphics status before retrying",
            ));
        }
        Ok(Receipt::Verified)
    }

    pub(super) fn graphics_tick(&mut self, now: Instant) {
        let Some(mut auto) = self.graphics.auto.take() else {
            return;
        };
        let result = self.follow_power(&mut auto, now);
        match result {
            Ok(()) => self.graphics.auto = Some(auto),
            Err(error) => {
                self.state.revision = self.state.revision.saturating_add(1);
                note(&mut self.alerts, &format!("GPU Auto stopped — {error}"));
            }
        }
    }

    fn follow_power(&mut self, auto: &mut Auto, now: Instant) -> Result<()> {
        let changed = || {
            Failure::new(
                6,
                "Graphics controller, permissions or mode changed externally",
            )
        };
        let mut channels = self
            .state
            .capabilities
            .iter()
            .filter(|cap| cap.kind == "gpu_switch");
        let cap = channels.next().ok_or_else(changed)?;
        if channels.next().is_some()
            || self.state.device.vendor != auto.vendor
            || self.state.device.model != auto.model
            || self.state.motherboard != auto.board
            || cap.controller != auto.controller
            || cap.source != auto.source
            || cap.id != auto.id
            || cap.device != auto.device
        {
            return Err(changed());
        }
        if self.state.deferred.contains(&"gpu_switch")
            && cap.status == Status::Unavailable
            && !cap.verified
            && !cap.writable
            && !cap.readable
            && cap.current.is_null()
        {
            // Restart the AC debounce after a successful probe. No command
            // is scheduled until the mode and authorization match again.
            auto.power = None;
            auto.retry_after = None;
            auto.reason = cap.condition.clone();
            return Ok(());
        }
        if cap.current != auto.last || !cap.writable || !cap.verified || !safety::supports_auto(cap)
        {
            return Err(changed());
        }
        if auto.power != self.state.ac_connected {
            auto.since = now;
            auto.power = self.state.ac_connected;
            auto.retry_after = None;
            auto.reason.clear();
        }
        // Ignore transient AC events. A blocked preflight may be checked again,
        // but a failed or unverified hardware command is never auto-retried.
        if auto.power.is_none()
            || now.duration_since(auto.since) < Duration::from_secs(3)
            || auto.retry_after.is_some_and(|until| now < until)
        {
            return Ok(());
        }
        let op = safety::prepare(
            &self.state,
            &Change {
                kind: "gpu_switch".into(),
                device: None,
                value: json!("auto"),
            },
        )?;
        let target = json!(GraphicsMode::Auto.target(auto.power)?);
        if target == auto.last {
            return Ok(());
        }
        if !self.state.simulated
            && let Err(e) = self.provider.check_gpu(&op.capability, &target)
        {
            if e.code != 6 {
                return Err(e);
            }
            auto.retry_after = Some(now + Duration::from_secs(30));
            if auto.reason != e.message {
                note(&mut self.history, &format!("GPU Auto waiting — {e}"));
                auto.reason = e.message;
            }
            return Ok(());
        }
        self.apply_graphics(&op.capability, &target, false)?;
        note(&mut self.history, &format!("GPU Auto → {target}"));
        auto.last = target;
        auto.reason.clear();
        auto.retry_after = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
