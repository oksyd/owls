use super::*;
use crate::core::policy::{Rule, Trigger};
use std::{fs, path::Path};

fn persistent(path: &Path) -> Engine {
    Engine::from_file(Box::new(Mock::new("rog").unwrap()), Some(path.to_owned()))
}

fn save(engine: &Engine, previous: Option<&str>, name: &str, profile: &str) -> Request {
    let mut request = Request::new(Action::RuleSave {
        previous: previous.map(str::to_owned),
        rule: Rule {
            name: name.into(),
            disabled: false,
            event: Trigger::AcConnected,
            profile: profile.into(),
            threshold: None,
            restore_threshold: None,
            duration_ms: Some(3500),
            cooldown_ms: Some(8000),
        },
        revision: engine.config_revision,
    });
    request.dry_run = true;
    request
}

fn confirm(mut request: Request, preview: &Response) -> Request {
    assert!(preview.success, "{}", preview.message);
    request.dry_run = false;
    request.confirmed = true;
    request.expected_revision = Some(preview.snapshot.as_ref().unwrap().revision);
    request
}

fn command(name: &str) -> Request {
    Request::new(Action::Automation {
        command: name.into(),
    })
}

#[test]
fn preview_edit_reload_and_remove_the_last_rule() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut service = persistent(&path);
    assert!(!service.handle(command("enable")).success);
    let new = save(&service, None, "Plugged in", "balanced");
    let stale = save(&service, None, "Other draft", "silent");
    let preview = service.handle(new.clone());
    assert_eq!(preview.data["command"], "create_rule");
    assert_eq!(preview.data["rule"]["event"], "ac_connected");
    assert_eq!(preview.data["changes"][0]["value"], "balanced");
    assert!(snapshot(&mut service).automation.rules.is_empty());
    assert!(!path.exists());
    let mut unconfirmed = new.clone();
    unconfirmed.dry_run = false;
    assert_eq!(service.handle(unconfirmed).code, 11);
    assert!(service.handle(confirm(new, &preview)).success);
    assert!(!snapshot(&mut service).automation.enabled);
    assert_eq!(service.handle(stale).code, 6);
    assert_eq!(
        service
            .handle(save(&service, None, "Plugged in", "gaming"))
            .code,
        2
    );
    assert!(service.handle(command("enable")).success);
    let edit = save(&service, Some("Plugged in"), "AC", "silent");
    let preview = service.handle(edit.clone());
    assert_eq!(preview.data["command"], "edit_rule");
    assert_eq!(snapshot(&mut service).automation.rules, ["Plugged in"]);
    assert!(service.handle(confirm(edit, &preview)).success);
    drop(service);
    let mut service = persistent(&path);
    let status = snapshot(&mut service).automation;
    assert!(status.enabled);
    assert_eq!(status.rules, ["AC"]);
    assert_eq!(status.rule_details[0].rule.profile, "silent");
    assert_eq!(status.rule_details[0].rule.cooldown_ms, Some(8000));
    let mut delete = Request::new(Action::RuleDelete {
        name: "AC".into(),
        revision: status.config_revision,
    });
    delete.dry_run = true;
    let preview = service.handle(delete.clone());
    assert_eq!(preview.data["command"], "delete_rule");
    assert_eq!(preview.data["changes"], json!([]));
    assert!(service.handle(confirm(delete, &preview)).success);
    let status = snapshot(&mut persistent(&path)).automation;
    assert!(!status.enabled && status.rules.is_empty());
}

#[test]
fn legacy_empty_configurations_do_not_arm_the_first_new_rule() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, "version=1\n[automation]\nenabled=true").unwrap();
    let mut service = persistent(&path);
    assert!(!snapshot(&mut service).automation.enabled);
    let request = save(&service, None, "AC", "balanced");
    let preview = service.handle(request.clone());
    assert!(service.handle(confirm(request, &preview)).success);
    assert!(!snapshot(&mut persistent(&path)).automation.enabled);
}

