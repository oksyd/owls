//! Temporary charge uses ThinkPad thresholds or the single ROG limit. A slot is a
//! routing hint only. Never restore a different battery or an external edit.
use super::{Engine, Failure, Result, Snapshot, Value, journal, json, note, now_ms};
use crate::core::{Capability, Change, ChargeRestore, Status, safety};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

// The untagged pair preserves existing ThinkPad recovery files. A single
// upper limit belongs exclusively to a live ASUS driver on the same boot.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Limits {
    Pair([u8; 2]),
    End(u8),
}

impl Limits {
    fn description(self) -> String {
        match self {
            Self::Pair([start, end]) => format!("{start}–{end}%"),
            Self::End(end) => format!("{end}% (driver cache)"),
        }
    }
    fn matches(self, channel: &Capability) -> bool {
        matches!(
            (self, channel.kind.as_str()),
            (Self::Pair(_), THRESHOLDS) | (Self::End(_), LIMIT)
        )
    }

    fn intermediate(self, current: &Value) -> bool {
        // When both limits change the only valid intermediate pair is
        // [original start, 100]. [99, original end] would be reversed.
        matches!(self, Self::Pair([start, end]) if end < 100 && current == &json!([start, 100]))
    }

    fn review_message(self, slot: &str) -> String {
        let (reason, command) = match self {
            Self::End(end) => ("driver cache reset after restart", format!("limit {end}")),
            Self::Pair([start, end]) => (
                "possible interrupted charge threshold change",
                format!("threshold {start} {end}"),
            ),
        };
        format!(
            "{reason}. Previous setting {}. Automatic restore disabled. Check the battery before reviewing owls battery {command} --device {slot} --dry-run",
            self.description()
        )
    }
}

fn full(cap: &Capability) -> Limits {
    if cap.kind == LIMIT {
        Limits::End(100)
    } else {
        Limits::Pair([99, 100])
    }
}
const LIMIT: &str = "battery_charge_limit";
const TTL_MS: u64 = 4 * 60 * 60 * 1000;
const THRESHOLDS: &str = "battery_charge_threshold";

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    pack: String,
    original: Limits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot: Option<String>,
    expires: u64,
}

pub(super) struct Slot {
    name: &'static str,
    path: PathBuf,
    task: Option<Task>,
    review: Option<Task>,
    damaged: bool,
    stopped: bool,
}

fn conflict() -> Failure {
    Failure::new(6, "Battery or charge policy changed. Check battery status")
}
fn storage() -> Failure {
    Failure::new(
        12,
        "Cannot verify temporary charge record. Check the service configuration directory",
    )
}

fn remove_record(path: &Path) -> std::io::Result<()> {
    fs::remove_file(path)?;
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}
fn supported(c: &Capability) -> bool {
    matches!(
        (c.kind.as_str(), c.controller.as_str(), c.source.as_str()),
        (THRESHOLDS, "thinkpad_acpi", "power_supply")
            | (LIMIT, "asus-wmi", "power_supply")
            | (THRESHOLDS, "Lenovo PM Device", "IBMPMDRV")
    ) && c.readable
        && c.verified
        && c.writable
        && c.status == Status::Available
}
fn valid(task: &Task) -> bool {
    task.pack.len() == 64
        && task.pack.bytes().all(|b| b.is_ascii_hexdigit())
        && task.expires > 0
        && match task.original {
            Limits::Pair([start, end]) => {
                task.boot.is_none() && start < end && end <= 100 && [start, end] != [99, 100]
            }
            Limits::End(limit) => {
                (1..100).contains(&limit) && task.boot.as_deref().is_some_and(|b| !b.is_empty())
            }
        }
}

impl Slot {
    pub fn open(path: Option<&Path>) -> Vec<Self> {
        let Some(config) = path else {
            return vec![];
        };
        ["BAT0", "BAT1", "BATC", "BATT"]
            .into_iter()
            .map(|name| {
                let path = config.with_added_extension(format!("{name}.full.json"));
                let load = |file: &Path| match journal::load::<Task>(file) {
                    Ok(None) => (None, false),
                    Ok(Some(task)) if valid(&task) => (Some(task), false),
                    _ => (None, true),
                };
                let (task, damaged) = load(&path);
                let (review, bad_review) = load(&path.with_extension("manual.json"));
                let mismatch = task.is_some() && review.is_some() && task != review;
                Self {
                    name,
                    path,
                    task,
                    review,
                    damaged: damaged || bad_review || mismatch,
                    stopped: false,
                }
            })
            .collect()
    }
    fn clear(&mut self) -> Result<()> {
        if remove_record(&self.path).is_err() {
            self.damaged = true;
            return Err(storage());
        }
        self.task = None;
        self.stopped = false;
        Ok(())
    }

    // Persist the non-replayable copy *before* removing the live task. If
    // both survive a crash, only matching records can complete the move.
    fn require_review(&mut self) {
        if self.damaged {
            return;
        }
        let Some(task) = self.task.as_ref() else {
            return;
        };
        if self.review.is_none()
            && journal::create(&self.path.with_extension("manual.json"), task).is_err()
        {
            self.damaged = true;
            return;
        }
        if remove_record(&self.path).is_err() {
            self.damaged = true;
            return;
        }
        self.review = self.task.take();
        self.stopped = false;
    }

