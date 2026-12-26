//! A single worker owns the registry, configuration, and all hardware operations.
mod automation;
mod batch;
mod charging;
mod firmware;
mod graphics;
mod profiles;
use crate::core::{
    Action, Change, Failure, Outcome, Provider, Request, Response, Snapshot,
    control::Control,
    cooling::Curve,
    now_ms,
    policy::{Config, Policy},
    profile::Profile,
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

enum Receipt {
    Verified,
    PendingReboot(String),
    AcceptedWithoutReadback,
}

impl Receipt {
    // Platform drivers also serve preflight requests. Convert their legacy
    // restart acknowledgement at the write boundary, before failure handling.
    fn from_driver(result: Result<()>) -> Result<Option<Self>> {
        match result {
            Ok(()) => Ok(None),
            Err(Failure { code: 7, message }) => Ok(Some(Self::PendingReboot(message))),
            Err(error) => Err(error),
        }
    }

    fn report(self) -> Response {
        let (outcome, code, message) = match self {
            Self::Verified => (Outcome::Verified, 0, "Verified".into()),
            Self::PendingReboot(message) => (Outcome::PendingReboot, 7, message),
            Self::AcceptedWithoutReadback => (
                Outcome::AcceptedWithoutReadback,
                12,
                "Request accepted. Hardware readback unavailable.".into(),
            ),
        };
        let mut response = Response::new(code, message);
        response.outcome = Some(outcome);
        response
    }
}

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
    document: Option<config::Document>,
    config_revision: u64,
    path: Option<PathBuf>,
    config_error: Option<Failure>,
    policy: Policy,
    applied: profiles::Applied,
}

fn note(log: &mut VecDeque<String>, message: &str) {
    if log.len() >= 64 {
        log.pop_front();
    }
    log.push_back(format!("{} {message}", now_ms()));
}

impl Engine {
    #[cfg(windows)]
    pub(super) fn desktop_tasks(&self) -> (bool, bool) {
        (self.graphics.enabled(), self.charging_active())
    }

    #[cfg(any(windows, test))]
    pub(super) fn desktop_controls(provider: Box<dyn Provider>, path: &std::path::Path) -> Self {
        // Share hardware journals across the CLI, tray and service. The
        // desktop must never load or run the machine's automation policy.
        Self::new(provider, Some(path.to_path_buf()), Ok(Config::default()))
    }

