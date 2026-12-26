//! A gesture on the home panel consents to a single, reversible level change.
//! Both directions still go through the owner's preview and revision check.
use super::{
    Action, App, Flyout, LevelChange, Request, Response, Snapshot, review, state::Transition,
    tuning, view,
};
use crate::core::{Capability, Change, Outcome, guidance, safety};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const STALE: &str = "Settings changed after preview. Review the current values.";
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(4);
const UNDO_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(PartialEq, Eq)]
enum Stage {
    Preview,
    Writing,
    Offered,
    UndoPreview,
}

struct Level {
    change: Change,
    before: Capability,
    session: bool,
    ac: Option<bool>,
    revision: u64,
    stage: Stage,
    since: Instant,
}

impl Level {
    fn new(state: &Snapshot, change: Change) -> Option<Self> {
        let (cap, _) = safety::validate(state, &change).ok()?;
        if change.device.as_deref() != Some(cap.device.as_str())
            || !change.value.is_i64()
            || cap.current == change.value
            || !view::reversible_level(state, cap)
        {
            return None;
        }
        Some(Self {
            change,
            before: cap.clone(),
            session: view::session_control(state, cap),
            ac: state.ac_connected,
            revision: state.revision,
            since: Instant::now(),
            stage: Stage::Preview,
        })
    }

    fn targets(&self, request: &Request) -> bool {
        matches!(&request.action, Action::Set { change } if *change == self.change)
    }

    fn matches(&self, state: &Snapshot) -> bool {
        let Ok((cap, _)) = safety::validate(state, &self.change) else {
            return false;
        };
        let mut current = cap.clone();
        current.updated_at = self.before.updated_at;
        current == self.before
            && self.ac == state.ac_connected
            && self.session == view::session_control(state, cap)
            && guidance::can_control(state, cap)
            // A merged Windows status poll has the service's revision.
            // The desktop's own revision is checked on the undo preview.
            && (self.session || self.revision == state.revision)
    }

    fn fresh(&self, state: &Snapshot) -> bool {
        self.since.elapsed() < PREVIEW_TIMEOUT
            && self.matches(state)
            && (self.stage != Stage::UndoPreview || self.revision == state.revision)
    }

    fn approve(&mut self, request: &Request, reply: &Response) -> Option<Request> {
        let state = reply.snapshot.as_ref()?;
        let row = tuning::plain_row(reply)?;
        if !request.dry_run
            || request.confirmed
            || !self.targets(request)
            || !matches!(self.stage, Stage::Preview | Stage::UndoPreview)
            || !reply.success
            || reply.outcome() != Outcome::Verified
            || review::verify(request, reply).is_err()
            || row.get("actual").is_some_and(|v| *v != self.before.current)
        {
            return None;
        }
        let mut write = Request::new(request.action.clone());
        write.confirmed = true;
        write.expected_revision = Some(state.revision);
        if self.stage == Stage::Preview {
            self.stage = Stage::Writing;
            self.revision = state.revision;
        }
        Some(write)
    }

    fn reverse(mut self, request: &Request, reply: &Response) -> Option<Self> {
        let row = tuning::plain_row(reply)?;
        let state = reply.snapshot.as_ref()?;
        if self.stage != Stage::Writing
            || !request.confirmed
            || request.dry_run
            || request.expected_revision != Some(self.revision)
            || !self.targets(request)
            || !reply.success
            || reply.outcome() != Outcome::Verified
            || row["status"] != "verified"
            || row["kind"] != self.change.kind
            || row["device"] != self.before.device
            || row["previous"] != self.before.current
            || row["desired"] != self.change.value
            || row["actual"] != self.change.value
        {
            return None;
        }
        std::mem::swap(&mut self.change.value, &mut self.before.current);
        self.revision = state.revision;
        self.stage = Stage::Offered;
        self.since = Instant::now();
        self.matches(state).then_some(self)
    }
}

#[derive(Default)]
pub(super) struct Quick {
    level: Rc<RefCell<Option<Level>>>,
    timer: Timer,
}

impl Quick {
    pub(super) fn clear(&self, ui: &Flyout) {
        self.timer.stop();
        self.level.take();
        ui.set_undo_change(Default::default());
    }

    pub(super) fn cancel_pending(&self, ui: &Flyout) {
        // Only a verified receipt may survive a brief dismissal. Its original
        // timer keeps running, and undo still needs a fresh matching preview.
        if !self
            .level
            .borrow()
            .as_ref()
            .is_some_and(|l| l.stage == Stage::Offered)
        {
            self.clear(ui);
        }
    }

    fn preview(&self, level: Level) -> Request {
        let mut request = Request::new(Action::Set {
            change: level.change.clone(),
        });
        request.dry_run = true;
        self.level.replace(Some(level));
        request
    }

