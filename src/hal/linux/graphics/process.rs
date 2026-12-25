//! Explicit requests only. Do not initialize NVML, open device nodes,
//! query command lines, or signal applications.
use super::{Cards, Linux, entries};
use rustix::fs::{major, minor};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    time::{Duration, Instant},
};

pub(crate) struct Client {
    pub pid: u32,
    pub device: String,
    pub name: String,
}

fn unavailable() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn check_visibility(proc: &Path) -> io::Result<()> {
    let mounts = fs::read_to_string(proc.join("self/mountinfo"))?;
    let procfs = mounts
        .lines()
        .find(|m| m.split_whitespace().nth(4) == Some("/proc"))
        .ok_or_else(unavailable)?;
    if !procfs.contains(" - proc ")
        || procfs
            .split([',', ' '])
            .any(|s| s.starts_with("hidepid=") && !matches!(s, "hidepid=0" | "hidepid=off"))
    {
        return Err(unavailable());
    }
    fs::read_dir(proc.join("1/fd"))?;
    Ok(())
}

fn device_drivers(proc: &Path) -> io::Result<BTreeMap<u32, &'static str>> {
    let mut drivers = BTreeMap::new();
    let classes = fs::read_to_string(proc.join("devices"))?;
    for line in classes
        .lines()
        .take_while(|line| !line.starts_with("Block devices:"))
    {
        let mut fields = line.split_whitespace();
        let (Some(number), Some(driver)) = (fields.next(), fields.next()) else {
            continue;
        };
        let vendor = match driver {
            "kfd" => "0x1002",
            name if name.starts_with("nvidia") => "0x10de",
            _ => continue,
        };
        drivers.insert(number.parse().map_err(|_| unavailable())?, vendor);
    }
    Ok(drivers)
}

impl Cards {
    fn clients(&self, kernel: &Linux) -> io::Result<BTreeSet<(u32, String)>> {
        let start = Instant::now();
        let proc = kernel.root.join("proc");
        let dev_root = kernel.root.join("dev");
        let drm_root = dev_root.join("dri");
        check_visibility(&proc)?;
        let drivers = device_drivers(&proc)?;
        let mut owners = BTreeSet::new();
        for dir in entries(&proc)? {
            let Some(pid) = dir
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let fds = match entries(&dir.join("fd")) {
                Ok(fds) => fds,
                Err(err) if err.kind() == io::ErrorKind::NotFound && !dir.try_exists()? => continue,
                Err(err) => return Err(err),
            };
            for descriptor in fds {
                if start.elapsed() >= Duration::from_secs(1) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                // stat on a procfs magic link identifies even renamed nodes and
                // fds from other mount namespaces by their character device ID.
                let meta = match fs::metadata(&descriptor) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        if !matches!(fs::symlink_metadata(&descriptor), Err(err) if err.kind()==io::ErrorKind::NotFound)
                        {
                            return Err(unavailable());
                        }
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let mut vendor = None;
                if meta.file_type().is_char_device() {
                    let dev = (major(meta.rdev()), minor(meta.rdev()));
                    if dev.0 == 226 {
                        let id = self.devices.get(&dev).ok_or_else(unavailable)?;
                        owners.insert((pid, id.clone()));
                    } else {
                        vendor = drivers.get(&dev.0).copied();
                    }
                }
                // A named node is also evidence of use, including during
                // device removal when a major number can disappear.
                let target = match fs::read_link(&descriptor) {
                    Ok(path) => path,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                };
                if let Some(name) = target.file_name().and_then(|s| s.to_str()) {
                    if target.parent() == Some(drm_root.as_path()) {
                        let id = self.nodes.get(name).ok_or_else(unavailable)?;
                        owners.insert((pid, id.clone()));
                    } else if target.parent() == Some(dev_root.as_path()) {
                        if name.starts_with("nvidia") {
                            vendor = Some("0x10de");
                        } else if name == "kfd" {
                            vendor = Some("0x1002");
                        }
                    }
                }
                if let Some(vendor) = vendor {
                    // Global control devices cannot disambiguate clients.
                    owners.extend(self.vendor_ids(vendor).map(|id| (pid, id.clone())));
                }
            }
        }
        Ok(owners)
    }

    pub(super) fn in_use(&self, kernel: &Linux, discrete: Option<&str>) -> io::Result<bool> {
        Ok(self
            .clients(kernel)?
            .iter()
            .any(|(_, id)| Some(id.as_str()) == discrete))
    }
}

pub(crate) fn clients(kernel: &Linux) -> io::Result<Vec<Client>> {
    let cards = Cards::load(kernel).ok_or_else(unavailable)?;
    let owners = cards.clients(kernel)?;
    if Cards::load(kernel).as_ref() != Some(&cards) || cards.complete(kernel) != Some(true) {
        return Err(unavailable());
    }
    Ok(owners
        .into_iter()
        .take(128)
        .map(|(pid, device)| {
            let comm = fs::read_to_string(kernel.root.join(format!("proc/{pid}/comm")))
                .unwrap_or_default();
            let name = comm.trim_end_matches('\n');
            let name = if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
                String::new()
            } else {
                name.chars().take(32).collect()
            };
            Client { pid, device, name }
        })
        .collect())
}
