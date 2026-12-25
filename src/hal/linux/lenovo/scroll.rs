//! Read-only matching of KWin devices to the kernel's built-in pointing stick.
//! No event device is opened. A sysfs name alone is not a stable identity.
use super::{Linux, Setting, basename, files, internal_pointer, node, read};
use std::{os::unix::fs::MetadataExt, path::Path};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Stick {
    pub(crate) event: String,
    pub(crate) name: String,
    pub(crate) vendor: u32,
    pub(crate) product: u32,
    pub(crate) driver: String,
    pub(crate) inhibited_ino: u64,
    event_node: (u64, u64),
}

fn numbered(path: &Path, prefix: &str) -> bool {
    basename(path)
        .and_then(|name| name.strip_prefix(prefix))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

impl Linux {
    pub(crate) fn scroll_stick(&self) -> Option<Stick> {
        if !self.is_thinkpad() {
            return None;
        }
        let class = self.root.join("sys/class/input");
        let inputs = files(&class);
        let mut sticks = inputs.iter().filter_map(|dir| {
            if !numbered(dir, "input") {
                return None;
            }
            let (kind, driver) = internal_pointer(dir)?;
            (kind == Setting::TrackPoint).then_some((dir, driver))
        });
        let (dir, driver) = sticks.next()?;
        if sticks.next().is_some() || read(dir.join("inhibited"))? != "0" {
            return None;
        }
        let name = read(dir.join("name"))?;
        // KWin groups persistent settings by vendor/product/name. Avoid a
        // second pointer with an indistinguishable name, even on another bus.
        if inputs.iter().any(|other| {
            other != dir
                && numbered(other, "input")
                && read(other.join("name")).as_ref() == Some(&name)
        }) {
            return None;
        }
        let real = dir.canonicalize().ok()?;
        let mut events = files(dir)
            .into_iter()
            .filter(|path| numbered(path, "event"));
        let entry = events.next()?;
        let event = basename(&entry)?;
        let route = class.join(event);
        if events.next().is_some()
            || !real.starts_with(self.root.join("sys/devices"))
            || route.canonicalize().ok()? != real.join(event)
            || route.join("device").canonicalize().ok()? != real
        {
            return None;
        }
        let metadata = route.metadata().ok()?;
        let id = |file: &str| {
            u16::from_str_radix(&read(dir.join(file))?, 16)
                .ok()
                .map(u32::from)
        };
        Some(Stick {
            event: event.into(),
            name,
            driver,
            vendor: id("id/vendor")?,
            product: id("id/product")?,
            inhibited_ino: node(&dir.join("inhibited"))?.1,
            event_node: (metadata.dev(), metadata.ino()),
        })
    }
}
