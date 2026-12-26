//! Draft text lives on the flyout, independently of previews and approvals.
//! The Rust side keeps the original device binding and rule revision.
use super::{EditFields, Flyout, RgbCodec, Words, model, view};
use crate::core::{
    Action, Capability, Change, Request, Response, Snapshot,
    policy::{Rule, Trigger},
    profile::Profile,
    safety,
};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, SharedString};

pub(super) fn decode_color(value: &str) -> Option<Color> {
    let hex = value.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::from_argb_encoded(0xff000000 | rgb))
}

fn hex_color(color: Color) -> String {
    format!(
        "#{:02X}{:02X}{:02X}",
        color.red(),
        color.green(),
        color.blue()
    )
}

pub(super) fn bind_colors(ui: &Flyout) {
    let codec = ui.global::<RgbCodec>();
    codec.on_decode(|value| decode_color(&value).unwrap_or_default());
    codec.on_hex(|color| hex_color(color).into());
}

#[test]
fn rgb_readings_distinguish_black_from_missing_or_invalid_input() {
    for value in ["", "000000", "#000", "#+00000", "#FFFFFF00", "#ZZZZZZ"] {
        assert!(decode_color(value).is_none());
    }
    assert_eq!(decode_color("#000000").unwrap().alpha(), 255);
    assert_eq!(hex_color(decode_color(" #00fa0b ").unwrap()), "#00FA0B");
}

pub(super) fn stored_color(cap: &Capability) -> bool {
    safety::aura(cap) && cap.condition.starts_with("Stored Static")
}

fn color_fields(cap: &Capability, fields: &mut EditFields) -> Option<&'static str> {
    // Reapplying a stored color selects Static when another effect is active.
    let stored = stored_color(cap);
    if let Some(color) = cap.current.as_str().and_then(decode_color) {
        fields.value = hex_color(color).into();
        if !stored {
            fields.initial_color = color;
        }
    }
    if stored {
        Some("aura_inactive")
    } else if safety::aura(cap) {
        Some("aura_color")
    } else if safety::asus_command(cap) {
        Some("command_tip")
    } else {
        None
    }
}

pub(super) enum Draft {
    Import,
    Profile(super::profiles::Draft),
    Hardware {
        change: Change,
        id: String,
        source: String,
        controller: String,
        session: bool,
        choices: Vec<i64>,
    },
    Rule {
        previous: Option<String>,
        revision: u64,
        profiles: Vec<String>,
    },
}

const EVENTS: [Trigger; 4] = [
    Trigger::AcConnected,
    Trigger::AcDisconnected,
    Trigger::BatteryBelow,
    Trigger::CpuAbove,
];
const STALE: &str = "Service settings changed. Reopen the rule and review it again";

pub(super) fn matches_rule(request: &Request, response: &Response) -> bool {
    let data = &response.data;
    let current = |revision| {
        response
            .snapshot
            .as_ref()
            .map(|s| &s.automation)
            .filter(|a| a.config_revision == revision && a.config_error.is_none())
    };
    let disarms = |status: &crate::core::AutomationStatus, name: Option<&str>| {
        status.enabled
            && status
                .rule_details
                .iter()
                .all(|entry| entry.rule.disabled || Some(entry.rule.name.as_str()) == name)
    };
    match &request.action {
        Action::RuleSave {
            previous,
            rule,
            revision,
        } => current(*revision).is_some_and(|status| {
            let command = if previous.is_some() {
                "edit_rule"
            } else {
                "create_rule"
            };
            data["command"] == command
                && data["rule"] == json!(rule)
                && (rule.disabled || status.automatic_profiles.contains(&rule.profile))
                && (data["turns_off"] == true)
                    == (rule.disabled && disarms(status, previous.as_deref()))
                && previous
                    .as_ref()
                    .is_none_or(|name| status.rules.contains(name))
                && data["changes"].as_array().is_some_and(|changes| {
                    if rule.disabled {
                        return changes.is_empty();
                    }
                    !changes.is_empty()
                        && changes.iter().all(|item| {
                            item["kind"].is_string()
                                && item["device"].is_string()
                                && !item["value"].is_null()
                        })
                })
        }),
        Action::RuleDelete { name, revision } => current(*revision).is_some_and(|status| {
            data["command"] == "delete_rule"
                && data
                    .get("turns_off")
                    .is_none_or(|off| *off == disarms(status, Some(name)))
                && status
                    .rule_details
                    .iter()
                    .any(|entry| entry.rule.name == *name && data["rule"] == json!(entry.rule))
                && data["changes"].as_array().is_some_and(Vec::is_empty)
        }),
        _ => true,
    }
}

