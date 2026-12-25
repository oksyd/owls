//! Query the active desktop's display paths only. Session 0 and remote
//! sessions may not have access to these paths.
use super::{fingerprint, text};
use windows::Win32::{
    Devices::Display::*,
    Foundation::{ERROR_INSUFFICIENT_BUFFER, LUID},
};

pub struct Display {
    pub id: String,
    pub name: String,
    pub connector: &'static str,
    pub resolution: Option<(u32, u32)>,
    pub hz: f64,
}

fn rate(rate: DISPLAYCONFIG_RATIONAL) -> Option<f64> {
    (rate.Denominator != 0 && rate.Numerator != 0)
        .then(|| f64::from(rate.Numerator) / f64::from(rate.Denominator))
}

pub(super) fn display(
    path: &DISPLAYCONFIG_PATH_INFO,
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Option<Display> {
    let target = path.targetInfo;
    let hz = modes
        .iter()
        .find_map(|mode| {
            if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
                || mode.adapterId != target.adapterId
                || mode.id != target.id
            {
                return None;
            }
            // SAFETY: this is a matching target mode. Its video signal takes
            // precedence over the requested path rate when both are available.
            rate(unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq })
        })
        .or_else(|| rate(target.refreshRate))?;
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    // SAFETY: the initialized header is the first field of the repr(C)
    // target name packet and declares the size of the entire packet.
    if unsafe { DisplayConfigGetDeviceInfo(std::ptr::from_mut(&mut name).cast()) } != 0 {
        return None;
    }
    let id = fingerprint(&text(&name.monitorDevicePath)?)?;
    let source = path.sourceInfo;
    let resolution = modes.iter().find_map(|mode| {
        if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            || mode.adapterId != source.adapterId
            || mode.id != source.id
        {
            return None;
        }
        // SAFETY: the discriminator and the path both identify a source mode.
        let mode = unsafe { mode.Anonymous.sourceMode };
        Some((mode.width, mode.height))
    });
    let connector = match target.outputTechnology {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED => "eDP",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => "DisplayPort",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL => "DisplayPort USB",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => "HDMI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => "DVI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL => "Internal",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS => "LVDS",
        _ => "",
    };
    Some(Display {
        id: format!("display-{id}"),
        name: text(&name.monitorFriendlyDeviceName)
            .unwrap_or_else(|| "Windows DisplayConfig".into()),
        connector,
        resolution,
        hz,
    })
}

pub(super) fn paths() -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    let flags = QDC_ONLY_ACTIVE_PATHS;
    for _ in 0..3 {
        let (mut n, mut m) = (0, 0);
        // SAFETY: two distinct initialized output counts, both bounded below.
        let status = unsafe { GetDisplayConfigBufferSizes(flags, &mut n, &mut m) };
        if status.is_err() || !(1..=256).contains(&n) || !(1..=1024).contains(&m) {
            break;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        // SAFETY: n and m exactly match the allocations. Active paths
        // require a null topology ID. Retry if hotplug changed the counts.
        let status = unsafe {
            QueryDisplayConfig(
                flags,
                &mut n,
                paths.as_mut_ptr(),
                &mut m,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status.is_err() {
            break;
        }
        if n as usize > paths.len() || m as usize > modes.len() {
            break;
        }
        paths.truncate(n as usize);
        modes.truncate(m as usize);
        return Some((paths, modes));
    }
    None
}

pub fn active() -> Vec<Display> {
    let Some((paths, modes)) = paths() else {
        return Vec::new();
    };
    paths
        .iter()
        .filter_map(|path| display(path, &modes))
        .collect()
}

// Use the complete, fresh active path set. A path without a friendly name
// or refresh rate must still block switching when another output is active.
pub fn panel_owner() -> Option<LUID> {
    owner(&paths()?.0)
}

/// Local dimming policies are not interchangeable with HDR controls.
/// Require a single internal panel with Windows Advanced Color disabled.
pub fn sdr_panel() -> bool {
    let Some((paths, _)) = paths() else {
        return false;
    };
    let Some(adapter) = owner(&paths) else {
        return false;
    };
    let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
            adapterId: adapter,
            id: paths[0].targetInfo.id,
        },
        ..Default::default()
    };
    // SAFETY: the fixed header describes the entire repr(C) output packet.
    // wingdi.h defines bit 1 of its UINT32 value as advancedColorEnabled.
    unsafe { DisplayConfigGetDeviceInfo(&mut color.header) == 0 && color.Anonymous.value & 2 == 0 }
}

pub(super) fn owner(paths: &[DISPLAYCONFIG_PATH_INFO]) -> Option<LUID> {
    let [path] = paths else { return None };
    let target = path.targetInfo;
    let internal = matches!(
        target.outputTechnology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
    );
    (internal
        && target.targetAvailable.as_bool()
        && target.adapterId != LUID::default()
        && target.adapterId == path.sourceInfo.adapterId)
        .then_some(target.adapterId)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_preserve_fractions_and_unknowns() {
        let fractional = DISPLAYCONFIG_RATIONAL {
            Numerator: 60_000,
            Denominator: 1_001,
        };
        assert_eq!(rate(fractional), Some(60_000. / 1_001.));
        assert_eq!(rate(DISPLAYCONFIG_RATIONAL::default()), None);
    }

    #[test]
    fn switching_requires_one_unambiguous_built_in_path() {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.sourceInfo.adapterId.LowPart = 17;
        path.targetInfo.adapterId = path.sourceInfo.adapterId;
        path.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED;
        path.targetInfo.targetAvailable = true.into();
        assert_eq!(owner(&[path]), Some(path.targetInfo.adapterId));
        assert!(owner(&[]).is_none());
        assert!(owner(&[path, path]).is_none());
        path.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert!(owner(&[path]).is_none());
        path.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL;
        path.targetInfo.adapterId.LowPart += 1;
        assert!(owner(&[path]).is_none());
        path.sourceInfo.adapterId = path.targetInfo.adapterId;
        path.targetInfo.targetAvailable = false.into();
        assert!(owner(&[path]).is_none());
    }
}