#[test]
fn disabling_the_last_rule_survives_reload_and_rearming_stays_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, WORK).unwrap();
    let mut service = persistent(&path);
    service.tick();
    let mut edit = save(&service, Some("Dock"), "Dock", "work");
    let Action::RuleSave { rule, .. } = &mut edit.action else {
        unreachable!()
    };
    rule.disabled = true;
    let preview = service.handle(edit.clone());
    assert_eq!(preview.data["changes"], json!([]));
    assert_eq!(preview.data["turns_off"], true);
    assert!(service.view().automation.enabled);
    assert!(service.handle(confirm(edit, &preview)).success);
    let mut service = persistent(&path);
    service.tick();
    let status = snapshot(&mut service).automation;
    assert!(!status.enabled && status.active_rule.is_none());
    assert!(status.rule_details[0].rule.disabled);
    assert_eq!(service.handle(command("enable")).code, 2);
    let edit = save(&service, Some("Dock"), "Dock", "work");
    let preview = service.handle(edit.clone());
    assert_eq!(preview.data["turns_off"], false);
    assert!(preview.data["rule"].get("disabled").is_none());
    assert!(service.handle(confirm(edit, &preview)).success);
    assert!(!service.view().automation.enabled);
    assert!(service.handle(command("enable")).success);
}

#[test]
fn unavailable_targets_can_be_disarmed_but_cannot_be_armed() {
    let mut service = engine();
    service.config = Config::parse(&WORK.replace(
        "[profiles.performance]\nmode = \"quiet\"",
        "[profiles.graphics]\nmode = 'eco'",
    ))
    .unwrap();
    assert!(
        snapshot(&mut service).automation.rule_details[0]
            .error
            .is_some()
    );
    let mut edit = save(&service, Some("Dock"), "Dock", "work");
    let Action::RuleSave { rule, .. } = &mut edit.action else {
        unreachable!()
    };
    rule.disabled = true;
    let preview = service.handle(edit.clone());
    assert!(service.handle(confirm(edit, &preview)).success);
    let status = service.view().automation;
    assert!(!status.enabled && status.rule_details[0].error.is_none());
    let edit = save(&service, Some("Dock"), "Dock", "work");
    assert!(!service.handle(edit).success);
    assert!(service.view().automation.rule_details[0].rule.disabled);
}

#[test]
fn dormant_targets_neither_run_nor_pause_an_unrelated_active_rule() {
    let mut service = engine();
    let config = format!(
        "{WORK}
[[profiles]]
version=1
name='Dim'
[profiles.lighting]
brightness=1
[[rules]]
name='Dark'
profile='Dim'
event='battery_below'
threshold=99
restore_threshold=100
disabled=true"
    );
    service.config = Config::parse(&config).unwrap();
    service.tick();
    assert_eq!(
        service.view().automation.active_rule.as_deref(),
        Some("Dock")
    );
    let manual = service.handle(set("keyboard_backlight", json!(3)));
    assert!(manual.success, "{}", manual.message);
    assert_eq!(service.view().automation.override_until, None);
    let mut profile = Request::new(Action::ProfileSave {
        previous: Some("Dim".into()),
        toml: "version=1\nname='Dim'\n[lighting]\nbrightness=2".into(),
        revision: service.config_revision,
    });
    profile.dry_run = true;
    let preview = service.handle(profile.clone());
    assert_eq!(preview.data["rules"], json!([]));
    assert_eq!(preview.data["pause"], false);
    assert!(service.handle(confirm(profile, &preview)).success);
    assert!(!service.view().automation.paused);
    let mut delete = Request::new(Action::RuleDelete {
        name: "Dock".into(),
        revision: service.config_revision,
    });
    delete.dry_run = true;
    let preview = service.handle(delete.clone());
    assert_eq!(preview.data["turns_off"], true);
    assert!(service.handle(confirm(delete, &preview)).success);
    let status = service.view().automation;
    assert!(!status.enabled);
    assert_eq!(status.rules, ["Dark"]);
}

