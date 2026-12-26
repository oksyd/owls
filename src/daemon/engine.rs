//! A single worker owns the registry, configuration, and all hardware operations.
mod charging;
mod firmware;
mod graphics;
use crate::core::{
    Action, Change, Failure, Provider, Request, Response, Snapshot,
    cooling::Curve,
    now_ms,
    policy::{Config, Policy},
    profile::{BUILTINS, Profile, invalid},
    safety::{self, Operation},
};
use crate::daemon::config;
use crate::hal::journal;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

const COMMAND_ACCEPTED: &str = "Request accepted. Hardware readback unavailable.";

type Result<T> = std::result::Result<T, Failure>;

pub struct Engine {
    provider: Box<dyn Provider>,
    graphics: graphics::Graphics,
    charging: Vec<charging::Slot>,
    firmware: firmware::Pending,
    state: Snapshot,
    sampled: Option<Instant>,
    manual_probe: Option<Instant>,
    samples: HashMap<String, VecDeque<f64>>,
    history: VecDeque<String>,
    alerts: VecDeque<String>,
    alert_states: Vec<crate::core::alerts::AlertState>,
    alert_history: VecDeque<String>,
    config: Config,
    path: Option<PathBuf>,
    config_error: Option<Failure>,
    policy: Policy,
    applied: Option<(String, Vec<Operation>)>,
}

fn note(log: &mut VecDeque<String>, message: &str) {
    if log.len() >= 64 {
        log.pop_front();
    }
    log.push_back(format!("{} {message}", now_ms()));
}

impl Engine {
    #[cfg(any(windows, test))]
    pub(super) fn desktop_controls(provider: Box<dyn Provider>, path: &std::path::Path) -> Self {
        // Share hardware journals across the CLI, tray and service. The
        // desktop must never load or run the machine's automation policy.
        Self::new(provider, Some(path.to_path_buf()), Ok(Config::default()))
    }

    pub fn new(provider: Box<dyn Provider>, path: Option<PathBuf>, loaded: Result<Config>) -> Self {
        let (config, config_error) = match loaded {
            Ok(c) => (c, None),
            Err(e) => {
                tracing::error!("{}", e);
                (Config::default(), Some(e))
            }
        };
        Self {
            provider,
            graphics: graphics::Graphics::new(path.as_deref()),
            charging: charging::Slot::open(path.as_deref()),
            firmware: firmware::Pending::open(path.as_deref()),
            state: Snapshot::default(),
            sampled: None,
            manual_probe: None,
            samples: HashMap::new(),
            history: VecDeque::new(),
            alerts: VecDeque::new(),
            alert_states: Vec::new(),
            alert_history: VecDeque::new(),
            config,
            path,
            config_error,
            policy: Policy::default(),
            applied: None,
        }
    }