pub(super) fn rule_preview(response: &Response, ui: &Flyout) -> Option<String> {
    let data = &response.data;
    let rule: Rule = serde_json::from_value(data.get("rule")?.clone()).ok()?;
    let command = data["command"].as_str()?;
    let title = |s: &str| ui.global::<Words>().invoke_title(s.into()).to_string();
    let mut lines = vec![
        format!("{}   ·   {}", title(command), rule.name),
        view::automation::describe(&rule, &title),
    ];
    if command != "delete_rule" {
        lines.push(title(if rule.disabled { "disabled" } else { "enabled" }));
    }
    if let Some(status) = response.snapshot.as_ref().map(|s| &s.automation) {
        if command == "delete_rule" && status.enabled && status.rules.len() == 1 {
            lines.push(title("delete_last_rule"));
        } else if data["turns_off"] == true {
            lines.push(title("rule_last_off"));
        } else if !rule.disabled && command != "delete_rule" {
            if !status.enabled {
                lines.push(title("rule_master_off"));
            } else if !status.paused && status.override_until.is_none() {
                lines.push(title("rule_armed"));
            }
        }
    }
    for item in data["changes"].as_array()? {
        let kind = item["kind"].as_str()?;
        let value = if kind == "battery_charge_threshold" {
            format!("{} – {}%", item["value"][0], item["value"][1])
        } else {
            title(&view::raw(&item["value"]))
        };
        lines.push(format!(
            "{} · {} → {value}",
            title(kind),
            title(item["device"].as_str()?)
        ));
    }
    Some(lines.join("\n"))
}

fn seconds(value: Option<u64>) -> SharedString {
    value
        .map(|v| {
            if v.is_multiple_of(1000) {
                (v / 1000).to_string()
            } else {
                format!("{}.{:03}", v / 1000, v % 1000)
                    .trim_end_matches('0')
                    .to_owned()
            }
        })
        .unwrap_or_default()
        .into()
}

// Never silently round an existing millisecond duration when editing a rule.
fn milliseconds(input: &str) -> Result<Option<u64>, String> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let (whole, part) = input.split_once('.').unwrap_or((input, ""));
    if part.len() > 3 || !part.bytes().all(|c| c.is_ascii_digit()) {
        return Err("invalid_seconds".into());
    }
    let fraction = format!("{part:0<3}")
        .parse::<u64>()
        .map_err(|_| "invalid_seconds")?;
    whole
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(1000))
        .and_then(|v| v.checked_add(fraction))
        .map(Some)
        .ok_or_else(|| "invalid_seconds".into())
}

fn number(input: &str) -> Result<i64, String> {
    input
        .trim()
        .parse()
        .map_err(|_| "Enter a whole number.".into())
}

#[test]
fn rule_timing_preserves_defaults_and_exact_milliseconds() {
    for value in [
        None,
        Some(0),
        Some(1),
        Some(1030),
        Some(60_000),
        Some(u64::MAX),
    ] {
        assert_eq!(milliseconds(&seconds(value)).unwrap(), value);
    }
    for invalid in ["-1", "0.0001", "NaN", "1e5", "18446744073709551.616"] {
        assert!(milliseconds(invalid).is_err());
    }
}

