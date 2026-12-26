//! Saving a profile edits policy only. Applying a profile is a separate
//! operation with its own fresh hardware preflight and confirmation.
use super::{Config, Engine, Failure, Operation, Profile, Request, Result, Snapshot, Value, json};
use crate::core::Status;

enum Readback {
    Verified,
    Unknown,
    Changed,
}

/// An unavailable channel cannot verify a write or prove an external change.
/// Replacing the controller behind the same channel invalidates the plan.
fn readback(state: &Snapshot, op: &Operation) -> Readback {
    let old = &op.capability;
    let mut result = Readback::Unknown;
    for cap in state
        .capabilities
        .iter()
        .filter(|c| c.id == old.id || (c.device == old.device && c.kind == old.kind))
        .filter(|c| c.verified)
    {
        if cap.id != old.id
            || cap.device != old.device
            || cap.kind != old.kind
            || cap.controller != old.controller
            || cap.source != old.source
        {
            return Readback::Changed;
        }
        if cap.readable
            && !cap.current.is_null()
            && matches!(cap.status, Status::Available | Status::ReadOnly)
        {
            if cap.current != op.desired() {
                return Readback::Changed;
            }
            result = Readback::Verified;
        }
    }
    result
}

pub(super) fn verified(state: &Snapshot, op: &Operation) -> bool {
    matches!(readback(state, op), Readback::Verified)
}

struct Plan {
    name: String,
    ops: Vec<Operation>,
}

impl Plan {
    fn verified_name(&self, state: &Snapshot) -> Option<&str> {
        self.ops
            .iter()
            .all(|op| verified(state, op))
            .then_some(&self.name)
    }

    fn changed(&self, state: &Snapshot) -> bool {
        self.ops
            .iter()
            .any(|op| matches!(readback(state, op), Readback::Changed))
    }
}

/// A manual lighting profile and an automatic performance profile can both
/// be in effect. Keep their original plans across incomplete probes.
#[derive(Default)]
pub(super) struct Applied {
    manual: Option<Plan>,
    automatic: Option<Plan>,
}

impl Applied {
    pub(super) fn record(&mut self, name: &str, ops: Vec<Operation>, automatic: bool) {
        let plan = Plan {
            name: name.into(),
            ops,
        };
        if automatic {
            self.automatic = Some(plan);
            self.manual = None;
        } else {
            self.manual = Some(plan);
        }
    }

    pub(super) fn automatic_name(&self, state: &Snapshot) -> Option<&str> {
        self.automatic.as_ref()?.verified_name(state)
    }

    pub(super) fn automatic_targets(&self) -> &[Operation] {
        self.automatic
            .as_ref()
            .map_or(&[], |plan| plan.ops.as_slice())
    }

    pub(super) fn selected(&self, state: &Snapshot) -> Option<&str> {
        self.manual
            .as_ref()
            .and_then(|plan| plan.verified_name(state))
            .or_else(|| self.automatic_name(state))
    }

    pub(super) fn retain_unchanged(&mut self, old: &Config, new: &Config) {
        for slot in [&mut self.manual, &mut self.automatic] {
            slot.take_if(|plan| !old.same_profile(new, &plan.name));
        }
    }

    /// Only drift of the automatic plan can invalidate the active rule.
    pub(super) fn reconcile(&mut self, state: &Snapshot) -> bool {
        self.manual.take_if(|plan| plan.changed(state));
        self.automatic.take_if(|plan| plan.changed(state)).is_some()
    }
}

impl Engine {
    pub(super) fn save_profile(
        &mut self,
        request: &Request,
        previous: Option<&str>,
        source: &str,
        revision: u64,
    ) -> Result<Value> {
        if revision != self.config_revision {
            return Err(Failure::new(
                6,
                "Settings changed after preview. Review the current values.",
            ));
        }
        if !request.dry_run && (!request.confirmed || request.expected_revision.is_none()) {
            return Err(Failure::new(11, "Explicit confirmation required"));
        }
        let profile = Profile::parse(source)?;
        profile.plan(&self.state)?;
        let mut config = self.config.clone();
        let mut affected = Vec::new();
        if let Some(name) = previous {
            let Some(slot) = config
                .profiles
                .iter_mut()
                .find(|p| p.name == name && p.name == profile.name)
            else {
                return Err(Failure::new(6, "Profile unavailable for this device"));
            };
            if *slot == profile {
                return Err(Failure::new(2, "Profile is unchanged"));
            }
            affected.extend(
                self.config
                    .enabled_rules()
                    .filter(|rule| rule.profile == name)
                    .map(|rule| &rule.name),
            );
            if !affected.is_empty() {
                profile.automatic_plan(&self.state)?;
            }
            *slot = profile.clone();
        } else {
            config.profiles.push(profile.clone());
        }
        let preview = json!({
            "profile": profile,
            "previous": previous,
            "rules": affected,
            "pause": config.automation.enabled && !affected.is_empty(),
        });
        self.update(config, request.dry_run)?;
        Ok(preview)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Action, policy::Config};
    use crate::providers::mock::Mock;

    fn edit(engine: &Engine, name: &str, mode: &str, replace: bool) -> Request {
        let mut request = Request::new(Action::ProfileSave {
            previous: replace.then(|| name.to_owned()),
            toml: format!("version=1\nname='{name}'\n[performance]\nmode='{mode}'"),
            revision: engine.config_revision,
        });
        request.dry_run = true;
        request
    }