#[test]
fn enabling_from_disabled_starts_a_new_session_but_repeating_it_cannot_clear_a_pause() {
    let mut service = engine();
    service.config = Config::parse(&WORK.replace("enabled = true", "enabled = false")).unwrap();
    service.policy.manual(now_ms());
    assert!(service.handle(command("enable")).success);
    service.tick();
    assert_eq!(
        service.view().automation.active_rule.as_deref(),
        Some("Dock")
    );
    assert!(service.handle(command("pause")).success);
    let paused = service.view();
    assert!(service.handle(command("enable")).success);
    assert!(service.view().automation.paused);
    assert_eq!(service.view().revision, paused.revision);
    assert!(service.handle(command("resume")).success);
    service.tick();
    assert_eq!(service.view().history, paused.history);
}

#[test]
fn external_edits_are_never_replaced_by_a_previewed_configuration() {
    for existed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let backup = path.with_added_extension("bak");
        fs::write(&backup, "saved backup").unwrap();
        if existed {
            fs::write(&path, "version = 1").unwrap();
        }
        let mut service = persistent(&path);
        let request = save(&service, None, "AC", "balanced");
        let commit = confirm(request.clone(), &service.handle(request));
        let external = "version=1\n[[rules]]\nname='New'\nevent='ac_connected'\nprofile='silent'";
        fs::write(&path, external).unwrap();
        let result = service.handle(commit);
        assert_eq!(result.code, 6);
        let status = result.snapshot.unwrap().automation;
        assert!(status.config_error.is_none());
        assert_eq!(status.rules, ["New"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        assert_eq!(fs::read_to_string(&backup).unwrap(), "saved backup");
        assert!(service.handle(command("enable")).success);
        assert_eq!(fs::read_to_string(backup).unwrap(), external);
    }
}

const WORK: &str = r#"
version = 1
[automation]
enabled = true
debounce_ms = 0
[[profiles]]
name = "work"
version = 1
[profiles.performance]
mode = "quiet"
[[rules]]
name = "Dock"
event = "ac_connected"
profile = "work"
"#;

#[test]
fn file_reload_distinguishes_document_revisions_from_effective_rule_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, WORK).unwrap();
    let mut service = persistent(&path);
    service.tick();
    let first = service.view();
    assert_eq!(first.profile.as_deref(), Some("work"));
    let delete = Request::new(Action::ProfileDelete {
        name: "work".into(),
    });
    assert_eq!(service.handle(delete).code, 6);
    let mut stale = Request::new(Action::ProfileApply {
        name: "work".into(),
    });
    stale.expected_revision = Some(first.revision);
    fs::write(&path, format!("{WORK}\n# updated by editor\n")).unwrap();
    assert_eq!(service.handle(stale.clone()).code, 6);
    service.tick();
    let same = service.view();
    assert_eq!(same.history, first.history);
    assert!(same.automation.config_revision > first.automation.config_revision);
    assert_eq!(same.automation.active_rule.as_deref(), Some("Dock"));
    assert!(!same.automation.paused);
    stale.expected_revision = Some(same.revision);
    fs::write(&path, WORK.replace("quiet", "performance")).unwrap();
    assert_eq!(service.handle(stale).code, 6);
    service.tick();
    let replaced = service.view();
    assert!(replaced.profile.is_none());
    assert!(replaced.automation.active_rule.is_none());
    assert!(replaced.automation.paused);
    assert!(
        replaced
            .capabilities
            .iter()
            .any(|c| c.kind == "performance_profile" && c.current == "quiet")
    );
    assert!(!path.with_added_extension("bak").exists());
    assert!(service.handle(command("enable")).success);
    assert!(service.view().automation.paused);
    assert!(service.handle(command("resume")).success);
    service.tick();
    let resumed = service.view();
    assert_eq!(resumed.automation.active_rule.as_deref(), Some("Dock"));
    assert!(
        resumed
            .capabilities
            .iter()
            .any(|c| c.kind == "performance_profile" && c.current == "performance")
    );
}

