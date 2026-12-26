//! A profile draft owns a fixed set of channels and values. Polls must never
//! rewrite it or silently redirect a selection to a newly discovered device.
use super::{EditFields, Flyout, ProfileField, Words, model, view};
use crate::core::{
    Action, Capability, Change, Request, Response, Snapshot,
    profile::{BUILTINS, Profile},
    safety,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString};
use std::collections::BTreeMap;

pub(super) const CAPTURE: &str = "profile.capture";

struct Channel {
    target: Change,
    values: Vec<Value>,
    // Driver generations stay in this draft. Only slot names belong in TOML.
    battery_id: Option<String>,
}

pub(super) struct Draft {
    previous: Option<String>,
    revision: u64,
    channels: Vec<Channel>,
    fields: ModelRc<ProfileField>,
}

fn charge(kind: &str) -> bool {
    matches!(kind, "battery_charge_limit" | "battery_charge_threshold")
}

fn available(cap: &Capability, s: &Snapshot) -> Option<Change> {
    match cap.kind.as_str() {
        "performance_profile" | "fan_curve" => (),
        kind if charge(kind) => (),
        "keyboard_backlight" | "rgb_effect" | "rgb_color" if cap.device == "keyboard" => (),
        _ => return None,
    }
    if !cap.readable
        || cap.current.is_null()
        || view::session_control(s, cap)
        || safety::strix_header(cap)
    {
        return None;
    }
    let change = Change {
        kind: cap.kind.clone(),
        device: (cap.kind != "performance_profile").then(|| cap.device.clone()),
        value: cap.current.clone(),
    };
    let op = safety::prepare(s, &change).ok()?;
    (!safety::manual_only(&op) && !op.capability.reboot).then_some(change)
}

pub(super) fn can_capture(s: &Snapshot) -> bool {
    s.capabilities.iter().any(|cap| available(cap, s).is_some())
}

fn title(ui: &Flyout, text: &str) -> SharedString {
    ui.global::<Words>().invoke_title(text.into())
}

fn label(ui: &Flyout, change: &Change) -> SharedString {
    let kind = title(ui, &change.kind);
    match change.device.as_deref() {
        Some(device) if !matches!(device, "system" | "keyboard" | "internal") => {
            format!("{kind} · {}", title(ui, device)).into()
        }
        None if charge(&change.kind) => format!("{kind} · {}", title(ui, "unknown")).into(),
        _ => kind,
    }
}

fn append_controls(targets: &mut Vec<Change>, state: &Snapshot) {
    // Resolve an implicit legacy limit only when there is a single slot.
    // In a dual system the unassigned row can be omitted and replaced by
    // an explicit selection. Never preselect the first enumerated battery.
    if let [battery] = state.batteries.as_slice() {
        for target in targets.iter_mut().filter(|t| charge(&t.kind)) {
            target.device.get_or_insert_with(|| battery.id.clone());
        }
    }
    let mut packs = BTreeMap::new();
    for change in state
        .capabilities
        .iter()
        .filter_map(|c| available(c, state))
    {
        if charge(&change.kind) {
            if targets
                .iter()
                .any(|t| charge(&t.kind) && t.device == change.device)
            {
                continue;
            }
            // Some drivers publish both a stop limit and a start/stop pair
            // for one physical slot. Preserve saved choices, otherwise
            // offer the pair so both thresholds can be edited together.
            let slot = change.device.clone();
            if change.kind == "battery_charge_threshold" || !packs.contains_key(&slot) {
                packs.insert(slot, change);
            }
        } else if !targets
            .iter()
            .any(|t| t.kind == change.kind && (t.device.is_none() || t.device == change.device))
        {
            targets.push(change);
        }
    }
    targets.extend(packs.into_values());
}

impl Channel {
    fn open(
        ui: &Flyout,
        s: &Snapshot,
        target: Change,
        saved: bool,
        capture: bool,
    ) -> (Self, ProfileField) {
        let mut values = vec![target.value.clone()];
        let mut battery_id = None;
        if let Some(cap) = s.capabilities.iter().find(|cap| {
            cap.kind == target.kind
                && target
                    .device
                    .as_ref()
                    .map_or_else(|| !charge(&target.kind), |d| cap.device == *d)
        }) {
            if charge(&target.kind) {
                battery_id = Some(cap.id.clone());
            }
            for value in std::iter::once(cap.current.clone()).chain(view::candidates(s, cap)) {
                if !values.contains(&value)
                    && safety::validate(
                        s,
                        &Change {
                            value: value.clone(),
                            ..target.clone()
                        },
                    )
                    .is_ok()
                {
                    values.push(value);
                }
            }
        }
        let options = std::iter::once(title(ui, "omit_control"))
            .chain(
                values
                    .iter()
                    .map(|value| view::control_value(ui, &target.kind, value)),
            )
            .chain(battery_id.as_ref().map(|_| title(ui, "custom")));
        let pair = target.kind == "battery_charge_threshold";
        let field = ProfileField {
            label: label(ui, &target),
            choices: model(options),
            selected: i32::from(saved || capture && !charge(&target.kind)),
            custom: if battery_id.is_some() {
                values.len() as i32 + 1
            } else {
                0
            },
            pair,
            start: if pair {
                view::raw(&target.value[0]).into()
            } else {
                Default::default()
            },
            stop: if pair {
                view::raw(&target.value[1]).into()
            } else if battery_id.is_some() {
                view::raw(&target.value).into()
            } else {
                Default::default()
            },
        };
        (
            Channel {
                target,
                values,
                battery_id,
            },
            field,
        )
    }
}

