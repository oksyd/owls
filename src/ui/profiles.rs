//! A profile draft owns a fixed set of channels and values. Polls must never
//! rewrite it or silently redirect a selection to a newly discovered device.
use super::{
    ChargeEdit, EditFields, Flyout, ProfileEntry, ProfileField, ProfileLink, ProfilePage,
    ProfileSelection, ProfileSummary, Words, model, receipt::Setting, view,
};
use crate::core::{
    Action, Capability, Change, Request, Response, Snapshot,
    profile::{BUILTINS, Profile},
    safety,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelExt, ModelRc, SharedString};
use std::{collections::BTreeMap, rc::Rc};

pub(super) const CAPTURE: &str = "profile.capture";

pub(super) fn bind(ui: &Flyout) {
    let selection = ui.global::<ProfileSelection>();
    selection.on_summary(summary);
    selection.on_is_copy(|name, original| name.trim() != original.as_str());
    selection.on_clear(|fields| select_fields(fields, false));
    selection.on_reset(|fields| select_fields(fields, true));
    selection.on_choose(|fields, index, next| {
        let Some(mut field) = fields.row_data(index as usize) else {
            return;
        };
        if next >= 0 && next < field.choices.row_count() as i32 {
            field.choose(next);
            fields.set_row_data(index as usize, field);
        }
    });
}

impl ProfileField {
    // Keep the last explicit choice in the draft even if its editor is
    // temporarily removed from the view. Only selected is serialized.
    fn choose(&mut self, next: i32) {
        if self.selected > 0 {
            self.remembered = self.selected;
        }
        self.selected = next;
    }

    fn limits_changed(&self) -> bool {
        let changed = |text: &str, initial: &str| {
            text != initial && text.trim().parse::<i64>().ok() != initial.parse::<i64>().ok()
        };
        changed(&self.stop, &self.initial_stop) || changed(&self.start, &self.initial_start)
    }

    // The first preset holds the original value. Selecting Custom without
    // changing that value leaves the serialized profile unchanged.
    pub(super) fn selection_changed(&self) -> bool {
        if self.initial == 1 && self.custom > 0 && self.selected == self.custom {
            self.limits_changed()
        } else {
            self.selected != self.initial
        }
    }

    // Keep typed limits recoverable even while the row is omitted.
    pub(super) fn modified(&self) -> bool {
        self.selection_changed() || self.limits_changed()
    }
}

fn summary(fields: ModelRc<ProfileField>) -> ProfileSummary {
    let mut result = ProfileSummary::default();
    for i in 0..fields.row_count() {
        if let Some(field) = fields.row_data_tracked(i) {
            result.count += i32::from(field.selected > 0);
            result.modified |= field.modified();
        }
    }
    result
}

// Mutate the existing rows so review, dirty-state checks and serialization
// continue to see the same draft. Clearing preserves typed thresholds.
fn select_fields(fields: ModelRc<ProfileField>, reset: bool) {
    for (i, mut field) in fields.iter().enumerate() {
        if reset {
            field.selected = field.initial;
            field.remembered = field.initial.max(1);
            field.start = field.initial_start.clone();
            field.stop = field.initial_stop.clone();
        } else {
            field.choose(0);
        }
        fields.set_row_data(i, field);
    }
}

/// Use the same stable order in the panel, directory and native tray menu.
/// Changing the active profile must not move the next click to a new item.
pub(super) fn names(s: &Snapshot) -> impl Iterator<Item = &String> {
    let builtin = |name: &&String| BUILTINS.contains(&name.as_str());
    let names = s.profiles.iter();
    names
        .clone()
        .filter(move |n| !builtin(n))
        .chain(names.filter(builtin))
}

pub(super) fn page(ui: &Flyout, s: &Snapshot, target: &str) -> ProfilePage {
    let config = &s.automation;
    let editable = config.config_revision != 0 && config.config_error.is_none();
    let previous = ui.get_profile_page().items;
    let mut old_links: BTreeMap<_, _> = previous
        .iter()
        .map(|entry| (entry.key.to_string(), entry.rules))
        .collect();
    let mut links = BTreeMap::<&str, Vec<ProfileLink>>::new();
    for entry in &config.rule_details {
        let rule = &entry.rule;
        let status = if rule.disabled {
            "disabled"
        } else if entry.error.is_some() {
            "error"
        } else if config.active_rule.as_ref() == Some(&rule.name) {
            "active"
        } else {
            "enabled"
        };
        links.entry(&rule.profile).or_default().push(ProfileLink {
            name: rule.name.as_str().into(),
            detail: view::automation::describe(rule, &|key| title(ui, key).to_string()).into(),
            status: status.into(),
        });
    }
    let mut items = Vec::new();
    for name in names(s) {
        let custom = !BUILTINS.contains(&name.as_str());
        let active = s.profile.as_ref() == Some(name);
        let label = if !editable {
            "view"
        } else if custom {
            "edit"
        } else {
            "customize"
        };
        let title = view::automation::profile_name(name, &|key| title(ui, key).to_string());
        // Even a disabled rule holds a reference. Only offer deletion when
        // the service can accept it, and preserve expanded rows across polls.
        let references = links.remove(name.as_str()).unwrap_or_default();
        let removable = custom && editable && references.is_empty();
        let old = old_links.remove(name).unwrap_or_default();
        items.push(ProfileEntry {
            key: name.as_str().into(),
            title: title.into(),
            custom,
            active,
            rules: view::refresh(old, references),
            targeted: target == name,
            open: view::choice(label, Action::ProfileShow { name: name.clone() }, false),
            apply: if active {
                Default::default()
            } else {
                view::token(&Action::ProfileApply { name: name.clone() })
            },
            remove: if removable {
                view::token(&Action::ProfileDelete { name: name.clone() })
            } else {
                Default::default()
            },
        });
    }
    if let Some(index) = items.iter().position(|p| p.targeted) {
        items[..=index].rotate_right(1);
    }
    let mut page = ProfilePage {
        items: view::refresh(previous, items),
        ..Default::default()
    };
    if let Some(error) = &config.config_error {
        page.error = title(ui, error);
    } else {
        page.import_token = view::token(&Action::ProfileImport {
            toml: String::new(),
        });
        if editable && can_capture(s) {
            page.capture_token = CAPTURE.into();
        }
    }
    page
}

