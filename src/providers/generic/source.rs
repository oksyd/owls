//! Controls sharing a physical interface share one worker. A slow
//! controller keeps its place in the panel but supplies no stale values.
use super::serial::{Pending, Serial};
use crate::core::{Board, Capability, Failure, Snapshot};
#[cfg(windows)]
use crate::hal::win32::graphics::{DisplayGuard, Driver};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Source<T> {
    #[cfg(windows)]
    interface: Option<Driver>,
    driver: Option<Serial<T>>,
    topology: Option<(String, String, Board, Vec<Capability>)>,
    ready: bool,
}

#[cfg(windows)]
fn acquire(interface: Option<Driver>) -> Result<Option<DisplayGuard>, Failure> {
    interface
        .map(|driver| {
            DisplayGuard::driver(driver)
                .ok_or_else(|| Failure::new(6, "Another controller owns this channel"))
        })
        .transpose()
}

impl<T: Default + Send + 'static> Source<T> {
    #[cfg(windows)]
    pub(super) fn guarded(interface: Driver) -> Self {
        Self {
            interface: Some(interface),
            ..Self::default()
        }
    }

    /// Only the device identity, power state and necessary driver rows
    /// enter a hardware scan. Unrelated inventory and policy stay with the owner.
    pub(super) fn begin(
        &mut self,
        mut sample: Snapshot,
        read: impl FnOnce(&mut T, &mut Snapshot) + Send + 'static,
    ) -> Scan<'_, T> {
        self.ready = false;
        if self.driver.is_none() {
            self.driver = Serial::start(T::default()).ok();
        }
        #[cfg(windows)]
        let interface = self.interface;
        let pending = self
            .driver
            .as_mut()
            .ok_or_else(|| Failure::new(8, "Could not start local reader"))
            .and_then(|driver| {
                driver.submit(move |controls| {
                    #[cfg(windows)]
                    let _guard = acquire(interface)?;
                    let inputs = sample.capabilities.len();
                    let packs = sample.batteries.len();
                    read(controls, &mut sample);
                    sample.capabilities.drain(..inputs);
                    sample.batteries.drain(..packs);
                    Ok(sample)
                })
            });
        Scan {
            source: self,
            pending,
        }
    }

    #[cfg(test)]
    fn publish(
        &mut self,
        state: &mut Snapshot,
        read: impl FnOnce(&mut T, &mut Snapshot) + Send + 'static,
    ) {
        self.sample(state, Duration::from_millis(650), read);
    }

    #[cfg(test)]
    pub(super) fn sample(
        &mut self,
        state: &mut Snapshot,
        timeout: Duration,
        read: impl FnOnce(&mut T, &mut Snapshot) + Send + 'static,
    ) {
        self.begin(context(state), read)
            .finish(state, Instant::now() + timeout);
    }

    pub(super) fn control<R: Send + 'static>(
        &mut self,
        cap: &Capability,
        call: impl FnOnce(&mut T, &Capability) -> Result<R, Failure> + Send + 'static,
    ) -> Result<R, Failure> {
        let driver = self
            .driver
            .as_mut()
            .ok_or_else(|| Failure::new(3, "No verified native control for this device"))?;
        driver.idle()?;
        if !self.ready {
            return Err(Failure::new(
                6,
                "Settings changed after preview. Review the current values.",
            ));
        }
        // Leave time to return the result before the outer provider deadline.
        let budget = if crate::core::safety::strix_header(cap) {
            4750
        } else {
            1750
        };
        let cap = cap.clone();
        #[cfg(windows)]
        let interface = self.interface;
        match driver.run(Duration::from_millis(budget), move |controls| {
            #[cfg(windows)]
            let _guard = acquire(interface)?;
            call(controls, &cap)
        }) {
            Ok(result) => result,
            Err(error) => {
                self.ready = false;
                Err(error)
            }
        }
    }
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(650)
}

pub(super) fn context(state: &Snapshot) -> Snapshot {
    Snapshot {
        device: state.device.clone(),
        motherboard: state.motherboard.clone(),
        timestamp: state.timestamp,
        ac_connected: state.ac_connected,
        ..Default::default()
    }
}

pub(super) struct Scan<'a, T> {
    source: &'a mut Source<T>,
    pending: Result<Pending<Result<Snapshot, Failure>>, Failure>,
}