#[test]
fn replacing_a_named_curve_changes_only_profiles_that_reference_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let source = format!(
        "{WORK}\n{}",
        r#"
[[profiles.fans]]
device = "cpu-fan"
mode = "curve"
curve = "office"
[[curves]]
name = "office"
points = [[30, 30], [75, 85], [90, 100]]
hysteresis = 2
[[curves]]
name = "stream"
points = [[30, 40], [75, 90], [90, 100]]
hysteresis = 2
"#
    );
    fs::write(&path, &source).unwrap();
    let mut service = persistent(&path);
    service.tick();
    let first = service.view();
    assert_eq!(first.profile.as_deref(), Some("work"));
    let unrelated = source.replace("stream", "video");
    fs::write(&path, &unrelated).unwrap();
    let kept = service
        .handle(Request::new(Action::Probe))
        .snapshot
        .unwrap();
    assert!(!kept.automation.paused);
    assert_eq!(kept.automation.active_rule.as_deref(), Some("Dock"));
    assert_eq!(kept.history, first.history);
    assert!(
        kept.capabilities
            .iter()
            .any(|c| c.kind == "fan_curve" && c.choices.iter().any(|n| n == "video"))
    );
    assert!(
        !kept
            .capabilities
            .iter()
            .any(|c| c.choices.iter().any(|n| n == "stream"))
    );
    fs::write(&path, unrelated.replace("75, 85", "75, 88")).unwrap();
    let changed = service
        .handle(Request::new(Action::Probe))
        .snapshot
        .unwrap();
    assert!(changed.automation.paused && changed.profile.is_none());
    assert_eq!(changed.automation.active_rule, None);
}

#[test]
fn invalid_edits_suspend_automation_and_recover_in_place_even_after_bad_startup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, "version = 999").unwrap();
    let mut service = persistent(&path);
    let invalid = snapshot(&mut service);
    assert!(invalid.automation.config_error.is_some());
    fs::write(&path, WORK).unwrap();
    service.tick();
    let fixed = snapshot(&mut service);
    assert!(fixed.automation.config_error.is_none());
    assert!(fixed.automation.enabled && fixed.automation.paused);
    assert!(
        fixed
            .history
            .iter()
            .all(|entry| !entry.contains("Rule Dock"))
    );
    assert!(service.handle(command("resume")).success);
    fs::write(&path, "bad[").unwrap();
    service.tick();
    let broken = snapshot(&mut service);
    assert!(broken.automation.config_error.is_some());
    assert!(broken.automation.paused);
    assert_eq!(service.handle(command("enable")).code, 2);
    assert_eq!(
        service.view().automation.config_revision,
        broken.automation.config_revision
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "bad[");
    assert!(broken.profile.is_none());
    fs::remove_file(&path).unwrap();
    service.tick();
    let removed = snapshot(&mut service);
    assert!(!removed.automation.enabled);
    assert!(removed.automation.config_error.is_none());
    assert!(!removed.profiles.iter().any(|name| name == "work"));
    assert!(!path.exists());
}

#[test]
fn replacing_a_profile_used_by_an_active_rule_requires_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, WORK).unwrap();
    let mut service = persistent(&path);
    service.tick();
    let mut change = Request::new(Action::ProfileSave {
        previous: Some("work".into()),
        toml: "version=1\nname='work'\n[performance]\nmode='balanced'".into(),
        revision: service.config_revision,
    });
    change.dry_run = true;
    let preview = service.handle(change.clone());
    assert_eq!(preview.data["pause"], true);
    let saved = service.handle(confirm(change, &preview));
    assert!(saved.success, "{}", saved.message);
    service.tick();
    let state = service.view();
    assert!(state.automation.paused && state.profile.is_none());
    assert!(
        state
            .capabilities
            .iter()
            .any(|c| c.kind == "performance_profile" && c.current == "quiet")
    );
    assert_eq!(
        fs::read_to_string(path.with_added_extension("bak")).unwrap(),
        WORK
    );
}