    fn clear_review(&mut self) {
        if remove_record(&self.path.with_extension("manual.json")).is_ok() {
            self.review = None;
        } else {
            self.damaged = true;
        }
    }
    fn finish_due(&self, s: &Snapshot, now: u64) -> bool {
        self.task.as_ref().is_some_and(|task| {
            !self.stopped
                && !self.damaged
                && self.review.is_none()
                && (now >= task.expires
                    || task.expires.saturating_sub(now) > TTL_MS
                    || s.batteries.iter().any(|b| {
                        b.id == self.name
                            && (b.percent.is_some_and(|v| v >= 100.)
                                || b.status.eq_ignore_ascii_case("full"))
                    }))
        })
    }
}

impl Engine {
    pub(super) fn charging_active(&self) -> bool {
        self.charging
            .iter()
            .any(|s| s.task.is_some() && !s.stopped && !s.damaged)
    }
    pub(super) fn reconcile_charging(&mut self, s: &mut Snapshot) {
        if s.simulated {
            return;
        }
        #[cfg(windows)]
        if s.capabilities
            .iter()
            .any(|c| c.controller == "Lenovo PM Device" && supported(c))
        {
            // Another desktop process may have restored a temporary limit.
            for (slot, disk) in self
                .charging
                .iter_mut()
                .zip(Slot::open(self.path.as_deref()))
            {
                if slot.task != disk.task || slot.review != disk.review || disk.damaged {
                    *slot = disk;
                }
            }
        }
        for slot in &mut self.charging {
            let channel = s
                .capabilities
                .iter()
                .find(|c| c.device == slot.name && supported(c));
            let mut manual = slot.review.is_some();
            if let Some(boot) = slot.task.as_ref().and_then(|task| task.boot.as_deref()) {
                match journal::boot::matches(boot) {
                    Some(false) => manual = true,
                    None => slot.damaged = true,
                    Some(true) => {}
                }
            }
            let Some(channel) = channel else {
                // A read-only service can show the old setting, but cannot
                // settle a task or consume its recovery record.
                if manual && let Some(task) = slot.review.as_ref().or(slot.task.as_ref()) {
                    s.alerts.push(format!(
                        "{} {}",
                        slot.name,
                        task.original.review_message(slot.name)
                    ));
                } else if slot.task.is_some() || slot.damaged {
                    s.alerts.push(format!("{} temporary charge recovery needs the original pack and an authorized service", slot.name));
                }
                continue;
            };
            let mut condition = if channel.kind == LIMIT {
                "Temporary upper limit for up to four hours. Driver cache only, check after restarting"
            } else {
                "Allow a full charge for up to four hours"
            }.to_owned();
            let mut charge_restore = None;
            let mut status = Status::Available;
            if manual {
                slot.require_review();
            } else if let Some(task) = &slot.task {
                if slot.damaged
                    || !task.original.matches(channel)
                    || self.provider.battery_identity(channel).as_ref().ok() != Some(&task.pack)
                {
                    status = Status::Conflict;
                    condition =
                        "Waiting for the original battery. No thresholds were changed".into();
                } else if task.original.intermediate(&channel.current) {
                    slot.require_review();
                } else if channel.current != json!(full(channel)) {
                    // Includes a crash before the initial write and a restart
                    // after successful recovery but before deleting the record.
                    if channel.current != json!(task.original) {
                        note(
                            &mut self.alerts,
                            &format!(
                                "{} thresholds changed externally. Temporary charge cancelled",
                                slot.name
                            ),
                        );
                    }
                    let _ = slot.clear();
                } else {
                    // A matching live task is the sole source of the previous
                    // limits. Never send a pack fingerprint or boot marker.
                    let (start, end) = match task.original {
                        Limits::Pair([start, end]) => (Some(start), end),
                        Limits::End(end) => (None, end),
                    };
                    charge_restore = Some(ChargeRestore {
                        start,
                        end,
                        deadline_ms: (!slot.stopped).then_some(task.expires),
                    });
                    condition = if slot.stopped {
                        "Automatic charge recovery stopped".into()
                    } else {
                        format!(
                            "Restore {} after full charge or timeout",
                            task.original.description()
                        )
                    };
                }
            } else if channel.current == json!(full(channel)) {
                status = Status::ReadOnly;
                condition = "Already configured for full charging".into();
            }
            if let Some(review) = &slot.review {
                // Raw limit and threshold commands remain available for an
                // explicit correction. Never convert a later 100% setting
                // back into an active recovery job.
                if !slot.damaged
                    && review.original.matches(channel)
                    && channel.current != json!(full(channel))
                    && !review.original.intermediate(&channel.current)
                {
                    if channel.current != json!(review.original) {
                        note(
                            &mut self.alerts,
                            &format!(
                                "{} charge settings changed. Previous setting was {}. Keeping the current values",
                                slot.name,
                                review.original.description()
                            ),
                        );
                    }
                    slot.clear_review();
                } else {
                    status = Status::Conflict;
                    condition = review.original.review_message(slot.name);
                }
            }
            if slot.damaged {
                status = Status::Conflict;
                condition = storage().message;
            }
            if status == Status::Conflict {
                s.alerts.push(format!("{} {condition}", slot.name));
            }
            s.capabilities.push(Capability {
                id: format!("{}.temporary", channel.id),
                kind: "battery_full".into(),
                device: channel.device.clone(),
                source: "service".into(),
                controller: channel.controller.clone(),
                current: json!(charge_restore.is_some()),
                charge_restore,
                status,
                readable: true,
                writable: status == Status::Available,
                verified: status == Status::Available,
                condition,
                persistence: "temporary".into(),
                updated_at: s.timestamp,
                ..Default::default()
            });
        }
    }