    fn save(engine: &mut Engine, mut request: Request) {
        let preview = engine.handle(request.clone());
        assert!(preview.success, "{}", preview.message);
        request.expected_revision = Some(preview.snapshot.unwrap().revision);
        request.dry_run = false;
        assert_eq!(engine.handle(request.clone()).code, 11);
        request.confirmed = true;
        let saved = engine.handle(request);
        assert!(saved.success, "{}", saved.message);
        assert_eq!(saved.data, preview.data);
        let state = saved.snapshot.unwrap();
        assert!(state.profile.is_none());
        assert!(
            state
                .capabilities
                .iter()
                .any(|c| c.kind == "performance_profile" && c.current == "balanced")
        );
    }

    const TRAVEL: &str = r#"
version = 1
name = "Travel"
[[batteries]]
device = "BAT1"
charge_limit = 88
[[batteries]]
device = "BAT0"
start = 36
charge_limit = 73
"#;

    #[test]
    fn a_saved_dual_pack_plan_keeps_its_slots_through_reload_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.toml");
        let open = || {
            Engine::from_file(
                Box::new(Mock::new("thinkpad-dual").unwrap()),
                Some(path.clone()),
            )
        };
        let mut engine = open();
        let mut capture = Request::new(Action::ProfileSave {
            previous: None,
            toml: TRAVEL.into(),
            revision: engine.config_revision,
        });
        capture.dry_run = true;
        save(&mut engine, capture);
        drop(engine);
        let mut engine = open();
        let mut apply = Request::new(Action::ProfileApply {
            name: "Travel".into(),
        });
        apply.dry_run = true;
        let preview = engine.handle(apply.clone());
        assert!(preview.success, "{}", preview.message);
        assert_eq!(preview.data[0]["device"], "BAT1");
        assert_eq!(preview.data[1]["device"], "BAT0");
        let state = preview.snapshot.unwrap();
        assert!(
            state
                .batteries
                .iter()
                .all(|b| b.start == Some(40) && b.end == Some(80))
        );
        apply.dry_run = false;
        apply.confirmed = true;
        apply.expected_revision = Some(state.revision);
        let done = engine.handle(apply);
        assert!(done.success, "{}", done.message);
        let state = done.snapshot.unwrap();
        for (id, start, stop) in [("BAT0", 36, 73), ("BAT1", 40, 88)] {
            let pack = state.batteries.iter().find(|b| b.id == id).unwrap();
            assert_eq!((pack.start, pack.end), (Some(start), Some(stop)));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn thinkpad_profiles_require_independent_slots_and_read_back_both_packs() {
        use crate::hal::linux::battery::{Driver, tests::Tree};
        use crate::providers::generic::Generic;
        let tree = Tree::new(Driver::ThinkPad);
        tree.add("BAT0", Some(40), 80);
        tree.add("BAT1", Some(45), 75);
        let mut profile = Profile::parse(TRAVEL).unwrap();
        let mut service = Engine::new(
            Box::new(Generic::from_kernel(tree.kernel(), true)),
            None,
            Ok(Config {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        let mut request = Request::new(Action::ProfileApply {
            name: profile.name.clone(),
        });
        request.dry_run = true;
        let preview = service.handle(request.clone());
        assert!(preview.success, "{}", preview.message);
        let mut state = preview.snapshot.unwrap();
        assert_eq!(profile.automatic_plan(&state).unwrap_err().code, 6);
        profile.batteries[1].start = Some(45);
        profile.batteries[1].charge_limit = 88;
        assert_eq!(profile.plan(&state).unwrap_err().code, 6);
        state.capabilities.retain(|c| c.device != "BAT1");
        let implicit = Profile::parse("version=1\nname='Old'\n[battery]\ncharge_limit=83").unwrap();
        assert!(implicit.plan(&state).is_err());

        request.dry_run = false;
        request.confirmed = true;
        request.expected_revision = Some(state.revision);
        let applied = service.handle(request);
        assert!(applied.success, "{} {}", applied.message, applied.data);
        let state = applied.snapshot.unwrap();
        assert_eq!(state.profile.as_deref(), Some("Travel"));
        for (id, start, stop) in [("BAT0", 36, 73), ("BAT1", 45, 88)] {
            let pack = state.batteries.iter().find(|b| b.id == id).unwrap();
            assert_eq!((pack.start, pack.end), (Some(start), Some(stop)));
        }
    }

    #[test]
    fn capture_edit_copy_and_reject_stale_or_builtin_replacement() {
        let mut service = Engine::new(
            Box::new(Mock::new("rog").unwrap()),
            None,
            Ok(Config::default()),
        );
        let create = edit(&service, "Work day", "quiet", false);
        let stale = create.clone();
        save(&mut service, create);
        assert_eq!(service.handle(stale).code, 6);
        assert!(
            !service
                .handle(edit(&service, "Work day", "balanced", false))
                .success
        );
        assert!(
            !service
                .handle(edit(&service, "balanced", "quiet", true))
                .success
        );
        assert_eq!(
            service
                .handle(edit(&service, "Work day", "quiet", true))
                .message,
            "Profile is unchanged"
        );
        let copy = edit(&service, "Work day 2", "quiet", false);
        save(&mut service, copy);
        let update = edit(&service, "Work day", "balanced", true);
        save(&mut service, update);
        assert_eq!(
            service
                .profile("Work day")
                .unwrap()
                .performance
                .unwrap()
                .mode,
            "balanced"
        );
        assert_eq!(
            service
                .profile("Work day 2")
                .unwrap()
                .performance
                .unwrap()
                .mode,
            "quiet"
        );
    }
}
