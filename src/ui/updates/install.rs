//! Replace only the current user's portable executable. A package or a
//! registered service must be upgraded by its installer.
use std::{
    env, fs,
    io::{self, Seek},
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::{NamedTempFile, TempDir};

const RELEASE: &str = "https://github.com/oksyd/owls/releases/latest";

pub(super) fn managed() -> bool {
    portable_executable().is_err()
}

fn portable_executable() -> io::Result<PathBuf> {
    let path = env::current_exe()?.canonicalize()?;
    let meta = fs::symlink_metadata(&path)?;
    if !cfg!(target_arch = "x86_64")
        || !meta.is_file()
        || meta.permissions().readonly()
        || !portable(&path, &meta)?
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn system_path(path: &Path) -> bool {
    [
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/opt", "/etc", "/var", "/nix", "/app", "/snap",
    ]
    .iter()
    .any(|dir| path.starts_with(dir))
}

#[cfg(target_os = "linux")]
fn portable(path: &Path, meta: &fs::Metadata) -> io::Result<bool> {
    use rustix::process::{getegid, geteuid, getgid, getuid};
    use std::os::unix::fs::MetadataExt;

    let user = geteuid();
    let dir = directory(path)?.metadata()?;
    // A package upgrade or another tray instance may already have replaced
    // this path since our process started.
    let running = fs::metadata("/proc/self/exe")?;
    Ok(!user.is_root()
        && user == getuid()
        && getgid() == getegid()
        && !system_path(path)
        && (running.dev(), running.ino()) == (meta.dev(), meta.ino())
        && meta.uid() == user.as_raw()
        && dir.uid() == user.as_raw()
        // Do not publish a verified binary in a directory where other
        // users could substitute their own files before the rename.
        && meta.mode() & 0o6022 == 0
        && dir.mode() & 0o722 == 0o700)
}

#[cfg(windows)]
fn portable(path: &Path, _: &fs::Metadata) -> io::Result<bool> {
    use windows::{
        Win32::{
            Foundation::HANDLE,
            Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        },
        core::Owned,
    };

    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    // SAFETY: Owned closes the token. Both output buffers live through the calls.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned::new(token);
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut 0,
        )?;
    }
    let system = [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "SystemRoot",
    ]
    .into_iter()
    .filter_map(env::var_os)
    .filter_map(|root| fs::canonicalize(root).ok())
    .any(|root| {
        path.ancestors()
            .any(|p| p.as_os_str().eq_ignore_ascii_case(&root))
    });
    Ok(elevation.TokenIsElevated == 0 && !system && !service_binary(path)?)
}

#[cfg(windows)]
fn service_binary(path: &Path) -> io::Result<bool> {
    use windows::{
        Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        },
        core::w,
    };
    // Also guard a service registered outside the standard Program Files location.
    let mut command = vec![0u16; 32768];
    let mut bytes = size_of_val(&command[..]) as u32;
    // SAFETY: both names are NUL terminated and the buffer length is in bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Services\Owls Service"),
            w!("ImagePath"),
            RRF_RT_REG_SZ,
            None,
            Some(command.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    result.ok()?;
    let command = String::from_utf16(&command[..bytes as usize / 2])
        .map_err(|_| io::ErrorKind::InvalidData)?;
    let command = command.trim_end_matches('\0').trim();
    let exe = match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').map(|(path, _)| path),
        None => command.rsplit_once(" daemon").map(|(path, _)| path),
    }
    .ok_or(io::ErrorKind::InvalidData)?;
    match fs::canonicalize(exe) {
        Ok(service) => Ok(path.as_os_str().eq_ignore_ascii_case(service)),
        // A stale service registration does not own a separate portable copy.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn directory(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Dropping this value cancels the update and removes its staging directory.
pub(super) struct Prepared {
    target: PathBuf,
    stage: TempDir,
}

pub(super) fn prepare(file: NamedTempFile) -> io::Result<Prepared> {
    stage(portable_executable()?, file)
}

fn stage(target: PathBuf, mut file: NamedTempFile) -> io::Result<Prepared> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".owls-update-");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder.tempdir_in(directory(&target)?)?;
    let mut output = fs::File::create_new(stage.path().join("next"))?;
    file.rewind()?;
    io::copy(&mut file, &mut output)?;
    output.set_permissions(target.metadata()?.permissions())?;
    output.sync_all()?;
    Ok(Prepared { target, stage })
}