    // The service is the only caller that can translate a saved task back to
    // a verified limit or threshold pair. Normal user threshold writes stay blocked.
    pub(super) fn full_charge(
        &mut self,
        cap: &Capability,
        start: bool,
        preview: bool,
    ) -> Result<Value> {
        let slot = self
            .charging
            .iter_mut()
            .find(|s| s.name == cap.device)
            .ok_or_else(conflict)?;
        if slot.damaged {
            return Err(storage());
        }
        if slot.review.is_some() {
            return Err(conflict());
        }
        let mut state = self.state.clone();
        state
            .capabilities
            .retain(|c| c.kind != "battery_full" || c.device != cap.device);
        let channel = state
            .capabilities
            .iter()
            .find(|c| c.device == cap.device && supported(c))
            .ok_or_else(conflict)?;
        let identity = self.provider.battery_identity(channel)?;
        let target = if start {
            if slot.task.is_some()
                || channel.current == json!(full(channel))
                || self.state.ac_connected != Some(true)
            {
                return Err(conflict());
            }
            full(channel)
        } else {
            let task = slot.task.as_ref().ok_or_else(conflict)?;
            if !task.original.matches(channel)
                || task.pack != identity
                || channel.current != json!(full(channel))
                || task
                    .boot
                    .as_deref()
                    .is_some_and(|boot| journal::boot::matches(boot) != Some(true))
            {
                return Err(conflict());
            }
            task.original
        };
        let operation = safety::prepare(
            &state,
            &Change {
                kind: channel.kind.clone(),
                device: Some(cap.device.clone()),
                value: json!(target),
            },
        )?;
        if operation.capability != *channel {
            return Err(conflict());
        }
        let planned = if start {
            let task = Task {
                boot: if channel.kind == LIMIT {
                    Some(journal::boot::mark().ok_or_else(storage)?)
                } else {
                    None
                },
                pack: identity.clone(),
                original: serde_json::from_value(channel.current.clone())
                    .map_err(|_| conflict())?,
                expires: now_ms().saturating_add(TTL_MS),
            };
            if !valid(&task) {
                return Err(conflict());
            }
            Some(task)
        } else {
            None
        };
        if preview {
            return Ok(operation.desired());
        }
        let result = if let Some(task) = planned {
            journal::create(&slot.path, &task).map_err(|_| storage())?;
            slot.task = Some(task);
            slot.stopped = false;
            self.provider.begin_full(channel, &operation.desired())
        } else {
            self.provider.write(channel, &operation.desired())
        };
        let readback = self.refresh(true);
        result?;
        readback.map_err(|_| Failure::new(12, "Charge thresholds could not be read back"))?;
        let actual = self
            .state
            .capabilities
            .iter()
            .find(|c| supported(c) && c.device == cap.device)
            .ok_or_else(conflict)?;
        if actual.current != operation.desired()
            || self.provider.battery_identity(actual)? != identity
            || !self.state.capabilities.iter().any(|c| {
                c.kind == "battery_full"
                    && c.device == cap.device
                    && c.current == start
                    && c.status == Status::Available
            })
        {
            return Err(Failure::new(
                12,
                "Battery or temporary charge readback mismatch",
            ));
        }
        Ok(operation.desired())
    }

    pub(super) fn charge_tick(&mut self, now: u64) {
        if self.state.simulated {
            return;
        }
        for i in 0..self.charging.len() {
            let slot = &self.charging[i];
            if !slot.finish_due(&self.state, now) {
                continue;
            }
            let name = slot.name;
            let Some(cap) = self
                .state
                .capabilities
                .iter()
                .find(|c| {
                    c.device == name && c.kind == "battery_full" && c.writable && c.current == true
                })
                .cloned()
            else {
                continue;
            };
            match self.full_charge(&cap, false, false) {
                Ok(_) => note(
                    &mut self.history,
                    &format!("{name} original charge thresholds restored"),
                ),
                Err(err) => {
                    // Never repeat a failed command on every tick.
                    self.charging[i].stopped = true;
                    note(
                        &mut self.alerts,
                        &format!("{name} charge recovery stopped. {err}"),
                    );
                    return;
                }
            }
        }
    }
}
