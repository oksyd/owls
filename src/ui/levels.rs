//! A gesture on the home panel consents to a single, reversible level change.
//! Both directions still go through the owner's preview and revision check.
use super::{
    Action, Activity, App, Flight, Flyout, LevelChange, Request, Response, Snapshot, review,
    state::Transition, tuning, view,
};
use crate::core::{Capability, Change, Outcome, guidance, safety};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const EXPIRED: &str = "level_preview_expired";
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

fn same_control(before: &Capability, after: &Capability) -> bool {
    let mut current = after.clone();
    current.updated_at = before.updated_at;
    current == *before
}

// A keyboard draft or held pointer predates the Set request. Two controllers
// can publish identical percentages and labels for the same display slot.
fn same_draft_target(draft: &LevelChange, old: &Snapshot, new: &Snapshot) -> bool {
    fn target<'a>(draft: &LevelChange, state: &'a Snapshot) -> Option<&'a Capability> {
        let mut caps = state
            .capabilities
            .iter()
            .filter(|cap| cap.kind == draft.kind.as_str() && cap.device == draft.device.as_str());
        let cap = caps.next()?;
        caps.next().is_none().then_some(cap)
    }
    let (Some(before), Some(after)) = (target(draft, old), target(draft, new)) else {
        return false;
    };
    old.ac_connected == new.ac_connected
        && same_control(before, after)
        && view::session_control(old, before) == view::session_control(new, after)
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

    fn previewing(&self) -> bool {
        matches!(self.stage, Stage::Preview | Stage::UndoPreview)
    }

    fn queued_preview(&self, request: &Request) -> bool {
        self.previewing() && request.dry_run && !request.confirmed && self.targets(request)
    }

    fn expired(&self) -> bool {
        self.previewing() && self.since.elapsed() >= PREVIEW_TIMEOUT
    }

    fn matches(&self, state: &Snapshot) -> bool {
        let Ok((cap, _)) = safety::validate(state, &self.change) else {
            return false;
        };
        same_control(&self.before, cap)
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

    fn accepts_poll(&self, state: &Snapshot) -> bool {
        // The desktop's own revision is checked on the actual undo
        // preview. A merged poll carries the service's revision instead.
        match self.stage {
            Stage::Offered => self.can_undo(state),
            Stage::Preview | Stage::UndoPreview => !self.expired() && self.matches(state),
            Stage::Writing => self.matches(state),
        }
    }

    fn can_undo(&self, state: &Snapshot) -> bool {
        self.stage == Stage::Offered && self.since.elapsed() < UNDO_TIMEOUT && self.matches(state)
    }

    fn approve(&mut self, request: &Request, reply: &Response) -> Option<Request> {
        let state = reply.snapshot.as_ref()?;
        let row = tuning::plain_row(reply)?;
        if !request.dry_run
            || request.confirmed
            || !self.targets(request)
            || !self.previewing()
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
        // A confirmed write can finish while hidden. Keep its readback
        // context and the original deadline of an existing undo offer.
        if self.level.borrow().as_ref().is_some_and(Level::previewing) {
            self.clear(ui);
        }
    }

    fn offer(&self, ui: &Flyout, undo: Level) {
        // The reverse request now targets the old value. Show changes in
        // forward order using verified values, never the requested draft.
        let kind = &undo.change.kind;
        ui.set_undo_change(LevelChange {
            kind: kind.as_str().into(),
            previous: view::control_label(&undo.before, &undo.change.value).into(),
            next: view::control_label(&undo.before, &undo.before.current).into(),
            ..Default::default()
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
        if let Ok(Action::Set { change }) = serde_json::from_str(&token)
            && let Some(level) = a
                .snapshot
                .borrow()
                .as_ref()
                .and_then(|s| Level::new(s, change))
        {
            a.quick_levels.clear(&ui);
            a.preview_level(level);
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
        if !a
            .snapshot
            .borrow()
            .as_ref()
            .is_some_and(|s| level.can_undo(s))
        {
            ui.set_error(review::STALE.into());
            return;
        }
        level.stage = Stage::UndoPreview;
        level.since = Instant::now();
        a.preview_level(level);
    });
}

impl App {
    fn preview_level(self: &Rc<Self>, level: Level) {
        let mut request = Request::new(Action::Set {
            change: level.change.clone(),
        });
        request.dry_run = true;
        self.quick_levels.level.replace(Some(level));
        // One deadline includes time queued behind a background poll. Reuse
        // the undo timer, which is idle while a new gesture is in flight.
        let weak = Rc::downgrade(self);
        self.quick_levels
            .timer
            .start(TimerMode::SingleShot, PREVIEW_TIMEOUT, move || {
                if let Some(app) = weak.upgrade() {
                    app.expire_level_preview();
                }
            });
        self.send(request);
    }

    pub(super) fn expire_level_preview(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let pending = self
            .quick_levels
            .level
            .borrow()
            .as_ref()
            .is_some_and(|level| match self.flight.get() {
                Flight::Poll => self
                    .queued
                    .borrow()
                    .as_ref()
                    .is_some_and(|r| level.queued_preview(r)),
                Flight::Reading => level.previewing(),
                _ => false,
            });
        if pending && ui.get_activity() == Activity::Preview && !self.writing() {
            // Use the same cancellation and epoch as the header's Cancel
            // button so a late response cannot become an ordinary review.
            self.answer(false);
            ui.set_error(EXPIRED.into());
        }
    }

    pub(super) fn observe_levels(
        &self,
        ui: &Flyout,
        request: &Request,
        reply: &Response,
        transition: Transition,
    ) {
        let sample = matches!(request.action, Action::Status | Action::Probe);
        if sample {
            let draft = ui.get_level_draft();
            if !draft.kind.is_empty()
                && !self
                    .snapshot
                    .borrow()
                    .as_ref()
                    .zip(reply.snapshot.as_ref())
                    .is_some_and(|(old, new)| reply.success && same_draft_target(&draft, old, new))
            {
                ui.set_level_draft(Default::default());
                ui.set_error("level_changed".into());
            }
        }
        let quick = &self.quick_levels;
        let Some(level) = quick.level.take() else {
            return;
        };
        let stable =
            transition == Transition::Stable && reply.success && (!level.previewing() || home(ui));
        if sample {
            // A delayed timer must not let an already expired preview leave the queue.
            if stable
                && reply
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| level.accepts_poll(s))
            {
                quick.level.replace(Some(level));
                return;
            }
            if self
                .queued
                .borrow()
                .as_ref()
                .is_some_and(|r| level.queued_preview(r))
            {
                self.queued.take();
                let why = if !reply.success {
                    reply.message.as_str()
                } else if level.expired() {
                    EXPIRED
                } else {
                    review::STALE
                };
                ui.set_error(why.into());
            }
        } else if stable {
            if level.queued_preview(request) {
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
        self.quick_levels.timer.stop();
        if !reply.snapshot.as_ref().is_some_and(|s| level.fresh(s)) {
            ui.set_error(
                if level.expired() {
                    EXPIRED
                } else {
                    review::STALE
                }
                .into(),
            );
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
        ui.set_activity(Activity::Apply);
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
    fn queued_adjustments_and_undo_keep_their_original_preview_deadline() {
        let (state, change) = panel();
        let mut level = Level::new(&state, change).unwrap();
        for stage in [Stage::Preview, Stage::UndoPreview] {
            level.stage = stage;
            level.since = Instant::now();
            assert!(level.accepts_poll(&state));
            level.since -= PREVIEW_TIMEOUT;
            assert!(!level.accepts_poll(&state));
            assert!(!level.fresh(&state));
        }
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
        assert!(undo.can_undo(&state));
        let offered = undo.since;
        undo.since -= UNDO_TIMEOUT;
        assert!(!undo.can_undo(&state));
        undo.since = offered;
        assert!(undo.approve(&request, &reply).is_none());
        undo.stage = Stage::UndoPreview;
        assert!(!undo.can_undo(&state));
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
