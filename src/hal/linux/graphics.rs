//! Inspect cached identities only during probe. Connector and process checks
//! are reserved for requests, never part of the telemetry loop.
mod process;
use super::{Linux, basename, link, read};
pub(crate) use process::clients;
use std::time::{Duration, Instant};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Eq, PartialEq)]
struct Card {
    path: PathBuf,
    vendor: String,
    driver: String,
    model: String,
    boot: bool,
    inode: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Cards {
    cards: BTreeMap<String, Card>,
    nodes: BTreeMap<String, String>,
    devices: BTreeMap<(u32, u32), String>,
}

fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect()
}

fn indexed(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn pci_address(id: &str) -> bool {
    id.len() == 12
        && id.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b':',
            10 => b == b'.',
            11 => (b'0'..=b'7').contains(&b),
            _ => b.is_ascii_hexdigit(),
        })
}

impl Linux {
    /// Resolve PCI identities from the distribution's local database without
    /// loading a graphics library, opening a render node or querying a driver.
    pub(crate) fn gpu_name(&self, vendor: &str, device: &str) -> Option<String> {
        use std::io::{BufRead, BufReader, Read};

        let vendor = vendor.strip_prefix("0x")?;
        let device = device.strip_prefix("0x")?;
        let file = ["hwdata", "misc", "pci"].into_iter().find_map(|dir| {
            fs::File::open(self.root.join("usr/share").join(dir).join("pci.ids")).ok()
        })?;
        let mut matched = false;
        for line in BufReader::new(file.take(8 << 20))
            .lines()
            .map_while(Result::ok)
        {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if !line.starts_with('\t') {
                if matched {
                    break;
                }
                matched = line
                    .split_whitespace()
                    .next()
                    .is_some_and(|id| id.eq_ignore_ascii_case(vendor));
            } else if matched
                && !line.starts_with("\t\t")
                && let Some((id, name)) = line[1..].split_once(char::is_whitespace)
                && id.eq_ignore_ascii_case(device)
            {
                let name = name.trim();
                return (!name.is_empty() && name.len() <= 192 && !name.contains(char::is_control))
                    .then(|| name.to_owned());
            }
        }
        None
    }
}

/// AMDGPU exposes these from its cached VRAM manager. Require an
/// identified VRAM vendor to avoid treating an APU's UMA as dedicated.
pub(super) fn amdgpu_vram(path: &Path) -> Option<u64> {
    if read(path.join("mem_info_vram_vendor"))?.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let bytes = read(path.join("mem_info_vram_total"))?.parse().ok()?;
    (1..=1 << 40).contains(&bytes).then_some(bytes)
}

fn internal_device(root: &Path, device: &Path) -> Option<bool> {
    let devices = root.join("sys/devices");
    device.strip_prefix(&devices).ok()?;
    for parent in device.ancestors().take_while(|p| *p != devices) {
        for (name, safe) in [
            ("external_facing", "0"),
            ("untrusted", "0"),
            ("removable", "fixed"),
        ] {
            let path = parent.join(name);
            if path.try_exists().ok()? && read(path)? != safe {
                return Some(false);
            }
        }
    }
    Some(true)
}

impl Cards {
    pub(super) fn load(kernel: &Linux) -> Option<Self> {
        let root = &kernel.root;
        let drm = root.join("sys/class/drm");
        let mut cards = BTreeMap::new();
        let mut nodes = BTreeMap::new();
        let mut devices = BTreeMap::new();
        let mut locations = BTreeSet::new();
        for node in entries(&drm).ok()? {
            let name = basename(&node)?;
            let primary = indexed(name, "card");
            if !primary && !indexed(name, "renderD") && !indexed(name, "controlD") {
                continue;
            }
            let path = node.join("device").canonicalize().ok()?;
            let id = basename(&path)?;
            if !pci_address(id) {
                return None;
            }
            let dev = read(node.join("dev"))?;
            let (major, minor) = dev.split_once(':')?;
            let pair = (major.parse().ok()?, minor.parse().ok()?);
            if pair.0 != 226 || devices.insert(pair, id.to_owned()).is_some() {
                return None;
            }
            nodes.insert(name.to_owned(), id.to_owned());
            if !primary {
                continue;
            }
            let vendor = read(path.join("vendor"))?;
            let driver = link(&path.join("driver"))?;
            if !internal_device(root, &path)?
                || !matches!(
                    (vendor.as_str(), driver.as_str()),
                    ("0x8086", "i915" | "xe")
                        | ("0x1002", "amdgpu")
                        | ("0x10de", "nvidia" | "nouveau")
                )
                || !locations.insert(path.clone())
            {
                return None;
            }
            let boot = match read(path.join("boot_vga")).as_deref() {
                Some("1") => true,
                Some("0") => false,
                // 3D controllers do not necessarily have a boot_vga file.
                None if read(path.join("class"))?.starts_with("0x0302") => false,
                _ => return None,
            };
            let model = read(path.join("device"))?;
            let inode = path.metadata().ok()?.ino();
            cards.insert(
                id.to_owned(),
                Card {
                    vendor,
                    driver,
                    model,
                    boot,
                    inode,
                    path,
                },
            );
        }
        if !(1..=2).contains(&cards.len()) || nodes.values().any(|id| !cards.contains_key(id)) {
            return None;
        }
        Some(Self {
            cards,
            nodes,
            devices,
        })
    }