    fn refresh(&mut self, force: bool) -> Result<()> {
        if !force
            && self
                .sampled
                .is_some_and(|t| t.elapsed() < Duration::from_millis(900))
        {
            return Ok(());
        }
        self.sampled = None;
        let mut state = self.provider.probe()?;
        self.reconcile_graphics(&mut state);
        self.firmware
            .reconcile(&mut state, &mut self.history, &mut self.alerts);
        self.reconcile_charging(&mut state);
        // Only control and identity changes invalidate a pending preview. Live
        // telemetry should continue to update while a dialog is open.
        let controls = |s: &Snapshot| {
            s.capabilities
                .iter()
                .filter(|c| {
                    c.writable
                        || (c.source == "nct6775" && c.kind.ends_with("_curve_points"))
                        || (c.controller == "asus_custom_fan_curve" && c.kind == "fan_curve_points")
                })
                .map(|c| {
                    let mut cap = c.clone();
                    cap.updated_at = 0;
                    cap
                })
                .collect::<Vec<_>>()
        };
        state.revision = if self.state.device != state.device
            || self.state.motherboard != state.motherboard
            || self.state.ac_connected != state.ac_connected
            || controls(&state) != controls(&self.state)
        {
            now_ms().max(self.state.revision.saturating_add(1))
        } else {
            self.state.revision
        };
        self.samples
            .retain(|key, _| state.sensors.iter().any(|s| &s.id == key));
        for s in &mut state.sensors {
            if s.status == "cached" {
                continue;
            }
            if let Some(value) = s.value.filter(|v| v.is_finite()) {
                let h = self.samples.entry(s.id.clone()).or_default();
                if h.len() == 60 {
                    h.pop_front();
                }
                h.push_back(value);
                s.min = h.iter().copied().reduce(f64::min);
                s.max = h.iter().copied().reduce(f64::max);
                s.average = Some(h.iter().sum::<f64>() / h.len() as f64);
            }
        }
        if let Some((_, ops)) = &self.applied
            && ops.iter().any(|op| {
                !state.capabilities.iter().any(|c| {
                    c.id == op.capability.id
                        && c.controller == op.capability.controller
                        && c.current == op.desired
                })
            })
        {
            self.applied = None;
            self.policy.paused = true;
            note(
                &mut self.alerts,
                "Applied settings changed externally. Automation paused.",
            );
        }
        self.alert_states
            .resize_with(self.config.alerts.len(), Default::default);
        for (rule, alarm) in self.config.alerts.iter().zip(&mut self.alert_states) {
            if let Some(event) = alarm.update(rule, &state.sensors, state.timestamp) {
                tracing::info!("{event}");
                note(&mut self.alert_history, &event);
            }
            if alarm.active {
                let direction = if rule.threshold > rule.restore_threshold {
                    "high"
                } else {
                    "low"
                };
                state.alerts.push(format!(
                    "{} {direction} ({} {})",
                    rule.sensor, rule.threshold, rule.unit
                ));
            }
        }
        self.state = state;
        self.sampled = Some(Instant::now());
        Ok(())
    }

    fn view(&self) -> Snapshot {
        let mut s = self.state.clone();
        self.firmware.decorate(&mut s);
        self.graphics.decorate(&mut s);
        // Preserve the provider's writable channels internally for recovery.
        // Clients should not offer threshold edits until the task ends.
        for active in self
            .state
            .capabilities
            .iter()
            .filter(|c| c.kind == "battery_full" && c.current == true)
        {
            for cap in s.capabilities.iter_mut().filter(|c| {
                c.device == active.device
                    && c.writable
                    && matches!(
                        c.kind.as_str(),
                        "battery_charge_limit" | "battery_charge_threshold"
                    )
            }) {
                cap.writable = false;
                cap.status = crate::core::Status::ReadOnly;
                cap.condition = "Restore temporary full charge first".into();
            }
        }
        s.service = if self.config_error.is_some() || !s.alerts.is_empty() {
            "degraded"
        } else {
            "ready"
        }
        .into();
        s.profile = self.applied.as_ref().map(|p| p.0.clone());
        s.profiles = BUILTINS
            .iter()
            .filter_map(|name| Profile::builtin(&s, name).map(|p| p.name))
            .chain(self.config.profiles.iter().map(|p| p.name.clone()))
            .collect();
        s.history = self.history.iter().cloned().collect();
        s.alerts.extend(self.alerts.iter().cloned());
        s.alert_history = self
            .alert_history
            .iter()
            .chain(self.alerts.iter())
            .cloned()
            .collect();
        s.alert_history.sort();
        if let Some(error) = &self.config_error {
            s.alerts.push(error.to_string())
        }
        s.automation.enabled = self.config.automation.enabled;
        s.automation.paused = self.policy.paused;
        s.automation.active_rule = self
            .policy
            .active
            .map(|i| self.config.rules[i].name.clone());
        s.automation.rules = self.config.rules.iter().map(|r| r.name.clone()).collect();
        s.automation.override_until = self.policy.manual_until.filter(|t| *t > now_ms());
        s
    }