#[test]
fn manual_profiles_requiring_confirmation_do_not_become_rules() {
    let mut service = engine();
    let mut state = snapshot(&mut service);
    state.simulated = false;
    // A laptop with a writable threshold and no custom fan interface.
    state.capabilities.retain(|c| c.kind != "fan_curve");
    let saver = Profile::builtin(&state, "battery-saver").unwrap();
    assert!(saver.battery.is_none());
    assert!(saver.automatic_plan(&state).is_ok());
    let battery = Profile::parse("version=1\nname='charging'\n[battery]\ncharge_limit=80").unwrap();
    assert!(battery.plan(&state).is_ok());
    assert_eq!(battery.automatic_plan(&state).unwrap_err().code, 6);
    state.simulated = true;
    let gpu = Profile::parse("version=1\nname='gpu'\n[graphics]\nmode='eco'").unwrap();
    assert!(gpu.plan(&state).is_ok());
    assert_eq!(gpu.automatic_plan(&state).unwrap_err().code, 6);
    service.config.profiles.push(gpu.clone());
    let status = snapshot(&mut service).automation;
    assert!(!status.automatic_profiles.iter().any(|name| name == "gpu"));
    let save = save(&service, None, "AC", "gpu");
    assert_eq!(service.handle(save.clone()).code, 6);
    // A user may have added a manual-only profile via config.toml.
    let Action::RuleSave { rule, .. } = save.action else {
        unreachable!()
    };
    service.config.rules.push(rule);
    assert_eq!(service.handle(command("enable")).code, 6);
    let status = snapshot(&mut service).automation;
    assert!(!status.enabled && status.rule_details[0].error.is_some());
    let mixed = Profile {
        performance: Some(crate::core::profile::Mode {
            mode: "quiet".into(),
        }),
        ..gpu
    };
    assert_eq!(mixed.plan(&state).unwrap_err().code, 6);
}

#[test]
fn failed_rule_is_isolated_until_a_new_edge_and_does_not_claim_success() {
    let writes = Arc::new(AtomicUsize::new(0));
    let mut service = Engine::new(
        Box::new(Unresponsive {
            inner: Mock::new("rog").unwrap(),
            probes: Arc::new(AtomicUsize::new(0)),
            writes: writes.clone(),
        }),
        None,
        Config::parse(
            r#"
            version = 1
            [automation]
            enabled = true
            debounce_ms = 0
            [[profiles]]
            version = 1
            name = "work"
            [profiles.performance]
            mode = "quiet"
            [[profiles]]
            version = 1
            name = "home"
            [profiles.performance]
            mode = "balanced"
            [[rules]]
            name = "First"
            event = "ac_connected"
            profile = "work"
            [[rules]]
            name = "Second"
            event = "ac_connected"
            profile = "home"
        "#,
        ),
    );
    service.tick();
    let failed = snapshot(&mut service);
    assert!(!failed.automation.paused);
    assert!(failed.automation.active_rule.is_none() && failed.profile.is_none());
    assert_eq!(
        failed.automation.rule_details[0].error.as_deref(),
        Some("Readback mismatch")
    );
    service.tick();
    service.tick();
    let applied = snapshot(&mut service);
    assert_eq!(applied.automation.active_rule.as_deref(), Some("Second"));
    assert_eq!(applied.profile.as_deref(), Some("home"));
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    service.state.ac_connected = None;
    service.automation_tick(now_ms());
    service.state.ac_connected = Some(true);
    service.automation_tick(now_ms());
    assert_eq!(writes.load(Ordering::Relaxed), 1);
    assert_eq!(service.view().history, applied.history);
    service.state.ac_connected = Some(false);
    service.automation_tick(now_ms());
    assert!(service.view().automation.rule_details[0].error.is_none());
    service.state.ac_connected = Some(true);
    service.automation_tick(now_ms());
    assert_eq!(writes.load(Ordering::Relaxed), 2);
}

struct Sample(Snapshot);

impl Provider for Sample {
    fn probe(&mut self) -> Result<Snapshot> {
        Ok(self.0.clone())
    }
    fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
        assert_eq!(cap.kind, "keyboard_backlight", "unexpected profile reapply");
        self.0
            .capabilities
            .iter_mut()
            .find(|c| c.id == cap.id)
            .unwrap()
            .current = value.clone();
        Ok(())
    }
}

fn observe(service: &mut Engine, sample: Snapshot) -> Snapshot {
    service.provider = Box::new(Sample(sample));
    service.refresh(true).unwrap();
    service.tick();
    service.view()
}

