//! The guard owns both the display change and rollback, including when the
//! client exits. An expired guard can never leave an unguarded client write.
use super::guard::{APPLIED, APPLY, READY};
use super::*;
use crate::hal::win32::{graphics, refresh as gdi};
pub(super) use gdi::Binding;
use std::{
    io::{Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Command, ExitCode, Stdio},
    sync::{OnceLock, mpsc},
    thread,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, WAIT_ABANDONED, WAIT_OBJECT_0},
        System::{Pipes::GetNamedPipeServerProcessId, Threading::*},
        UI::{Input::KeyboardAndMouse::GetActiveWindow, WindowsAndMessaging::*},
    },
    core::{Owned, PCWSTR, PWSTR, w},
};

pub(super) const CONTROLLER: &str = "Windows";
pub(super) const SOURCE: &str = "ChangeDisplaySettingsExW";
pub(super) const CONFIRM: &str =
    "Keep the new mode within 15 seconds or Owls will restore the original refresh rate";
pub(super) const PERSISTENCE: &str = "session";
const GUARD: &str = "--internal-display-guard";
const COUNTDOWN: Duration = Duration::from_secs(15);
const KEEP: u8 = 3;
const CANCEL: u8 = 4;

pub(super) fn eligible() -> bool {
    graphics::local_console()
}

fn screen() -> Option<Panel> {
    let s = gdi::probe()?;
    Some(Panel {
        name: format!("{} {}×{}", s.name, s.binding.width, s.binding.height),
        binding: s.binding,
        current: s.current,
        millihz: s.millihz,
        rates: s.rates,
        writable: true,
    })
}

pub(super) async fn probe() -> Option<Panel> {
    tokio::task::spawn_blocking(screen).await.ok()?
}