    // Include unbound and non-DRM display devices in the safety decision.
    // This full inventory runs only on requests, never in the monitoring loop.
    fn complete(&self, kernel: &Linux) -> Option<bool> {
        let mut display = BTreeSet::new();
        for entry in entries(&kernel.root.join("sys/bus/pci/devices")).ok()? {
            let class = read(entry.join("class"))?;
            if u32::from_str_radix(class.strip_prefix("0x")?, 16).ok()? >> 16 == 3 {
                display.insert(entry.canonicalize().ok()?);
            }
        }
        Some(
            display.len() == self.cards.len()
                && self.cards.values().all(|c| display.contains(&c.path)),
        )
    }

    pub(super) fn compatible(&self, next: &Self, owner: &str) -> bool {
        self.cards.get(owner) == next.cards.get(owner)
            && (self.cards.len() == 1 || next.cards.len() == 1 || self.cards == next.cards)
    }

    pub(super) fn count(&self) -> usize {
        self.cards.len()
    }

    fn vendor_ids<'a>(&'a self, vendor: &'a str) -> impl Iterator<Item = &'a String> {
        self.cards
            .iter()
            .filter_map(move |(id, c)| (c.vendor == vendor).then_some(id))
    }

    // Boot VGA distinguishes the integrated display owner from the offload
    // card on hybrid systems, including machines with two AMD GPUs.
    pub(super) fn roles(&self, mode: &str) -> Option<(&str, Option<&str>)> {
        let (owner, primary) = self.cards.iter().find(|(_, c)| c.boot)?;
        let other = self.cards.iter().find(|(id, _)| *id != owner);
        if other.is_some_and(|(_, c)| c.boot) {
            return None;
        }
        let integrated = |c: &Card| matches!(c.vendor.as_str(), "0x8086" | "0x1002");
        let discrete = |c: &Card| matches!(c.vendor.as_str(), "0x10de" | "0x1002");
        if mode == "discrete" {
            if discrete(primary) && other.is_none_or(|(_, c)| integrated(c)) {
                return Some((owner, Some(owner)));
            }
        } else if integrated(primary)
            && other.is_none_or(|(_, c)| discrete(c))
            && (mode == "eco" || other.is_some())
        {
            return Some((owner, other.map(|(id, _)| id.as_str())));
        }
        None
    }

    pub(super) fn runtime(&self, id: &str) -> Option<String> {
        read(self.cards.get(id)?.path.join("power/runtime_status"))
    }

    pub(super) fn panel(&self, kernel: &Linux, owner: &str) -> Option<String> {
        if self.runtime(owner)?.as_str() != "active" || !self.complete(kernel)? {
            return None;
        }
        let mut active = None;
        for dir in entries(&kernel.root.join("sys/class/drm")).ok()? {
            let name = basename(&dir)?;
            // The class also contains privacy_screen-<provider> devices.
            if name.starts_with("privacy_screen-") {
                continue;
            }
            let Some((card, connector)) = name.split_once('-') else {
                continue;
            };
            if !indexed(card, "card") {
                return None;
            }
            let address = self.nodes.get(card)?;
            let internal = ["eDP-", "LVDS-", "DSI-"]
                .iter()
                .any(|p| indexed(connector, p));
            match (
                read(dir.join("status"))?.as_str(),
                read(dir.join("enabled"))?.as_str(),
            ) {
                ("connected", "enabled") if internal && address == owner && active.is_none() => {
                    let dpms = dir.join("dpms");
                    if dpms.try_exists().ok()? && read(dpms)? != "On" {
                        return None;
                    }
                    active = Some(name.to_owned());
                }
                ("disconnected", "disabled") => (),
                // Also reject connected, inactive external screens and unknown DP-MST.
                _ => return None,
            }
        }
        active
    }
}

impl Cards {
    pub(super) fn route(
        &self,
        kernel: &Linux,
        mode: &str,
        disable: bool,
    ) -> Result<String, &'static str> {
        let (owner, discrete) = self
            .roles(mode)
            .ok_or("Cannot distinguish integrated and discrete GPUs")?;
        if let Some(gpu) = discrete {
            match self.runtime(gpu).as_deref() {
                Some("suspended") => (),
                Some("active") if !disable => (),
                Some("active") => return Err("Wait for the discrete GPU to enter runtime suspend"),
                _ => return Err("Cannot verify discrete GPU runtime state"),
            }
        }
        self.panel(kernel, owner)
            .ok_or("An external display is attached or the active internal panel is unverified")
    }

    // Validate both before and after the potentially long process scan. The
    // vendor driver must also recheck its own channels before issuing a command.
    pub(super) fn preflight(
        &self,
        kernel: &Linux,
        mode: &str,
        desired: &str,
        start: Instant,
        unchanged: impl Fn() -> bool,
    ) -> Result<(&str, String), &'static str> {
        let (owner, discrete) = self
            .roles(mode)
            .ok_or("Cannot distinguish integrated and discrete GPUs")?;
        let check = || {
            if !unchanged() {
                return Err("GPU, controller or power state changed since the preview");
            }
            self.route(kernel, mode, desired == "eco")
        };
        let panel = check()?;
        // In discrete mode the compositor owns the panel. Going back to Hybrid
        // schedules next-boot routing without interrupting the current display.
        if self
            .in_use(kernel, discrete)
            .map_err(|_| "Cannot verify GPU users. Check process access permissions")?
            && mode != "discrete"
        {
            return Err(
                "A process is using the discrete GPU. Close GPU applications and try again",
            );
        }
        if check()? != panel {
            return Err("Internal panel routing changed during preflight");
        }
        if start.elapsed() >= Duration::from_secs(1) {
            return Err("GPU preflight expired before the change");
        }
        Ok((owner, panel))
    }
}
