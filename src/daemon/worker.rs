//! Keep one bounded I/O thread per provider. A timed-out driver may still be
//! completing a write, so never retry it or start a competing thread.
use crate::core::{Capability, Failure, Provider, Snapshot};
use serde_json::Value;
use std::{
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

enum Job {
    Read(SyncSender<Result<Snapshot, Failure>>),
    BatteryIdentity(Box<Capability>, SyncSender<Result<String, Failure>>),
    BeginFull(Box<Capability>, Value, SyncSender<Result<(), Failure>>),
    GpuProcesses(SyncSender<Result<Value, Failure>>),
    VerifyRoute(Box<Capability>, SyncSender<Result<(), Failure>>),
    CheckGpu(Box<Capability>, Value, SyncSender<Result<(), Failure>>),
    Write(Box<Capability>, Value, SyncSender<Result<(), Failure>>),
}

pub struct Worker {
    queue: SyncSender<Job>,
    timeout: Duration,
    fault: Option<Failure>,
}

impl Worker {
    pub fn start(mut provider: Box<dyn Provider>) -> std::io::Result<Self> {
        let (queue, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("owls-provider".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        Job::Read(reply) => {
                            let _ = reply.send(provider.probe());
                        }
                        Job::BatteryIdentity(cap, reply) => {
                            let _ = reply.send(provider.battery_identity(&cap));
                        }
                        Job::BeginFull(cap, value, reply) => {
                            let _ = reply.send(provider.begin_full(&cap, &value));
                        }
                        Job::GpuProcesses(reply) => {
                            let _ = reply.send(provider.gpu_processes());
                        }
                        Job::VerifyRoute(cap, reply) => {
                            let _ = reply.send(provider.verify_gpu_route(&cap));
                        }
                        Job::CheckGpu(cap, value, reply) => {
                            let _ = reply.send(provider.check_gpu(&cap, &value));
                        }
                        Job::Write(cap, value, reply) => {
                            let _ = reply.send(provider.write(&cap, &value));
                        }
                    }
                }
            })?;
        Ok(Self {
            queue,
            timeout: Duration::from_secs(2),
            fault: None,
        })
    }
    fn perform<T>(
        &mut self,
        job: impl FnOnce(SyncSender<Result<T, Failure>>) -> Job,
    ) -> Result<T, Failure> {
        if let Some(e) = &self.fault {
            return Err(e.clone());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let job = job(tx);
        // Smart Fan IV needs two 1.65s cache-expiry windows. All other
        // driver operations keep the short timeout.
        let timeout = if matches!(&job,Job::Write(cap,_,_) if crate::core::safety::strix_header(cap))
        {
            Duration::from_secs(5)
        } else {
            self.timeout
        };
        self.queue
            .try_send(job)
            .map_err(|_| Failure::new(8, "Provider unavailable"))?;
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(e) => {
                let error = match e {
                    mpsc::RecvTimeoutError::Timeout => {
                        Failure::new(9, "Provider timed out. Restart the service to probe again.")
                    }
                    mpsc::RecvTimeoutError::Disconnected => {
                        Failure::new(8, "Provider stopped unexpectedly")
                    }
                };
                tracing::error!("{}", error);
                self.fault = Some(error.clone());
                Err(error)
            }
        }
    }
}

impl Provider for Worker {
    fn probe(&mut self) -> Result<Snapshot, Failure> {
        self.perform(Job::Read)
    }
    fn battery_identity(&mut self, c: &Capability) -> Result<String, Failure> {
        self.perform(|tx| Job::BatteryIdentity(Box::new(c.clone()), tx))
    }
    fn begin_full(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        self.perform(|tx| Job::BeginFull(Box::new(c.clone()), v.clone(), tx))
    }
    fn check_gpu(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        self.perform(|tx| Job::CheckGpu(Box::new(c.clone()), v.clone(), tx))
    }
    fn gpu_processes(&mut self) -> Result<Value, Failure> {
        self.perform(Job::GpuProcesses)
    }
    fn verify_gpu_route(&mut self, c: &Capability) -> Result<(), Failure> {
        self.perform(|tx| Job::VerifyRoute(Box::new(c.clone()), tx))
    }
    fn write(&mut self, c: &Capability, v: &Value) -> Result<(), Failure> {
        self.perform(|tx| Job::Write(Box::new(c.clone()), v.clone(), tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Stuck(Arc<AtomicUsize>, mpsc::Receiver<()>);
    impl Provider for Stuck {
        fn probe(&mut self) -> Result<Snapshot, Failure> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let _ = self.1.recv();
            Ok(Snapshot::default())
        }
        fn write(&mut self, _: &Capability, _: &Value) -> Result<(), Failure> {
            panic!("unexpected write")
        }
    }
    #[test]
    fn timeout_does_not_accumulate_threads_or_queue_more_work() {
        let (release, rx) = mpsc::channel();
        let count = Arc::new(AtomicUsize::new(0));
        let mut worker = Worker::start(Box::new(Stuck(count.clone(), rx))).unwrap();
        worker.timeout = Duration::from_millis(20);
        assert_eq!(worker.probe().unwrap_err().code, 9);
        release.send(()).unwrap();
        assert_eq!(worker.probe().unwrap_err().code, 9);
        assert!(count.load(Ordering::Relaxed) <= 1);
    }
}