impl Prepared {
    pub(super) fn apply(self) -> io::Result<()> {
        let running = fs::File::open(&self.target)?;
        running.try_lock()?;
        // The installation may have changed while the download was in progress.
        if portable_executable()? != self.target {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.replace(|exe| Command::new(exe).arg("ui").spawn().map(|_| ()))
    }

    fn replace(self, start: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        let previous = self.stage.path().join("previous");
        // Both names are on the same filesystem. Never move the running binary
        // out of the way, even on volumes that cannot replace a mapped executable.
        fs::hard_link(&self.target, &previous)?;
        fs::rename(self.stage.path().join("next"), &self.target)?;
        if let Err(error) = start(&self.target) {
            if let Err(rollback) = fs::rename(&previous, &self.target) {
                // Leave the only known-good copy available for manual recovery.
                let _ = self.stage.keep();
                return Err(io::Error::other(format!(
                    "{error}. Rollback failed ({rollback}). Previous binary: {}",
                    previous.display()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn open_release() -> io::Result<()> {
    let status = Command::new("/usr/bin/xdg-open").arg(RELEASE).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Could not open GitHub Releases"))
    }
}

#[cfg(windows)]
pub(super) fn open_release() -> io::Result<()> {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{HSTRING, w},
    };
    // SAFETY: both strings are valid for this call. No shell arguments are supplied.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(RELEASE),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::other("Could not open GitHub Releases"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // Exercise the platform's real mapped-file semantics in native CI. Only
    // the parent replaces a disposable copy, never the Cargo test executable.
    #[test]
    fn replace_while_copy_is_running() -> io::Result<()> {
        const CHILD: &str = "OWLS_TEST_WAIT_FOR_REPLACE";
        if env::var_os(CHILD).is_some() {
            io::stdin().read_line(&mut String::new())?;
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let exe = root.path().join(format!("owls{}", env::consts::EXE_SUFFIX));
        fs::copy(env::current_exe()?, &exe)?;
        let mut next = NamedTempFile::new_in(root.path())?;
        next.write_all(b"replacement")?;
        let prepared = stage(exe.clone(), next)?;
        let mut child = Command::new(&exe)
            .arg("--exact")
            .arg("ui::updates::install::tests::replace_while_copy_is_running")
            .env(CHILD, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let running = fs::File::open(&exe)?;
        running.try_lock()?;
        let result = prepared.replace(|path| {
            assert_eq!(fs::read(path)?, b"replacement");
            assert!(child.try_wait()?.is_none());
            Ok(())
        });
        assert!(child.wait()?.success());
        result
    }

    #[test]
    fn installation_swaps_only_the_binary_and_rolls_back_on_start_failure() {
        for fail in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let exe = root.path().join("owls");
            let config = root.path().join("config.toml");
            fs::write(&exe, b"old").unwrap();
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o750)).unwrap();
            }
            let permissions = exe.metadata().unwrap().permissions();
            fs::write(&config, b"untouched").unwrap();
            let mut downloaded = NamedTempFile::new_in(root.path()).unwrap();
            downloaded.write_all(b"new").unwrap();
            let prepared = stage(exe.clone(), downloaded).unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"old");
            let result = prepared.replace(|path| {
                assert_eq!(path, exe);
                assert_eq!(fs::read(path).unwrap(), b"new");
                assert_eq!(path.metadata().unwrap().permissions(), permissions);
                if fail {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_err(), fail);
            assert_eq!(fs::read(exe).unwrap(), if fail { b"old" } else { b"new" });
            assert_eq!(fs::read(config).unwrap(), b"untouched");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
        }
    }

    #[test]
    fn failed_rollback_keeps_the_previous_executable_for_recovery() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("owls");
        fs::write(&exe, b"old").unwrap();
        let mut downloaded = NamedTempFile::new_in(root.path()).unwrap();
        downloaded.write_all(b"new").unwrap();
        let prepared = stage(exe, downloaded).unwrap();
        let previous = prepared.stage.path().join("previous");
        let result = prepared.replace(|path| {
            fs::remove_file(path)?;
            fs::create_dir(path)?;
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(previous).unwrap(), b"old");
    }

    #[test]
    fn cancelling_a_staged_update_leaves_only_the_original() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("owls");
        fs::write(&exe, b"old").unwrap();
        let mut downloaded = NamedTempFile::new_in(root.path()).unwrap();
        downloaded.write_all(b"new").unwrap();
        let prepared = stage(exe.clone(), downloaded).unwrap();
        assert_eq!(prepared.stage.path().parent(), Some(root.path()));
        drop(prepared);
        assert_eq!(fs::read(exe).unwrap(), b"old");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn excludes_package_paths_at_component_boundaries() {
        assert!(system_path(Path::new("/usr/local/bin/owls")));
        assert!(system_path(Path::new("/opt/owls/owls")));
        assert!(!system_path(Path::new("/home/user/.local/bin/owls")));
        assert!(!system_path(Path::new("/users/owls")));
    }
}