    fn offer(&self, ui: &Flyout, undo: Level) {
        // The reverse request now targets the old value. Show changes in
        // forward order using verified values, never the requested draft.
        let kind = &undo.change.kind;
        ui.set_undo_change(LevelChange {
            kind: kind.as_str().into(),
            previous: view::control_text(kind, &undo.change.value).into(),
            next: view::control_text(kind, &undo.before.current).into(),
            direct: false,
        });
        self.level.replace(Some(undo));
        let ui = ui.as_weak();
        let level = self.level.clone();
        self.timer
            .start(TimerMode::SingleShot, UNDO_TIMEOUT, move || {
                level.take();
                if let Some(ui) = ui.upgrade() {
                    ui.set_undo_change(Default::default());
                }
            });
    }
}

fn home(ui: &Flyout) -> bool {
    ui.window().is_visible()
        && !ui.window().is_minimized()
        && ui.get_online()
        && ui.get_page() == "overview"
        && !ui.get_modal()
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    ui.set_undo_timeout(UNDO_TIMEOUT.as_millis() as i64);
    let a = app.clone();
    ui.on_adjust(move |token| {
        let Some(ui) = a.ui.upgrade() else { return };
        if !home(&ui) || ui.get_busy() || a.updater.replacing.get() {
            return;
        }
        a.quick_levels.clear(&ui);
        if let Ok(Action::Set { change }) = serde_json::from_str(&token)
            && let Some(level) = a
                .snapshot
                .borrow()
                .as_ref()
                .and_then(|s| Level::new(s, change))
        {
            a.send(a.quick_levels.preview(level));
        } else {
            a.submit(&token);
        }
    });
    let a = app.clone();
    ui.on_undo_level(move || {
        let Some(ui) = a.ui.upgrade() else { return };
        if !home(&ui) || ui.get_busy() || a.updater.replacing.get() {
            return;
        }
        let Some(mut level) = a.quick_levels.level.take() else {
            return;
        };
        a.quick_levels.clear(&ui);
        if level.stage != Stage::Offered
            || level.since.elapsed() >= UNDO_TIMEOUT
            || !a
                .snapshot
                .borrow()
                .as_ref()
                .is_some_and(|s| level.matches(s))
        {
            ui.set_error(STALE.into());
            return;
        }
        level.stage = Stage::UndoPreview;
        level.since = Instant::now();
        a.send(a.quick_levels.preview(level));
    });
}

impl App {
    pub(super) fn observe_levels(
        &self,
        ui: &Flyout,
        request: &Request,
        reply: &Response,
        transition: Transition,
    ) {
        let quick = &self.quick_levels;
        let Some(level) = quick.level.take() else {
            return;
        };
        if transition == Transition::Stable
            && reply.success
            && (home(ui) || level.stage == Stage::Offered)
        {
            if matches!(request.action, Action::Status) {
                if reply.snapshot.as_ref().is_some_and(|s| level.matches(s)) {
                    quick.level.replace(Some(level));
                    return;
                }
                // The user gesture was queued behind this poll. Do not
                // forward its preview after another control took over.
                if self
                    .queued
                    .borrow()
                    .as_ref()
                    .is_some_and(|r| r.dry_run && level.targets(r))
                {
                    self.queued.take();
                    ui.set_error(STALE.into());
                }
            } else if request.dry_run
                && level.targets(request)
                && matches!(level.stage, Stage::Preview | Stage::UndoPreview)
            {
                quick.level.replace(Some(level));
                return;
            } else if let Some(undo) = level.reverse(request, reply) {
                quick.offer(ui, undo);
                return;
            }
        }
        quick.clear(ui);
    }