pub(super) async fn apply(panel: &Panel, hz: u32, preview: bool) -> Result<Panel, Failure> {
    let panel = panel.clone();
    tokio::task::spawn_blocking(move || {
        let change = Trial {
            binding: panel.binding.clone(),
            from: panel.current,
            to: hz,
        };
        if screen().as_ref() != Some(&panel) || !change.test() {
            return Err(Failure::new(6, CHANGED));
        }
        if preview {
            return Ok(panel);
        }
        change.run()
    })
    .await
    .map_err(|_| Failure::new(12, UNVERIFIED))?
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Trial {
    binding: Binding,
    from: u32,
    to: u32,
}

impl Trial {
    fn test(&self) -> bool {
        gdi::change(&self.binding, self.from, self.from, true)
            && gdi::change(&self.binding, self.from, self.to, true)
    }

    fn active(&self, hz: u32) -> bool {
        gdi::probe().is_some_and(|s| s.binding == self.binding && s.current == hz)
    }

    fn wait_for(&self, hz: u32) -> bool {
        for _ in 0..12 {
            if self.active(hz) {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn restore(&self) -> bool {
        // Refuse to overwrite another user's edit or a reattached device.
        if self.active(self.from) {
            return true;
        }
        self.wait_for(self.to)
            && gdi::change(&self.binding, self.to, self.from, true)
            && gdi::change(&self.binding, self.to, self.from, false)
            && self.wait_for(self.from)
    }

    fn run(&self) -> Result<Panel, Failure> {
        let guard_error = |_| Failure::new(8, "Could not arm automatic display recovery");
        let mut child = Command::new(std::env::current_exe().map_err(guard_error)?)
            .arg(GUARD)
            .env("OWLS_LANG", crate::i18n::text("en", "zh"))
            .creation_flags(CREATE_NO_WINDOW.0 | CREATE_NEW_PROCESS_GROUP.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(guard_error)?;
        let Some(mut input) = child.stdin.take() else {
            return Err(Failure::new(8, UNSUPPORTED));
        };
        let Some(mut output) = child.stdout.take() else {
            return Err(Failure::new(8, UNSUPPORTED));
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut byte = [0];
            while output.read_exact(&mut byte).is_ok() {
                let _ = tx.send(byte[0]);
            }
        });
        let packet = serde_json::to_vec(&(std::process::id(), self))
            .map_err(|_| Failure::new(8, UNSUPPORTED))?;
        if input
            .write_all(&(packet.len() as u32).to_le_bytes())
            .is_err()
            || input.write_all(&packet).is_err()
            || rx.recv_timeout(Duration::from_secs(5)) != Ok(READY)
            || child.try_wait().ok() != Some(None)
            || input.write_all(&[APPLY]).is_err()
        {
            // Never kill the guard. A closed pipe disarms a waiting guard
            // or requests rollback if the command has already arrived.
            drop(input);
            return Err(Failure::new(
                6,
                "Could not verify the display recovery process",
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(21);
        loop {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    if rx.recv_timeout(Duration::from_secs(1)) != Ok(APPLIED) {
                        // No acknowledged write. A third party may have
                        // selected the target, so never restore it here.
                        return Err(if exit.code() == Some(4) {
                            Failure::new(6, CHANGED)
                        } else {
                            Failure::new(12, UNVERIFIED)
                        });
                    }
                    if exit.success() {
                        return screen()
                            .filter(|s| s.binding == self.binding && s.current == self.to)
                            .ok_or_else(|| Failure::new(12, UNVERIFIED));
                    }
                    if exit.code() == Some(6) {
                        return Err(if self.active(self.from) {
                            Failure::new(6, RESTORED)
                        } else {
                            Failure::new(12, UNVERIFIED)
                        });
                    }
                    break;
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(100)),
                _ => {
                    drop(input);
                    // The guard may be inside the driver. It still owns the
                    // operation and will observe EOF before accepting a mode.
                    return Err(Failure::new(12, UNVERIFIED));
                }
            }
        }
        drop(input);
        // Also restore in the original client if the guard unexpectedly exits.
        let _lock = Lock::acquire().ok_or_else(|| Failure::new(12, UNVERIFIED))?;
        if self.restore() {
            Err(Failure::new(6, RESTORED))
        } else {
            Err(Failure::new(12, UNVERIFIED))
        }
    }
}

struct Lock(Owned<HANDLE>);

impl Lock {
    fn acquire() -> Option<Self> {
        // SAFETY: one guard may own this per-session mutex. The same thread
        // keeps it through confirmation and any required restoration.
        let mutex =
            unsafe { Owned::new(CreateMutexW(None, false, w!("Local\\OwlsDisplayGuard")).ok()?) };
        // SAFETY: zero-time wait on our live handle.
        // WAIT_ABANDONED also transfers ownership. No shared data is trusted
        // here, and the display binding is examined again under the lock.
        if matches!(
            unsafe { WaitForSingleObject(*mutex, 0) },
            WAIT_OBJECT_0 | WAIT_ABANDONED
        ) {
            Some(Self(mutex))
        } else {
            None
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: the owning thread releases the mutex before closing it.
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
}

fn image(process: HANDLE) -> Option<Vec<u16>> {
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: len covers exactly the writable wide-character buffer.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    path.truncate(len as usize);
    Some(path)
}

fn parent() -> Option<u32> {
    let mut pid = 0;
    // SAFETY: a borrowed standard handle, an initialized PID output and a
    // limited-query process handle owned only until the image checks finish.
    unsafe {
        GetNamedPipeServerProcessId(HANDLE(std::io::stdin().as_raw_handle()), &mut pid).ok()?;
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let handle = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        (image(*handle)? == image(GetCurrentProcess())?).then_some(pid)
    }
}

static DEADLINE: OnceLock<Instant> = OnceLock::new();

unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let Some(deadline) = DEADLINE.get() else {
        return;
    };
    let seconds = deadline.saturating_duration_since(Instant::now()).as_secs() + 1;
    let title: Vec<_> = format!("Owls · {seconds} s")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: the timer runs in the guard's private dialog thread and the
    // NUL-terminated title remains alive for the duration of the call.
    unsafe {
        let window = GetActiveWindow();
        if !window.is_invalid() {
            let _ = SetWindowTextW(window, PCWSTR(title.as_ptr()));
        }
    }
}

fn confirm() -> bool {
    // SAFETY: this private thread creates no other windows. The modal loop
    // delivers the timer, while a separate thread enforces the actual deadline.
    unsafe {
        let timer = SetTimer(None, 0, 250, Some(tick));
        if timer == 0 {
            return false;
        }
        let answer = MessageBoxW(
            None,
            if crate::i18n::is_zh() {
                w!("是否保留此刷新率？若未确认，Owls 将恢复原来的显示模式。")
            } else {
                w!("Keep this refresh rate? Otherwise Owls will restore the previous mode.")
            },
            w!("Owls · 15 s"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        );
        let _ = KillTimer(None, timer);
        answer == IDYES
    }
}

fn guard() -> Option<u8> {
    let pid = parent()?;
    let mut input = std::io::stdin();
    let mut size = [0; 4];
    input.read_exact(&mut size).ok()?;
    let len = u32::from_le_bytes(size) as usize;
    if !(1..=2048).contains(&len) {
        return None;
    }
    let mut packet = vec![0; len];
    input.read_exact(&mut packet).ok()?;
    let (claimed, trial): (u32, Trial) = serde_json::from_slice(&packet).ok()?;
    if pid != claimed || trial.from == trial.to {
        return None;
    }
    let _lock = Lock::acquire()?;
    if !trial.test() {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let parent_tx = tx.clone();
    thread::spawn(move || {
        let mut flag = [0];
        if input.read_exact(&mut flag).is_ok() && flag[0] == APPLY {
            let _ = parent_tx.send(APPLY);
            let _ = input.read_exact(&mut flag);
        }
        // EOF also covers termination of the parent during the countdown.
        let _ = parent_tx.send(CANCEL);
    });
    Some(guard::protect(
        std::io::stdout(),
        &rx,
        Duration::from_secs(6),
        || gdi::change(&trial.binding, trial.from, trial.to, false),
        || {
            if !trial.wait_for(trial.to) || rx.try_recv().is_ok() {
                return false;
            }
            let deadline = Instant::now() + COUNTDOWN;
            let _ = DEADLINE.set(deadline);
            thread::spawn(move || {
                let _ = tx.send(if confirm() { KEEP } else { CANCEL });
            });
            rx.recv_timeout(COUNTDOWN) == Ok(KEEP)
                && Instant::now() < deadline
                && trial.active(trial.to)
        },
        || trial.restore(),
    ))
}

pub(crate) fn guard_entry() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(GUARD.as_ref()) {
        return None;
    }
    if args.next().is_some() || ipc::session() {
        return Some(ExitCode::from(2));
    }
    Some(ExitCode::from(guard().unwrap_or(4)))
}
