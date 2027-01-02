//! The motherboard is a numbered USB HID device. Linux hidraw includes
//! the report ID on both reads and writes.
//! https://docs.kernel.org/hid/hidraw.html
use super::{ACCESS, AMBIGUOUS, IO, PID, Transport, VID};
use crate::core::Failure;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, major, minor},
};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Device {
    file: File,
    identity: String,
}

fn failure(error: io::Error) -> Failure {
    if error.kind() == io::ErrorKind::PermissionDenied {
        Failure::new(4, ACCESS)
    } else {
        Failure::new(8, IO)
    }
}

// Accept only the Aura vendor application with one numbered 64-byte
// input and output. Walk HID short items so payload bytes cannot match tags.
fn aura_reports(mut bytes: &[u8]) -> bool {
    let (mut page, mut usage, mut id, mut bits, mut count) = (0, 0, 0, 0, 0);
    let (mut application, mut input, mut output) = (false, false, false);
    while let Some((&prefix, rest)) = bytes.split_first() {
        let size = [0, 1, 2, 4][usize::from(prefix & 3)];
        let Some((data, rest)) = rest.split_at_checked(size) else {
            return false;
        };
        bytes = rest;
        let mut value = [0; 4];
        value[..size].copy_from_slice(data);
        let value = u32::from_le_bytes(value);
        match prefix & 0xfc {
            0x04 => page = value,
            0x08 => usage = value,
            0x74 => bits = value,
            0x84 => id = value,
            0x94 => count = value,
            0xa0 if !application && (page, usage, value) == (0xff72, 0xa1, 1) => application = true,
            0x80 | 0x90 if application && (id, bits, count) == (0xec, 8, 64) => {
                let report = if prefix & 0xfc == 0x80 {
                    &mut input
                } else {
                    &mut output
                };
                if *report || value & 1 != 0 {
                    return false;
                }
                *report = true;
            }
            0xc0 => return bytes.is_empty() && input && output,
            0x14 | 0x24 | 0x34 | 0x44 | 0x54 | 0x64 => {}
            _ => return false,
        }
    }
    false
}

fn find(class: &Path) -> Result<Option<(PathBuf, PathBuf)>, Failure> {
    let entries = match fs::read_dir(class) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure(error)),
    };
    let prefix = format!("0003:{VID:04X}:{PID:04X}.");
    let mut found = None;
    for entry in entries {
        let entry = entry.map_err(failure)?;
        if !entry.file_name().to_str().is_some_and(|s| {
            s.strip_prefix("hidraw")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        }) {
            continue;
        }
        let node = entry.path();
        let hid = fs::canonicalize(node.join("device")).map_err(failure)?;
        // A virtual HID can claim a USB bus ID. Require its USB interface
        // parent too, without pinning a particular bus or port number.
        if !hid
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with(&prefix))
            || !fs::read_to_string(hid.join("../bInterfaceClass")).is_ok_and(|s| s.trim() == "03")
            || !aura_reports(&fs::read(hid.join("report_descriptor")).map_err(failure)?)
        {
            continue;
        }
        if found.replace((node, hid)).is_some() {
            return Err(Failure::new(6, AMBIGUOUS));
        }
    }
    Ok(found)
}

impl Device {
    pub(super) fn open() -> Result<Option<Self>, Failure> {
        let Some((node, hid)) = find(Path::new("/sys/class/hidraw"))? else {
            return Ok(None);
        };
        let file = File::options()
            .read(true)
            .write(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(Path::new("/dev").join(node.file_name().unwrap()))
            .map_err(failure)?;
        // An unplug can recycle a hidraw minor. Check the concrete HID
        // instance and the opened device number before sending any report.
        let meta = file.metadata().map_err(failure)?;
        let number = format!("{}:{}", major(meta.rdev()), minor(meta.rdev()));
        if !meta.file_type().is_char_device()
            || fs::read_to_string(node.join("dev"))
                .map_err(failure)?
                .trim()
                != number
            || fs::canonicalize(node.join("device")).map_err(failure)? != hid
        {
            return Err(Failure::new(8, IO));
        }
        file.try_lock().map_err(|_| Failure::new(4, ACCESS))?;
        Ok(Some(Self {
            file,
            identity: hid.to_string_lossy().into_owned(),
        }))
    }

    pub(super) fn identity(&self) -> &str {
        &self.identity
    }
}

impl Transport for Device {
    fn write(&mut self, packet: &[u8; 65]) -> Result<(), Failure> {
        // A partial transfer cannot be resumed as another HID report.
        if self.file.write(packet).map_err(failure)? != packet.len() {
            return Err(Failure::new(8, IO));
        }
        Ok(())
    }

