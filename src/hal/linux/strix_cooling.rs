//! Linux NCT6798 Smart Fan IV. Only raise duty at the existing four
//! programmed temperatures. Leave mode, source, limits, critical point,
//! timing and all unrelated headers under hardware control.
//! https://docs.kernel.org/hwmon/nct6775.html
use super::{Linux, basename, files, read};
use rustix::fs::{Access, OFlags, access};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// NCT6798 Tachometer and PWM order match for these boards only.
/// https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/master/LibreHardwareMonitorLib/Hardware/Motherboard/SuperIOHardware.cs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Header {
    Cpu,
    Chassis(u8),
    Pump,
}
impl Header {
    pub fn name(self) -> String {
        match self {
            Self::Cpu => "cpu-fan".into(),
            Self::Chassis(n) => format!("chassis-fan-{n}"),
            Self::Pump => "aio-pump".into(),
        }
    }
    pub fn label(self) -> String {
        match self {
            Self::Cpu => "CPU Fan".into(),
            Self::Chassis(n) => format!("Chassis Fan {n}"),
            Self::Pump => "AIO Pump".into(),
        }
    }
}

fn layout(model: &str) -> &'static [(u8, Header)] {
    use Header::*;
    match model {
        "ROG STRIX B550-I GAMING" | "ROG STRIX X570-I GAMING" => {
            &[(1, Chassis(1)), (2, Cpu), (5, Pump)]
        }
        "ROG STRIX B760-I GAMING WIFI" => &[(1, Chassis(1)), (2, Cpu), (6, Pump)],
        "ROG STRIX Z790-E GAMING WIFI II" => &[
            (1, Chassis(1)),
            (2, Cpu),
            (3, Chassis(2)),
            (4, Chassis(3)),
            (5, Chassis(4)),
            (6, Chassis(5)),
            (7, Pump),
        ],
        _ => &[],
    }
}

/// The recovery file is data only. Paths and command names are always
/// derived anew from the kernel enumeration, never from this record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    vendor: String,
    model: String,
    revision: String,
    bios: String,
    controller: String,
    index: u8,
    selector: u8,
    source: String,
    nodes: Vec<(u64, u64)>,
    pub temperatures: [u8; 5],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Curve {
    pub binding: Binding,
    pub duty: [u8; 4],
    dir: PathBuf,
    pub permitted: bool,
}

pub(crate) struct Port {
    pub header: Header,
    pub tach: String,
    pub mode: Option<u8>,
    pub pwm: Option<u8>,
    pub curve: Option<Curve>,
}

fn number<T: std::str::FromStr>(dir: &Path, key: &str) -> Option<T> {
    let path = dir.join(key);
    fs::symlink_metadata(&path).ok()?.is_file().then_some(())?;
    read(path)?.parse().ok()
}

fn healthy(dir: &Path, key: &str) -> bool {
    let path = dir.join(key);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Ok(m) if m.is_file() => read(&path).as_deref() == Some("0"),
        _ => false,
    }
}

fn chip(kernel: &Linux) -> Option<(PathBuf, String)> {
    let sys = kernel.root.join("sys");
    let mut all = files(&sys.join("class/hwmon"))
        .into_iter()
        .filter(|dir| read(dir.join("name")).as_deref() == Some("nct6798"));
    let dir = all.next()?.canonicalize().ok()?;
    if all.next().is_some() {
        return None;
    }
    let parent = dir.join("device").canonicalize().ok()?;
    let name = basename(&parent)?;
    if name.strip_prefix("nct6775.")?.parse::<u16>().is_err()
        || parent != sys.join("devices/platform").join(name)
        || dir.parent()? != parent.join("hwmon")
        || parent.join("driver").canonicalize().ok()? != sys.join("bus/platform/drivers/nct6775")
        || matches!(
            read(parent.join("power/runtime_status")).as_deref(),
            Some("suspended" | "suspending" | "resuming" | "error")
        )
    {
        return None;
    }
    Some((dir, format!("nct6798@{name}")))
}

pub(crate) fn probe(kernel: &Linux, minimum_pump: u32) -> Vec<Port> {
    let identity = kernel.identity();
    let Some(board) = identity.board_model else {
        return vec![];
    };
    let ports = layout(&board);
    if ports.is_empty() || !matches!(identity.chassis, Some(3..=7 | 15 | 16 | 24)) {
        return vec![];
    }
    let Some(vendor) = identity.board_vendor.filter(|v| {
        matches!(
            v.to_ascii_uppercase().as_str(),
            "ASUSTEK COMPUTER INC." | "ASUSTEK COMPUTER INC" | "ASUS" | "ASUSTEK"
        )
    }) else {
        return vec![];
    };
    let Some((dir, controller)) = chip(kernel) else {
        return vec![];
    };
    let revision = identity.board_revision.unwrap_or_default();
    let bios = identity.bios.unwrap_or_default();
    ports
        .iter()
        .map(|&(index, header)| {
            let mode = number(&dir, &format!("pwm{index}_enable"));
            let pwm = number(&dir, &format!("pwm{index}"));
            let binding = Binding {
                model: board.clone(),
                vendor: vendor.clone(),
                revision: revision.clone(),
                bios: bios.clone(),
                controller: controller.clone(),
                index,
                selector: 0,
                source: String::new(),
                nodes: Vec::new(),
                temperatures: [0; 5],
            };
            let min = if header == Header::Pump {
                minimum_pump.max(1)
            } else {
                1
            };
            let curve = if mode == Some(5) && pwm.is_some_and(|n| n > 0) {
                inspect(&dir, binding, min)
            } else {
                None
            };
            Port {
                header,
                tach: format!("{controller}.fan{index}"),
                mode,
                pwm,
                curve,
            }
        })
        .collect()
}

