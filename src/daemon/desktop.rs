//! The elevated tray owns its policy clock. Query traffic neither advances it
//! nor postpones it. The same thread handles each confirmed foreground write.
use crate::core::Response;
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

enum Event<T> {
    Call(T),
    Tick,
}

fn answer(reply: oneshot::Sender<Response>, deadline: Instant, call: impl FnOnce() -> Response) {
    // A dropped caller must not leave work queued behind a slow probe.
    if !reply.is_closed() {
        let response = if Instant::now() >= deadline {
            Response::new(9, "Local hardware query timed out")
        } else {
            call()
        };
        let _ = reply.send(response);
    }
}

// Sleep indefinitely while there is no active policy. A continuously busy
// client cannot starve a due tick, and a slow tick never builds up a backlog.
fn schedule<T>(
    calls: Receiver<T>,
    period: Duration,
    now: impl Fn() -> Instant,
    mut handle: impl FnMut(Event<T>) -> bool,
) {
    let mut deadline: Option<Instant> = None;
    loop {
        let event = if let Some(due) = deadline {
            let wait = due.saturating_duration_since(now());
            if wait.is_zero() {
                Event::Tick
            } else {
                match calls.recv_timeout(wait) {
                    Ok(call) => Event::Call(call),
                    Err(RecvTimeoutError::Timeout) => Event::Tick,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        } else if let Ok(call) = calls.recv() {
            Event::Call(call)
        } else {
            break;
        };
        let tick = matches!(event, Event::Tick);
        if !handle(event) {
            deadline = None;
        } else if tick || deadline.is_none() {
            deadline = Some(now() + period);
        }
    }
}

#[cfg(windows)]
pub(crate) use native::desktop_controls;

#[cfg(windows)]
mod native {
    use super::{Duration, Event, Instant, answer, oneshot, schedule};
    use crate::{
        core::{Board, Device, Request, Response},
        daemon::{
            config,
            engine::Engine,
            worker::{StartWindow, Worker},
        },
        hal::win32::{self, graphics::DisplayGuard},
        providers::generic,
    };
    use std::sync::{
        LazyLock,
        mpsc::{self, SyncSender},
    };

    struct Machine {
        device: Device,
        board: Board,
    }

    impl Machine {
        fn authorized(&self) -> bool {
            !crate::ipc::session()
                && win32::graphics::local_console()
                && win32::elevated().unwrap_or(false)
                && generic::matches_laptop(&self.device, &self.board)
        }
    }

    struct Call {
        request: Request,
        machine: Machine,
        tray: bool,
        deadline: Instant,
    }

    type Message = (Call, oneshot::Sender<Response>);

    #[derive(Default)]
    struct Desktop {
        engine: Option<Engine>,
        owner: Option<(Machine, DisplayGuard)>,
        window: StartWindow,
    }

    impl Desktop {
        fn update_owner(&mut self, lease: Option<(Machine, DisplayGuard)>) {
            if self.owner.is_none() && lease.is_none() {
                return;
            }
            let (gpu, charging) = self
                .engine
                .as_ref()
                .map_or((false, false), Engine::desktop_tasks);
            #[cfg(feature = "desktop")]
            if !crate::desktop_policy::DESKTOP.publish(gpu, charging) {
                return;
            }
            if !gpu && !charging {
                self.owner = None;
            } else if lease.is_some() {
                self.owner = lease;
            }
        }

        fn call(&mut self, call: Call) -> Response {
            if !crate::client::laptop::request(&call.request.action) || !call.machine.authorized() {
                return Response::new(4, "Laptop control access denied");
            }
            if let Some(reason) = crate::client::laptop::policy_limit(
                &call.request.action,
                call.request.dry_run,
                call.tray,
            ) {
                return Response::new(3, reason);
            }
            if let Some((machine, _)) = &self.owner
                && (machine.device.vendor != call.machine.device.vendor
                    || machine.device.model != call.machine.device.model
                    || machine.board != call.machine.board)
            {
                return Response::new(6, "Laptop identity changed");
            }
            let Some(_display) = DisplayGuard::acquire() else {
                return Response::new(6, "Another display operation is in progress");
            };
            // A second tray or a CLI must not create its own conflicting
            // policy while a foreground daemon or another tray owns it.
            let lease = if self.owner.is_none() {
                let Some(guard) = DisplayGuard::acquire_policy() else {
                    return Response::new(6, "Another controller owns this channel");
                };
                Some(guard)
            } else {
                None
            };
            if self.engine.is_none() {
                let Ok(worker) = Worker::start(Box::new(generic::Generic::new(true))) else {
                    return Response::new(8, "Could not start local reader");
                };
                self.engine = Some(Engine::desktop_controls(
                    Box::new(worker.with_window(&self.window)),
                    &config::system_path(),
                ));
            }
            if Instant::now() >= call.deadline {
                return Response::new(9, "Local hardware query timed out");
            }
            // Ordinary status reads stay interruptible. A confirmed write
            // owns the entire transaction through readback and publication.
            #[cfg(feature = "desktop")]
            let _activity = if !call.request.dry_run && call.request.action.controls_hardware() {
                let Some(guard) = crate::desktop_policy::DESKTOP.begin() else {
                    return Response::new(6, "Another controller owns this channel");
                };
                Some(guard)
            } else {
                None
            };
            let engine = self.engine.as_mut().unwrap();
            let result = self
                .window
                .run(call.deadline, || engine.handle(call.request));
            self.update_owner(
                lease
                    .filter(|_| call.tray)
                    .map(|guard| (call.machine, guard)),
            );
            result
        }

        fn tick(&mut self) {
            let (Some(engine), Some((machine, _))) = (&mut self.engine, &self.owner) else {
                return;
            };
            // Revalidate on every tick, including after sleep or switching
            // users. A refresh-rate confirmation owns the display until done.
            if machine.authorized()
                && let Some(_display) = DisplayGuard::acquire()
            {
                #[cfg(feature = "desktop")]
                let Some(_activity) = crate::desktop_policy::DESKTOP.begin() else {
                    return;
                };
                engine.tick();
                self.update_owner(None);
            }
        }
    }

    fn start() -> Option<SyncSender<Message>> {
        let (tx, rx) = mpsc::sync_channel::<Message>(1);
        std::thread::Builder::new()
            .name("owls-desktop".into())
            .spawn(move || {
                let mut desktop = Desktop::default();
                schedule(rx, Duration::from_secs(1), Instant::now, |event| {
                    match event {
                        Event::Call((call, reply)) => {
                            answer(reply, call.deadline, || desktop.call(call))
                        }
                        Event::Tick => desktop.tick(),
                    }
                    desktop.owner.is_some()
                });
            })
            .ok()?;
        Some(tx)
    }

    pub(crate) async fn desktop_controls(
        request: Request,
        device: &Device,
        board: &Board,
        tray: bool,
        deadline: Instant,
    ) -> Response {
        static SESSION: LazyLock<Option<SyncSender<Message>>> = LazyLock::new(start);
        if Instant::now() >= deadline {
            return Response::new(9, "Local hardware query timed out");
        }
        let Some(tx) = SESSION.as_ref() else {
            return Response::new(8, "Could not start local reader");
        };
        let (reply, rx) = oneshot::channel();
        let call = Call {
            request,
            machine: Machine {
                device: device.clone(),
                board: board.clone(),
            },
            tray,
            deadline,
        };
        if tx.try_send((call, reply)).is_err() {
            return Response::new(8, "Local reader unavailable");
        }
        match tokio::time::timeout_at(deadline.into(), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Response::new(8, "Local reader stopped"),
            Err(_) => Response::new(9, "Local hardware query timed out"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cancelled_or_expired_calls_never_enter_the_hardware_engine() {
        let (reply, response) = oneshot::channel();
        drop(response);
        answer(
            reply,
            Instant::now() + Duration::from_secs(5),
            || unreachable!(),
        );
        let (reply, response) = oneshot::channel();
        answer(reply, Instant::now(), || unreachable!());
        assert_eq!(response.blocking_recv().unwrap().code, 9);
    }

    #[test]
    fn policy_runs_without_queries_and_stops_when_disarmed() {
        let (tx, rx) = mpsc::channel();
        let (event, done) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            schedule(
                rx,
                Duration::from_millis(10),
                Instant::now,
                |action| match action {
                    Event::Call(enabled) => {
                        event.send(false).unwrap();
                        enabled
                    }
                    Event::Tick => {
                        event.send(true).unwrap();
                        false
                    }
                },
            );
        });
        tx.send(false).unwrap();
        assert!(!done.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(done.recv_timeout(Duration::from_millis(30)).is_err());
        tx.send(true).unwrap();
        assert!(!done.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(done.recv_timeout(Duration::from_secs(2)).unwrap());
        assert!(done.recv_timeout(Duration::from_millis(30)).is_err());
        drop(tx);
        thread.join().unwrap();
    }

    #[test]
    fn queued_queries_do_not_delay_a_due_tick() {
        let (tx, rx) = mpsc::channel();
        for _ in 0..3 {
            tx.send(()).unwrap();
        }
        drop(tx);
        let mut events = Vec::new();
        let now = std::cell::Cell::new(Instant::now());
        schedule(
            rx,
            Duration::from_secs(1),
            || now.get(),
            |action| {
                let tick = matches!(action, Event::Tick);
                events.push(tick);
                if events.len() == 2 {
                    now.set(now.get() + Duration::from_secs(1));
                }
                !tick
            },
        );
        assert_eq!(events, [false, false, true, false]);
    }
}
