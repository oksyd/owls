//! Lenovo PM Device, primary pack only. The driver protocol is based on
//! https://github.com/XYUU/BatteryUtils/blob/master/BatteryUtils/FormMain.cs
//! and https://github.com/wesmar/lbm#implementation. Threshold support flags
//! and the default stop encoding follow Linux thinkpad_acpi's battery ABI.
use super::pm_device;
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::HANDLE, System::IO::DeviceIoControl},
    core::Owned,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unavailable,
    Changed,
    Rejected,
    Uncertain,
    Partial,
}

const PRIMARY: u32 = 1;
const SUPPORTED: u32 = 1 << 8;
const FAILED: u32 = 1 << 31;

#[derive(Clone, Copy)]
#[repr(u32)]
enum Request {
    ReadStart = 0x0022_262c,
    WriteStart = 0x0022_2630,
    ReadEnd = 0x0022_2634,
    WriteEnd = 0x0022_2638,
}

pub struct Port {
    device: Owned<HANDLE>,
    writable: bool,
}

fn decode(start: u32, end: u32) -> Result<[u8; 2], Error> {
    if [start, end]
        .iter()
        .any(|v| v & (FAILED | SUPPORTED) != SUPPORTED)
    {
        return Err(Error::Unavailable);
    }
    let start = start as u8;
    let end = match end as u8 {
        0 => 100,
        value => value,
    };
    (start < end && end <= 100)
        .then_some([start, end])
        .ok_or(Error::Unavailable)
}

fn payload(percent: u8) -> u32 {
    // The EC encodes a stop threshold of 100% as zero.
    PRIMARY << 8 | u32::from(if percent == 100 { 0 } else { percent })
}

impl Port {
    pub fn open(writable: bool) -> Result<Self, Error> {
        Ok(Self {
            device: pm_device(writable).map_err(|_| Error::Unavailable)?,
            writable,
        })
    }

    fn call(&self, request: Request, input: u32) -> Result<u32, Error> {
        let mut reply = 0u32;
        let mut size = 0;
        // SAFETY: each fixed request accepts and returns a single DWORD.
        // The synchronous handle and both buffers outlive this call.
        unsafe {
            DeviceIoControl(
                *self.device,
                request as u32,
                Some(std::ptr::from_ref(&input).cast()),
                4,
                Some(std::ptr::from_mut(&mut reply).cast()),
                4,
                Some(&mut size),
                None,
            )
        }
        .map_err(|_| Error::Uncertain)?;
        if size != 4 {
            return Err(Error::Uncertain);
        }
        if reply & FAILED != 0 {
            return Err(Error::Rejected);
        }
        Ok(reply)
    }

    pub fn read(&self) -> Result<[u8; 2], Error> {
        decode(
            self.call(Request::ReadStart, PRIMARY)?,
            self.call(Request::ReadEnd, PRIMARY)?,
        )
    }

    pub fn apply(
        &self,
        previous: [u8; 2],
        target: [u8; 2],
        started: Instant,
        same_pack: impl Fn() -> bool,
    ) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::Unavailable);
        }
        change(
            previous,
            target,
            || if same_pack() { self.read().ok() } else { None },
            |index, value| {
                // A slow SetupAPI or battery query must not schedule another
                // firmware write after the caller's operation has expired.
                if started.elapsed() >= Duration::from_secs(1) {
                    return Err(Error::Changed);
                }
                let request = if index == 0 {
                    Request::WriteStart
                } else {
                    Request::WriteEnd
                };
                self.call(request, payload(value)).map(|_| ())
            },
        )
    }
}

// Each field is a separate firmware operation. Keep all intermediate pairs
// valid and require an exact live match before each write, including undo.
fn change(
    previous: [u8; 2],
    target: [u8; 2],
    read: impl Fn() -> Option<[u8; 2]>,
    mut write: impl FnMut(usize, u8) -> Result<(), Error>,
) -> Result<(), Error> {
    if target[0] >= target[1] || target[1] > 100 {
        return Err(Error::Invalid);
    }
    let first = usize::from(target[1] > previous[0]);
    let mut expected = previous;
    for index in [first, 1 - first] {
        if expected[index] == target[index] {
            continue;
        }
        if read() != Some(expected) {
            return Err(if expected == previous {
                Error::Changed
            } else {
                Error::Partial
            });
        }
        if let Err(err) = write(index, target[index]) {
            if expected == previous {
                return Err(err);
            }
            // A transport failure can still mean that the EC accepted the
            // request. Never replay or undo after an ambiguous completion.
            if err != Error::Rejected
                || read() != Some(expected)
                || write(first, previous[first]).is_err()
                || read() != Some(previous)
            {
                return Err(Error::Partial);
            }
            return Err(err);
        }
        let before = expected;
        expected[index] = target[index];
        let mut actual = read();
        if actual == Some(before) {
            // Some controllers take time to expose an accepted change.
            thread::sleep(Duration::from_millis(150));
            actual = read();
        }
        if actual != Some(expected) {
            return Err(if before == previous {
                Error::Uncertain
            } else {
                Error::Partial
            });
        }
    }
    if target == previous && read() != Some(previous) {
        return Err(Error::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn rejects_missing_support_invalid_pairs_and_driver_errors() {
        assert_eq!(decode(0x337, 0x350), Ok([55, 80]));
        assert_eq!(decode(0x163, 0x100), Ok([99, 100]));
        assert_eq!(payload(100), 0x100);
        assert_eq!(payload(55), 0x137);
        for (start, end) in [
            (0, 0x150),
            (0x137, 80),
            (0x150, 0x150),
            (0x100, 0x165),
            (FAILED | 0x137, 0x150),
        ] {
            assert_eq!(decode(start, end), Err(Error::Unavailable));
        }
    }

    #[test]
    fn keeps_intermediate_thresholds_ordered_in_both_directions() {
        for (previous, target, first) in [([50, 80], [99, 100], 1), ([99, 100], [50, 80], 0)] {
            let live = Cell::new(previous);
            let mut order = Vec::new();
            change(
                previous,
                target,
                || Some(live.get()),
                |index, value| {
                    order.push(index);
                    let mut pair = live.get();
                    pair[index] = value;
                    assert!(pair[0] < pair[1]);
                    live.set(pair);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(order, [first, 1 - first]);
            assert_eq!(live.get(), target);
        }
    }

    #[test]
    fn stale_or_invalid_requests_do_not_write() {
        for (target, error) in [([90, 80], Error::Invalid), ([50, 90], Error::Changed)] {
            assert_eq!(
                change([50, 80], target, || None, |_, _| panic!()),
                Err(error)
            );
        }
    }

    #[test]
    fn rollback_requires_definitive_rejection_and_same_pack() {
        for (rejected, present, expected) in [
            (true, true, Error::Rejected),
            (true, false, Error::Partial),
            (false, true, Error::Partial),
        ] {
            let live = Cell::new([50, 80]);
            let same = Cell::new(true);
            let result = change(
                [50, 80],
                [99, 100],
                || same.get().then(|| live.get()),
                |index, value| {
                    if index == 0 {
                        same.set(present);
                        return Err(if rejected {
                            Error::Rejected
                        } else {
                            Error::Uncertain
                        });
                    }
                    live.set([50, value]);
                    Ok(())
                },
            );
            assert_eq!(result, Err(expected));
            assert_eq!(live.get()[1], if present && rejected { 80 } else { 100 });
        }
    }
}
