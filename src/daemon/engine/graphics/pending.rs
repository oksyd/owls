//! Write the MUX intent before sending the command. A firmware register can
//! report its next value immediately, even while the old route is still active.
use super::{Capability, Failure, Result, Snapshot, Status, Value, json, safety};
use crate::hal::journal::{self, boot};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Record {
    boot: String,
    model: String,
    board: String,
    controller: String,
    from: String,
    target: String,
}

#[derive(Default)]
pub(super) struct Pending {
    file: Option<PathBuf>,
    record: Option<Record>,
    same_boot: Option<bool>,
    fault: bool,
    pub(super) route_error: Option<Failure>,
}

fn unavailable() -> Failure {
    Failure::new(
        12,
        "Cannot verify the pending GPU change. Check the service state directory and boot identity",
    )
}

impl Pending {
    pub fn open(config: Option<&Path>) -> Self {
        let Some(config) = config else {
            return Self::default();
        };
        Self::read(config.with_added_extension("gpu-pending.json"))
    }

    fn read(path: PathBuf) -> Self {
        let mut result = Self {
            file: Some(path.clone()),
            ..Self::default()
        };
        match journal::load::<Record>(&path) {
            Ok(None) => (),
            Ok(Some(record))
                if matches!(
                    (record.from.as_str(), record.target.as_str()),
                    ("discrete", "hybrid") | ("hybrid", "discrete")
                ) =>
            {
                result.record = Some(record)
            }
            _ => result.fault = true,
        }
        result
    }

    pub fn stage(&mut self, state: &Snapshot, cap: &Capability, target: &Value) -> Result<()> {
        if self.fault || self.record.is_some() {
            return Err(unavailable());
        }
        let path = self.file.as_ref().ok_or_else(unavailable)?;
        let record = Record {
            boot: boot::mark().ok_or_else(unavailable)?,
            model: state.device.model.clone(),
            board: state.motherboard.model.clone(),
            controller: cap.controller.clone(),
            from: cap.current.as_str().ok_or_else(unavailable)?.into(),
            target: target.as_str().ok_or_else(unavailable)?.into(),
        };
        journal::create(path, &record).map_err(|_| unavailable())?;
        self.record = Some(record);
        self.same_boot = Some(true);
        Ok(())
    }

    pub fn clear(&mut self) {
        if self
            .file
            .as_ref()
            .is_some_and(|p| fs::remove_file(p).is_ok())
        {
            self.record = None;
            self.same_boot = None;
            self.route_error = None;
        } else {
            self.fault = true;
        }
    }

    /// Returns a one-time result for the event history after a verified restart.
    pub fn reconcile(
        &mut self,
        state: &mut Snapshot,
        provider: &mut dyn crate::core::Provider,
    ) -> Option<bool> {
        if state.simulated {
            return None;
        }
        // An elevated tray, a CLI invocation and the Windows service share
        // this journal. A different process may have staged or cleared it.
        #[cfg(any(windows, test))]
        if let Some(file) = &self.file
            && state.capabilities.iter().any(|cap| {
                safety::rog_graphics(cap)
                    || (safety::thinkpad_graphics(cap) && cap.controller == "Lenovo BIOS WMI")
            })
        {
            let current = Self::read(file.clone());
            if self.record != current.record || self.fault != current.fault {
                *self = current;
            }
        }
        if self.record.is_none() && !self.fault {
            return None;
        }
        let cap = state.capabilities.iter().position(safety::native_graphics);
        let mut target = Value::Null;
        let mut message = unavailable().message;
        if let Some(record) = &self.record
            && !self.fault
        {
            if self.same_boot.is_none() {
                self.same_boot = boot::matches(&record.boot);
            }
            let same_device =
                record.model == state.device.model && record.board == state.motherboard.model;
            if same_device {
                target = json!(record.target);
                if self.same_boot == Some(false) {
                    message = "Cannot verify the display route after restart. Check drivers and run owls probe".into();
                }
            }
            if let Some(index) = cap
                && same_device
                && state.capabilities[index].controller == record.controller
            {
                let pending = state
                    .capabilities
                    .iter()
                    .any(|c| c.kind == "firmware_pending_reboot" && c.current == true);
                let mode = &mut state.capabilities[index];
                if self.same_boot == Some(false)
                    && !pending
                    && mode.readable
                    && mode.verified
                    && (mode.current == record.target || mode.current == record.from)
                {
                    // Do not open graphics runtimes on every regular poll if
                    // the login session or internal panel is not ready yet.
                    if self.route_error.is_none() {
                        self.route_error = provider.verify_gpu_route(mode).err();
                    }
                    if let Some(error) = &self.route_error {
                        message = format!("{error}. Check the internal panel and run owls probe");
                        mode.current = Value::Null;
                    } else {
                        let applied = mode.current == record.target;
                        self.clear();
                        if !self.fault {
                            return Some(applied);
                        }
                    }
                } else if self.same_boot == Some(true) {
                    mode.current = json!(record.from);
                    message = "Restart to verify the requested graphics mode".into();
                } else {
                    mode.current = Value::Null;
                }
            }
        }
        if let Some(index) = cap {
            let mode = &mut state.capabilities[index];
            mode.status = Status::Blocked;
            mode.writable = false;
            mode.condition = message.clone();
        }
        state.capabilities.push(Capability {
            id: "owls.gpu.pending".into(),
            device: "system".into(),
            controller: "Owls".into(),
            kind: "gpu_pending".into(),
            source: "service".into(),
            status: Status::Blocked,
            reboot: self.same_boot == Some(true) && target.is_string() && !self.fault,
            current: target,
            condition: message,
            readable: true,
            updated_at: state.timestamp,
            ..Default::default()
        });
        None
    }
}