fn plugged_in() -> Engine {
    let mut service = engine();
    service.config = Config::parse(
        r#"
        version = 1
        [automation]
        enabled = true
        debounce_ms = 0
        [[profiles]]
        version = 1
        name = "dim"
        [profiles.lighting]
        brightness = 1
        [[rules]]
        name = "Docked"
        event = "ac_connected"
        profile = "gaming"
        [[rules]]
        name = "Undocked"
        event = "ac_disconnected"
        profile = "dim"
        "#,
    )
    .unwrap();
    service.tick();
    assert_eq!(service.view().profile.as_deref(), Some("gaming"));
    service
}

#[test]
fn incomplete_readback_hides_the_profile_until_verified_without_reapplying() {
    let mut service = plugged_in();
    let original = service.state.clone();
    let history = service.view().history;
    let mut partial = original.clone();
    partial
        .capabilities
        .retain(|c| c.kind != "performance_profile");
    partial.ac_connected = None;
    let mut timed_out = original.clone();
    let cap = timed_out
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "fan_curve")
        .unwrap();
    *cap = cap.unavailable("Local hardware query timed out");
    let mut stale = original.clone();
    let cap = stale
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "fan_curve")
        .unwrap();
    cap.current = json!("auto");
    cap.verified = false;
    for sample in [partial, timed_out, stale] {
        let state = observe(&mut service, sample);
        assert_eq!(state.profile, None);
        assert_eq!(state.automation.active_rule, None);
        assert!(!state.automation.paused);
        assert_eq!(state.history, history);
        assert!(state.alerts.is_empty());
    }
    let recovered = observe(&mut service, original);
    assert_eq!(recovered.history, history);
    assert_eq!(recovered.profile.as_deref(), Some("gaming"));
    assert_eq!(recovered.automation.active_rule.as_deref(), Some("Docked"));
}

#[test]
fn verified_drift_or_channel_replacement_takes_precedence_over_missing_readings() {
    for replace in [false, true] {
        let mut service = plugged_in();
        let mut sample = service.state.clone();
        sample
            .capabilities
            .retain(|c| c.kind != "performance_profile");
        let fan = sample
            .capabilities
            .iter_mut()
            .find(|c| c.kind == "fan_curve")
            .unwrap();
        if replace {
            fan.source = "replacement".into();
        } else {
            fan.current = json!("auto");
        }
        let state = observe(&mut service, sample);
        assert!(state.automation.paused);
        assert_eq!(state.profile, None);
        assert_eq!(state.automation.active_rule, None);
        assert!(state.alerts.iter().any(|s| s.contains("externally")));
    }
}

#[test]
fn missing_fan_readback_does_not_disable_a_new_keyboard_rule() {
    let mut service = plugged_in();
    let mut sample = service.state.clone();
    sample.capabilities.retain(|c| c.kind != "fan_curve");
    sample.ac_connected = Some(false);
    let state = observe(&mut service, sample);
    assert_eq!(state.automation.active_rule.as_deref(), Some("Undocked"));
    assert_eq!(state.profile.as_deref(), Some("dim"));
    assert!(
        state
            .capabilities
            .iter()
            .any(|c| c.kind == "keyboard_backlight" && c.current == 1)
    );
}

