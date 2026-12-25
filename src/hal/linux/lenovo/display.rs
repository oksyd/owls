//! DRM exposes read-only hw_state/sw_state. The ThinkPad lcdshadow command
//! calls the same driver's set_sw_state and notifies DRM consumers.
use super::{Linux, link, node, permitted, read, send};
use std::{fs, io};

const DISPLAY: &str = "sys/class/drm/privacy_screen-thinkpad_acpi";
const COMMAND: &str = "proc/acpi/ibm/lcdshadow";
const LOCK: &str = "sys/class/firmware-attributes/thinklmi/attributes/ePrivacyLock";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Privacy {
    pub active: bool,
    pub locked: bool,
    pub writable: bool,
    command: Option<(u64, u64)>,
    screen: (u64, u64),
}

impl Privacy {
    pub fn detect(kernel: &Linux) -> Option<Self> {
        if !kernel.is_thinkpad() {
            return None;
        }
        let dir = kernel.root.join(DISPLAY);
        if link(&dir.join("device/driver")).as_deref() != Some("thinkpad_acpi") {
            return None;
        }
        let screen = node(&dir.join("hw_state"))?;
        let (active, lock) = match read(dir.join("hw_state"))?.as_str() {
            "Disabled" => (false, false),
            "Enabled" => (true, false),
            "Disabled, locked" => (false, true),
            "Enabled, locked" => (true, true),
            _ => return None,
        };
        let policy = kernel.root.join(LOCK);
        let locked = lock
            || match policy.try_exists() {
                Ok(false) => false,
                Ok(true) => read(policy.join("current_value")).as_deref() != Some("Disable"),
                Err(_) => true,
            };
        let proc = kernel.root.join(COMMAND);
        let command = node(&proc);
        let content = fs::read_to_string(&proc).unwrap_or_default();
        let matches = content.lines().any(|s| {
            s.strip_prefix("status:")
                .is_some_and(|status| status.trim() == if active { "1" } else { "0" })
        }) && content.lines().any(|s| {
            s.strip_prefix("commands:")
                .is_some_and(|v| v.trim() == "0, 1")
        });
        let writable = !locked
            && matches
            && command.is_some()
            && permitted(&proc)
            && proc.canonicalize().is_ok_and(|path| path == proc)
            && read(dir.join("sw_state")).as_deref()
                == Some(if active { "Enabled" } else { "Disabled" });
        Some(Self {
            active,
            locked,
            writable,
            command,
            screen,
        })
    }

    pub fn apply(&self, kernel: &Linux, target: bool) -> io::Result<()> {
        if !self.writable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if Self::detect(kernel).as_ref() != Some(self) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let id = self.command.ok_or(io::ErrorKind::PermissionDenied)?;
        send(
            &kernel.root.join(COMMAND),
            id,
            if target { "1" } else { "0" },
            None,
        )?;
        // Wait only for state propagation, never submit another command.
        for _ in 0..10 {
            if Self::detect(kernel).is_some_and(|v| {
                v.screen == self.screen
                    && v.command == self.command
                    && v.writable
                    && v.active == target
            }) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}
