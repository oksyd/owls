//! ROG laptop keyboard reports. See Linux drivers/hid/hid-asus.c and
//! G-Helper app/USB/{AsusHid,Aura}.cs. Probe descriptors without sending
//! any initialization or lighting commands. Never broadcast to peripherals.
use super::Error;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
                CM_Get_Device_Interface_ListW, CR_SUCCESS,
            },
            HumanInterfaceDevice::*,
        },
        Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            WriteFile,
        },
    },
    core::{Owned, PCWSTR},
};

const BRIGHTNESS: u8 = 0x5a;
const AURA: u8 = 0x5d;
const INPUT_INIT: &[u8] = b"\x5aASUS Tech.Inc.";
const AURA_INIT: &[u8] = b"\x5dASUS Tech.Inc.";
const PRODUCTS: &[u16] = &[0x1866, 0x1869, 0x19b6, 0x1a30];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Brightness,
    Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aura {
    Static([u8; 3]),
    WhiteBreathing,
    SpectrumCycle,
    Wave,
}

impl Aura {
    // Basic, single-zone effects. There is no current color to reuse for
    // breathing, so the preset explicitly fades from white to black.
    fn packet(self) -> [u8; 13] {
        let (mode, [r, g, b]) = match self {
            Self::Static(rgb) => (0, rgb),
            Self::WhiteBreathing => (1, [255; 3]),
            Self::SpectrumCycle => (2, [0; 3]),
            Self::Wave => (3, [0; 3]),
        };
        let mut packet = [AURA, 0xb3, 0, mode, r, g, b, 0xeb, 0, 0, 0, 0, 0];
        match self {
            Self::Static(rgb) => packet[10..].copy_from_slice(&rgb),
            Self::WhiteBreathing => packet[9] = 1,
            _ => {}
        }
        packet
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Endpoint {
    Feature(u16),
    Output(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyboard {
    path: Vec<u16>,
    product: u16,
    version: u16,
    report: Report,
    endpoint: Endpoint,
}

pub(crate) fn paths() -> Option<Vec<u16>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let mut len = 0;
    // SAFETY: the HID class GUID is returned by value. The size is in WCHARs.
    let class = unsafe { HidD_GetHidGuid() };
    // SAFETY: valid local output and GUID for a present interface list.
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &class, None, flags) } != CR_SUCCESS
        || !(2..=65536).contains(&len)
    {
        return None;
    }
    let mut paths = vec![0; len as usize];
    // SAFETY: capacity is obtained from the initialized UTF-16 slice.
    let status = unsafe { CM_Get_Device_Interface_ListW(&class, None, &mut paths, flags) };
    (status == CR_SUCCESS).then_some(paths)
}

fn open(path: &[u16], write: bool) -> Option<Owned<HANDLE>> {
    if path.last() != Some(&0) {
        return None;
    }
    let access = if write {
        (GENERIC_READ | GENERIC_WRITE).0
    } else {
        0
    };
    // SAFETY: the path comes from the local CM list and includes its NUL.
    // Each successful synchronous open yields a distinct owned handle.
    unsafe {
        let handle = CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        Some(Owned::new(handle))
    }
}

fn endpoint(
    caps: &HIDP_CAPS,
    report: Report,
    mut supports: impl FnMut(HIDP_REPORT_TYPE, u8, u16) -> bool,
) -> Option<Endpoint> {
    // UsagePage describes the top-level collection. Composite keyboards can
    // expose vendor reports under a different page. Check the exact ID and
    // transport on the allowlisted device instead.
    let feature = caps.FeatureReportByteLength;
    let output = caps.OutputReportByteLength;
    if report == Report::Color
        && (17..=256).contains(&output)
        && supports(HidP_Output, AURA, output)
    {
        return Some(Endpoint::Output(output));
    }
    let (id, min) = match report {
        Report::Brightness => (BRIGHTNESS, 5),
        Report::Color => (AURA, 17),
    };
    ((min..=256).contains(&feature) && supports(HidP_Feature, id, feature))
        .then_some(Endpoint::Feature(feature))
}

fn descriptor(data: PHIDP_PREPARSED_DATA, report: Report) -> Option<Endpoint> {
    let mut caps = HIDP_CAPS::default();
    // SAFETY: the caller keeps the preparsed data alive throughout the query.
    if unsafe { HidP_GetCaps(data, &mut caps) } != HIDP_STATUS_SUCCESS {
        return None;
    }
    endpoint(&caps, report, |kind, id, length| {
        let mut buffer = vec![0; length.into()];
        // SAFETY: the parser validates this report ID and type against the
        // descriptor, initializing a local buffer without sending it to the HID.
        let status = unsafe { HidP_InitializeReportForID(kind, id, data, &mut buffer) };
        status == HIDP_STATUS_SUCCESS && buffer[0] == id
    })
}

fn inspect(handle: HANDLE, path: &[u16], report: Report) -> Option<Keyboard> {
    let mut attributes = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: live handle and initialized output with Size set.
    if unsafe { HidD_GetAttributes(handle, &mut attributes) } == 0
        || attributes.VendorID != 0x0b05
        || !PRODUCTS.contains(&attributes.ProductID)
    {
        return None;
    }
    let mut data = PHIDP_PREPARSED_DATA::default();
    // SAFETY: HID allocates the returned data on success.
    if unsafe { HidD_GetPreparsedData(handle, &mut data) } == 0 {
        return None;
    }
    let endpoint = descriptor(data, report);
    // SAFETY: free this successful allocation exactly once, after parsing.
    unsafe { HidD_FreePreparsedData(data) };
    Some(Keyboard {
        path: path.to_vec(),
        product: attributes.ProductID,
        version: attributes.VersionNumber,
        report,
        endpoint: endpoint?,
    })
}

fn candidate(path: &[u16]) -> bool {
    let name = String::from_utf16_lossy(path).to_ascii_lowercase();
    name.strip_prefix(r"\\?\hid#vid_0b05&pid_")
        .and_then(|s| s.get(..4))
        .and_then(|s| u16::from_str_radix(s, 16).ok())
        .is_some_and(|id| PRODUCTS.contains(&id))
}

fn unique_keyboard(
    list: &[u16],
    probe: impl FnMut(&[u16]) -> Option<Keyboard>,
) -> Option<Keyboard> {
    let mut matches = list
        .split_inclusive(|&c| c == 0)
        .take_while(|p| p.len() > 1)
        .filter(|p| candidate(p))
        .filter_map(probe);
    let keyboard = matches.next()?;
    matches.next().is_none().then_some(keyboard)
}

impl Keyboard {
    pub fn detect(report: Report) -> Option<Self> {
        // Windows can reserve sibling keyboard and consumer-control collections.
        // A failed open excludes only that collection.
        unique_keyboard(&paths()?, |path| {
            let handle = open(path, false)?;
            inspect(*handle, path, report)
        })
    }