#[test]
fn only_successful_changes_to_managed_channels_start_or_extend_an_override() {
    let mut service = engine();
    service.config = Config::parse(WORK).unwrap();
    service.tick();
    for request in [
        set("display_brightness", json!(60)),
        set("keyboard_backlight", json!(1)),
        set("performance_profile", json!("quiet")),
    ] {
        let mut preview = request.clone();
        preview.dry_run = true;
        assert!(
            service.handle(preview).data[0]
                .get("override_minutes")
                .is_none()
        );
        let result = service.handle(request);
        assert!(result.success, "{}", result.message);
        let state = result.snapshot.unwrap();
        assert_eq!(state.automation.active_rule.as_deref(), Some("Dock"));
        assert_eq!(state.automation.override_until, None);
    }

    let mut request = set("performance_profile", json!("balanced"));
    request.dry_run = true;
    let preview = service.handle(request.clone());
    assert!(preview.success);
    assert_eq!(preview.data[0]["override_minutes"], 15);
    assert_eq!(service.view().automation.override_until, None);
    let changed = service.handle(confirm(request, &preview));
    assert!(changed.success);
    let status = changed.snapshot.unwrap().automation;
    assert_eq!(status.active_rule, None);
    assert!(!status.paused);
    let until = status.override_until.unwrap();
    service.automation_tick(until - 1);
    assert!(service.view().profile.is_none());

    let earlier = until - 60_000;
    service.policy.manual_until = Some(earlier);
    for request in [
        set("keyboard_backlight", json!(3)),
        set("performance_profile", json!("balanced")),
    ] {
        assert!(service.handle(request).success);
        assert_eq!(service.view().automation.override_until, Some(earlier));
    }
    service.automation_tick(earlier);
    assert_eq!(
        service.view().automation.active_rule.as_deref(),
        Some("Dock")
    );
    assert!(service.handle(command("disable")).success);
    assert!(
        service
            .handle(set("performance_profile", json!("balanced")))
            .success
    );
    assert_eq!(service.policy.manual_until, None);
}

#[test]
fn a_manual_profile_can_coexist_with_an_automatic_one() {
    let mut service = engine();
    service.config = Config::parse(WORK).unwrap();
    service.config.profiles.push(
        Profile::parse(
            "version=1\nname='Dim'\n[performance]\nmode='quiet'\n[lighting]\nbrightness=1",
        )
        .unwrap(),
    );
    service.tick();
    let applied = service.handle(Request::new(Action::ProfileApply { name: "Dim".into() }));
    assert!(applied.success);
    assert_eq!(applied.data[0]["status"], "unchanged");
    let state = applied.snapshot.unwrap();
    assert_eq!(state.profile.as_deref(), Some("Dim"));
    assert_eq!(state.automation.active_rule.as_deref(), Some("Dock"));
    assert_eq!(state.automation.override_until, None);

    let mut sample = service.state.clone();
    sample
        .capabilities
        .iter_mut()
        .find(|c| c.kind == "keyboard_backlight")
        .unwrap()
        .current = json!(2);
    let restored = observe(&mut service, sample);
    assert_eq!(restored.profile.as_deref(), Some("work"));
    assert_eq!(restored.automation.active_rule.as_deref(), Some("Dock"));
    assert!(!restored.automation.paused);
}

#[test]
fn charge_aliases_share_an_override_only_on_the_same_pack() {
    let config = Config::parse(&WORK.replace(
        "[profiles.performance]\nmode = \"quiet\"",
        "[profiles.battery]\ndevice='BAT0'\ncharge_limit=70",
    ));
    let mut service = Engine::new(Box::new(Mock::new("thinkpad-dual").unwrap()), None, config);
    service.tick();
    for (pack, conflicts) in [("BAT1", false), ("BAT0", true)] {
        let changed = service.handle(Request::new(Action::Set {
            change: Change {
                kind: "battery_charge_threshold".into(),
                device: Some(pack.into()),
                value: json!([40, 75]),
            },
        }));
        assert!(changed.success, "{}", changed.message);
        let status = changed.snapshot.unwrap().automation;
        assert_eq!(status.override_until.is_some(), conflicts);
        assert_eq!(status.active_rule.is_none(), conflicts);
        assert!(!status.paused);
    }
}

#[test]
fn rolled_back_batch_preserves_the_previous_rule_without_reapplying_it() {
    let mut service = Engine::new(
        Box::new(Mock::new("partial").unwrap()),
        None,
        Config::parse(WORK),
    );
    service.tick();
    let failed = service.handle(Request::new(Action::ProfileApply {
        name: "gaming".into(),
    }));
    assert_eq!(failed.code, 10);
    assert_eq!(failed.data[0]["status"], "restored");
    let state = failed.snapshot.unwrap();
    assert_eq!(state.profile.as_deref(), Some("work"));
    assert_eq!(state.automation.active_rule.as_deref(), Some("Dock"));
    assert_eq!(state.automation.override_until, None);
    assert!(!state.automation.paused);
    service.tick();
    assert_eq!(service.view().history, state.history);
}