fn inspect(dir: &Path, mut binding: Binding, minimum: u32) -> Option<Curve> {
    binding.nodes.clear();
    let index = binding.index;
    let key = format!("pwm{index}");
    if binding.bios.is_empty()
        || number::<u8>(dir, &format!("{key}_mode"))? != 1
        || number::<u8>(dir, &format!("{key}_enable"))? != 5
        || number::<u8>(dir, &key)? == 0
        || !healthy(dir, &format!("fan{index}_fault"))
        || !healthy(dir, &format!("fan{index}_alarm"))
        || !(minimum..65535).contains(&number::<u32>(dir, &format!("fan{index}_input"))?)
    {
        return None;
    }
    let selector = number::<u8>(dir, &format!("{key}_temp_sel"))?;
    let temp = format!("temp{selector}");
    if selector == 0
        || !healthy(dir, &format!("{temp}_fault"))
        || !healthy(dir, &format!("{temp}_alarm"))
        || !healthy(dir, &format!("{key}_weight_temp_sel"))
        || dir
            .join(format!("{key}_auto_point6_pwm"))
            .try_exists()
            .ok()?
    {
        return None;
    }
    binding.selector = selector;
    binding.source = read(dir.join(format!("{temp}_label")))?;
    let mut duty = [0; 4];
    let mut permitted = true;
    for n in 1..=5 {
        let point = format!("{key}_auto_point{n}");
        let t = number::<u32>(dir, &format!("{point}_temp"))?;
        if t % 1000 != 0 || !(1000..=127000).contains(&t) {
            return None;
        }
        binding.temperatures[n - 1] = (t / 1000) as u8;
        let file = format!("{point}_pwm");
        let value = number::<u8>(dir, &file)?;
        if n == 5 {
            if value != 255 {
                return None;
            }
            continue;
        }
        let path = dir.join(file);
        let meta = fs::symlink_metadata(&path).ok()?;
        binding.nodes.push((meta.dev(), meta.ino()));
        permitted &= meta.mode() & 0o222 != 0 && access(&path, Access::WRITE_OK).is_ok();
        duty[n - 1] = value;
    }
    let now = number::<i32>(dir, &format!("{temp}_input"))?;
    if !binding.temperatures.windows(2).all(|w| w[0] < w[1])
        || !(1..i32::from(binding.temperatures[4]) * 1000).contains(&now)
        || !valid_duty(&duty)
    {
        return None;
    }
    Some(Curve {
        binding,
        dir: dir.to_owned(),
        duty,
        permitted,
    })
}

pub(crate) fn valid_duty(duty: &[u8; 4]) -> bool {
    duty[0] > 0 && duty.windows(2).all(|w| w[0] <= w[1])
}

impl Curve {
    fn matches(&self, kernel: &Linux, minimum: u32) -> bool {
        let id = kernel.identity();
        let b = &self.binding;
        id.board_model.as_ref() == Some(&b.model)
            && id.board_vendor.as_ref() == Some(&b.vendor)
            && id.board_revision.as_deref().unwrap_or_default() == b.revision
            && id.bios.as_ref() == Some(&b.bios)
            && matches!(id.chassis, Some(3..=7 | 15 | 16 | 24))
            && chip(kernel).is_some_and(|(dir, chip)| dir == self.dir && chip == b.controller)
            && inspect(&self.dir, b.clone(), minimum).as_ref() == Some(self)
    }

    // nct6775_update_device caches configuration for 1.5s. Wait for a new
    // hardware read before trusting the baseline and after the last write.
    fn fresh(&self, kernel: &Linux, minimum: u32) -> bool {
        #[cfg(not(test))]
        std::thread::sleep(std::time::Duration::from_millis(1650));
        self.matches(kernel, minimum)
    }

    pub fn set(
        &self,
        kernel: &Linux,
        desired: [u8; 4],
        minimum: u32,
        restore: bool,
        before_write: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if !self.permitted
            || !valid_duty(&desired)
            || self
                .duty
                .iter()
                .zip(desired)
                .any(|(&a, b)| if restore { b > a } else { b < a })
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.fresh(kernel, minimum) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut before_write = Some(before_write);
        let mut current = self.clone();
        // Raise hottest points first, restore coolest first. Every intermediate
        // curve is monotonic, never below the recorded hardware baseline.
        for k in 0..4 {
            let i = if restore { k } else { 3 - k };
            if desired[i] == current.duty[i] {
                continue;
            }
            let path =
                current
                    .dir
                    .join(format!("pwm{}_auto_point{}_pwm", self.binding.index, i + 1));
            let mut out = fs::OpenOptions::new()
                .write(true)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(path)?;
            let meta = out.metadata()?;
            if (meta.dev(), meta.ino()) != self.binding.nodes[i]
                || !current.matches(kernel, minimum)
            {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            // The recovery record is needed only once a write is possible.
            if let Some(begin) = before_write.take() {
                begin()?;
                if !current.matches(kernel, minimum) {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
            }
            let line = format!("{}\n", desired[i]);
            if out.write(line.as_bytes())? != line.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            current.duty[i] = desired[i];
            if !current.matches(kernel, minimum) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if !current.fresh(kernel, minimum) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }
}

impl Binding {
    pub fn same_layout(&self, other: &Self) -> bool {
        // Sysfs nodes get new inodes on reboot. Never use this weaker
        // comparison to authorize a restore or carry a curve across boots.
        let mut layout = self.clone();
        layout.nodes.clone_from(&other.nodes);
        layout == *other
    }

    pub fn generation(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        self.hash(&mut hash);
        hash.finish()
    }
}
