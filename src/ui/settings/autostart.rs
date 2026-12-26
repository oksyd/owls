//! The per-user login entry is the source of truth. Launch Owls with no
//! arguments so normal tray preferences apply and no command is replayed.
use std::io;

fn entry() -> io::Result<platform::Entry> {
    let exe = std::env::current_exe()?;
    if !exe.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    platform::Entry::new(exe.to_str().ok_or(io::ErrorKind::InvalidInput)?)
}

pub(crate) fn login_enabled() -> io::Result<bool> {
    entry()?.enabled()
}

pub(crate) fn set_login_enabled(enable: bool) -> io::Result<()> {
    entry()?.set(enable)
}

impl platform::Entry {
    fn set(&self, enable: bool) -> io::Result<()> {
        if self.enabled()? != enable {
            self.write(enable)?;
        }
        Ok(())
    }
}

// A different installation or an externally edited launcher belongs to the
// user. Never replace it or remove it on behalf of this copy of Owls.
fn owned<T: PartialEq + ?Sized>(actual: &T, expected: &T) -> io::Result<bool> {
    if actual != expected {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(true)
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(exe: &str) -> io::Result<String> {
    if exe.contains('=') || exe.chars().any(char::is_control) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Exec arguments are unescaped twice, first as a desktop string and
    // then as quoted arguments. Double percent signs escape field codes.
    let mut path = String::new();
    for ch in exe.chars() {
        match ch {
            '\\' => path.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                path.push_str(r"\\");
                path.push(ch);
            }
            '%' => path.push_str("%%"),
            _ => path.push(ch),
        }
    }
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Owls\nIcon=owls\nExec=\"{path}\"\nTerminal=false\n"
    ))
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{desktop_entry, io, owned};
    use crate::config_file::{Backup, ConfigFile};
    use rustix::process::{getegid, geteuid, getgid, getuid};
    use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

    pub(super) struct Entry {
        path: PathBuf,
        contents: String,
    }

    impl Entry {
        pub(super) fn new(exe: &str) -> io::Result<Self> {
            if geteuid().is_root() || getuid() != geteuid() || getgid() != getegid() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let config = dirs::config_dir()
                .filter(|p| p.is_absolute())
                .ok_or(io::ErrorKind::NotFound)?;
            Ok(Self {
                path: config.join("autostart/owls.desktop"),
                contents: desktop_entry(exe)?,
            })
        }

        fn file(&self) -> ConfigFile<'_> {
            ConfigFile::new(&self.path, 32 * 1024)
        }

        pub(super) fn enabled(&self) -> io::Result<bool> {
            let meta = match fs::symlink_metadata(&self.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                other => other?,
            };
            if !meta.is_file() || meta.uid() != geteuid().as_raw() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let Some(data) = self.file().read()? else {
                return Ok(false);
            };
            owned(&data[..], self.contents.as_bytes())
        }

        pub(super) fn write(&self, enable: bool) -> io::Result<()> {
            if enable {
                self.file()
                    .replace(None, self.contents.as_bytes(), Backup::None)
            } else {
                fs::remove_file(&self.path)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::symlink;

        #[test]
        fn login_is_opt_in_and_only_manages_its_exact_entry() -> io::Result<()> {
            let dir = tempfile::tempdir()?;
            let entry = Entry {
                path: dir.path().join("autostart/owls.desktop"),
                contents: desktop_entry("/opt/Owls App/owls")?,
            };
            assert!(!entry.enabled()?);
            entry.set(false)?;
            assert!(!entry.path.parent().unwrap().exists());
            entry.set(true)?;
            entry.set(true)?;
            assert!(entry.enabled()?);
            assert_eq!(fs::metadata(&entry.path)?.mode() & 0o077, 0);
            entry.set(false)?;
            assert!(!entry.enabled()?);

            let custom = "[Desktop Entry]\nHidden=true\n";
            fs::write(&entry.path, custom)?;
            assert!(entry.enabled().is_err());
            assert!(entry.set(true).is_err());
            assert!(entry.set(false).is_err());
            assert_eq!(fs::read_to_string(&entry.path)?, custom);
            fs::remove_file(&entry.path)?;
            let target = dir.path().join("other.desktop");
            fs::write(&target, &entry.contents)?;
            symlink(target, &entry.path)?;
            assert!(entry.enabled().is_err());
            assert!(entry.set(false).is_err());
            Ok(())
        }
    }
}

#[cfg(any(windows, test))]
fn run_command(exe: &str) -> io::Result<Vec<u16>> {
    if exe.contains('"') || exe.chars().any(char::is_control) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command: Vec<u16> = format!("\"{exe}\"").encode_utf16().collect();
    if command.len() > 260 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    command.push(0);
    Ok(command)
}

#[cfg(windows)]
mod platform {
    use super::{io, owned, run_command};
    use windows::{
        Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            System::Registry::{
                HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_SZ, RegDeleteKeyValueW,
                RegGetValueW, RegSetKeyValueW,
            },
        },
        core::{PCWSTR, w},
    };

    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const NAME: PCWSTR = w!("Owls");

    pub(super) struct Entry(Vec<u16>);

    impl Entry {
        pub(super) fn new(exe: &str) -> io::Result<Self> {
            run_command(exe).map(Self)
        }

        pub(super) fn enabled(&self) -> io::Result<bool> {
            let mut command = [0u16; 261];
            let mut bytes = size_of_val(&command) as u32;
            // SAFETY: the buffer and byte count remain valid throughout the call.
            let result = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    RUN,
                    NAME,
                    RRF_RT_REG_SZ | RRF_NOEXPAND,
                    None,
                    Some(command.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            if result == ERROR_FILE_NOT_FOUND {
                return Ok(false);
            }
            result.ok()?;
            if bytes as usize != size_of_val(&self.0[..]) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            owned(&command[..self.0.len()], &self.0)
        }

        pub(super) fn write(&self, enable: bool) -> io::Result<()> {
            // SAFETY: both names are static. REG_SZ includes the final NUL.
            unsafe {
                if enable {
                    RegSetKeyValueW(
                        HKEY_CURRENT_USER,
                        RUN,
                        NAME,
                        REG_SZ.0,
                        Some(self.0.as_ptr().cast()),
                        size_of_val(&self.0[..]) as u32,
                    )
                } else {
                    RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME)
                }
            }
            .ok()?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_launch_escapes_quoted_paths_and_field_codes() {
        let entry = desktop_entry(r#"/opt/My apps/%F/`x` $a"b\owls"#).unwrap();
        assert_eq!(
            entry.lines().find(|line| line.starts_with("Exec=")),
            Some(r#"Exec="/opt/My apps/%%F/\\`x\\` \\$a\\"b\\\\owls""#)
        );
        assert!(desktop_entry("/opt/a=b/owls").is_err());
        assert!(desktop_entry("/opt/owls\nHidden=true").is_err());
    }

    #[test]
    fn windows_run_command_is_one_quoted_executable() {
        let exe = r"C:\My apps\Näme & Co\owls.exe";
        let cmd = run_command(exe).unwrap();
        assert_eq!(String::from_utf16(&cmd).unwrap(), format!("\"{exe}\"\0"));
        assert!(run_command("owls.exe\" daemon").is_err());
        assert!(run_command(&"x".repeat(259)).is_err());
        assert!(owned(&cmd, &run_command("other.exe").unwrap()).is_err());
    }
}