    fn writable(&self, report: Report, started: Instant) -> Result<Owned<HANDLE>, Error> {
        if self.report != report || Self::detect(report).as_ref() != Some(self) {
            return Err(Error::Changed);
        }
        let file = open(&self.path, true).ok_or(Error::Denied)?;
        if inspect(*file, &self.path, report).as_ref() != Some(self)
            || started.elapsed() >= Duration::from_secs(1)
        {
            return Err(Error::Changed);
        }
        Ok(file)
    }

    pub fn brightness(&self, level: u8, started: Instant) -> Result<(), Error> {
        if level > 3 {
            return Err(Error::Rejected);
        }
        let file = self.writable(Report::Brightness, started)?;
        self.endpoint
            .brightness(level, |packet| self.endpoint.send(*file, packet))
    }

    pub fn aura(&self, effect: Aura, started: Instant) -> Result<(), Error> {
        let file = self.writable(Report::Color, started)?;
        self.endpoint
            .aura(effect, |packet| self.endpoint.send(*file, packet))
    }
}

impl Endpoint {
    fn send(self, file: HANDLE, packet: &[u8]) -> Result<(), Error> {
        let (Self::Feature(length) | Self::Output(length)) = self;
        let mut bytes = vec![0; length.into()];
        bytes
            .get_mut(..packet.len())
            .ok_or(Error::Rejected)?
            .copy_from_slice(packet);
        match self {
            Self::Feature(_) => {
                // SAFETY: padded to the feature length of this revalidated handle.
                if unsafe { HidD_SetFeature(file, bytes.as_ptr().cast(), length.into()) } == 0 {
                    return Err(Error::Rejected);
                }
            }
            Self::Output(_) => {
                let mut count = 0;
                // SAFETY: synchronous output, padded to the descriptor's output length.
                unsafe { WriteFile(file, Some(&bytes), Some(&mut count), None) }
                    .map_err(|_| Error::InvalidReply)?;
                if count != u32::from(length) {
                    return Err(Error::InvalidReply);
                }
            }
        }
        Ok(())
    }

