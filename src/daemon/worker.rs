//! Serialize driver access. A late read may be discarded, but a timed-out
//! write must not be replayed or treated as a successful readback.
use crate::{
    core::{Capability, Failure, Provider, Snapshot, Status},
    providers::generic::serial::Serial,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

const UNCERTAIN: &str = "Hardware timeout. Check actual state before retrying.";

/// The desktop and its worker share a deadline for starting a transaction.
/// The first write consumes it. A timeout must never interrupt rollback.
#[cfg(any(windows, test))]
#[derive(Clone, Default)]
pub(super) struct StartWindow(Arc<std::sync::Mutex<Option<std::time::Instant>>>);

#[cfg(any(windows, test))]
impl StartWindow {
    pub(super) fn run<R>(&self, deadline: std::time::Instant, call: impl FnOnce() -> R) -> R {
        *self.0.lock().unwrap() = Some(deadline);
        let result = call();
        *self.0.lock().unwrap() = None;
        result
    }
}

struct UncertainWrite {
    channel: Capability,
    target: Value,
}

impl UncertainWrite {
    // One controller can expose several settings and even several transports
    // for the same device (e.g. ATKACPI and WMI on ROG).
    fn owns(&self, cap: &Capability) -> bool {
        self.channel.controller == cap.controller
    }

    fn verified(&self, state: &Snapshot) -> bool {
        state.capabilities.iter().any(|cap| {
            self.owns(cap)
                && cap.id == self.channel.id
                && cap.kind == self.channel.kind
                && cap.device == self.channel.device
                && cap.source == self.channel.source
                && cap.updated_at > self.channel.updated_at
                && cap.readable
                && cap.writable
                && cap.verified
                && cap.status == Status::Available
                && !cap.reboot
                && !self.channel.reboot
                && cap.current == self.target
        })
    }
}

pub struct Worker {
    driver: Serial<Box<dyn Provider>>,
    timeout: Duration,
    uncertain: Vec<UncertainWrite>,
    cooling: Option<Arc<crate::core::policy::Cooling>>,
    #[cfg(any(windows, test))]
    window: Option<StartWindow>,
}

impl Worker {
    pub fn start(provider: Box<dyn Provider>) -> std::io::Result<Self> {
        Ok(Self {
            driver: Serial::start(provider)?,
            timeout: Duration::from_secs(2),
            uncertain: Vec::new(),
            cooling: None,
            #[cfg(any(windows, test))]
            window: None,
        })
    }

    #[cfg(any(windows, test))]
    pub(super) fn with_window(mut self, window: &StartWindow) -> Self {
        self.window = Some(window.clone());
        self
    }

    fn change(&mut self, cap: &Capability, value: &Value, temporary: bool) -> Result<(), Failure> {
        self.driver.idle()?;
        if self.uncertain.iter().any(|write| write.owns(cap)) {
            return Err(Failure::new(12, UNCERTAIN));
        }
        // Smart Fan IV needs two 1.65s cache-expiry windows.
        let timeout = if crate::core::safety::strix_header(cap) {
            Duration::from_secs(5)
        } else {
            self.timeout
        };
        let channel = cap.clone();
        let target = value.clone();
        #[cfg(any(windows, test))]
        let deadline = self
            .window
            .as_ref()
            .and_then(|window| window.0.lock().unwrap().take());
        let result = self
            .driver
            .run(timeout, move |provider| {
                #[cfg(any(windows, test))]
                if deadline.is_some_and(|until| std::time::Instant::now() >= until) {
                    return Err(Failure::new(
                        6,
                        "Request timed out. Check status before retrying.",
                    ));
                }
                if temporary {
                    provider.begin_full(&channel, &target)
                } else {
                    provider.write(&channel, &target)
                }
            })
            .flatten();
        if result.as_ref().is_err_and(|err| err.code == 9) {
            self.uncertain.push(UncertainWrite {
                channel: cap.clone(),
                target: value.clone(),
            });
        }
        result
    }
}

impl Provider for Worker {
    fn set_cooling(&mut self, settings: Arc<crate::core::policy::Cooling>) {
        self.cooling = Some(settings);
    }

    fn probe(&mut self) -> Result<Snapshot, Failure> {
        // Deliver settings and the first probe using them together. Retain
        // the replacement if the driver is still busy or misses its deadline.
        let cooling = self.cooling.clone();
        let mut state = self.driver.run(self.timeout, move |provider| {
            if let Some(settings) = cooling {
                provider.set_cooling(settings);
            }
            provider.probe()
        })??;
        self.cooling = None;
        self.uncertain.retain(|write| !write.verified(&state));
        for cap in &mut state.capabilities {
            if cap.writable && self.uncertain.iter().any(|write| write.owns(cap)) {
                cap.writable = false;
                cap.restorable = false;
                cap.status = Status::Blocked;
                cap.condition = UNCERTAIN.into();
            }
        }
        Ok(state)
    }
    fn battery_identity(&mut self, c: &Capability) -> Result<String, Failure> {
        let cap = c.clone();
        self.driver
            .run(self.timeout, move |p| p.battery_identity(&cap))?
    }
    fn begin_full(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        self.change(c, v, true)
    }
    fn check_gpu(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        let (cap, value) = (c.clone(), v.clone());
        self.driver
            .run(self.timeout, move |p| p.check_gpu(&cap, &value))?
    }
    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        self.driver.run(self.timeout, |p| p.gpu_processes())?
    }
    fn verify_gpu_route(&mut self, c: &Capability) -> Result<(), Failure> {
        let cap = c.clone();
        self.driver
            .run(self.timeout, move |p| p.verify_gpu_route(&cap))?
    }
    fn write(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        self.change(c, v, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Instant,
    };

    struct Delayed {
        calls: Arc<AtomicUsize>,
        release: mpsc::Receiver<()>,
        slow_read: bool,
        state: Snapshot,
    }

    impl Provider for Delayed {
        fn probe(&mut self) -> Result<Snapshot, Failure> {
            if self.slow_read {
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.release.recv().unwrap();
                self.slow_read = false;
                return Ok(Snapshot::default());
            }
            Ok(self.state.clone())
        }
        fn write(&mut self, cap: &Capability, value: &Value) -> Result<(), Failure> {
            if cap.controller == "firmware" {
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.release.recv().unwrap();
            }
            let actual = self
                .state
                .capabilities
                .iter_mut()
                .find(|c| c.id == cap.id)
                .unwrap();
            actual.current = value.clone();
            actual.updated_at += 1;
            Ok(())
        }
    }

    fn delayed(slow_read: bool, readable: bool) -> (Worker, mpsc::Sender<()>, Arc<AtomicUsize>) {
        let (release, rx) = mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let channels = [("a", "firmware"), ("b", "firmware"), ("c", "panel")];
        let provider = Delayed {
            calls: calls.clone(),
            release: rx,
            slow_read,
            state: Snapshot {
                capabilities: channels
                    .into_iter()
                    .map(|(id, controller)| Capability {
                        id: id.into(),
                        controller: controller.into(),
                        current: json!(0),
                        writable: true,
                        verified: true,
                        readable,
                        status: Status::Available,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        };
        let mut worker = Worker::start(Box::new(provider)).unwrap();
        worker.timeout = Duration::from_millis(40);
        (worker, release, calls)
    }

    fn fresh(worker: &mut Worker) -> Snapshot {
        let until = Instant::now() + Duration::from_secs(2);
        while worker.driver.idle().is_err() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        worker.probe().unwrap()
    }

    #[test]
    fn expired_discovery_cannot_start_a_write_or_quarantine_the_device() {
        let (worker, _, _) = delayed(false, true);
        let window = StartWindow::default();
        let mut worker = worker.with_window(&window);
        window.run(Instant::now(), || {
            let cap = &worker.probe().unwrap().capabilities[2];
            assert_eq!(worker.write(cap, &json!(1)).unwrap_err().code, 6);
        });
        let cap = &worker.probe().unwrap().capabilities[2];
        assert!(cap.writable);
        assert_eq!(cap.current, 0);
        window.run(Instant::now() + Duration::from_secs(2), || {
            worker.write(cap, &json!(1)).unwrap();
            assert!(window.0.lock().unwrap().is_none());
            worker.write(cap, &json!(0)).unwrap();
        });
    }

    #[test]
    fn slow_probe_recovers_without_queuing_or_using_late_state() {
        let (mut worker, release, calls) = delayed(true, true);
        assert_eq!(worker.probe().unwrap_err().code, 9);
        assert_eq!(worker.probe().unwrap_err().code, 9);
        release.send(()).unwrap();
        assert_eq!(fresh(&mut worker).capabilities.len(), 3);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn cached_readback_or_another_device_cannot_clear_uncertainty() {
        let (mut worker, _, _) = delayed(false, true);
        let mut state = worker.probe().unwrap();
        let pending = UncertainWrite {
            channel: state.capabilities[0].clone(),
            target: json!(1),
        };
        state.capabilities[0].current = json!(1);
        assert!(!pending.verified(&state));
        state.capabilities[0].updated_at += 1;
        state.capabilities[0].device = "replacement".into();
        assert!(!pending.verified(&state));
        state.capabilities[0].device.clear();
        assert!(pending.verified(&state));
    }

    #[test]
    fn late_write_requires_a_new_readback_and_never_replays() {
        for readable in [false, true] {
            let (mut worker, release, calls) = delayed(false, readable);
            let caps = worker.probe().unwrap().capabilities;
            assert_eq!(worker.write(&caps[0], &json!(1)).unwrap_err().code, 9);
            assert_eq!(worker.write(&caps[0], &json!(1)).unwrap_err().code, 9);
            release.send(()).unwrap();
            let state = fresh(&mut worker);
            assert_eq!(state.capabilities[0].writable, readable);
            assert_eq!(state.capabilities[1].writable, readable);
            if !readable {
                assert_eq!(worker.write(&caps[1], &json!(2)).unwrap_err().code, 12);
            }
            assert!(state.capabilities[2].writable);
            worker.write(&caps[2], &json!(1)).unwrap();
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }
    }
}
