mod config;
#[cfg(any(windows, test))]
mod desktop;
#[cfg(feature = "desktop")]
pub(crate) use crate::desktop_policy::{DesktopPause, DesktopPolicy, desktop_policy};
#[cfg(windows)]
pub(crate) use desktop::desktop_controls;
mod engine;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use engine::Engine;
#[cfg(windows)]
mod windows;
mod worker;

use crate::core::{Action, Provider, Request};
use crate::ipc::{Call, Error};
use std::{path::PathBuf, time::Duration};
use tokio::sync::{mpsc, oneshot};

#[cfg(feature = "desktop")]
pub(crate) fn pause_desktop(approved: DesktopPolicy) -> Result<DesktopPause, DesktopPolicy> {
    crate::desktop_policy::DESKTOP.pause(approved)
}

#[derive(Debug, Default)]
pub(crate) struct Options {
    /// Serve an in-memory simulation on the session bus (OWLS_SESSION=1 for clients)
    pub(crate) mock: Option<String>,
    /// Allow authorized writes to verified hardware controls
    pub(crate) allow_writes: bool,
    /// Service configuration. Mock sessions default to memory only
    pub(crate) config: Option<PathBuf>,
    #[cfg(windows)]
    pub(crate) service: bool,
}

pub(crate) fn start(options: Options) -> Result<(), Error> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .init();
    #[cfg(windows)]
    if options.service {
        return windows::dispatch();
    }
    let (_stop, rx) = oneshot::channel();
    run(options, rx)
}

fn run(options: Options, stop: oneshot::Receiver<()>) -> Result<(), Error> {
    #[cfg(windows)]
    let console_signals = !options.service;
    #[cfg(not(windows))]
    let console_signals = true;
    let session = options.mock.is_some();
    // The foreground daemon can also own automatic controls. Never run
    // its writable policy loop alongside a tray policy in the same session.
    #[cfg(windows)]
    let _policy = if options.allow_writes && !session {
        Some(
            crate::hal::win32::graphics::DisplayGuard::acquire_policy()
                .ok_or("Another controller owns this channel")?,
        )
    } else {
        None
    };
    let path = options
        .config
        .or_else(|| (!session).then(config::system_path));
    let provider: Box<dyn Provider> = match options.mock {
        Some(name) => Box::new(crate::providers::mock::Mock::new(&name)?),
        None => Box::new(crate::providers::generic::Generic::new(
            options.allow_writes,
        )),
    };
    let provider = worker::Worker::start(provider)?;
    let engine = engine::Engine::from_file(Box::new(provider), path);
    let (tx, rx) = mpsc::channel::<Call>(32);
    let (ended, mut worker) = oneshot::channel();
    let (ready, started) = oneshot::channel();
    let (halt, terminate) = oneshot::channel();
    std::thread::Builder::new()
        .name("owls-engine".into())
        .spawn(move || {
            let result = run_engine(engine, rx, started, terminate);
            let _ = ended.send(result);
        })?;

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tracing::info!(session, "Starting local IPC");
            let result = tokio::select! {
                result = crate::ipc::serve(tx, session, ready) => result,
                _ = &mut worker => return Err("Hardware worker stopped".into()),
                _ = stop => Ok(()),
                result = signal(), if console_signals => result,
            };
            // Finish the in-flight operation, but do not start queued requests.
            let _ = halt.send(());
            if tokio::time::timeout(Duration::from_secs(7), worker)
                .await
                .is_err()
            {
                return Err("Timed out stopping hardware worker".into());
            }
            result
        })
}

fn run_engine(
    mut engine: engine::Engine,
    mut queue: mpsc::Receiver<Call>,
    ready: oneshot::Receiver<()>,
    mut stop: oneshot::Receiver<()>,
) -> std::io::Result<()> {
    if ready.blocking_recv().is_err() {
        return Ok(());
    }
    let initial = engine.handle(Request::new(Action::Probe));
    tracing::info!(
        ready = initial.success,
        "Initial read-only detection complete"
    );
    drop(initial);
    #[cfg(windows)]
    windows::report_running()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    rt.block_on(async {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.reset();
        loop {
            tokio::select! {
                biased;
                _ = &mut stop => break,
                _ = interval.tick() => engine.tick(),
                call = queue.recv() => {
                    let Some(Call { request, reply }) = call else { break };
                    if !reply.is_closed() {
                        let _ = reply.send(engine.handle(request));
                    }
                }
            }
        }
    });
    Ok(())
}

async fn signal() -> Result<(), Error> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! { r=tokio::signal::ctrl_c()=>r?,_=terminate.recv()=>() }
    }
    #[cfg(windows)]
    tokio::signal::ctrl_c().await?;
    tracing::info!("Stopping Owls service");
    Ok(())
}

/// Retain CPU counters and rolling statistics between polls in this process.
/// The embedded reader has no policy loop, config file or write entry point.
pub(crate) fn local_status(probe: bool) -> crate::core::Response {
    use crate::core::{Response, policy::Config};
    use std::sync::Mutex;

    static READER: Mutex<Option<engine::Engine>> = Mutex::new(None);
    let Ok(mut reader) = READER.lock() else {
        return Response::new(8, "Local reader unavailable");
    };
    let engine = match reader.as_mut() {
        Some(engine) => engine,
        None => {
            let provider = crate::providers::generic::Generic::new(false);
            let Ok(worker) = worker::Worker::start(Box::new(provider)) else {
                return Response::new(8, "Could not start local reader");
            };
            reader.insert(engine::Engine::new(
                Box::new(worker),
                None,
                Ok(Config::default()),
            ))
        }
    };
    let mut result = engine.handle(Request::new(if probe {
        Action::Probe
    } else {
        Action::Status
    }));
    if let Some(snapshot) = &mut result.snapshot {
        snapshot.service = "local".into();
    }
    result
}