    /// Return false to defer to the ordinary review, including any warning
    /// the owner added while resolving this particular setting.
    pub(super) fn continue_level(&self, ui: &Flyout, request: &Request, reply: &Response) -> bool {
        let Some(mut level) = self.quick_levels.level.take() else {
            return false;
        };
        if !reply.snapshot.as_ref().is_some_and(|s| level.fresh(s)) {
            ui.set_error(STALE.into());
            return true;
        }
        if self.queued.borrow().is_some() {
            return false;
        }
        let Some(write) = level.approve(request, reply) else {
            return false;
        };
        if level.stage == Stage::Writing {
            self.quick_levels.level.replace(Some(level));
        }
        // The completion handler drains the queue after publishing this
        // observation. No modal state, timer or second approval survives.
        self.queued.replace(Some(write));
        ui.set_busy(true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Status;
    use serde_json::json;

    fn panel() -> (Snapshot, Change) {
        let state = Snapshot {
            revision: 41,
            capabilities: vec![Capability {
                id: "panel".into(),
                kind: "display_brightness".into(),
                device: "internal".into(),
                controller: "intel_backlight".into(),
                source: "backlight".into(),
                readable: true,
                writable: true,
                verified: true,
                status: Status::Available,
                current: json!(75),
                choices: vec!["40".into(), "75".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let change = Change {
            kind: "display_brightness".into(),
            device: Some("internal".into()),
            value: json!(40),
        };
        (state, change)
    }

    #[test]
    fn both_directions_must_be_valid_on_the_same_controller() {
        let (mut snapshot, mut change) = panel();
        let mut level = Level::new(&snapshot, change.clone()).unwrap();
        snapshot.capabilities[0].updated_at += 10;
        assert!(level.fresh(&snapshot));
        snapshot.capabilities[0].controller = "other".into();
        assert!(!level.fresh(&snapshot));
        snapshot.capabilities[0].controller = "intel_backlight".into();
        level.since -= PREVIEW_TIMEOUT;
        assert!(!level.fresh(&snapshot));
        for unsafe_level in [0, 27, 40] {
            snapshot.capabilities[0].current = unsafe_level.into();
            assert!(Level::new(&snapshot, change.clone()).is_none());
        }
        snapshot.capabilities[0].current = json!(75);
        change.value = json!(0);
        assert!(Level::new(&snapshot, change.clone()).is_none());
        change.value = json!(40);
        snapshot.capabilities[0].reboot = true;
        assert!(Level::new(&snapshot, change).is_none());
    }

    #[test]
    fn keyboard_commands_without_readback_are_never_inline() {
        let (mut snapshot, mut change) = panel();
        let cap = &mut snapshot.capabilities[0];
        cap.kind = "keyboard_backlight".into();
        cap.device = "keyboard".into();
        cap.current = json!(2);
        cap.min = Some(0);
        cap.max = Some(3);
        cap.step = Some(1);
        cap.restorable = true;
        change.kind = cap.kind.clone();
        change.device = Some(cap.device.clone());
        change.value = json!(0);
        assert!(Level::new(&snapshot, change.clone()).is_some());
        snapshot.capabilities[0].restorable = false;
        assert!(Level::new(&snapshot, change.clone()).is_none());
        let cap = &mut snapshot.capabilities[0];
        cap.controller = "asus-sci".into();
        cap.id = "asus.keyboard_backlight".into();
        cap.persistence = "command".into();
        cap.source = "HID".into();
        cap.readable = false;
        cap.current = json!(null);
        assert!(Level::new(&snapshot, change).is_none());
    }

    #[test]
    fn an_undo_needs_a_matching_receipt_and_a_new_preview() {
        let (mut state, change) = panel();
        let mut level = Level::new(&state, change.clone()).unwrap();
        let mut request = Request::new(Action::Set { change });
        request.dry_run = true;
        let mut reply = Response::new(0, "Preview only");
        reply.snapshot = Some(state.clone());
        let row = json!({"kind":"display_brightness","device":"internal","status":"preview",
                        "previous":75,"actual":75,"desired":40});
        for (field, value) in [
            ("override_minutes", json!(15)),
            ("driver_cached", json!(true)),
            ("software_readback", json!(true)),
            ("command", json!(true)),
            ("confirmation", json!("Check first")),
            ("manual_only", json!(true)),
            ("status", json!("verified")),
            ("desired", json!(75)),
            ("actual", json!(10)),
        ] {
            reply.data = json!([row]);
            reply.data[0][field] = value;
            assert!(level.approve(&request, &reply).is_none(), "{field}");
        }
        reply.data = json!([row]);
        let mut unverified = Level::new(&state, level.change.clone()).unwrap();
        let write = level.approve(&request, &reply).unwrap();
        assert_eq!(unverified.approve(&request, &reply).unwrap(), write);
        assert_eq!(write.expected_revision, Some(41));
        assert!(write.confirmed && !write.dry_run);
        state.revision += 1;
        state.capabilities[0].current = json!(40);
        reply.snapshot = Some(state.clone());
        reply.data[0]["status"] = json!("verified");
        assert!(unverified.reverse(&write, &reply).is_none());
        reply.data[0]["actual"] = json!(40);
        let mut undo = level.reverse(&write, &reply).unwrap();
        assert_eq!(undo.change.value, 75);
        assert!(undo.approve(&request, &reply).is_none());
        undo.stage = Stage::UndoPreview;
        assert!(undo.fresh(&state));
        state.capabilities[0].current = json!(50);
        assert!(!undo.fresh(&state));
        state.capabilities[0].current = json!(40);
        state.revision += 1;
        assert!(!undo.fresh(&state));
        reply.data[0] = json!({"kind":"display_brightness","device":"internal","status":"preview",
                              "previous":40,"actual":40,"desired":75});
        request.action = Action::Set {
            change: undo.change.clone(),
        };
        let restore = undo.approve(&request, &reply).unwrap();
        assert_eq!(restore.expected_revision, Some(42));
        assert_eq!(restore.action, request.action);
    }
}
