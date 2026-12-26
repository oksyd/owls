//! ACPI battery hooks, restricted to known laptop families. A slot is only
//! a routing name. The physical parent, pack and sysfs nodes must still match.
use super::{Linux, basename, read};
use rustix::fs::{Access, Mode, OFlags, access, open};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const START: &str = "charge_control_start_threshold";
const END: &str = "charge_control_end_threshold";
const BEHAVIOUR: &str = "charge_behaviour";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Driver {
    ThinkPad,
    Asus,
}

fn driver(sys: &Path) -> Option<Driver> {
    let dmi = sys.join("class/dmi/id");
    if !matches!(
        read(dmi.join("chassis_type"))?.parse::<u8>().ok(),
        Some(8..=10 | 14 | 30..=32)
    ) {
        return None;
    }
    let (driver, family, binding) =
        match read(dmi.join("sys_vendor"))?.to_ascii_lowercase().as_str() {
            "lenovo" => (Driver::ThinkPad, "thinkpad", "thinkpad_acpi"),
            "asustek computer inc." | "asus" => (Driver::Asus, "rog", "asus-nb-wmi"),
            _ => return None,
        };
    let matches_family = ["product_family", "product_version", "product_name"]
        .iter()
        .filter_map(|key| read(dmi.join(key)))
        .any(|name| {
            name.split([' ', '_', '-'])
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case(family))
        });
    let path = sys.join("devices/platform").join(binding).join("driver");
    let matched_code = driver == Driver::Asus
        && read(dmi.join("product_name"))
            .zip(read(dmi.join("board_name")))
            .is_some_and(|(product, board)| crate::hal::rog_product_code(&product, &board));
    ((matches_family || matched_code)
        && path.canonicalize().ok()? == sys.join("bus/platform/drivers").join(binding))
    .then_some(driver)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Node(u64, u64);

impl Node {
    fn of(meta: &Metadata) -> Self {
        Self(meta.dev(), meta.ino())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Attribute {
    node: Node,
    writable: bool,
}

impl Attribute {
    fn node(path: &Path) -> Option<Self> {
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return None;
        }
        Some(Self {
            node: Node::of(&meta),
            writable: !meta.permissions().readonly() && access(path, Access::WRITE_OK).is_ok(),
        })
    }

    fn inspect(path: &Path) -> Option<(Self, u8)> {
        Some((Self::node(path)?, read(path)?.parse().ok()?))
    }
}

// thinkpad_acpi charge_behaviour_show uses the power_supply ABI. Only the
// bracketed mode is active. A forced discharge must never be interrupted or
// started by Owls, even if the driver also advertises auto and inhibit-charge.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Behaviour {
    pub(crate) paused: Option<bool>,
    pub(crate) switchable: bool,
    attr: Option<Attribute>,
    force_available: bool,
}

impl Behaviour {
    fn inspect(directory: &Path) -> Option<Self> {
        let path = directory.join(BEHAVIOUR);
        if path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            return None;
        }
        let mut result = Self {
            attr: Attribute::node(&path),
            ..Self::default()
        };
        if let Some(value) = result.attr.and_then(|_| read(&path)) {
            let choices = value.strip_suffix(" force-discharge").unwrap_or(&value);
            result.force_available = choices != value;
            (result.paused, result.switchable) = match choices {
                "[auto]" => (Some(false), false),
                "[auto] inhibit-charge" => (Some(false), true),
                "auto [inhibit-charge]" => (Some(true), true),
                _ => (None, false),
            };
        }
        Some(result)
    }

    pub(crate) fn writable(self) -> bool {
        self.switchable && self.attr.is_some_and(|attr| attr.writable)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) start: Option<u8>,
    pub(crate) end: u8,
}