    fn profile(&self, name: &str) -> Result<Profile> {
        Profile::builtin(&self.state, name)
            .or_else(|| {
                self.config
                    .profiles
                    .iter()
                    .find(|p| p.name == name)
                    .cloned()
            })
            .ok_or_else(|| Failure::new(3, "Profile unavailable for this device"))
    }

    fn update(&mut self, config: Config, preview: bool) -> Result<()> {
        config.validate()?;
        if !preview {
            if let Some(error) = &self.config_error {
                return Err(error.clone());
            }
            if let Some(path) = &self.path {
                config::save(path, &config)?
            }
            self.state.revision = self.state.revision.saturating_add(1);
            self.config = config;
        }
        Ok(())
    }

    pub fn handle(&mut self, request: Request) -> Response {
        let mut response = match self.execute(&request) {
            Ok(r) => r,
            Err(e) => Response::new(e.code, e.message),
        };
        if self.sampled.is_some() {
            response.snapshot = Some(self.view())
        }
        response
    }

    fn execute(&mut self, request: &Request) -> Result<Response> {
        let preview = request.dry_run;
        let probe = !preview
            && matches!(request.action, Action::Probe)
            && self
                .manual_probe
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
        if probe {
            self.manual_probe = Some(Instant::now());
            self.graphics.allow_route_probe();
        }
        // Preview and commit both need current power, pack and firmware state.
        let mutation = matches!(
            request.action,
            Action::Set { .. } | Action::FirmwareGraphics { .. } | Action::ProfileApply { .. }
        );
        self.refresh(mutation || probe)?;
        if !preview
            && request
                .expected_revision
                .is_some_and(|v| v != self.state.revision)
        {
            return Err(Failure::new(
                6,
                "Settings changed after preview. Review the current values.",
            ));
        }
        let mut response = Response::new(0, if preview { "Preview only" } else { "OK" });
        let gpu_confirmed =
            request.confirmed && (self.state.simulated || request.expected_revision.is_some());
        match &request.action {
            Action::Status | Action::Probe => (),
            Action::GpuProcesses => response.data = self.provider.gpu_processes()?,
            Action::FirmwareGraphics { change } => {
                let op = safety::prepare(&self.state, change)?;
                if !safety::thinkpad_graphics(&op.capability) || self.state.simulated {
                    return Err(Failure::new(3, "No matching firmware graphics control"));
                }
                return self.switch_graphics(&op, preview, gpu_confirmed);
            }
            Action::Set { change } => {
                let mut change = change.clone();
                if change.kind == "fan_curve"
                    && change.value == "auto"
                    && !self.state.simulated
                    && self.state.capabilities.iter().any(|cap| {
                        cap.kind == "fan_mode"
                            && matches!(
                                cap.controller.as_str(),
                                "thinkpad_acpi" | "asus_custom_fan_curve"
                            )
                    })
                {
                    change.kind = "fan_mode".into();
                }
                let op = safety::prepare(&self.state, &change)?;
                if change.kind == "gpu_switch" {
                    if !preview && safety::thinkpad_graphics(&op.capability) {
                        return Err(Failure::new(
                            11,
                            "ThinkPad graphics requires a firmware preview and confirmation",
                        ));
                    }
                    return self.switch_graphics(&op, preview, gpu_confirmed);
                }
                let confirmed = request.confirmed
                    && (!(change.kind == "firmware"
                        || safety::strix_header(&op.capability)
                        || safety::manual_only(&op))
                        || request.expected_revision.is_some());
                if preview
                    && !self.state.simulated
                    && change.kind == "battery_full"
                    && op.desired != op.capability.current
                {
                    let thresholds = self.full_charge(&op.capability, op.desired == true, true)?;
                    let mut reply = self.apply(vec![op], None, true, false, false);
                    reply.data[0]["thresholds"] = thresholds;
                    return Ok(reply);
                }
                return Ok(self.apply(vec![op], None, preview, confirmed, false));
            }
            Action::ProfileApply { name } => {
                let ops = self.profile(name)?.plan(&self.state)?;
                if let [op] = ops.as_slice()
                    && op.capability.kind == "gpu_switch"
                {
                    if safety::thinkpad_graphics(&op.capability) {
                        return Err(Failure::new(
                            3,
                            "ThinkPad BIOS changes cannot be applied through a profile",
                        ));
                    }
                    return self.switch_graphics(op, preview, gpu_confirmed);
                }
                return Ok(self.apply(ops, Some(name), preview, request.confirmed, false));
            }
            Action::ProfileShow { name } => {
                response.data = json!(
                    toml::to_string_pretty(&self.profile(name)?)
                        .map_err(|_| Failure::new(1, "Cannot encode profile"))?
                );
            }
            Action::CurveShow { name } => {
                let curve = Curve::preset(name)
                    .or_else(|| {
                        self.config
                            .curves
                            .iter()
                            .find(|curve| &curve.name == name)
                            .cloned()
                    })
                    .filter(|_| {
                        self.state
                            .capabilities
                            .iter()
                            .any(|c| c.kind == "fan_curve" && c.choices.contains(name))
                    })
                    .ok_or_else(|| Failure::new(3, "Curve unavailable"))?;
                response.data = json!(
                    toml::to_string_pretty(&curve)
                        .map_err(|_| Failure::new(1, "Cannot encode curve"))?
                );
            }
            Action::ProfileImport { toml } => {
                let p = Profile::parse(toml)?;
                let ops = p.plan(&self.state)?;
                response.data = json!({"name":p.name,"changes":ops.len()});
                let mut config = self.config.clone();
                config.profiles.push(p);
                self.update(config, preview)?;
            }
            Action::ProfileDelete { name } => {
                let mut config = self.config.clone();
                config.profiles.retain(|p| &p.name != name);
                if self.config.profiles.len() == config.profiles.len() {
                    return Err(Failure::new(3, "Only user profiles can be deleted"));
                }
                self.update(config, preview)?;
                response.data = json!({"name":name});
            }
            Action::Automation { command } => {
                let mut config = self.config.clone();
                match command.as_str() {
                    "enable" | "disable" => {
                        config.automation.enabled = command == "enable";
                        self.update(config, preview)?;
                        if !preview {
                            self.policy = Policy::default()
                        }
                    }
                    "pause" | "resume" => {
                        if !preview {
                            self.policy = Policy::default();
                            self.policy.paused = command == "pause";
                            self.state.revision = self.state.revision.saturating_add(1);
                        }
                    }
                    _ => return Err(invalid("Unknown automation command")),
                }
                response.data = json!({"command":command});
            }
            Action::AlertTest => {
                if !preview {
                    note(&mut self.alerts, "Test alert");
                    note(&mut self.history, "Test alert");
                }
                response.data = json!({"alert":"test"});
            }
        }
        Ok(response)
    }

