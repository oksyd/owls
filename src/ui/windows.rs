pub(crate) fn graphical_session() -> bool {
    use windows::Win32::{
        Foundation::HANDLE,
        System::StationsAndDesktops::{
            GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
        },
        UI::WindowsAndMessaging::WSF_VISIBLE,
    };
    // SAFETY: the process owns this station. UOI_FLAGS fills exactly one USEROBJECTFLAGS.
    unsafe {
        let Ok(station) = GetProcessWindowStation() else {
            return false;
        };
        let mut flags = USEROBJECTFLAGS::default();
        GetUserObjectInformationW(
            HANDLE(station.0),
            UOI_FLAGS,
            Some((&raw mut flags).cast()),
            size_of::<USEROBJECTFLAGS>() as u32,
            None,
        )
        .is_ok()
            && flags.dwFlags & WSF_VISIBLE as u32 != 0
    }
}

impl super::App {
    pub(super) fn elevate(self: &std::rc::Rc<Self>, panel: &super::Flyout) {
        if self.dialog() || panel.get_busy() || !panel.get_can_elevate_controls() {
            return;
        }
        if panel.get_unsaved_proxy() {
            self.visit("updates".into(), super::Target::default());
            panel.set_error("proxy_first".into());
            return;
        }
        if panel.get_exporting() || self.updater.replacing.get() {
            return;
        }
        let previous = self.flight.replace(super::Flight::Authorizing);
        let result = relaunch_for_controls(true);
        self.flight.set(previous);
        match result {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(_) => panel.set_error("Owls could not reopen as administrator".into()),
        }
    }
}

pub(super) fn local_desktop() -> bool {
    !crate::ipc::session() && graphical_session() && crate::hal::win32::graphics::local_console()
}

/// Relaunch only the tray. No pending hardware change crosses the UAC prompt.
pub(super) fn relaunch_for_controls(force_show: bool) -> std::io::Result<()> {
    use crate::hal::win32;
    use windows::{
        Win32::{
            System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            UI::{
                Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::{HSTRING, PCWSTR, w},
    };

    if !local_desktop() || win32::elevated()? {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let exe = std::env::current_exe()?;
    let path = HSTRING::from(exe.as_path());
    let directory = HSTRING::from(exe.parent().ok_or(std::io::ErrorKind::InvalidInput)?);
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // During startup there is no message loop and the caller exits on success.
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(path.as_ptr()),
        lpDirectory: PCWSTR(directory.as_ptr()),
        // No arguments at login so Start minimized still applies.
        lpParameters: if force_show { w!("ui") } else { PCWSTR::null() },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: all strings outlive the synchronous call. Balance each successful
    // COM initialization on this thread, including an existing STA.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let result = ShellExecuteExW(&raw mut launch);
        CoUninitialize();
        result.map_err(Into::into)
    }
}

/// Double-clicking a console executable creates a private console. Keep a
/// terminal inherited from a shell, and detach only a console owned by Owls.
pub(super) fn detach_private_console() {
    use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

    // SAFETY: the slice can hold one process ID. A larger count means the
    // console is shared and we must leave it attached.
    unsafe {
        if GetConsoleProcessList(&mut [0]) == 1 {
            let _ = FreeConsole();
        }
    }
}

impl super::App {
    // A taskbar-only change can skip Winit's app theme event. The existing
    // status timer also checks this value while the panel is hidden.
    pub(super) fn refresh_tray_theme(&self) {
        if let Some(tray) = self.tray.borrow().as_ref()
            && let Some(light) = light_taskbar()
            && light != self.light_taskbar.get()
            && let Ok(icon) = super::flyout::tray_image(light)
        {
            tray.set_symbol(icon);
            self.light_taskbar.set(light);
        }
    }
}

/// Keep the previous icon if the shell's preference is temporarily unavailable.
pub(super) fn light_taskbar() -> Option<bool> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut light = 0u32;
    let mut len = size_of::<u32>() as u32;
    // SAFETY: the output and byte count point to live DWORDs for this call.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut len),
        )
    };
    result.is_ok().then_some(light != 0)
}
