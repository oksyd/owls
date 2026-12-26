//! Draft text lives on the flyout, independently of previews and approvals.
//! The Rust side keeps the original device binding and rule revision.
use super::{
    ChargeEdit, ChargeEditor, EditFields, Flyout, ProfileEntry, ProfileField, RgbCodec, Words,
    model, receipt::Setting, view,
};
use crate::core::{
    Action, Capability, Change, Request, Response, Snapshot,
    policy::{Rule, Trigger},
    profile::Profile,
    safety,
};
use serde_json::{Value, json};
use slint::{Color, ComponentHandle, Model, ModelExt, ModelRc, SharedString};
use std::rc::Rc;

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

// The projected levels are sorted and validated against the device. Avoid
// allocating an array proportional to the range or parsing localized labels.
fn nearest_level(values: ModelRc<f32>, target: f32) -> i32 {
    let mut low = 0;
    let mut high = values.row_count().saturating_sub(1);
    while low < high {
        let mid = low + (high - low) / 2;
        let (Some(a), Some(b)) = (values.row_data(mid), values.row_data(mid + 1)) else {
            break;
        };
        if target < (a + b) / 2. {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low as i32
}

// Typed requests use exact integers. A rail coordinate can legitimately
// snap to a nearby level, but manual input must never round to another one.
fn exact_level(levels: ModelRc<SharedString>, input: SharedString) -> i32 {
    let Ok(value) = number(&input) else {
        return -1;
    };
    let canonical = value.to_string();
    levels
        .iter()
        .position(|v| v == canonical.as_str())
        .map_or(-1, |i| i as i32)
}

pub(super) fn bind(ui: &Flyout) {
    let scale = ui.global::<super::LevelScale>();
    scale.on_nearest(nearest_level);
    scale.on_exact(exact_level);
    let codec = ui.global::<RgbCodec>();
    codec.on_decode(|value| decode_color(&value).unwrap_or_default());
    codec.on_hex(|color| hex_color(color).into());
    ui.on_check_fields(|name, fields, options| {
        check_fields(&name, &fields, &options)
            .err()
            .unwrap_or_default()
            .into()
    });
    let panel = ui.as_weak();
    ui.on_check_profile(move |name, original, fields, items| {
        check_profile(&panel.unwrap(), name.trim(), &original, &fields, &items)
            .err()
            .unwrap_or_default()
            .into()
    });
}

#[test]
fn typed_levels_require_exact_advertised_integers_and_matching_selection() {
    let values = [20_i64, 41, 88, 16_777_216, 16_777_217];
    let choices = model(
        values
            .iter()
            .map(|value| SharedString::from(value.to_string())),
    );
    for value in ["", "40", "41.0", "1e2", "18446744073709551615"] {
        assert_eq!(exact_level(choices.clone(), value.into()), -1);
    }
    assert_eq!(exact_level(choices.clone(), "041".into()), 1);
    assert_eq!(exact_level(choices, "16777217".into()), 4);
    let fields = EditFields {
        value: "41".into(),
        selection: 2,
        ..Default::default()
    };
    assert!(hardware_value("display_brightness", &fields, &values).is_err());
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
    Profile(Rc<super::profiles::Draft>),
    Hardware {
        change: Change,
        id: String,
        source: String,
        controller: String,
        session: bool,
        choices: Vec<i64>,
        charge_source: Option<Rc<Snapshot>>,
    },
    Rule(Rc<RuleDraft>),
}

// Use the same profile IDs for live validation and preview. The dropdown
// displays localized names and may include an availability warning.
pub(super) struct RuleDraft {
    original: Option<Rule>,
    revision: u64,
    profiles: Vec<String>,
    available: usize,
    names: Vec<String>,
}

impl RuleDraft {
    fn read(&self, fields: &EditFields) -> Result<Rule, String> {
        let profile = self
            .profiles
            .get(fields.selection as usize)
            .map(String::as_str);
        form_rule(fields, profile)
    }

    fn compose(&self, fields: &EditFields) -> Result<Rule, String> {
        let name = fields.value.trim();
        if name.is_empty() {
            return Err("missing_rule_name".into());
        }
        if self.original.as_ref().is_none_or(|r| r.name != name)
            && self.names.iter().any(|n| n == name)
        {
            return Err("Rule name already exists".into());
        }
        let rule = self.read(fields)?;
        if !rule.disabled && fields.selection as usize >= self.available {
            return Err("rule_profile_unavailable".into());
        }
        if self.original.as_ref() == Some(&rule) {
            return Err("Rule is unchanged".into());
        }
        Ok(rule)
    }
}

/// Keep the original values independent of the mutable Slint model. A user
/// who changes a field and then restores it has nothing left to discard.
pub(super) struct Editing {
    pub(super) draft: Draft,
    fields: EditFields,
}

impl Editing {
    pub(super) fn begin(ui: &Flyout, draft: Draft) -> Self {
        Self {
            draft,
            fields: ui.get_edit_fields(),
        }
    }

    pub(super) fn changed(&self, ui: &Flyout) -> bool {
        let fields = ui.get_edit_fields();
        match &self.draft {
            Draft::Profile(_) => {
                self.fields.value.trim() != fields.value.trim()
                    || ui.get_profile_fields().iter().any(|field| field.modified())
            }
            Draft::Rule(draft) if self.fields != fields => {
                // Preserve unfinished inputs belonging to a different trigger.
                let trigger = EVENTS.get(fields.event as usize);
                (trigger != Some(&Trigger::BatteryBelow)
                    && (fields.threshold != self.fields.threshold
                        || fields.restore != self.fields.restore))
                    || (trigger != Some(&Trigger::CpuAbove)
                        && (fields.cpu_threshold != self.fields.cpu_threshold
                            || fields.cpu_restore != self.fields.cpu_restore))
                    || !draft
                        .read(&fields)
                        .is_ok_and(|rule| draft.original.as_ref() == Some(&rule))
            }
            _ => self.fields != fields,
        }
    }

    pub(super) fn confirm_discard(&self, ui: &Flyout) -> bool {
        !matches!(self.draft, Draft::Hardware { .. }) && self.changed(ui)
    }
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
    let words = ui.global::<Words>();
    let label = |key: &str| words.invoke_title(key.into());
    let title = |key: &str| label(key).to_string();
    let status = response.snapshot.as_ref().map(|s| &s.automation);
    let toggle = status
        .filter(|_| command == "edit_rule")
        .and_then(|a| view::automation::toggle_label(a, &rule));
    let mut lines = vec![
        format!("{}   ·   {}", title(toggle.unwrap_or(command)), rule.name),
        view::automation::describe(&rule, &title),
    ];
    if command != "delete_rule" && toggle.is_none() {
        lines.push(title(if rule.disabled { "disabled" } else { "enabled" }));
    }
    if let Some(status) = status {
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
        let setting = Setting::from_row(item, response.snapshot.as_ref())?;
        let (kind, device) = setting.labels();
        let name = if device.is_empty() {
            title(kind)
        } else {
            format!("{} · {}", label(kind), label(device))
        };
        let value = setting.localized(&item["value"], &label);
        lines.push(format!("{name} → {value}"));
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
fn milliseconds(input: &str) -> Result<Option<u64>, ()> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let (whole, part) = input.split_once('.').unwrap_or((input, ""));
    if part.len() > 3 || !part.bytes().all(|c| c.is_ascii_digit()) {
        return Err(());
    }
    let fraction = format!("{part:0<3}").parse::<u64>().map_err(|_| ())?;
    whole
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(1000))
        .and_then(|v| v.checked_add(fraction))
        .map(Some)
        .ok_or(())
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

// Both editors need the original pack identities, limits and temporary
// charge state across polls, without keeping unrelated hardware data.
pub(super) fn charge_baseline(state: &Snapshot) -> Snapshot {
    Snapshot {
        batteries: state.batteries.clone(),
        capabilities: state
            .capabilities
            .iter()
            .filter(|cap| cap.kind.starts_with("battery_"))
            .cloned()
            .collect(),
        simulated: state.simulated,
        ..Default::default()
    }
}

// Check whole pairs, not each percentage in isolation. This also skips
// ambiguous two-pack targets and respects the controller's step alignment.
pub(super) fn charge_edit(
    state: &Snapshot,
    target: &Change,
    start: &str,
    stop: &str,
) -> ChargeEdit {
    let pair = target.kind == "battery_charge_threshold";
    let lower = if pair { number(start) } else { Ok(0) };
    let (Ok(start), Ok(stop)) = (lower, number(stop)) else {
        return ChargeEdit::default();
    };
    let Some(cap) = state
        .capabilities
        .iter()
        .find(|cap| cap.kind == target.kind && Some(&cap.device) == target.device.as_ref())
    else {
        return ChargeEdit::default();
    };
    let check = |low: i64, high: i64| {
        let change = Change {
            value: if pair {
                json!([low, high])
            } else {
                json!(high)
            },
            ..target.clone()
        };
        safety::validate(state, &change).map(|(cap, _)| cap.current == change.value)
    };
    // Search strictly to either side of the reported value. The device
    // can report a value between steps or outside the writable range.
    let adjacent = |value: i64, up: bool, lower: bool| -> SharedString {
        if lower && !pair {
            return SharedString::default();
        }
        let opposite = if lower { stop } else { start };
        let off_grid = pair && safety::integer(cap, opposite).is_err();
        let mut range = (0..=100).filter(|&n| if up { n > value } else { n < value });
        let valid = |&n: &i64| {
            // When both readings are off step, allow fixing either input
            // first. Preview always requires a valid pair.
            safety::integer(cap, n).is_ok()
                && (off_grid
                    || if lower {
                        check(n, stop).is_ok()
                    } else {
                        check(start, n).is_ok()
                    })
        };
        let next = if up {
            range.find(valid)
        } else {
            range.rfind(valid)
        };
        next.map(|n| n.to_string().into()).unwrap_or_default()
    };
    let mut edit = ChargeEdit {
        start_down: adjacent(start, false, true),
        start_up: adjacent(start, true, true),
        stop_down: adjacent(stop, false, false),
        stop_up: adjacent(stop, true, false),
        ..Default::default()
    };
    match check(start, stop) {
        Ok(true) => edit.issue = "threshold_unchanged".into(),
        Ok(false) if pair => {
            edit.proposal = view::control_text(&target.kind, &json!([start, stop])).into()
        }
        Ok(false) => edit.proposal = format!("{stop}%").into(),
        Err(error)
            if error.code == 2
                && cap.step.is_some_and(|step| step > 1)
                && (safety::integer(cap, stop).is_err()
                    || pair && safety::integer(cap, start).is_err()) =>
        {
            edit.issue = "threshold_step".into();
        }
        Err(error) => edit.issue = error.message.into(),
    }
    edit
}

#[test]
fn single_limit_stepper_skips_levels_below_the_start_threshold() {
    let (mut state, _) = super::fixture::sample().unwrap();
    super::fixture::thinkpad(&mut state);
    state.batteries[0].start = Some(40);
    let target = Change {
        kind: "battery_charge_limit".into(),
        device: Some("BAT0".into()),
        value: Value::Null,
    };
    let cap = state
        .capabilities
        .iter_mut()
        .find(|c| c.kind == target.kind)
        .unwrap();
    cap.step = Some(5);
    let off = charge_edit(&state, &target, "", "82");
    assert_eq!(off.issue, "threshold_step");
    assert!(off.start_down.is_empty() && off.start_up.is_empty());
    assert_eq!(off.stop_down, "80");
    assert_eq!(off.stop_up, "85");
    let low = charge_edit(&state, &target, "", "45");
    assert!(low.issue.is_empty() && low.stop_down.is_empty());
    assert_eq!(low.stop_up, "50");
}

#[test]
fn threshold_stepper_repairs_off_grid_values_and_respects_pack_policy() {
    let (mut state, _) = super::fixture::sample().unwrap();
    super::fixture::thinkpad(&mut state);
    let target = Change {
        kind: "battery_charge_threshold".into(),
        device: Some("BAT0".into()),
        value: Value::Null,
    };
    let cap = state
        .capabilities
        .iter_mut()
        .find(|cap| cap.kind == target.kind)
        .unwrap();
    cap.step = Some(5);
    let off = charge_edit(&state, &target, "43", "82");
    assert!(!off.issue.is_empty());
    assert_eq!(off.start_down, "40");
    assert_eq!(off.start_up, "45");
    assert_eq!(off.stop_down, "80");
    assert_eq!(off.stop_up, "85");
    let edge = charge_edit(&state, &target, "95", "100");
    assert!(edge.start_up.is_empty() && edge.stop_up.is_empty() && edge.stop_down.is_empty());
    let mut pack = state.batteries[0].clone();
    pack.id = "BAT1".into();
    pack.start = Some(45);
    state.batteries.push(pack);
    state.simulated = false;
    let current = charge_edit(&state, &target, "40", "80");
    assert_eq!(current.issue, "threshold_unchanged");
    assert_eq!(current.start_up, "50");
    assert_eq!(
        charge_edit(&state, &target, "45", "80").issue,
        "Cannot verify independent battery addressing with identical thresholds"
    );
    state.simulated = true;
    assert_eq!(charge_edit(&state, &target, "40", "80").start_up, "45");
    assert_eq!(
        charge_edit(&state, &target, "45", "80").proposal,
        "45 – 80%"
    );
}

fn hardware_value(kind: &str, form: &EditFields, choices: &[i64]) -> Result<Value, String> {
    match kind {
        "battery_charge_threshold" => charge_value(Some(&form.value), &form.upper),
        "battery_charge_limit" if choices.is_empty() => charge_value(None, &form.value),
        "rgb_color" => decode_color(&form.value)
            .map(|color| Value::String(hex_color(color)))
            .ok_or_else(|| "Value outside supported range or choices".into()),
        _ if !choices.is_empty() => {
            let selected = *choices.get(form.selection as usize).ok_or("select_level")?;
            if !form.value.is_empty() && number(&form.value)? != selected {
                return Err("select_level".into());
            }
            Ok(selected.into())
        }
        _ => Ok(number(&form.value)?.into()),
    }
}

// Live checks only use the editor's inputs. The service and current device
// bindings are checked again when the user explicitly asks for a preview.
fn check_fields(
    name: &str,
    fields: &EditFields,
    options: &ModelRc<SharedString>,
) -> Result<(), String> {
    match name {
        "import" if fields.value.trim().is_empty() => Err("missing_toml".into()),
        "import" => Profile::parse(&fields.value)
            .map(|_| ())
            .map_err(|e| e.message),
        "rgb_color" | "" => Ok(()),
        _ if options.row_count() > 0 => {
            if fields.selection < 0 && !fields.value.is_empty() {
                return Err("select_level".into());
            }
            Ok(())
        }
        _ => hardware_value(name, fields, &[]).map(|_| ()),
    }
}

fn check_profile(
    ui: &Flyout,
    name: &str,
    original: &str,
    fields: &ModelRc<ProfileField>,
    items: &ModelRc<ProfileEntry>,
) -> Result<(), String> {
    if name.is_empty() {
        return Err("missing_profile_name".into());
    }
    if !Profile::valid_name(name) {
        return Err("invalid_profile_name".into());
    }
    if crate::core::profile::BUILTINS.contains(&name)
        || (name != original
            && (0..items.row_count()).any(|i| {
                items
                    .row_data_tracked(i)
                    .is_some_and(|entry| entry.key == name)
            }))
    {
        return Err("Profile name already exists".into());
    }
    // The same rows live through preview and service polls. Track mutations
    // within the model as well as replacement of the entire draft.
    let mut selected = false;
    let mut changed = name != original;
    for index in 0..fields.row_count() {
        let Some(field) = fields.row_data_tracked(index) else {
            continue;
        };
        changed |= field.selection_changed();
        if field.selected > 0 {
            selected = true;
            if field.selected == field.custom {
                let issue =
                    match charge_value(field.pair.then_some(field.start.as_str()), &field.stop) {
                        Err(reason) => reason.into(),
                        Ok(_) => {
                            ui.global::<super::ProfileSelection>()
                                .invoke_inspect(index as i32, field.start, field.stop)
                                .issue
                        }
                    };
                if !issue.is_empty() {
                    let message = ui.global::<Words>().invoke_title(issue);
                    return Err(format!("{} · {message}", field.label));
                }
            }
        }
    }
    if !selected {
        Err("Empty profile".into())
    } else if !changed {
        Err("Profile is unchanged".into())
    } else {
        Ok(())
    }
}

fn form_rule(form: &EditFields, profile: Option<&str>) -> Result<Rule, String> {
    let event = *EVENTS.get(form.event as usize).ok_or("select_trigger")?;
    let profile = profile.ok_or("select_profile")?.to_owned();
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
        duration_ms: milliseconds(&form.delay).map_err(|()| "invalid_duration")?,
        cooldown_ms: milliseconds(&form.cooldown).map_err(|()| "invalid_cooldown")?,
    };
    rule.validate().map_err(|e| e.message)?;
    Ok(rule)
}

#[test]
fn changing_triggers_preserves_independent_temperature_and_battery_fields() {
    let profile = Some("balanced");
    let mut draft = EditFields {
        value: "Away".into(),
        event: 2,
        threshold: "25".into(),
        restore: "40".into(),
        ..Default::default()
    };
    let battery = form_rule(&draft, profile).unwrap();
    draft.event = 3;
    assert_eq!(
        form_rule(&draft, profile).unwrap_err(),
        "Missing rule thresholds"
    );
    draft.cpu_threshold = "88".into();
    draft.cpu_restore = "79".into();
    let hot = form_rule(&draft, profile).unwrap();
    assert_eq!(
        (hot.threshold, hot.restore_threshold),
        (Some(88.), Some(79.))
    );
    draft.event = 0;
    assert_eq!(form_rule(&draft, profile).unwrap().threshold, None);
    draft.event = 2;
    assert_eq!(form_rule(&draft, profile).unwrap(), battery);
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
            Self::Rule(_) | Self::Profile(_) | Self::Import => s.service != "local",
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
                let available = a.automatic_profiles.len();
                options.extend(profiles.iter().enumerate().map(|(index, name)| {
                    let mut label = view::automation::profile_name(name, &title);
                    if index >= available {
                        label.push_str(&format!(" · {}", title("unavailable")));
                    }
                    SharedString::from(label)
                }));
                prompt = title(if previous.is_some() {
                    "edit_rule"
                } else {
                    "create_rule"
                });
                let original = previous
                    .map(|name| {
                        a.rule_details
                            .iter()
                            .find(|r| r.rule.name == name)
                            .map(|entry| entry.rule.clone())
                            .ok_or(STALE)
                    })
                    .transpose()?;
                let draft = Rc::new(RuleDraft {
                    original,
                    revision,
                    profiles,
                    available,
                    names: a.rules.clone(),
                });
                let weak = Rc::downgrade(&draft);
                ui.on_check_rule(move |fields| {
                    let Some(draft) = weak.upgrade() else {
                        return STALE.into();
                    };
                    draft.compose(&fields).err().unwrap_or_default().into()
                });
                ("rule".to_owned(), Self::Rule(draft))
            }
            Action::Set { change } => {
                let cap = state
                    .capabilities
                    .iter()
                    .find(|cap| {
                        cap.kind == change.kind && Some(&cap.device) == change.device.as_ref()
                    })
                    .ok_or("Device or capability not supported")?;
                prompt = view::device_label(ui, state, &cap.device);
                if let Some(range) = view::power_range(ui, cap) {
                    prompt.push_str(&format!("   ·   {range}"));
                } else if let (Some(min), Some(max), Some(step)) = (cap.min, cap.max, cap.step) {
                    prompt.push_str(&format!(
                        "   ·   {min}–{max} {}   ·   {} {step}",
                        cap.unit,
                        title("step")
                    ));
                }
                let mut choices = Vec::new();
                let mut charge_source = None;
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
                    fields.level_unit = unit.into();
                    fields.level_values = model(choices.iter().map(|&n| n as f32));
                    fields.reported_level = -1.;
                    if let Some(n) = cap.current.as_i64() {
                        fields.reported_level = n as f32;
                        fields.reported_label = format!("{n}{unit}").into();
                    }
                    options.extend(choices.iter().map(|n| SharedString::from(n.to_string())));
                } else if cap.kind == "battery_charge_threshold" {
                    if let Some([start, stop]) = cap.current.as_array().map(Vec::as_slice) {
                        fields.value = view::raw(start).into();
                        fields.upper = view::raw(stop).into();
                        fields.reported_label = view::control_text(&cap.kind, &cap.current).into();
                    }
                    // Only the draft owns its baseline. The global callback
                    // must not retain a snapshot after dismissal.
                    let source = Rc::new(charge_baseline(state));
                    let weak = Rc::downgrade(&source);
                    let target = change.clone();
                    ui.global::<ChargeEditor>().on_inspect(move |low, high| {
                        weak.upgrade()
                            .map(|s| charge_edit(&s, &target, &low, &high))
                            .unwrap_or_default()
                    });
                    charge_source = Some(source);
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
                        charge_source,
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
            Self::Rule(draft) => {
                if draft.revision != s.automation.config_revision
                    || s.automation.config_error.is_some()
                {
                    return Err(STALE.into());
                }
                let rule = draft.compose(fields)?;
                if !rule.disabled && !s.automation.automatic_profiles.contains(&rule.profile) {
                    return Err("select_profile".into());
                }
                Ok(Action::RuleSave {
                    previous: draft.original.as_ref().map(|r| r.name.clone()),
                    rule,
                    revision: draft.revision,
                })
            }
            Self::Hardware {
                change,
                id,
                source,
                choices,
                charge_source,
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
                if charge_source.is_some() && cap.current == change.value {
                    return Err("threshold_unchanged".into());
                }
                Ok(Action::Set { change })
            }
        }
    }
}