impl Draft {
    pub(super) fn open(
        ui: &Flyout,
        s: &Snapshot,
        existing: Option<Profile>,
    ) -> Result<Self, String> {
        let mut targets = match &existing {
            Some(profile) => profile.changes().map_err(|e| e.message)?,
            None => Vec::new(),
        };
        let saved = targets.len();
        append_controls(&mut targets, s);
        if targets.is_empty() {
            return Err("Profile unavailable for this device".into());
        }
        let mut channels = Vec::new();
        let mut fields = Vec::new();
        for (i, target) in targets.into_iter().enumerate() {
            let (channel, field) = Channel::open(ui, s, target, i < saved, existing.is_none());
            channels.push(channel);
            fields.push(field);
        }
        let previous = existing.map(|p| p.name);
        let fields = model(fields);
        ui.set_edit_fields(EditFields {
            value: previous.as_deref().unwrap_or_default().into(),
            ..Default::default()
        });
        ui.set_profile_fields(fields.clone());
        ui.set_editor_prompt(previous.as_deref().unwrap_or_default().into());
        ui.set_validation_error("".into());
        ui.set_editor("profile".into());
        Ok(Self {
            previous,
            revision: s.automation.config_revision,
            channels,
            fields,
        })
    }

    pub(super) fn compose(&self, name: &str) -> Result<Profile, String> {
        let mut changes = Vec::new();
        for (channel, field) in self.channels.iter().zip(self.fields.iter()) {
            if field.selected == 0 {
                continue;
            }
            let value = if channel.battery_id.is_some() && field.selected == field.custom {
                super::editor::charge_value(
                    (channel.target.kind == "battery_charge_threshold")
                        .then_some(field.start.as_str()),
                    &field.stop,
                )?
            } else {
                let index = usize::try_from(field.selected - 1).map_err(|_| "Invalid profile")?;
                channel.values.get(index).ok_or("Invalid profile")?.clone()
            };
            changes.push(Change {
                value,
                ..channel.target.clone()
            });
        }
        Profile::compose(name.trim().to_owned(), changes).map_err(|e| e.message)
    }

    pub(super) fn action(&self, name: &str, state: &Snapshot) -> Result<Action, String> {
        if self.revision != state.automation.config_revision
            || state.automation.config_error.is_some()
        {
            return Err("profile_stale".into());
        }
        let profile = self.compose(name)?;
        let previous = self.previous.clone().filter(|old| *old == profile.name);
        if BUILTINS.contains(&profile.name.as_str())
            || (previous.is_none() && state.profiles.contains(&profile.name))
        {
            return Err("Profile name already exists".into());
        }
        let ops = profile.plan(state).map_err(|e| e.message)?;
        for (channel, field) in self.channels.iter().zip(self.fields.iter()) {
            if field.selected != 0
                && charge(&channel.target.kind)
                && !ops.iter().any(|op| {
                    let cap = &op.capability;
                    channel.battery_id.as_ref() == Some(&cap.id)
                        && channel.target.kind == cap.kind
                        && channel.target.device.as_ref() == Some(&cap.device)
                })
            {
                return Err("Device or current value changed".into());
            }
        }
        let toml = toml::to_string_pretty(&profile).map_err(|_| "Cannot encode profile")?;
        Ok(Action::ProfileSave {
            previous,
            toml,
            revision: self.revision,
        })
    }
}

pub(super) fn matches(request: &Request, response: &Response) -> bool {
    let Action::ProfileSave {
        previous,
        toml,
        revision,
    } = &request.action
    else {
        return true;
    };
    let Some(s) = &response.snapshot else {
        return false;
    };
    let status = &s.automation;
    let affected: Vec<_> = status
        .rule_details
        .iter()
        .map(|r| &r.rule)
        .filter(|r| !r.disabled && Some(&r.profile) == previous.as_ref())
        .map(|r| &r.name)
        .collect();
    status.config_revision == *revision
        && status.config_error.is_none()
        && response.data.get("previous") == Some(&json!(previous))
        && response.data["rules"] == json!(affected)
        && response.data["pause"] == (status.enabled && !affected.is_empty())
        && Profile::parse(toml).is_ok_and(|profile| response.data["profile"] == json!(profile))
}

/// Show the complete set of stored actions, with a separate affected-rule warning.
pub(super) fn preview(ui: &Flyout, profile: &Profile, data: &Value) -> String {
    let caption = if data["previous"].is_string() {
        "update_profile"
    } else {
        "save_profile"
    };
    let mut lines = vec![format!("{} · {}", title(ui, caption), profile.name)];
    for change in profile.changes().unwrap_or_default() {
        lines.push(format!(
            "{} → {}",
            label(ui, &change),
            view::control_value(ui, &change.kind, &change.value)
        ));
    }
    if let Some(rules) = data["rules"].as_array().filter(|rules| !rules.is_empty()) {
        let names = rules
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("{} · {names}", title(ui, "rules")));
    }
    if data["pause"] == true {
        lines.push(title(ui, "pause_profile_rules").to_string());
    }
    lines.join("\n")
}