struct Channel {
    target: Change,
    values: Vec<Value>,
    // Driver generations stay in this draft. Only slot names belong in TOML.
    battery_id: Option<String>,
}

pub(super) struct Draft {
    original: Option<Box<Profile>>,
    revision: u64,
    channels: Vec<Channel>,
    fields: ModelRc<ProfileField>,
    charge_source: Option<Snapshot>,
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

fn copy_name(ui: &Flyout, s: &Snapshot, name: &str) -> String {
    let base = format!("{} {}", title(ui, name), title(ui, "profile_copy_suffix"));
    // Leave room for a numeric suffix even after localization.
    let base = if Profile::valid_name(&format!("{base} {}", s.profiles.len() + 1)) {
        base
    } else {
        format!("{name} copy")
    };
    let mut candidate = base.clone();
    let mut suffix = 2;
    while s.profiles.contains(&candidate) || BUILTINS.contains(&candidate.as_str()) {
        candidate = format!("{base} {suffix}");
        suffix += 1;
    }
    candidate
}

fn label(ui: &Flyout, state: Option<&Snapshot>, change: &Change) -> SharedString {
    if change.kind == "performance_profile"
        && state.is_some_and(|s| s.capabilities.iter().any(view::windows_power_plan))
    {
        return title(ui, "windows.power_scheme");
    }
    let kind = title(ui, &change.kind);
    match change.device.as_deref() {
        Some(device) if !matches!(device, "system" | "keyboard" | "internal") => {
            format!("{kind} · {}", title(ui, &view::device_key(state, device))).into()
        }
        None if charge(&change.kind) => format!("{kind} · {}", title(ui, "unknown")).into(),
        _ => kind,
    }
}

fn setting<'a>(state: Option<&'a Snapshot>, change: &'a Change) -> Setting<'a> {
    let device = match (change.kind.as_str(), change.device.as_deref()) {
        ("keyboard_backlight", None) => "keyboard",
        (_, device) => device.unwrap_or_default(),
    };
    Setting::new(&change.kind, device, "", state)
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
        let mut range = SharedString::default();
        if let Some(cap) = s.capabilities.iter().find(|cap| {
            cap.kind == target.kind
                && target
                    .device
                    .as_ref()
                    .map_or_else(|| !charge(&target.kind), |d| cap.device == *d)
        }) {
            if charge(&target.kind) {
                battery_id = Some(cap.id.clone());
                if let (Some(min), Some(max), Some(step)) = (cap.min, cap.max, cap.step) {
                    range = format!("{min}–{max}%   ·   {} {step}%", title(ui, "step")).into();
                }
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
        let kind = setting(Some(s), &target);
        let options = std::iter::once(title(ui, "omit_control"))
            .chain(
                values
                    .iter()
                    .map(|value| kind.localized(value, &|key| title(ui, key))),
            )
            .chain(battery_id.as_ref().map(|_| title(ui, "custom")));
        let pair = target.kind == "battery_charge_threshold";
        let initial = i32::from(saved || capture && !charge(&target.kind));
        let start = if pair {
            view::raw(&target.value[0]).into()
        } else {
            SharedString::default()
        };
        let stop = if pair {
            view::raw(&target.value[1]).into()
        } else if battery_id.is_some() {
            view::raw(&target.value).into()
        } else {
            SharedString::default()
        };
        let field = ProfileField {
            label: label(ui, Some(s), &target),
            choices: model(options),
            selected: initial,
            remembered: initial.max(1),
            initial,
            custom: if battery_id.is_some() {
                values.len() as i32 + 1
            } else {
                0
            },
            pair,
            range,
            initial_start: start.clone(),
            initial_stop: stop.clone(),
            start,
            stop,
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
    ) -> Result<Rc<Self>, String> {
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
        let previous = existing
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or_default();
        let name = if BUILTINS.contains(&previous) {
            copy_name(ui, s, previous)
        } else {
            previous.to_owned()
        };
        let prompt = SharedString::from(previous);
        let draft = Rc::new(Self {
            original: existing.map(Box::new),
            revision: s.automation.config_revision,
            charge_source: channels
                .iter()
                .any(|c| c.battery_id.is_some())
                .then(|| super::editor::charge_baseline(s)),
            channels,
            fields: model(fields),
        });
        // The controls and validation use the same original pack bindings.
        // A polling update must never redirect an edit to a new battery.
        let weak = Rc::downgrade(&draft);
        ui.global::<ProfileSelection>()
            .on_inspect(move |index, start, stop| {
                weak.upgrade()
                    .and_then(|draft| draft.inspect(index as usize, &start, &stop))
                    .unwrap_or_default()
            });
        ui.set_edit_fields(EditFields {
            value: name.into(),
            ..Default::default()
        });
        ui.set_profile_fields(draft.fields.clone());
        ui.set_editor_prompt(prompt);
        ui.set_validation_error("".into());
        ui.set_editor("profile".into());
        Ok(draft)
    }

    fn inspect(&self, index: usize, start: &str, stop: &str) -> Option<ChargeEdit> {
        let channel = self.channels.get(index)?;
        channel.battery_id.as_ref()?;
        let mut edit =
            super::editor::charge_edit(self.charge_source.as_ref()?, &channel.target, start, stop);
        // Saving the current pair in a profile is a valid capture.
        if edit.issue == "threshold_unchanged" {
            edit.issue = SharedString::default();
        }
        Some(edit)
    }

    pub(super) fn compose(&self, name: &str) -> Result<Profile, String> {
        let name = name.trim();
        if BUILTINS.contains(&name) {
            return Err("Profile name already exists".into());
        }
        // Copying a saved profile must preserve implicit legacy slots even
        // if the current machine can resolve them to a specific battery.
        if let Some(original) = self.original.as_deref()
            && !self.fields.iter().any(|field| field.selection_changed())
        {
            let mut copy = original.clone();
            copy.name = name.to_owned();
            copy.validate().map_err(|e| e.message)?;
            return Ok(copy);
        }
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
        Profile::compose(name.to_owned(), changes).map_err(|e| e.message)
    }

    pub(super) fn action(&self, name: &str, state: &Snapshot) -> Result<Action, String> {
        if self.revision != state.automation.config_revision
            || state.automation.config_error.is_some()
        {
            return Err("profile_stale".into());
        }
        let profile = self.compose(name)?;
        if self.original.as_deref() == Some(&profile) {
            return Err("Profile is unchanged".into());
        }
        let previous = self
            .original
            .as_ref()
            .filter(|old| old.name == profile.name)
            .map(|old| old.name.clone());
        if previous.is_none() && state.profiles.contains(&profile.name) {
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

pub(super) fn verified(request: &Request, response: &Response) -> Option<Profile> {
    let status = &response.snapshot.as_ref()?.automation;
    if let Action::ProfileImport { toml } = &request.action {
        let profile = Profile::parse(toml).ok()?;
        let count = profile.changes().ok()?.len();
        return (response.data["name"] == profile.name && response.data["changes"] == count)
            .then_some(profile);
    }
    let Action::ProfileSave {
        previous,
        toml,
        revision,
    } = &request.action
    else {
        return None;
    };
    let profile = Profile::parse(toml).ok()?;
    let affected: Vec<_> = status
        .rule_details
        .iter()
        .map(|r| &r.rule)
        .filter(|r| !r.disabled && Some(&r.profile) == previous.as_ref())
        .map(|r| &r.name)
        .collect();
    (status.config_revision == *revision
        && status.config_error.is_none()
        && response.data.get("previous") == Some(&json!(previous))
        && response.data["rules"] == json!(affected)
        && response.data["pause"] == (status.enabled && !affected.is_empty())
        && response.data["profile"] == json!(profile))
    .then_some(profile)
}

/// Show the complete set of stored actions, with a separate affected-rule warning.
pub(super) fn preview(ui: &Flyout, profile: &Profile, response: &Response) -> String {
    let data = &response.data;
    let importing = data["changes"].is_number() && data.get("profile").is_none();
    let caption = if importing {
        "import"
    } else if data["previous"].is_string() {
        "update_profile"
    } else {
        "save_profile"
    };
    let mut lines = vec![format!("{} · {}", title(ui, caption), profile.name)];
    // Device labels and custom names belong to one literal line. The
    // read-only text is never parsed back into an action or a setting.
    for change in profile.changes().unwrap_or_default() {
        lines.push(format!(
            "{} → {}",
            label(ui, response.snapshot.as_ref(), &change).escape_debug(),
            setting(response.snapshot.as_ref(), &change)
                .localized(&change.value, &|key| title(ui, key))
                .escape_debug()
        ));
    }
    if importing {
        return lines.join("\n");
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