    fn brightness(
        self,
        level: u8,
        mut send: impl FnMut(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // Short legacy reports only fit the level command.
        if matches!(self, Self::Feature(n) if usize::from(n) >= INPUT_INIT.len()) {
            send(INPUT_INIT)?;
        }
        send(&[BRIGHTNESS, 0xba, 0xc5, 0xc4, level])
    }

    fn aura(
        self,
        effect: Aura,
        mut send: impl FnMut(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // G-Helper's AuraProbe(false) primes output reports. Feature-only
        // collections use the ASUS feature handshake from hid-asus instead.
        match self {
            Self::Output(_) => {
                send(&[AURA, 0xb9])?;
                send(AURA_INIT)?;
                send(&[AURA, 0x05, 0x20, 0x31, 0x00, 0x20])?;
            }
            Self::Feature(_) => send(AURA_INIT)?,
        }
        // Never retry or switch transports after a partial sequence.
        send(&effect.packet())?;
        send(&[AURA, 0xb5])?;
        send(&[AURA, 0xb4])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_external_accessories_and_non_asus_interfaces() {
        let accepts = |id: &str| {
            candidate(
                &format!(r"\\?\HID#{id}&MI_02#...")
                    .encode_utf16()
                    .collect::<Vec<_>>(),
            )
        };
        assert!(accepts("VID_0B05&PID_19B6"));
        assert!(!accepts("VID_0B05&PID_18C6"));
        assert!(!accepts("VID_1234&PID_1866"));
    }

    #[test]
    fn skip_inaccessible_siblings_but_reject_ambiguous_targets() {
        let paths = ["00", "01", "02"]
            .map(|mi| format!("\\\\?\\HID#VID_0B05&PID_19B6&MI_{mi}#...\0"))
            .concat();
        let list = paths.encode_utf16().chain([0]).collect::<Vec<_>>();
        let keyboard = |path: &[u16]| Keyboard {
            path: path.to_vec(),
            product: 0x19b6,
            version: 1,
            report: Report::Brightness,
            endpoint: Endpoint::Feature(64),
        };
        let found = unique_keyboard(&list, |path| {
            String::from_utf16_lossy(path)
                .contains("MI_01")
                .then(|| keyboard(path))
        });
        assert!(found.is_some());
        assert!(unique_keyboard(&list, |path| Some(keyboard(path))).is_none());
        assert!(unique_keyboard(&list, |_| None).is_none());
    }

    #[test]
    fn match_exact_report_on_composite_collections_and_prefer_aura_output() {
        let mut caps = HIDP_CAPS {
            UsagePage: 1,
            OutputReportByteLength: 64,
            FeatureReportByteLength: 32,
            ..Default::default()
        };
        let feature = |kind, id, len| (kind, id, len) == (HidP_Feature, 0x5a, 32);
        let aura = |kind, id, len| (kind, id, len) == (HidP_Feature, 0x5d, 32);
        assert_eq!(
            endpoint(&caps, Report::Brightness, feature),
            Some(Endpoint::Feature(32))
        );
        assert_eq!(endpoint(&caps, Report::Brightness, aura), None);
        assert_eq!(endpoint(&caps, Report::Color, feature), None);
        assert_eq!(
            endpoint(&caps, Report::Color, aura),
            Some(Endpoint::Feature(32))
        );
        assert_eq!(
            endpoint(&caps, Report::Color, |_, id, _| id == 0x5d),
            Some(Endpoint::Output(64))
        );
        caps.OutputReportByteLength = 16;
        caps.FeatureReportByteLength = 257;
        assert_eq!(endpoint(&caps, Report::Color, |_, _, _| true), None);
    }

    #[test]
    fn brightness_uses_input_handshake_then_level() {
        let mut sent = Vec::new();
        Endpoint::Feature(64)
            .brightness(3, |packet| {
                sent.push(packet.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            sent,
            [
                b"\x5aASUS Tech.Inc.".to_vec(),
                vec![0x5a, 0xba, 0xc5, 0xc4, 3]
            ]
        );
    }

    #[test]
    fn single_zone_effects_have_distinct_commands() {
        assert_eq!(
            Aura::WhiteBreathing.packet(),
            [0x5d, 0xb3, 0, 1, 255, 255, 255, 0xeb, 0, 1, 0, 0, 0]
        );
        assert_eq!(Aura::SpectrumCycle.packet()[3], 2);
        assert_eq!(Aura::Wave.packet()[3], 3);
    }

    #[test]
    fn static_color_is_primed_then_set_and_applied_once() {
        for endpoint in [Endpoint::Output(64), Endpoint::Feature(64)] {
            let mut sent = Vec::new();
            endpoint
                .aura(Aura::Static([10, 20, 30]), |packet| {
                    sent.push(packet.to_vec());
                    Ok(())
                })
                .unwrap();
            let mut expected = match endpoint {
                Endpoint::Output(_) => vec![
                    vec![0x5d, 0xb9],
                    AURA_INIT.to_vec(),
                    vec![0x5d, 5, 0x20, 0x31, 0, 0x20],
                ],
                Endpoint::Feature(_) => vec![AURA_INIT.to_vec()],
            };
            expected.extend([
                vec![0x5d, 0xb3, 0, 0, 10, 20, 30, 0xeb, 0, 0, 10, 20, 30],
                vec![0x5d, 0xb5],
                vec![0x5d, 0xb4],
            ]);
            assert_eq!(sent, expected);
        }
    }

    #[test]
    fn interrupted_color_sequence_stops_immediately() {
        let mut commands = Vec::new();
        let result = Endpoint::Output(64).aura(Aura::Static([10, 20, 30]), |packet| {
            commands.push(packet[1]);
            if packet[1] == 0xb3 {
                Err(Error::InvalidReply)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(Error::InvalidReply));
        assert_eq!(commands, [0xb9, b'A', 0x05, 0xb3]);
    }
}