#[test]
fn a_later_write_invalidating_an_earlier_step_cannot_report_a_verified_profile() {
    struct Coupled(Snapshot);

    impl Provider for Coupled {
        fn probe(&mut self) -> Result<Snapshot> {
            Ok(self.0.clone())
        }

        fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
            for setting in &mut self.0.capabilities {
                if setting.id == cap.id {
                    setting.current = value.clone();
                } else if cap.kind == "display_refresh_rate"
                    && value == 60
                    && setting.kind == "performance_profile"
                {
                    setting.current = json!("balanced");
                }
            }
            Ok(())
        }
    }
    for requested in ["quiet", "performance"] {
        let mut service = engine();
        service.config = Config::parse(WORK).unwrap();
        service.config.profiles.push(Profile::parse(&format!(
            "version=1\nname='Desk'\n[performance]\nmode='{requested}'\n[display]\nrefresh_rate=60"
        )).unwrap());
        service.tick();
        service.provider = Box::new(Coupled(service.state.clone()));
        let failed = service.handle(Request::new(Action::ProfileApply {
            name: "Desk".into(),
        }));
        assert_eq!(failed.code, 10);
        assert_eq!(failed.data[0]["status"], "unverified");
        assert_eq!(failed.data[0]["actual"], "balanced");
        assert_eq!(failed.data[1]["status"], "restored");
        assert_eq!(failed.data[1]["actual"], 120);
        let state = failed.snapshot.unwrap();
        assert!(state.automation.paused);
        assert_eq!(state.profile, None);
        assert_eq!(state.automation.active_rule, None);
        assert_eq!(state.automation.override_until, None);
    }
}

#[test]
fn incomplete_automatic_plan_still_recognizes_its_remaining_controls() {
    let mut service = engine();
    service.config =
        Config::parse(&WORK.replace("[[rules]]", "[profiles.lighting]\nbrightness=1\n[[rules]]"))
            .unwrap();
    service.tick();
    let mut sample = service.state.clone();
    sample
        .capabilities
        .retain(|cap| cap.kind != "performance_profile");
    let state = observe(&mut service, sample);
    assert!(state.automation.rule_details[0].error.is_some());
    let changed = service.handle(set("keyboard_backlight", json!(3)));
    assert!(changed.success);
    let status = changed.snapshot.unwrap().automation;
    assert!(status.override_until.is_some());
    assert!(!status.paused);
}

#[test]
fn rollback_status_uses_the_last_readback_after_restoring_all_controls() {
    struct Coupled(Snapshot);

    impl Provider for Coupled {
        fn probe(&mut self) -> Result<Snapshot> {
            Ok(self.0.clone())
        }

        fn write(&mut self, cap: &Capability, value: &Value) -> Result<()> {
            if cap.kind == "display_refresh_rate" {
                return Err(Failure::new(6, "Display disconnected"));
            }
            for setting in &mut self.0.capabilities {
                if setting.id == cap.id {
                    setting.current = value.clone();
                } else if cap.kind == "performance_profile"
                    && value == "balanced"
                    && setting.kind == "keyboard_backlight"
                {
                    setting.current = json!(3);
                }
            }
            Ok(())
        }
    }
    let mut service = engine();
    service.config.profiles.push(Profile::parse(
        "version=1\nname='Desk'\n[performance]\nmode='quiet'\n[lighting]\nbrightness=1\n[display]\nrefresh_rate=60"
    ).unwrap());
    snapshot(&mut service);
    service.provider = Box::new(Coupled(service.state.clone()));
    let failed = service.handle(Request::new(Action::ProfileApply {
        name: "Desk".into(),
    }));
    assert_eq!(failed.code, 10);
    assert_eq!(failed.data[0]["status"], "restored");
    assert_eq!(failed.data[1]["status"], "restore_failed");
    assert_eq!(failed.data[1]["actual"], 3);
    assert_eq!(failed.data[2]["status"], "failed");
}