    fn current(&self, op: &Operation) -> Value {
        self.state
            .capabilities
            .iter()
            .find(|c| {
                c.id == op.capability.id
                    && c.controller == op.capability.controller
                    && c.device == op.capability.device
                    && c.kind == op.capability.kind
                    && c.readable
            })
            .map(|c| c.current.clone())
            .unwrap_or_default()
    }

    fn write(&mut self, op: &Operation) -> Result<()> {
        // Reselect the channel after each readback. A previous write might have
        // changed the available targets, limits, or controller ownership.
        let cap = &op.capability;
        let fresh = safety::prepare(
            &self.state,
            &Change {
                kind: cap.kind.clone(),
                device: Some(cap.device.clone()),
                value: op.desired.clone(),
            },
        )?;
        if fresh.capability.id != cap.id
            || fresh.capability.current != cap.current
            || fresh.capability.controller != cap.controller
        {
            return Err(Failure::new(6, "Device or current value changed"));
        }
        if cap.kind == "battery_full" && !self.state.simulated {
            return self
                .full_charge(&fresh.capability, op.desired == true, false)
                .map(|_| ());
        }
        let firmware = cap.kind == "firmware" && !self.state.simulated;
        if firmware {
            self.firmware.stage(&self.state, &fresh)?;
        }
        let result = self.provider.write(&fresh.capability, &op.desired);
        if firmware
            && result
                .as_ref()
                .is_err_and(|e| matches!(e.code, 2 | 3 | 4 | 6))
        {
            self.firmware.clear();
        }
        let readback = self.refresh(true);
        result?;
        readback.map_err(|_| Failure::new(12, "Readback unavailable"))?;
        if safety::asus_command(cap) {
            return Err(Failure::new(12, COMMAND_ACCEPTED));
        }
        let actual = self.current(op);
        if cap.kind == "firmware" && cap.controller == "think-lmi" {
            let pending = self.state.capabilities.iter().any(|c| {
                c.kind == "firmware_pending_reboot"
                    && c.controller == cap.controller
                    && c.current == true
            });
            return if pending {
                Err(Failure::new(
                    7,
                    "Firmware change pending. Check the setting after reboot",
                ))
            } else {
                Err(Failure::new(
                    12,
                    "Firmware did not confirm a pending change",
                ))
            };
        }
        if cap.reboot && actual.get("pending") == Some(&op.desired) {
            return Err(Failure::new(7, "Pending reboot"));
        }
        if actual != op.desired {
            return Err(Failure::new(12, "Readback mismatch"));
        }
        Ok(())
    }