impl Limits {
    // thinkpad_acpi.c: tpacpi_battery_store accepts 0..99 / 1..100.
    // asus-wmi.c: charge_control_end_threshold_store accepts 0..100.
    // Owls additionally requires a nonzero end and a strictly lower start.
    fn valid(self) -> bool {
        (1..=100).contains(&self.end) && self.start.is_none_or(|v| v < self.end)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Pack {
    slot: String,
    model: String,
    directory: PathBuf,
    parent: Node,
    device: Node,
    serial: u64,
    identity: [u8; 32],
    behaviour: Option<Behaviour>,
    start: Option<Attribute>,
    end: Attribute,
    limits: Limits,
}

// Process-local generation tags invalidate stale previews. The serial itself
// must never enter a snapshot, error, log, profile, or persisted identifier.
static GENERATIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

// A restart discards GENERATIONS and sysfs recreates inodes at boot. The
// recovery journal uses this separate digest, never the public generation.
fn identity(slot: &str, acpi: &str, maker: &str, model: &str, serial: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"owls/linux/acpi-battery/v1");
    for field in [slot, acpi, maker, model, serial] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    hash.finalize().into()
}

fn pack(sys: &Path, path: &Path, driver: Driver) -> Option<Pack> {
    let slot = basename(path)?;
    if !matches!(
        (driver, slot),
        (Driver::ThinkPad, "BAT0" | "BAT1") | (Driver::Asus, "BAT0" | "BAT1" | "BATC" | "BATT")
    ) {
        return None;
    }
    let directory = path.canonicalize().ok()?;
    let parent = directory.join("device").canonicalize().ok()?;
    if !parent.starts_with(sys.join("devices"))
        || !basename(&parent)?.starts_with("PNP0C0A:")
        || directory != parent.join("power_supply").join(slot)
        || read(directory.join("present"))? != "1"
    {
        return None;
    }
    // Older kernels bind an ACPI driver directly. Newer kernels bind the
    // platform device represented by the ACPI node's physical_node link.
    let direct = parent.join("driver").canonicalize().ok();
    let bound = match direct {
        Some(path) => path == sys.join("bus/acpi/drivers/battery"),
        None => {
            parent.join("physical_node/driver").canonicalize().ok()?
                == sys.join("bus/platform/drivers/acpi-battery")
        }
    };
    if !bound {
        return None;
    }
    let serial = read(directory.join("serial_number"))?;
    let normalized = serial.to_ascii_lowercase();
    let identifier = normalized.strip_prefix("0x").unwrap_or(&normalized);
    if identifier
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .all(|b| b == b'0')
        || identifier.bytes().all(|b| b == b'f')
        || matches!(
            normalized.as_str(),
            "unknown"
                | "none"
                | "n/a"
                | "not specified"
                | "default string"
                | "to be filled by o.e.m."
        )
    {
        return None;
    }
    let (end, upper) = Attribute::inspect(&directory.join(END))?;
    let (start, lower) = match driver {
        Driver::ThinkPad => {
            let (attr, value) = Attribute::inspect(&directory.join(START))?;
            (Some(attr), Some(value))
        }
        Driver::Asus if !directory.join(START).try_exists().ok()? => (None, None),
        _ => return None,
    };
    let limits = Limits {
        start: lower,
        end: upper,
    };
    if !limits.valid() {
        return None;
    }
    let model = read(directory.join("model_name"))?;
    let maker = read(directory.join("manufacturer")).unwrap_or_default();
    let behaviour = match driver {
        Driver::ThinkPad => Behaviour::inspect(&directory),
        Driver::Asus => None,
    };
    Some(Pack {
        slot: slot.into(),
        identity: identity(slot, basename(&parent)?, &maker, &model, &serial),
        model,
        parent: Node::of(&parent.metadata().ok()?),
        device: Node::of(&directory.metadata().ok()?),
        serial: GENERATIONS.hash_one(serial),
        behaviour,
        directory,
        start,
        end,
        limits,
    })
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Channel {
    pub(crate) driver: Driver,
    pack: Pack,
    peer: Option<Pack>,
}

pub(crate) fn channels(kernel: &Linux) -> Option<Vec<Channel>> {
    let sys = kernel.root.join("sys");
    let driver = driver(&sys)?;
    let mut packs = Vec::new();
    for entry in fs::read_dir(sys.join("class/power_supply")).ok()? {
        let path = entry.ok()?.path();
        if read(path.join("type"))? != "Battery" {
            continue;
        }
        let scope = path.join("scope");
        if scope.try_exists().ok()? {
            match read(scope)?.as_str() {
                "Device" => continue,
                "System" => {}
                _ => return None,
            }
        }
        packs.push(pack(&sys, &path, driver)?);
    }
    match packs.as_slice() {
        [only] => Some(vec![Channel {
            driver,
            pack: only.clone(),
            peer: None,
        }]),
        [a, b]
            if driver == Driver::ThinkPad
                && a.slot != b.slot
                && a.parent != b.parent
                && a.serial != b.serial =>
        {
            Some(vec![
                Channel {
                    driver,
                    pack: a.clone(),
                    peer: Some(b.clone()),
                },
                Channel {
                    driver,
                    pack: b.clone(),
                    peer: Some(a.clone()),
                },
            ])
        }
        // ASUS exposes a single system-wide RSOC operation with no slot selector.
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Invalid,
    Denied,
    Changed,
    Write,
    Unverified,
    Partial,
}

impl Channel {
    pub(crate) fn slot(&self) -> &str {
        &self.pack.slot
    }

    pub(crate) fn model(&self) -> &str {
        &self.pack.model
    }

    pub(crate) fn limits(&self) -> Limits {
        self.pack.limits
    }

    pub(crate) fn behaviour(&self) -> Option<Behaviour> {
        self.pack.behaviour
    }

    pub(crate) fn identity(&self, kernel: &Linux) -> Option<String> {
        use std::fmt::Write;
        if !self.distinct(self.limits()) || !self.current(kernel) {
            return None;
        }
        // ASUS only reports a driver cache. Do not reuse a cached limit
        // across driver removal or replacement of the ACPI threshold node.
        let digest = match self.driver {
            Driver::ThinkPad => self.pack.identity,
            Driver::Asus => {
                let mut hash = Sha256::new();
                hash.update(b"owls/linux/asus-cache/v1");
                hash.update(self.pack.identity);
                for Node(dev, ino) in [self.pack.device, self.pack.end.node] {
                    hash.update(dev.to_le_bytes());
                    hash.update(ino.to_le_bytes());
                }
                hash.finalize().into()
            }
        };
        let mut key = String::with_capacity(64);
        for byte in digest {
            write!(key, "{byte:02x}").ok()?;
        }
        Some(key)
    }

    pub(crate) fn generation(&self) -> u64 {
        let p = &self.pack;
        GENERATIONS.hash_one((
            self.driver,
            p.parent,
            p.device,
            &p.identity,
            self.peer.as_ref().map(|peer| (&peer.identity, peer.device)),
            p.behaviour
                .map(|b| (b.attr, b.switchable, b.force_available)),
            p.start,
            p.end,
        ))
    }

    pub(crate) fn permitted(&self, pair: bool) -> bool {
        self.behaviour().is_none_or(|mode| mode.paused.is_some())
            && self.pack.end.writable
            && (!pair || self.pack.start.is_some_and(|a| a.writable))
    }

    // thinkpad_acpi.c: tpacpi_battery_show and _store may map both slots to
    // the primary. The addressing flag is private. Never probe it by writing.
    pub(crate) fn distinct(&self, limits: Limits) -> bool {
        self.peer.as_ref().is_none_or(|p| p.limits != limits)
    }

    fn current(&self, kernel: &Linux) -> bool {
        channels(kernel).is_some_and(|bank| bank.contains(self))
    }

    pub(crate) fn pause(&self, kernel: &Linux, paused: bool) -> Result<(), Error> {
        self.pause_with(kernel, paused, |attr, command| {
            self.write_node(kernel, BEHAVIOUR, attr, command)
        })
    }

    fn pause_with(
        &self,
        kernel: &Linux,
        paused: bool,
        write: impl FnOnce(Attribute, &str) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mode = self.behaviour().ok_or(Error::Invalid)?;
        if !mode.writable() || self.driver != Driver::ThinkPad {
            return Err(Error::Denied);
        }
        if !self.distinct(self.limits()) || !self.current(kernel) {
            return Err(Error::Changed);
        }
        if mode.paused == Some(paused) {
            return Ok(());
        }
        if paused && kernel.power().0 != Some(true) {
            return Err(Error::Changed);
        }
        let command = if paused { "inhibit-charge\n" } else { "auto\n" };
        if let Err(error) = write(mode.attr.ok_or(Error::Denied)?, command) {
            // The driver also validates after issuing the firmware command.
            // An error from store() does not prove the old mode stayed active.
            return Err(if error == Error::Write && !self.current(kernel) {
                Error::Unverified
            } else {
                error
            });
        }
        let mut expected = self.clone();
        expected.pack.behaviour = Some(Behaviour {
            paused: Some(paused),
            ..mode
        });
        // Closing the driver command successfully is insufficient. Both the
        // active bracket and all thresholds, peers and inode bindings must agree.
        if !expected.current(kernel) {
            return Err(Error::Unverified);
        }
        Ok(())
    }

    pub(crate) fn apply(&self, kernel: &Linux, desired: Limits) -> Result<(), Error> {
        self.apply_with(kernel, desired, Self::write_one)
    }

    fn apply_with(
        &self,
        kernel: &Linux,
        desired: Limits,
        mut write: impl FnMut(&Self, &Linux, Limits) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let old = self.limits();
        if !desired.valid() || old.start.is_some() != desired.start.is_some() {
            return Err(Error::Invalid);
        }
        if !self.permitted(old.start != desired.start) {
            return Err(Error::Denied);
        }
        if !self.distinct(old) || !self.distinct(desired) || !self.current(kernel) {
            return Err(Error::Changed);
        }
        if old == desired {
            return Ok(());
        }
        let mut step = |from: &Self, next: Limits| {
            write(from, kernel, next)?;
            let mut expected = from.clone();
            expected.pack.limits = next;
            if !expected.current(kernel) {
                return Err(Error::Unverified);
            }
            Ok(expected)
        };
        if old.start == desired.start || old.end == desired.end {
            return step(self, desired).map(drop);
        }

        // Either direction may require changing the other endpoint first.
        // Never pass through a reversed interval or an ambiguous dual slot.
        let middle = [
            Limits {
                start: desired.start,
                ..old
            },
            Limits {
                end: desired.end,
                ..old
            },
        ]
        .into_iter()
        .find(|v| v.valid() && self.distinct(*v))
        .ok_or(Error::Changed)?;
        let changed = step(self, middle)?;
        if let Err(error) = step(&changed, desired) {
            // Restore only our first verified change. The same node, peer and
            // both expected values must still be present for this to succeed.
            step(&changed, old).map_err(|_| Error::Partial)?;
            return Err(error);
        }
        Ok(())
    }

    fn write_one(&self, kernel: &Linux, desired: Limits) -> Result<(), Error> {
        let p = &self.pack;
        let (name, attr, value) = if p.limits.end != desired.end {
            (END, p.end, desired.end)
        } else {
            (
                START,
                p.start.ok_or(Error::Invalid)?,
                desired.start.ok_or(Error::Invalid)?,
            )
        };
        self.write_node(kernel, name, attr, &format!("{value}\n"))
    }

    fn write_node(
        &self,
        kernel: &Linux,
        name: &str,
        attr: Attribute,
        cmd: &str,
    ) -> Result<(), Error> {
        let fd = open(
            self.pack.directory.join(name),
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| match std::io::Error::from(e).kind() {
            ErrorKind::PermissionDenied => Error::Denied,
            ErrorKind::NotFound => Error::Changed,
            _ => Error::Write,
        })?;
        let mut handle = File::from(fd);
        if Node::of(&handle.metadata().map_err(|_| Error::Changed)?) != attr.node
            || !self.current(kernel)
        {
            return Err(Error::Changed);
        }
        // Exactly one sysfs command. A short write must not be retried.
        if handle.write(cmd.as_bytes()).map_err(|_| Error::Write)? != cmd.len() {
            return Err(Error::Unverified);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    pub(crate) struct Tree(TempDir);

    impl Tree {
        pub(crate) fn new(driver: Driver) -> Self {
            let tree = Self(tempfile::tempdir().unwrap());
            let sys = tree.sys();
            let dmi = sys.join("class/dmi/id");
            fs::create_dir_all(&dmi).unwrap();
            let (vendor, family, binding) = match driver {
                Driver::ThinkPad => ("LENOVO", "ThinkPad T", "thinkpad_acpi"),
                Driver::Asus => ("ASUSTeK COMPUTER INC.", "ROG Strix", "asus-nb-wmi"),
            };
            fs::write(dmi.join("sys_vendor"), vendor).unwrap();
            fs::write(dmi.join("product_version"), family).unwrap();
            fs::write(dmi.join("chassis_type"), "10").unwrap();
            let attr = sys.join("devices/platform").join(binding);
            let driver = sys.join("bus/platform/drivers").join(binding);
            fs::create_dir_all(&attr).unwrap();
            fs::create_dir_all(&driver).unwrap();
            symlink(driver, attr.join("driver")).unwrap();
            tree
        }

        fn sys(&self) -> PathBuf {
            self.0.path().join("sys")
        }

        pub(crate) fn kernel(&self) -> Linux {
            Linux::from_root(self.0.path())
        }

        pub(crate) fn ac(&self, online: bool) {
            let ac = self.sys().join("class/power_supply/AC");
            fs::create_dir_all(&ac).unwrap();
            fs::write(ac.join("type"), "Mains").unwrap();
            fs::write(ac.join("online"), if online { "1" } else { "0" }).unwrap();
        }

        pub(crate) fn add(&self, slot: &str, start: Option<u8>, end: u8) -> PathBuf {
            let sys = self.sys();
            let class = sys.join("class/power_supply");
            fs::create_dir_all(&class).unwrap();
            let index = fs::read_dir(&class).unwrap().count();
            let acpi = sys.join(format!("devices/LNXSYSTM:00/PNP0C0A:{index:02}"));
            let directory = acpi.join("power_supply").join(slot);
            let driver = sys.join("bus/acpi/drivers/battery");
            fs::create_dir_all(&directory).unwrap();
            fs::create_dir_all(&driver).unwrap();
            symlink(driver, acpi.join("driver")).unwrap();
            symlink(acpi, directory.join("device")).unwrap();
            symlink(&directory, class.join(slot)).unwrap();
            fs::write(directory.join("type"), "Battery").unwrap();
            fs::write(directory.join("present"), "1").unwrap();
            fs::write(directory.join("model_name"), "Pack").unwrap();
            fs::write(directory.join("serial_number"), format!("private-{index}")).unwrap();
            if let Some(start) = start {
                fs::write(directory.join(START), format!("{start}\n")).unwrap();
            }
            fs::write(directory.join(END), format!("{end}\n")).unwrap();
            directory
        }
    }

    fn pair(start: u8, end: u8) -> Limits {
        Limits {
            start: Some(start),
            end,
        }
    }

    #[test]
    fn pause_and_resume_use_one_command_and_verify_the_drivers_selected_mode() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let kernel = tree.kernel();
        let path = dir.join(BEHAVIOUR);
        let automatic = "[auto] inhibit-charge force-discharge\n";
        let inhibited = "auto [inhibit-charge] force-discharge\n";
        fs::write(&path, automatic).unwrap();
        let initial = channels(&kernel).unwrap().remove(0);
        assert_eq!(initial.pause(&kernel, true), Err(Error::Changed));
        tree.ac(true);
        for (paused, command, readback) in [
            (true, "inhibit-charge\n", inhibited),
            (false, "auto\n", automatic),
        ] {
            let control = channels(&kernel).unwrap().remove(0);
            assert_eq!(control.generation(), initial.generation());
            assert_eq!(control.behaviour().unwrap().paused, Some(!paused));
            // A regular file lacks the kernel's sysfs store/show conversion.
            // Model only that conversion, using the real checked write path.
            control
                .pause_with(&kernel, paused, |attr, cmd| {
                    assert_eq!(cmd, command);
                    control.write_node(&kernel, BEHAVIOUR, attr, cmd)?;
                    assert!(fs::read_to_string(&path).unwrap().starts_with(command));
                    fs::write(&path, readback).unwrap();
                    Ok(())
                })
                .unwrap();
            tree.ac(false);
        }
        assert!(initial.current(&kernel));
        assert!(initial.limits() == pair(40, 80));
    }

    #[test]
    fn pause_rejects_an_unchanged_or_unverifiable_readback_and_a_swapped_peer() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let peer = tree.add("BAT1", Some(45), 75);
        tree.ac(true);
        let kernel = tree.kernel();
        let path = dir.join(BEHAVIOUR);
        fs::write(&path, "[auto] inhibit-charge").unwrap();
        let control = channels(&kernel)
            .unwrap()
            .into_iter()
            .find(|c| c.slot() == "BAT0")
            .unwrap();
        assert_eq!(
            control.pause_with(&kernel, true, |_, _| Ok(())),
            Err(Error::Unverified)
        );
        let failed = control.pause_with(&kernel, true, |_, _| {
            fs::write(&path, "auto [inhibit-charge]").unwrap();
            Err(Error::Write)
        });
        assert_eq!(failed, Err(Error::Unverified));
        fs::write(&path, "[auto] inhibit-charge").unwrap();
        let result = control.pause_with(&kernel, true, |_, _| {
            fs::write(&path, "auto [inhibit-charge]").unwrap();
            fs::write(peer.join("serial_number"), "replacement").unwrap();
            Ok(())
        });
        assert_eq!(result, Err(Error::Unverified));
        assert!(control.identity(&kernel).is_none());
        assert_eq!(read(&path).unwrap(), "auto [inhibit-charge]");
    }

    #[test]
    fn requires_laptop_family_driver_system_scope_and_unique_pack_identity() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let dmi = tree.sys().join("class/dmi/id");
        for (file, bad) in [
            (dmi.join("chassis_type"), "3"),
            (dmi.join("product_version"), "ThinkPadClone"),
            (dmi.join("sys_vendor"), "Other"),
            (dir.join("serial_number"), "00000"),
            (dir.join("serial_number"), "0x0000"),
            (dir.join("serial_number"), "FFFFFF"),
            (dir.join("present"), "0"),
            (dir.join(START), "80"),
            (dir.join(END), "101"),
        ] {
            let old = fs::read(&file).unwrap();
            fs::write(&file, bad).unwrap();
            assert!(channels(&tree.kernel()).is_none());
            fs::write(file, old).unwrap();
        }
        fs::write(dir.join("scope"), "Device").unwrap();
        assert!(channels(&tree.kernel()).is_none());
        fs::write(dir.join("scope"), "System").unwrap();
        assert!(channels(&tree.kernel()).is_some());
        fs::remove_file(dir.join("device/driver")).unwrap();
        assert!(channels(&tree.kernel()).is_none());
        let platform = tree.sys().join("bus/platform/drivers/acpi-battery");
        fs::create_dir_all(&platform).unwrap();
        fs::create_dir(dir.join("device/physical_node")).unwrap();
        symlink(platform, dir.join("device/physical_node/driver")).unwrap();
        assert!(channels(&tree.kernel()).is_some());
        fs::remove_file(tree.sys().join("devices/platform/thinkpad_acpi/driver")).unwrap();
        assert!(channels(&tree.kernel()).is_none());
    }

    #[test]
    fn bound_to_both_attributes_and_peer_identity() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let peer = tree.add("BAT1", Some(50), 85);
        let kernel = tree.kernel();
        let before = channels(&kernel)
            .unwrap()
            .into_iter()
            .find(|c| c.slot() == "BAT0")
            .unwrap();
        fs::write(peer.join("serial_number"), "private-0").unwrap();
        assert!(channels(&kernel).is_none());
        fs::write(peer.join("serial_number"), "replacement").unwrap();
        assert_eq!(before.apply(&kernel, pair(45, 75)), Err(Error::Changed));
        fs::write(peer.join("serial_number"), "private-1").unwrap();
        fs::rename(dir.join(END), dir.join("old")).unwrap();
        fs::write(dir.join(END), "80\n").unwrap();
        assert_eq!(before.apply(&kernel, pair(45, 75)), Err(Error::Changed));
        assert_eq!(read(dir.join(START)).unwrap(), "40");
        fs::remove_file(dir.join(END)).unwrap();
        symlink(dir.join("old"), dir.join(END)).unwrap();
        assert!(channels(&kernel).is_none());
    }

    #[test]
    fn missing_or_rounded_readback_stops_the_pair_before_the_second_write() {
        let tree = Tree::new(Driver::ThinkPad);
        let dir = tree.add("BAT0", Some(40), 80);
        let kernel = tree.kernel();
        let channel = channels(&kernel).unwrap().remove(0);
        let mut attempts = 0;
        let result = channel.apply_with(&kernel, pair(55, 95), |_, _, _| {
            attempts += 1;
            fs::write(dir.join(START), "50\n").unwrap();
            Ok(())
        });
        assert_eq!(result, Err(Error::Unverified));
        assert_eq!(attempts, 1);
        assert_eq!(read(dir.join(END)).unwrap(), "80");
    }

    #[test]
    fn rollback_only_while_the_verified_intermediate_state_still_matches() {
        for conflict in [false, true] {
            let tree = Tree::new(Driver::ThinkPad);
            let dir = tree.add("BAT0", Some(40), 80);
            let kernel = tree.kernel();
            let channel = channels(&kernel).unwrap().remove(0);
            let desired = pair(85, 95);
            let result = channel.apply_with(&kernel, desired, |slot, linux, next| {
                if next == desired {
                    assert_eq!(read(dir.join(START)).unwrap(), "40");
                    assert_eq!(read(dir.join(END)).unwrap(), "95");
                    if conflict {
                        fs::write(dir.join(END), "90\n").unwrap();
                    }
                    return Err(Error::Write);
                }
                slot.write_one(linux, next)
            });
            assert_eq!(
                result,
                Err(if conflict {
                    Error::Partial
                } else {
                    Error::Write
                })
            );
            assert_eq!(
                read(dir.join(END)).unwrap(),
                if conflict { "90" } else { "80" }
            );
            assert_eq!(read(dir.join(START)).unwrap(), "40");
        }
    }
}