pub(super) fn charge_value(start: Option<&str>, stop: &str) -> Result<Value, String> {
    let stop = number(stop)?;
    if let Some(start) = start {
        let start = number(start)?;
        if !(0..stop).contains(&start) || stop > 100 {
            return Err("threshold_order".into());
        }
        Ok(json!([start, stop]))
    } else if (1..=100).contains(&stop) {
        Ok(json!(stop))
    } else {
        Err("Invalid battery charge threshold".into())
    }
}

fn hardware_value(kind: &str, form: &EditFields, choices: &[i64]) -> Result<Value, String> {
    match kind {
        "battery_charge_threshold" => charge_value(Some(&form.value), &form.upper),
        "battery_charge_limit" if choices.is_empty() => charge_value(None, &form.value),
        "rgb_color" => decode_color(&form.value)
            .map(|color| Value::String(hex_color(color)))
            .ok_or_else(|| "Value outside supported range or choices".into()),
        _ if !choices.is_empty() => choices
            .get(form.selection as usize)
            .copied()
            .map(Value::from)
            .ok_or_else(|| "select_level".into()),
        _ => Ok(number(&form.value)?.into()),
    }
}

fn form_rule(form: &EditFields, profiles: &[String]) -> Result<Rule, String> {
    let event = *EVENTS.get(form.event as usize).ok_or("select_trigger")?;
    let profile = profiles
        .get(form.selection as usize)
        .ok_or("select_profile")?
        .clone();
    let (threshold, restore_threshold) =
        if matches!(event, Trigger::BatteryBelow | Trigger::CpuAbove) {
            let parse = |s: &str| {
                s.trim()
                    .parse::<f64>()
                    .map(Some)
                    .map_err(|_| "Missing rule thresholds")
            };
            if event == Trigger::CpuAbove {
                (parse(&form.cpu_threshold)?, parse(&form.cpu_restore)?)
            } else {
                (parse(&form.threshold)?, parse(&form.restore)?)
            }
        } else {
            (None, None)
        };
    let rule = Rule {
        name: form.value.trim().into(),
        disabled: form.disabled,
        event,
        profile,
        threshold,
        restore_threshold,
        duration_ms: milliseconds(&form.delay)?,
        cooldown_ms: milliseconds(&form.cooldown)?,
    };
    rule.validate().map_err(|e| e.message)?;
    Ok(rule)
}

#[test]
fn changing_triggers_preserves_independent_temperature_and_battery_fields() {
    let profiles = ["balanced".to_owned()];
    let mut draft = EditFields {
        value: "Away".into(),
        event: 2,
        threshold: "25".into(),
        restore: "40".into(),
        ..Default::default()
    };
    let battery = form_rule(&draft, &profiles).unwrap();
    draft.event = 3;
    assert_eq!(
        form_rule(&draft, &profiles).unwrap_err(),
        "Missing rule thresholds"
    );
    draft.cpu_threshold = "88".into();
    draft.cpu_restore = "79".into();
    let hot = form_rule(&draft, &profiles).unwrap();
    assert_eq!(
        (hot.threshold, hot.restore_threshold),
        (Some(88.), Some(79.))
    );
    draft.event = 0;
    assert_eq!(form_rule(&draft, &profiles).unwrap().threshold, None);
    draft.event = 2;
    assert_eq!(form_rule(&draft, &profiles).unwrap(), battery);
}

#[test]
fn disarming_requires_an_empty_plan_and_the_correct_master_switch_state() {
    let rule = Rule {
        name: "Travel".into(),
        disabled: true,
        profile: "balanced".into(),
        event: Trigger::AcConnected,
        threshold: None,
        restore_threshold: None,
        duration_ms: None,
        cooldown_ms: None,
    };
    let mut state = Snapshot::default();
    state.automation.enabled = true;
    state.automation.config_revision = 2;
    state.automation.rules.push(rule.name.clone());
    state.automation.rule_details.push(crate::core::RuleStatus {
        rule: Rule {
            disabled: false,
            ..rule.clone()
        },
        error: Some("Profile unavailable for this device".into()),
    });
    let request = Request::new(Action::RuleSave {
        previous: Some(rule.name.clone()),
        rule: rule.clone(),
        revision: 2,
    });
    let mut reply = Response::new(0, "OK");
    reply.snapshot = Some(state);
    reply.data = json!({"command":"edit_rule","rule":rule,"changes":[],"turns_off":true});
    assert!(matches_rule(&request, &reply));
    reply.data["turns_off"] = json!(false);
    assert!(!matches_rule(&request, &reply));
    reply.data["turns_off"] = json!(true);
    reply.data["changes"] =
        json!([{"kind":"performance_profile","device":"system","value":"quiet"}]);
    assert!(!matches_rule(&request, &reply));
}

