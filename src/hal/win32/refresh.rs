//! Verify the active laptop panel against the current interactive session.
use super::{display, graphics, text};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{Devices::Display::*, Graphics::Gdi::*},
    core::PCWSTR,
};

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub device: String,
    adapter: (i32, u32),
    source: u32,
    target: u32,
    gdi: String,
    pub width: u32,
    pub height: u32,
    depth: u32,
}

pub(crate) struct Screen {
    pub binding: Binding,
    pub name: String,
    pub current: u32,
    pub millihz: u32,
    pub rates: Vec<u32>,
}

fn settings(name: &[u16], index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: name is NUL-terminated and mode has its exact public buffer size,
    // with no driver-private extra bytes requested. Never enumerate raw modes.
    unsafe {
        EnumDisplaySettingsExW(
            PCWSTR(name.as_ptr()),
            index,
            &mut mode,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        )
    }
    .as_bool()
    .then_some(mode)
}

fn compatible(mode: &DEVMODEW, width: u32, height: u32, depth: u32) -> bool {
    // SAFETY: EnumDisplaySettingsEx fills the display arm of both unions.
    let (orientation, flags) = unsafe {
        (
            mode.Anonymous1.Anonymous2.dmDisplayOrientation,
            mode.Anonymous2.dmDisplayFlags,
        )
    };
    mode.dmSize as usize == size_of::<DEVMODEW>()
        && mode.dmDriverExtra == 0
        && orientation == DMDO_DEFAULT
        && flags == 0
        && depth == 32
        && mode.dmBitsPerPel == depth
        && mode.dmPelsWidth == width
        && mode.dmPelsHeight == height
        && (24..=1000).contains(&mode.dmDisplayFrequency)
}

fn scan() -> Option<(Screen, DEVMODEW)> {
    if !graphics::local_console() {
        return None;
    }
    let (paths, modes) = display::paths()?;
    let adapter = display::owner(&paths)?;
    let [path] = paths.as_slice() else {
        return None;
    };
    let panel = display::display(path, &modes)?;
    let (width, height) = panel.resolution?;
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: adapter,
            id: path.sourceInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: the repr(C) header gives the complete name packet's type and size.
    if unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut source).cast()) } != 0 {
        return None;
    }
    let gdi = text(&source.viewGdiDeviceName)?;
    let number = gdi.strip_prefix(r"\\.\DISPLAY")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = settings(&source.viewGdiDeviceName, ENUM_CURRENT_SETTINGS)?;
    if !compatible(&current, width, height, current.dmBitsPerPel)
        || (panel.hz - f64::from(current.dmDisplayFrequency)).abs() >= 1.0
    {
        return None;
    }
    let mut rates = Vec::new();
    for index in 0..4096 {
        let Some(mode) = settings(&source.viewGdiDeviceName, ENUM_DISPLAY_SETTINGS_MODE(index))
        else {
            break;
        };
        if index == 4095 {
            return None;
        }
        if compatible(&mode, width, height, current.dmBitsPerPel) {
            rates.push(mode.dmDisplayFrequency);
        }
    }
    rates.sort_unstable();
    rates.dedup();
    if !rates.contains(&current.dmDisplayFrequency) {
        return None;
    }
    Some((
        Screen {
            binding: Binding {
                device: panel.id,
                adapter: (adapter.HighPart, adapter.LowPart),
                source: path.sourceInfo.id,
                target: path.targetInfo.id,
                gdi,
                width,
                height,
                depth: current.dmBitsPerPel,
            },
            name: panel.name,
            current: current.dmDisplayFrequency,
            millihz: (panel.hz * 1000.).round() as u32,
            rates,
        },
        current,
    ))
}

pub(crate) fn probe() -> Option<Screen> {
    scan().map(|(s, _)| s)
}

// Change the refresh rate alone. Never save an unconfirmed mode to the
// registry and never change the current resolution, depth or orientation.
pub(crate) fn change(binding: &Binding, from: u32, to: u32, test: bool) -> bool {
    let Some((screen, mut mode)) = scan() else {
        return false;
    };
    if screen.binding != *binding || screen.current != from || !screen.rates.contains(&to) {
        return false;
    }
    mode.dmDisplayFrequency = to;
    mode.dmFields =
        DM_DISPLAYFREQUENCY | DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFLAGS;
    let name: Vec<_> = screen.binding.gdi.encode_utf16().chain([0]).collect();
    let flags = if test { CDS_TEST } else { CDS_TYPE(0) };
    // SAFETY: the validated source and enumerated settings remain alive for this
    // synchronous call. Both optional parameters must be null.
    unsafe {
        ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&mode), None, flags, None)
            == DISP_CHANGE_SUCCESSFUL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_standard_modes_matching_the_active_resolution_and_depth_are_eligible() {
        let common = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            dmBitsPerPel: 32,
            dmPelsWidth: 1920,
            dmPelsHeight: 1080,
            dmDisplayFrequency: 120,
            ..Default::default()
        };
        assert!(compatible(&common, 1920, 1080, 32));
        assert!(!compatible(&common, 1920, 1200, 32));
        assert!(!compatible(&common, 1920, 1080, 24));
        let mut rotated = common;
        rotated.Anonymous1.Anonymous2.dmDisplayOrientation = DMDO_90;
        let mut interlaced = common;
        interlaced.Anonymous2.dmDisplayFlags = 2;
        for mode in [
            rotated,
            interlaced,
            DEVMODEW {
                dmDriverExtra: 8,
                ..common
            },
            DEVMODEW {
                dmDisplayFrequency: 1,
                ..common
            },
        ] {
            assert!(!compatible(&mode, 1920, 1080, 32));
        }
    }
}