    fn read(&mut self, packet: &mut [u8; 65]) -> Result<usize, Failure> {
        let mut fds = [PollFd::new(&self.file, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 150_000_000,
        };
        if poll(&mut fds, Some(&timeout)).map_err(|_| Failure::new(8, IO))? == 0 {
            return Ok(0);
        }
        if fds[0].revents() != PollFlags::IN {
            return Err(Failure::new(8, IO));
        }
        match self.file.read(packet).map_err(failure)? {
            0 => Err(Failure::new(8, IO)),
            n => Ok(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::{
        fd::OwnedFd,
        unix::{fs::symlink, net::UnixStream},
    };

    const DESCRIPTOR: &[u8] = &[
        0x06, 0x72, 0xff, 0x09, 0xa1, 0xa1, 1, 0x85, 0xec, 0x75, 8, 0x95, 64, 0x09, 0xa2, 0x81, 2,
        0x09, 0xa3, 0x91, 2, 0xc0,
    ];

    #[test]
    fn reject_unrelated_or_malformed_reports() {
        assert!(aura_reports(DESCRIPTOR));
        for end in 0..DESCRIPTOR.len() {
            assert!(!aura_reports(&DESCRIPTOR[..end]));
        }
        for index in [1, 4, 8, 10, 12, 16, 20] {
            let mut other = DESCRIPTOR.to_vec();
            other[index] ^= 1;
            assert!(!aura_reports(&other));
        }
    }

    #[test]
    fn selection_requires_one_matching_usb_interface() {
        let dir = tempfile::tempdir().unwrap();
        let class = dir.path().join("class");
        fs::create_dir(&class).unwrap();
        let add = |index: u8, hid: &str, report: &[u8]| {
            let node = class.join(format!("hidraw{index}"));
            let device = dir.path().join(hid);
            fs::create_dir(&node).unwrap();
            fs::create_dir(&device).unwrap();
            fs::write(device.join("report_descriptor"), report).unwrap();
            symlink(device, node.join("device")).unwrap();
        };
        add(0, "0005:0B05:18F3.0001", DESCRIPTOR);
        add(1, "0003:0B05:1866.0002", DESCRIPTOR);
        add(2, "0003:0B05:18F3.0003", &[]);
        fs::write(dir.path().join("bInterfaceClass"), "03\n").unwrap();
        assert!(find(&class).unwrap().is_none());
        add(3, "0003:0B05:18F3.0004", DESCRIPTOR);
        assert_eq!(find(&class).unwrap().unwrap().0, class.join("hidraw3"));
        add(4, "0003:0B05:18F3.0005", DESCRIPTOR);
        assert_eq!(find(&class).unwrap_err().message, AMBIGUOUS);
        fs::remove_file(dir.path().join("bInterfaceClass")).unwrap();
        assert!(find(&class).unwrap().is_none());
    }

    #[test]
    fn silence_is_distinct_from_a_disconnected_controller() {
        let (endpoint, mut peer) = UnixStream::pair().unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let mut device = Device {
            file: File::from(OwnedFd::from(endpoint)),
            identity: "test".into(),
        };
        let mut report = [0; 65];
        assert_eq!(device.read(&mut report).unwrap(), 0);
        peer.write_all(&[0xec, 0x31]).unwrap();
        assert_eq!(device.read(&mut report).unwrap(), 2);
        assert_eq!(&report[..2], &[0xec, 0x31]);
        drop(peer);
        assert!(device.read(&mut report).is_err());
    }
}