impl Draft {
    /// A draft stays editable while its original controller is away. Do not
    /// transfer approval between the system service and a desktop fallback.
    pub(super) fn connected(&self, s: &Snapshot) -> bool {
        match self {
            Self::Hardware {
                change,
                id,
                controller,
                source,
                session,
                ..
            } => {
                (*session || s.service != "local")
                    && s.capabilities.iter().any(|cap| {
                        cap.id == *id
                            && cap.controller == *controller
                            && cap.source == *source
                            && cap.kind == change.kind
                            && Some(&cap.device) == change.device.as_ref()
                            && cap.writable
                            && view::session_control(s, cap) == *session
                    })
            }
            Self::Rule { .. } | Self::Profile(_) | Self::Import => s.service != "local",
        }
    }

    pub(super) fn open(ui: &Flyout, state: &Snapshot, action: Action) -> Result<Self, String> {
        let title = |key: &str| ui.global::<Words>().invoke_title(key.into()).to_string();
        let mut fields = EditFields::default();
        let mut prompt = String::new();
        let mut options = Vec::new();
        let (key, draft) = match action {
            Action::ProfileImport { toml } => {
                fields.value = toml.into();
                ("import".to_owned(), Self::Import)
            }
            Action::RuleSave {
                previous,
                rule,
                revision,
            } => {
                let a = &state.automation;
                if revision != a.config_revision || a.config_error.is_some() {
                    return Err(STALE.into());
                }
                let mut profiles = a.automatic_profiles.clone();
                fields.value = rule.name.into();
                fields.disabled = rule.disabled;
                if previous.is_some() && !profiles.contains(&rule.profile) {
                    // Keep the original target selectable for disarming.
                    // A replacement profile is always an explicit choice.
                    fields.unavailable_profile = true;
                    profiles.push(rule.profile.clone());
                }
                fields.event = EVENTS.iter().position(|v| *v == rule.event).unwrap_or(0) as i32;
                fields.selection = profiles
                    .iter()
                    .position(|v| *v == rule.profile)
                    .map_or(-1, |n| n as i32);
                let input = |n: Option<f64>| {
                    SharedString::from(n.map(|v| v.to_string()).unwrap_or_default())
                };
                if rule.event == Trigger::CpuAbove {
                    fields.cpu_threshold = input(rule.threshold);
                    fields.cpu_restore = input(rule.restore_threshold);
                } else if rule.event == Trigger::BatteryBelow {
                    fields.threshold = input(rule.threshold);
                    fields.restore = input(rule.restore_threshold);
                }
                fields.delay = seconds(rule.duration_ms);
                fields.cooldown = seconds(rule.cooldown_ms);
                options.extend(profiles.iter().map(|name| {
                    let mut label = view::automation::profile_name(name, &title);
                    if fields.unavailable_profile && *name == rule.profile {
                        label.push_str(&format!(" · {}", title("unavailable")));
                    }
                    SharedString::from(label)
                }));
                prompt = title(if previous.is_some() {
                    "edit_rule"
                } else {
                    "create_rule"
                });
                (
                    "rule".to_owned(),
                    Self::Rule {
                        previous,
                        revision,
                        profiles,
                    },
                )
            }
            Action::Set { change } => {
                let cap = state
                    .capabilities
                    .iter()
                    .find(|cap| {
                        cap.kind == change.kind && Some(&cap.device) == change.device.as_ref()
                    })
                    .ok_or("Device or capability not supported")?;
                if let Some(range) = view::power_range(ui, cap) {
                    prompt = format!("{}   ·   {range}", title(&cap.device));
                } else {
                    prompt = title(&cap.device);
                    if let (Some(min), Some(max), Some(step)) = (cap.min, cap.max, cap.step) {
                        prompt.push_str(&format!(
                            "   ·   {min}–{max} {}   ·   {} {step}",
                            cap.unit,
                            title("step")
                        ));
                    }
                }
                let mut choices = Vec::new();
                if let Some(levels) = view::editor_levels(state, cap) {
                    choices = levels;
                    if choices.is_empty() {
                        return Err("Device or capability not supported".into());
                    }
                    let unit = match cap.kind.as_str() {
                        "display_brightness" | "battery_charge_limit" => "%",
                        "display_refresh_rate" => " Hz",
                        "cpu_power_limit" | "gpu_power_limit" => " W",
                        "gpu_temperature_target" => "°C",
                        _ => "",
                    };
                    fields.selection = choices
                        .iter()
                        .position(|v| cap.current == *v)
                        .map_or(-1, |n| n as i32);
                    fields.initial = fields.selection;
                    options.extend(
                        choices
                            .iter()
                            .map(|n| SharedString::from(format!("{n}{unit}"))),
                    );
                } else if cap.kind == "battery_charge_threshold" {
                    if let Some([start, stop]) = cap.current.as_array().map(Vec::as_slice) {
                        fields.value = view::raw(start).into();
                        fields.upper = view::raw(stop).into();
                    }
                } else if cap.kind == "rgb_color" {
                    if let Some(hint) = color_fields(cap, &mut fields) {
                        prompt.push_str(&format!("   ·   {}", title(hint)));
                    }
                } else if !cap.current.is_null() {
                    fields.value = view::raw(&cap.current).into();
                }
                (
                    cap.kind.clone(),
                    Self::Hardware {
                        change,
                        id: cap.id.clone(),
                        source: cap.source.clone(),
                        controller: cap.controller.clone(),
                        session: view::session_control(state, cap),
                        choices,
                    },
                )
            }
            _ => return Err("Device or capability not supported".into()),
        };
        ui.set_edit_fields(fields);
        ui.set_editor_prompt(prompt.into());
        ui.set_edit_options(model(options));
        ui.set_validation_error("".into());
        ui.set_editor(key.into());
        Ok(draft)
    }