impl<T> Scan<'_, T> {
    /// Collect all independently started scans against one deadline. A ready
    /// result is still available with a zero remaining wait.
    pub(super) fn finish(self, state: &mut Snapshot, deadline: Instant) {
        let source = self.source;
        let result = self
            .pending
            .and_then(|pending| pending.wait(deadline.saturating_duration_since(Instant::now())))
            .flatten();
        match result {
            Ok(sample) => {
                source.ready = true;
                let rows = sample
                    .capabilities
                    .iter()
                    .filter(|cap| !cap.id.starts_with("monitor."))
                    .map(|cap| cap.unavailable("Local hardware query timed out"))
                    .collect();
                source.topology = Some((
                    sample.device.vendor,
                    sample.device.model,
                    sample.motherboard,
                    rows,
                ));
                state.capabilities.extend(sample.capabilities);
                state.controllers.extend(sample.controllers);
                state.sensors.extend(sample.sensors);
                state.batteries.extend(sample.batteries);
                state.alerts.extend(sample.alerts);
                state.cpu.temperature_celsius = sample
                    .cpu
                    .temperature_celsius
                    .or(state.cpu.temperature_celsius);
                state.cpu.power_watts = sample.cpu.power_watts.or(state.cpu.power_watts);
                state.ac_connected = state.ac_connected.or(sample.ac_connected);
            }
            Err(error) => {
                if let Some((vendor, model, board, rows)) = &source.topology
                    && *vendor == state.device.vendor
                    && *model == state.device.model
                    && *board == state.motherboard
                {
                    // A previously known channel timed out on the same machine.
                    // The policy may wait for it, never use its cached value.
                    if error.code == 9 {
                        if rows.iter().any(|cap| cap.kind == "gpu_switch") {
                            state.deferred.push("gpu_switch");
                        }
                        state.capabilities.extend_from_slice(rows);
                    } else {
                        state
                            .capabilities
                            .extend(rows.iter().map(|cap| cap.unavailable(&error.message)));
                    }
                }
                state.alerts.push(error.message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Status;
    use serde_json::json;
    use std::{sync::mpsc, time::Instant};

    fn sample(value: &mut u32, state: &mut Snapshot) {
        state.capabilities.push(Capability {
            kind: "keyboard_backlight".into(),
            status: Status::Available,
            readable: true,
            verified: true,
            writable: true,
            current: json!(*value),
            choices: vec!["1".into()],
            ..Default::default()
        });
    }

    #[test]
    fn independent_scans_run_together_and_merge_only_their_own_rows_in_order() {
        let mut state = Snapshot {
            timestamp: 12,
            ac_connected: Some(true),
            history: vec!["service".into()],
            capabilities: vec![Capability {
                kind: "system_driver".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        state.device.model = "laptop".into();
        let mut first = Source::<()>::default();
        let mut second = Source::<()>::default();
        let (signal, ready) = mpsc::channel();
        let a = first.begin(context(&state), move |_, partial| {
            // Finishing this read depends on the second source having started.
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(partial.device.model, "laptop");
            assert_eq!(partial.timestamp, 12);
            assert_eq!(partial.ac_connected, Some(true));
            assert!(partial.capabilities.is_empty() && partial.history.is_empty());
            partial.cpu.temperature_celsius = Some(42.);
            partial.capabilities.push(Capability {
                kind: "firmware".into(),
                ..Default::default()
            });
        });
        let mut input = context(&state);
        input.capabilities.push(state.capabilities[0].clone());
        let b = second.begin(input, move |_, partial| {
            assert_eq!(partial.capabilities[0].kind, "system_driver");
            partial.capabilities.push(Capability {
                kind: "keyboard_backlight".into(),
                ..Default::default()
            });
            signal.send(()).unwrap();
        });
        let until = Instant::now() + Duration::from_secs(3);
        a.finish(&mut state, until);
        b.finish(&mut state, until);
        let rows: Vec<_> = state
            .capabilities
            .iter()
            .map(|cap| cap.kind.as_str())
            .collect();
        assert_eq!(rows, ["system_driver", "firmware", "keyboard_backlight"]);
        assert_eq!(state.cpu.temperature_celsius, Some(42.));
        assert_eq!(state.history, ["service"]);
    }

    #[test]
    fn only_an_observed_gpu_timeout_defers_policy() {
        let mut gpu = Source::<()>::default();
        let mut prior = Snapshot::default();
        gpu.publish(&mut prior, |_, state| {
            state.capabilities.push(Capability {
                kind: "gpu_switch".into(),
                ..Default::default()
            });
        });
        let (release, wait) = mpsc::channel();
        let mut state = Snapshot::default();
        gpu.sample(&mut state, Duration::from_millis(10), move |_, _| {
            wait.recv().unwrap();
        });
        assert_eq!(state.deferred, ["gpu_switch"]);
        let mut changed = Snapshot::default();
        changed.motherboard.bios = "new".into();
        gpu.publish(&mut changed, |_, _| unreachable!());
        assert!(changed.deferred.is_empty());
        release.send(()).unwrap();
    }

    #[test]
    fn stalled_source_cannot_block_other_controls_or_reuse_stale_grants() {
        let (release, rx) = mpsc::channel();
        let mut slow = Source::default();
        let mut fast = Source::default();
        slow.publish(&mut Snapshot::default(), sample);
        let mut state = Snapshot::default();
        slow.sample(
            &mut state,
            Duration::from_millis(10),
            move |value, state| {
                rx.recv().unwrap();
                *value = 1;
                sample(value, state);
            },
        );
        fast.publish(&mut state, sample);
        let [blocked, ready] = &state.capabilities[..] else {
            panic!()
        };
        assert_eq!(blocked.status, Status::Unavailable);
        assert!(!blocked.writable && !blocked.readable && !blocked.verified);
        assert!(blocked.current.is_null() && blocked.choices.is_empty());
        assert_eq!(slow.control(blocked, |_, _| Ok(())).unwrap_err().code, 9);
        fast.control(ready, |value, _| {
            *value += 1;
            Ok(())
        })
        .unwrap();
        let mut changed = Snapshot::default();
        changed.device.model = "Different laptop".into();
        slow.publish(&mut changed, sample);
        assert!(changed.capabilities.is_empty());
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while slow.driver.as_mut().unwrap().idle().is_err() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(slow.control(blocked, |_, _| Ok(())).unwrap_err().code, 6);
        let mut next = Snapshot::default();
        slow.publish(&mut next, sample);
        assert_eq!(next.capabilities[0].current, 1);
        assert!(next.capabilities[0].writable);
    }
}
