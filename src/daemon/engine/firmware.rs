//! Record one user-confirmed firmware change. Never replay it. The Lenovo
//! drivers can expose the next value before it takes effect on the next boot.
use super::{
    Failure, Operation, Result, Snapshot,
    journal::{self, boot},
    json, note, safety,
};
use crate::core::{Capability, Status};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Intent {
    boot: String,
    model: String,
    board: String,
    controller: String,
    key: String,
    previous: String,
    target: String,
}

#[derive(Default)]
pub(super) struct Pending {
    path: Option<PathBuf>,
    intent: Option<Intent>,
    damaged: bool,
    same_boot: Option<bool>,
}

fn unavailable() -> Failure {
    Failure::new(
        12,
        "Cannot verify the pending BIOS change. Check the service state directory",
    )
}
fn lenovo(c: &Capability) -> bool {
    c.kind == "firmware" && matches!(c.controller.as_str(), "Lenovo BIOS WMI" | "think-lmi")
}

impl Pending {
    pub fn open(config: Option<&Path>) -> Self {
        let Some(config) = config else {
            return Self::default();
        };
        let path = config.with_added_extension("bios-pending.json");
        Self::read(path)
    }

    fn read(path: PathBuf) -> Self {
        let mut result = Self {
            path: Some(path.clone()),
            ..Default::default()
        };
        match journal::load::<Intent>(&path) {
            Ok(None) => (),
            Ok(Some(saved))
                if saved.previous != saved.target
                    && !saved.boot.is_empty()
                    && [&saved.previous, &saved.target].iter().all(|value| {
                        safety::firmware_value(&saved.controller, &saved.key, value)
                    }) =>
            {
                result.intent = Some(saved)
            }
            _ => result.damaged = true,
        }
        result
    }

    pub fn stage(&mut self, state: &Snapshot, op: &Operation) -> Result<()> {
        let cap = &op.capability;
        if self.damaged || self.intent.is_some() || !lenovo(cap) {
            return Err(unavailable());
        }
        let path = self.path.as_ref().ok_or_else(unavailable)?;
        let crate::core::control::Control::Firmware(target) = &op.control else {
            return Err(unavailable());
        };
        let intent = Intent {
            boot: boot::mark().ok_or_else(unavailable)?,
            model: state.device.model.clone(),
            board: state.motherboard.model.clone(),
            controller: cap.controller.clone(),
            key: cap.device.clone(),
            previous: cap.current.as_str().ok_or_else(unavailable)?.into(),
            target: target.clone(),
        };
        journal::create(path, &intent).map_err(|_| unavailable())?;
        self.intent = Some(intent);
        self.same_boot = Some(true);
        Ok(())
    }

    pub fn clear(&mut self) {
        if self
            .path
            .as_ref()
            .is_some_and(|p| fs::remove_file(p).is_ok())
        {
            self.intent = None;
            self.same_boot = None;
        } else {
            self.damaged = true;
        }
    }

    pub fn reconcile(
        &mut self,
        state: &mut Snapshot,
        history: &mut VecDeque<String>,
        alerts: &mut VecDeque<String>,
    ) {
        if state.simulated {
            return;
        }
        // The elevated Windows CLI and tray can stage a change independently.
        #[cfg(any(windows, test))]
        if let Some(path) = &self.path
            && state
                .capabilities
                .iter()
                .any(|c| c.controller == "Lenovo BIOS WMI")
        {
            let disk = Self::read(path.clone());
            if disk.intent != self.intent || disk.damaged {
                *self = disk;
            }
        }
        let mux = state.capabilities.iter().any(|c| c.kind == "gpu_pending");
        if let Some(saved) = &self.intent {
            // Linux also exposes a pending bit. Missing data cannot confirm
            // that a boot has applied the requested setting.
            let ready = saved.controller == "Lenovo BIOS WMI"
                || state.capabilities.iter().any(|c| {
                    c.kind == "firmware_pending_reboot"
                        && c.controller == saved.controller
                        && c.readable
                        && c.current == false
                });
            if self.same_boot.is_none() {
                self.same_boot = boot::matches(&saved.boot);
            }
            if self.same_boot == Some(true)
                && saved.model == state.device.model
                && saved.board == state.motherboard.model
            {
                // Some firmware immediately returns the staged value. Keep the
                // running value in readback and in the Windows pointer aliases.
                for c in &mut state.capabilities {
                    if c.controller == saved.controller
                        && c.device == saved.key
                        && c.readable
                        && matches!(c.kind.as_str(), "firmware" | "touchpad" | "trackpoint")
                    {
                        c.current = json!(saved.previous);
                    }
                }
            }
            if self.same_boot == Some(false)
                && ready
                && !self.damaged
                && saved.model == state.device.model
                && saved.board == state.motherboard.model
                && let Some(c) = state.capabilities.iter().find(|cap| {
                    lenovo(cap)
                        && cap.controller == saved.controller
                        && cap.device == saved.key
                        && cap.readable
                        && cap.verified
                })
                && let Some(current) = c.current.as_str().or_else(|| c.current["current"].as_str())
            {
                if current == saved.target {
                    note(
                        history,
                        &format!("BIOS {} verified after restart", saved.key),
                    );
                } else {
                    note(
                        alerts,
                        &format!(
                            "BIOS {} did not match the requested value after restart",
                            saved.key
                        ),
                    );
                }
                self.clear();
            }
        }
        if self.damaged {
            state.alerts.push(unavailable().message);
        }
        if self.damaged || self.intent.is_some() || mux {
            for cap in &mut state.capabilities {
                if lenovo(cap) || safety::thinkpad_graphics(cap) {
                    cap.writable = false;
                    cap.status = Status::Blocked;
                    cap.condition =
                        "Verify the pending firmware change before another BIOS write".into();
                }
            }
        }
    }

    pub fn decorate(&self, state: &mut Snapshot) {
        if state.simulated {
            return;
        }
        if let Some(saved) = &self.intent {
            if let Some(c) = state.capabilities.iter_mut().find(|c| {
                lenovo(c)
                    && c.device == saved.key
                    && c.controller == saved.controller
                    && state.device.model == saved.model
                    && state.motherboard.model == saved.board
            }) {
                c.current = json!({"current": if self.same_boot==Some(true) { Some(&saved.previous) } else { None },
                    "pending":saved.target});
                c.reboot = self.same_boot == Some(true);
            } else {
                state
                    .alerts
                    .push("Awaiting a readable Lenovo BIOS interface for verification".into());
            }
        }
    }
}