    pub(super) fn action(&self, fields: &EditFields, s: &Snapshot) -> Result<Action, String> {
        match self {
            Self::Profile(draft) => draft.action(&fields.value, s),
            Self::Import => {
                let toml = fields.value.to_string();
                Profile::parse(&toml)
                    .and_then(|p| p.plan(s))
                    .map_err(|e| e.message)?;
                if s.automation.config_revision == 0 {
                    return Ok(Action::ProfileImport { toml });
                }
                Ok(Action::ProfileSave {
                    previous: None,
                    toml,
                    revision: s.automation.config_revision,
                })
            }
            Self::Rule {
                previous,
                revision,
                profiles,
            } => {
                if *revision != s.automation.config_revision || s.automation.config_error.is_some()
                {
                    return Err(STALE.into());
                }
                let rule = form_rule(fields, profiles)?;
                if !rule.disabled && !s.automation.automatic_profiles.contains(&rule.profile) {
                    return Err("select_profile".into());
                }
                Ok(Action::RuleSave {
                    previous: previous.clone(),
                    rule,
                    revision: *revision,
                })
            }
            Self::Hardware {
                change,
                id,
                source,
                choices,
                ..
            } => {
                let change = Change {
                    value: hardware_value(&change.kind, fields, choices)?,
                    ..change.clone()
                };
                let (cap, _) = safety::validate(s, &change).map_err(|e| e.message)?;
                if cap.id != *id || cap.source != *source {
                    return Err("Device or current value changed".into());
                }
                Ok(Action::Set { change })
            }
        }
    }
}
