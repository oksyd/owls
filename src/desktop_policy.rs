//! Only the process that actually owns a laptop policy can answer whether
//! closing this tray will interrupt it. A failed poll cannot answer that.
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DesktopPolicy {
    pub gpu: bool,
    pub charging: bool,
    pub busy: bool,
}

impl DesktopPolicy {
    pub fn active(self) -> bool {
        self.gpu || self.charging
    }

    fn from_bits(bits: usize) -> Self {
        Self {
            gpu: bits & GPU != 0,
            charging: bits & CHARGING != 0,
            busy: bits & !(GPU | CHARGING) != 0,
        }
    }
}

// Use a single atomic word so an exit approval cannot race a new task or
// the start of a write. Higher bits count work still owned by the drivers.
const GPU: usize = 1;
const CHARGING: usize = 2;
const PAUSED: usize = 4;
#[cfg(any(windows, test))]
const RUNNING: usize = 8;

pub(crate) struct Gate(AtomicUsize);
pub(crate) static DESKTOP: Gate = Gate(AtomicUsize::new(0));

pub(crate) fn desktop_policy() -> DesktopPolicy {
    DESKTOP.policy()
}

impl Gate {
    fn policy(&self) -> DesktopPolicy {
        DesktopPolicy::from_bits(self.0.load(Ordering::Acquire))
    }

    pub(crate) fn pause(
        &'static self,
        approved: DesktopPolicy,
    ) -> Result<DesktopPause, DesktopPolicy> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
                let live = DesktopPolicy::from_bits(bits);
                (!live.busy && (!live.gpu || approved.gpu) && (!live.charging || approved.charging))
                    .then_some(bits | PAUSED)
            })
            .map(|_| DesktopPause(&self.0))
            .map_err(DesktopPolicy::from_bits)
    }

    // A read may discover a journaled charge. Never adopt a new policy while
    // shutting down. After a failed install the next poll can claim it again.
    #[cfg(any(windows, test))]
    pub(crate) fn publish(&self, gpu: bool, charging: bool) -> bool {
        let tasks = (usize::from(gpu) * GPU) | (usize::from(charging) * CHARGING);
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
                (bits & PAUSED == 0).then_some((bits & !(GPU | CHARGING)) | tasks)
            })
            .is_ok()
    }

    #[cfg(any(windows, test))]
    pub(crate) fn begin(&self) -> Option<impl Drop + '_> {
        struct Activity<'a>(&'a AtomicUsize);
        impl Drop for Activity<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(RUNNING, Ordering::Release);
            }
        }
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |bits| {
                (bits & PAUSED == 0).then_some(bits + RUNNING)
            })
            .ok()
            .map(|_| Activity(&self.0))
    }
}

#[must_use = "dropping the pause allows background tasks to resume"]
#[derive(Debug)]
pub(crate) struct DesktopPause(&'static AtomicUsize);

impl DesktopPause {
    /// Call only after deciding to terminate the process. Keep the gate
    /// closed until the OS takes down the desktop worker.
    pub fn commit(self) {
        std::mem::forget(self);
    }
}

impl Drop for DesktopPause {
    fn drop(&mut self) {
        self.0.fetch_and(!PAUSED, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_only_covers_the_tasks_the_user_saw() {
        static GATE: Gate = Gate(AtomicUsize::new(0));
        let idle = GATE.policy();
        assert!(!idle.active() && !idle.busy);
        assert!(GATE.publish(true, false));
        let graphics = GATE.policy();
        assert!(graphics.active() && graphics.gpu && !graphics.charging);
        assert_eq!(GATE.pause(idle).err(), Some(graphics));
        assert!(GATE.publish(false, true));
        let charge = GATE.policy();
        assert!(charge.active() && !charge.gpu && charge.charging);
        assert_eq!(GATE.pause(graphics).err(), Some(charge));
        assert!(GATE.publish(true, true));
        let both = GATE.policy();
        assert_eq!(GATE.pause(charge).err(), Some(both));
        assert!(GATE.publish(false, true));
        GATE.pause(both).unwrap().commit();
        assert!(GATE.begin().is_none());
    }

    #[test]
    fn a_late_driver_holds_off_exit_even_after_the_controller_timed_out() {
        static GATE: Gate = Gate(AtomicUsize::new(0));
        let idle = GATE.policy();
        let tick = GATE.begin().unwrap();
        let driver = GATE.begin().unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let operation = std::thread::spawn(move || {
            let _activity = driver;
            wait.recv().unwrap();
        });
        assert!(GATE.publish(false, false));
        assert!(GATE.pause(idle).unwrap_err().busy);
        drop(tick);
        assert!(GATE.pause(idle).unwrap_err().busy);
        release.send(()).unwrap();
        operation.join().unwrap();
        let pause = GATE.pause(idle).unwrap();
        assert!(GATE.begin().is_none());
        assert!(!GATE.publish(false, true));
        drop(pause);
        assert_eq!(GATE.policy(), idle);
        assert!(GATE.publish(false, true));
        assert!(GATE.begin().is_some());
    }
}
