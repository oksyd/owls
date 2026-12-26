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

/// Open a fresh panel after explicit UAC consent. The user must still select
/// and review a hardware setting in the new process.
pub(super) fn relaunch_for_controls() -> std::io::Result<()> {
    use crate::hal::win32;
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{HSTRING, w},
    };

    if crate::ipc::session()
        || !graphical_session()
        || !win32::graphics::local_console()
        || win32::elevated()?
    {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let exe = std::env::current_exe()?;
    let path = HSTRING::from(exe.as_path());
    let directory = HSTRING::from(exe.parent().ok_or(std::io::ErrorKind::InvalidInput)?);
    // SAFETY: all strings remain alive for this call. The verb and arguments
    // are fixed, independent of any action or hardware data in the panel.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            &path,
            w!("ui"),
            &directory,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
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

/// Windows can use different color schemes for applications and the taskbar.
pub(super) fn light_taskbar() -> bool {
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
    result.is_ok() && light != 0
}