    fn apply(
        &mut self,
        ops: Vec<Operation>,
        name: Option<&str>,
        preview: bool,
        confirmed: bool,
        automatic: bool,
    ) -> Response {
        if ops.iter().any(|op| op.capability.kind == "gpu_switch") {
            return Response::new(
                6,
                "Confirm a graphics mode separately from profiles and rules",
            );
        }
        // A profile binds a slot name, not a battery generation. Never apply
        // persisted thresholds to a replacement pack without a fresh request.
        if !self.state.simulated
            && automatic
            && ops
                .iter()
                .any(|op| op.capability.kind.starts_with("battery_"))
        {
            return Response::new(
                6,
                "Check battery identity and apply charge settings manually",
            );
        }
        let mut packs = std::collections::HashSet::new();
        if ops.iter().any(|op| {
            op.capability.kind.starts_with("battery_") && !packs.insert(&op.capability.device)
        }) {
            return Response::new(2, "Overlapping charge settings for one battery");
        }
        let header = ops.iter().any(|op| safety::strix_header(&op.capability));
        if header && (automatic || name.is_some() || ops.len() != 1) {
            return Response::new(
                6,
                "Confirm a STRIX header independently from profiles or rules",
            );
        }
        if ops.iter().any(safety::manual_only) && (automatic || name.is_some() || ops.len() != 1) {
            return Response::new(6, "Review this hardware control individually");
        }
        let risky = header
            || ops.iter().any(safety::manual_only)
            || ops
                .iter()
                .any(|op| op.capability.reboot || op.capability.kind == "firmware");
        let cached = |op: &Operation| {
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
                        "trackpoint_sensitivity"
                            | "trackpoint_speed"
                            | "trackpoint_press_to_select"
                    )
            )
        };
        let mut rows: Vec<_> = ops
            .iter()
            .map(|op| {
                let cap = &op.capability;
                let mut row = json!({
                    "kind":cap.kind, "device":cap.device,
                    "previous":cap.current, "desired":op.desired, "actual":cap.current,
                    "reboot":cap.reboot, "driver_cached":cached(op),
                    "status":if preview || (risky && !confirmed) {"preview"} else {"skipped"}
                });
                if safety::manual_only(op) {
                    row["manual_only"] = json!(true);
                    row["command"] = json!(safety::asus_command(cap));
                    row["unit"] = json!(cap.unit);
                    row["confirmation"] = json!(cap.condition);
                }
                if header {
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
                        && let Some(name) = op.desired.as_str()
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
            })
            .collect();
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
        if !preview && risky && (!confirmed || automatic) {
            r = Response::new(
                11,
                if header {
                    "Review the STRIX header and PWM points before confirming"
                } else if ops.iter().any(safety::manual_only) {
                    "Review this hardware control individually"
                } else {
                    "Explicit confirmation required for graphics or firmware changes"
                },
            );
        } else if !preview {
            let previous = self.applied.take();
            let mut done = Vec::new();
            for (i, op) in ops.iter().enumerate() {
                if op.capability.current == op.desired {
                    rows[i]["status"] = json!("unchanged");
                    continue;
                }
                let result = self.write(op);
                rows[i]["actual"] = if self.sampled.is_some() {
                    self.current(op)
                } else {
                    Value::Null
                };
                match result {
                    Ok(()) => {
                        rows[i]["status"] = json!(if cached(op) {
                            "driver_readback"
                        } else {
                            "verified"
                        });
                        done.push(i);
                    }
                    Err(e) => {
                        rows[i]["status"] = json!(match e.code {
                            7 => "pending_reboot",
                            12 => "unverified",
                            _ => "failed",
                        });
                        rows[i]["error"] = json!(e.message);
                        r = Response::new(if done.is_empty() { e.code } else { 10 }, e.message);
                        if e.code != 7 {
                            for &index in done.iter().rev() {
                                let old = &ops[index];
                                if !old.capability.restorable
                                    || self.sampled.is_none()
                                    || self.current(old) != old.desired
                                {
                                    continue;
                                }
                                let mut reverse = old.clone();
                                std::mem::swap(
                                    &mut reverse.desired,
                                    &mut reverse.capability.current,
                                );
                                let restored = self.write(&reverse).is_ok();
                                rows[index]["status"] = json!(if restored {
                                    "restored"
                                } else {
                                    "restore_failed"
                                });
                                rows[index]["actual"] = if self.sampled.is_some() {
                                    self.current(old)
                                } else {
                                    Value::Null
                                };
                            }
                            if r.message != COMMAND_ACCEPTED {
                                note(&mut self.alerts, &r.message);
                            }
                        }
                        break;
                    }
                }
            }
            let target = name.unwrap_or_else(|| {
                ops.first()
                    .map(|op| op.capability.kind.as_str())
                    .unwrap_or("change")
            });
            let event = format!("{target} — {}", r.message);
            tracing::info!(code = r.code, "{event}");
            note(&mut self.history, &event);
            if r.success {
                if !automatic {
                    self.policy.manual(now_ms());
                }
                if let Some(name) = name {
                    self.applied = Some((name.to_owned(), ops));
                } else if let Some((name, previous)) = previous
                    && previous.iter().all(|op| self.current(op) == op.desired)
                {
                    self.applied = Some((name, previous));
                }
            }
        }
        r.data = Value::Array(rows);
        r
    }

    pub fn tick(&mut self) {
        let automate =
            self.config.automation.enabled && !self.policy.paused && !self.config.rules.is_empty();
        let temporary = self.charging_active()
            || self
                .state
                .capabilities
                .iter()
                .any(|c| c.kind == "battery_full" && c.current == true);
        if (!automate && !temporary && !self.graphics.enabled() && self.config.alerts.is_empty())
            || self.refresh(false).is_err()
        {
            return;
        }
        if self.charging_active() {
            self.charge_tick(now_ms());
            if self.sampled.is_none() {
                return;
            }
        }
        self.graphics_tick(Instant::now());
        if self.sampled.is_none() {
            return;
        }
        if let Some(i) = self.policy.evaluate(&self.config, &self.state, now_ms()) {
            let rule = &self.config.rules[i];
            let name = rule.profile.clone();
            note(&mut self.history, &format!("Rule {}", rule.name));
            match self.profile(&name).and_then(|p| p.plan(&self.state)) {
                Ok(ops) => {
                    let r = self.apply(ops, Some(&name), false, false, true);
                    if !r.success {
                        self.policy.paused = true;
                        note(&mut self.alerts, "Automation paused after failed action");
                    }
                }
                Err(e) => {
                    note(&mut self.alerts, &e.message);
                    self.policy.paused = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