    pub fn from_file(mut provider: Box<dyn Provider>, path: Option<PathBuf>) -> Self {
        let mut document = path.as_ref().map(|_| config::Document::default());
        let loaded = document
            .as_mut()
            .zip(path.as_deref())
            .and_then(|(file, path)| file.poll(path, true))
            .unwrap_or_else(|| Ok(Config::default()));
        if let Ok(config) = &loaded {
            provider.set_cooling(config.cooling(path.as_deref()));
        }
        let mut service = Self::new(provider, path, loaded);
        service.document = document;
        service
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
            document: None,
            config_revision: now_ms().max(1),
            path,
            config_error,
            policy: Policy::default(),
            applied: profiles::Applied::default(),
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
        self.reconcile_profiles(false);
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
        s.profile = self
            .applied
            .selected(&self.state)
            .filter(|name| {
                self.config_error.is_none() || crate::core::profile::BUILTINS.contains(name)
            })
            .map(str::to_owned);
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
        self.describe_profiles(&mut s);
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

    fn revise(&mut self) {
        self.config_revision = self.config_revision.saturating_add(1);
        self.state.revision = self.state.revision.saturating_add(1);
    }

    fn install_config(&mut self, next: Config, external: bool) {
        self.revise();
        let old = &self.config;
        if self.config_error.take().is_some()
            || old.curves != next.curves
            || old.strix_pump != next.strix_pump
        {
            self.provider
                .set_cooling(next.cooling(self.path.as_deref()));
            self.sampled = None;
        }
        if old.alerts != next.alerts {
            self.alert_states.clear();
            self.sampled = None;
        }
        self.applied.retain_unchanged(old, &next);
        let targets_changed = next
            .enabled_rules()
            .any(|r| !old.same_profile(&next, &r.profile));
        let policy_changed = old.rules != next.rules || old.automation != next.automation;
        if targets_changed || policy_changed {
            self.policy.reconcile(old, &next);
            if !next.automation.enabled {
                self.policy = Policy::default();
            } else if targets_changed
                || external
                    && (old.automation != next.automation
                        || old.enabled_rules().ne(next.enabled_rules()))
            {
                self.policy.paused = true;
                note(
                    &mut self.history,
                    "Automation settings changed. Review the rules before resuming",
                );
            }
        }
        self.config = next;
    }

    fn reload(&mut self, force: bool) -> bool {
        let Some(result) = self
            .document
            .as_mut()
            .zip(self.path.as_deref())
            .and_then(|(file, path)| file.poll(path, force))
        else {
            return false;
        };
        match result {
            Ok(next) => self.install_config(next, true),
            Err(error) => {
                self.revise();
                self.config_error = Some(error);
                self.provider.set_cooling(Default::default());
                self.sampled = None;
            }
        }
        true
    }

    fn update(&mut self, config: Config, preview: bool) -> Result<()> {
        if let Some(error) = &self.config_error {
            return Err(error.clone());
        }
        config.validate()?;
        if preview {
            return Ok(());
        }
        if let Some((file, path)) = self.document.as_mut().zip(self.path.as_deref())
            && let Err(error) = file.save(path, &config)
        {
            self.reload(true);
            return Err(error);
        }
        self.install_config(config, false);
        Ok(())
    }

    pub fn handle(&mut self, request: Request) -> Response {
        let mut response = match self.execute(&request) {
            Ok(r) => r,
            Err(e) => Response::new(e.code, e.message),
        };
        if !request.dry_run && request.action.controls_hardware() {
            response.outcome = Some(response.outcome());
        }
        if self.sampled.is_some() {
            response.snapshot = Some(self.view())
        }
        response
    }

    fn preflight(&mut self, request: &Request) -> Result<()> {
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
        let mutation = request.action.controls_hardware()
            || matches!(
                request.action,
                Action::RuleSave { .. } | Action::ProfileSave { .. }
            );
        let changed = self.reload(false);
        self.refresh(mutation || probe)?;
        // The hardware probe can be slow. Resolve the document again after it
        // finishes, including replacements that preserve timestamps and size.
        let changed_during_probe = !matches!(request.action, Action::Status) && self.reload(true);
        if changed_during_probe {
            self.refresh(false)?;
        }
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
        let depends_on_config = match &request.action {
            Action::RuleSave { .. }
            | Action::RuleDelete { .. }
            | Action::ProfileSave { .. }
            | Action::ProfileImport { .. }
            | Action::ProfileDelete { .. } => true,
            Action::Automation { command } => command != "pause",
            Action::ProfileApply { name } | Action::ProfileShow { name } => {
                !crate::core::profile::BUILTINS.contains(&name.as_str())
            }
            Action::CurveShow { name } => Curve::preset(name).is_none(),
            Action::Set { change } => {
                change.value != "auto"
                    && (change.kind == "pump_mode"
                        || (change.kind == "fan_curve"
                            && change.value.as_str().and_then(Curve::preset).is_none()))
            }
            _ => false,
        };
        if depends_on_config {
            if let Some(error) = &self.config_error {
                return Err(error.clone());
            }
            if (changed || changed_during_probe)
                && !preview
                && !matches!(
                    request.action,
                    Action::ProfileShow { .. } | Action::CurveShow { .. }
                )
            {
                return Err(config::conflict());
            }
        }
        Ok(())
    }

    fn execute(&mut self, request: &Request) -> Result<Response> {
        self.preflight(request)?;
        let preview = request.dry_run;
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
                let op = safety::prepare_set(&self.state, change)?;
                if matches!(op.control, Control::Graphics(_)) {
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
                    && let Control::FullCharge(start) = op.control
                    && op.desired() != op.capability.current
                {
                    let thresholds = self.full_charge(&op.capability, start, true)?;
                    let mut reply = self.apply(vec![op], None, true, false, false);
                    reply.data[0]["thresholds"] = thresholds;
                    return Ok(reply);
                }
                return Ok(self.apply(vec![op], None, preview, confirmed, false));
            }
            Action::ProfileApply { name } => {
                let ops = self.profile(name)?.plan(&self.state)?;
                if let [op] = ops.as_slice()
                    && matches!(op.control, Control::Graphics(_))
                {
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
            Action::ProfileSave {
                previous,
                toml,
                revision,
            } => {
                response.data = self.save_profile(request, previous.as_deref(), toml, *revision)?;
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
                if self.config.rules.iter().any(|rule| &rule.profile == name) {
                    return Err(Failure::new(
                        6,
                        "Remove rules that use this profile before deleting it",
                    ));
                }
                self.update(config, preview)?;
                response.data = json!({"name":name});
            }
            Action::Automation { command } => {
                self.automation_command(command, preview)?;
                response.data = json!({"command":command});
            }
            Action::RuleSave { revision, .. } | Action::RuleDelete { revision, .. } => {
                response.data = self.edit_rule(request, *revision)?;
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
                    && c.source == op.capability.source
                    && c.verified
                    && c.readable
            })
            .map(|c| c.current.clone())
            .unwrap_or_default()
    }

    fn write(&mut self, op: &Operation) -> Result<Receipt> {
        // Reselect the channel after each readback. A previous write might have
        // changed the available targets, limits, or controller ownership.
        let cap = &op.capability;
        let fresh = safety::prepare(
            &self.state,
            &Change {
                kind: cap.kind.clone(),
                device: Some(cap.device.clone()),
                value: op.desired(),
            },
        )?;
        if fresh.capability.id != cap.id
            || fresh.capability.current != cap.current
            || fresh.capability.controller != cap.controller
            || fresh.capability.source != cap.source
        {
            return Err(Failure::new(6, "Device or current value changed"));
        }
        if let Control::FullCharge(start) = op.control
            && !self.state.simulated
        {
            return self
                .full_charge(&fresh.capability, start, false)
                .map(|_| Receipt::Verified);
        }
        let firmware = matches!(op.control, Control::Firmware(_)) && !self.state.simulated;
        if firmware {
            self.firmware.stage(&self.state, &fresh)?;
        }
        let result = self.provider.write(&fresh.capability, &op.desired());
        if firmware
            && result
                .as_ref()
                .is_err_and(|e| matches!(e.code, 2 | 3 | 4 | 6))
        {
            self.firmware.clear();
        }
        let readback = self.refresh(true);
        if let Some(receipt) = Receipt::from_driver(result)? {
            return Ok(receipt);
        }
        readback.map_err(|_| Failure::new(12, "Readback unavailable"))?;
        if safety::asus_command(cap) {
            return Ok(Receipt::AcceptedWithoutReadback);
        }
        let actual = self.current(op);
        if cap.kind == "firmware" && cap.controller == "think-lmi" {
            let pending = self.state.capabilities.iter().any(|c| {
                c.kind == "firmware_pending_reboot"
                    && c.controller == cap.controller
                    && c.current == true
            });
            return if pending {
                Ok(Receipt::PendingReboot(
                    "Firmware change pending. Check the setting after reboot".into(),
                ))
            } else {
                Err(Failure::new(
                    12,
                    "Firmware did not confirm a pending change",
                ))
            };
        }
        if cap.reboot && actual.get("pending") == Some(&op.desired()) {
            return Ok(Receipt::PendingReboot("Pending reboot".into()));
        }
        if !profiles::verified(&self.state, op) {
            return Err(Failure::new(12, "Readback mismatch"));
        }
        Ok(Receipt::Verified)
    }

    pub fn tick(&mut self) {
        self.reload(false);
        let automate = self.config_error.is_none()
            && self.config.automation.enabled
            && !self.policy.paused
            && self.config.enabled_rules().next().is_some();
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
        self.automation_tick(now_ms());
    }
}

#[cfg(test)]
mod tests;
