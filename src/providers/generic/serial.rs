//! One owner per hardware interface. The running operation holds the busy
//! token until it returns, even when the caller drops its result receiver.
use crate::core::Failure;
use std::{
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::Duration,
};

type Operation<T> = Box<dyn FnOnce(&mut T) + Send>;

pub(crate) struct Serial<T> {
    queue: SyncSender<Operation<T>>,
    busy: Weak<()>,
}

pub(super) struct Pending<R>(Receiver<R>);

impl<R> Pending<R> {
    pub(super) fn wait(self, timeout: Duration) -> Result<R, Failure> {
        self.0.recv_timeout(timeout).map_err(|error| match error {
            RecvTimeoutError::Disconnected => Failure::new(8, "Provider stopped unexpectedly"),
            RecvTimeoutError::Timeout => {
                Failure::new(9, "Hardware timeout. Check actual state before retrying.")
            }
        })
    }
}

impl<T: Send + 'static> Serial<T> {
    pub(crate) fn start(mut state: T) -> std::io::Result<Self> {
        let (queue, rx) = mpsc::sync_channel::<Operation<T>>(1);
        std::thread::Builder::new()
            .name("owls-provider".into())
            .spawn(move || {
                while let Ok(operation) = rx.recv() {
                    operation(&mut state);
                }
            })?;
        Ok(Self {
            queue,
            busy: Weak::new(),
        })
    }

    pub(crate) fn idle(&self) -> Result<(), Failure> {
        if self.busy.strong_count() > 0 {
            return Err(Failure::new(
                9,
                "Hardware timeout. Check actual state before retrying.",
            ));
        }
        Ok(())
    }

    pub(super) fn submit<R: Send + 'static>(
        &mut self,
        operation: impl FnOnce(&mut T) -> R + Send + 'static,
    ) -> Result<Pending<R>, Failure> {
        self.idle()?;
        let active = Arc::new(());
        self.busy = Arc::downgrade(&active);
        let (tx, rx) = mpsc::sync_channel(1);
        self.queue
            .try_send(Box::new(move |state| {
                let result = operation(state);
                drop(active);
                let _ = tx.send(result);
            }))
            .map_err(|_| Failure::new(8, "Provider unavailable"))?;
        Ok(Pending(rx))
    }

    pub(crate) fn run<R: Send + 'static>(
        &mut self,
        timeout: Duration,
        operation: impl FnOnce(&mut T) -> R + Send + 'static,
    ) -> Result<R, Failure> {
        self.submit(operation)?.wait(timeout)
    }
}
