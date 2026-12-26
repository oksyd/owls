//! Replace only the current user's portable executable. A package or a
//! registered service must be upgraded by its installer.
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use tempfile::TempDir;

const RELEASE: &str = "https://github.com/oksyd/owls/releases/latest";
const UPDATE_CHILD: &str = "OWLS_UPDATE_CHILD";

pub(crate) fn replacement() -> bool {
    env::var_os(UPDATE_CHILD).as_deref() == Some(std::ffi::OsStr::new("1"))
}

// The replacement sends a single acknowledgement over its inherited pipe.
// Neither process creates a marker on the desktop or accepts a path from IPC.
pub(super) fn acknowledge_startup() {
    use std::io::Write;

    if replacement() {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "Owls ready {}", std::process::id()).and_then(|_| out.flush());
    }
}

fn wait_until_ready(mut child: Child, timeout: Duration) -> io::Result<Child> {
    use std::{
        io::{BufRead, BufReader, Read},
        sync::mpsc,
        thread,
    };

    let result = (|| {
        let pipe = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let expected = format!("Owls ready {}", child.id());
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("owls-startup".into())
            .spawn(move || {
                let valid = BufReader::new(pipe.take(4096))
                    .lines()
                    .map_while(Result::ok)
                    .any(|line| line == expected);
                let _ = tx.send(valid);
            })?;
        match rx.recv_timeout(timeout) {
            Ok(true) if child.try_wait()?.is_none() => Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::ErrorKind::TimedOut.into()),
            _ => Err(io::ErrorKind::BrokenPipe.into()),
        }
    })();
    if result.is_err() {
        // Release the replacement's executable mapping before restoring the old path.
        let _ = child.kill();
        let _ = child.wait();
    }
    result.map(|()| child)
}

pub(super) fn managed() -> bool {
    portable_executable()
        .and_then(|target| workspace_base(&target))
        .is_err()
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
    Ok(!crate::hal::win32::elevated()? && !system && !service_binary(path)?)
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

#[cfg(windows)]
fn same_volume(target: &Path, candidate: &Path) -> io::Result<bool> {
    use windows::{Win32::Storage::FileSystem::GetVolumePathNameW, core::HSTRING};

    fn volume(path: &Path) -> io::Result<Vec<u16>> {
        // Mounted folders can live on a different volume from their drive letter.
        let mut root = vec![0u16; 32768];
        // SAFETY: HSTRING supplies a terminated path and the output is a writable slice.
        unsafe { GetVolumePathNameW(&HSTRING::from(path), &mut root)? };
        root.truncate(
            root.iter()
                .position(|c| *c == 0)
                .ok_or(io::ErrorKind::InvalidData)?,
        );
        Ok(root)
    }
    Ok(volume(target)? == volume(candidate)?)
}

#[cfg(target_os = "linux")]
fn same_volume(target: &Path, candidate: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(target.metadata()?.dev() == candidate.metadata()?.dev())
}

fn workspace_base(target: &Path) -> io::Result<PathBuf> {
    let cache = dirs::cache_dir().map(|p| {
        if cfg!(windows) {
            p.join("Owls").join("Cache").join("updates")
        } else {
            p.join("owls").join("updates")
        }
    });
    choose_base(target, cache, env::temp_dir())
}

fn suitable_parent(target_dir: &Path, base: &Path) -> io::Result<bool> {
    if !base.is_dir() || base == target_dir || !same_volume(target_dir, base)? {
        return Ok(false);
    }
    // A redirected Windows cache or TEMP can itself point inside the desktop.
    #[cfg(windows)]
    if base
        .ancestors()
        .any(|dir| dir.as_os_str().eq_ignore_ascii_case(target_dir))
    {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        // A random private directory is insufficient if another user can
        // replace its directory entry. A sticky system temp directory is OK.
        let metadata = base.metadata()?;
        if ![0, rustix::process::geteuid().as_raw()].contains(&metadata.uid())
            || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

// A redirected desktop or a portable drive may use a different volume.
// Only offer in-app installation when both replace and rollback can be atomic.
fn choose_base(target: &Path, cache: Option<PathBuf>, temp: PathBuf) -> io::Result<PathBuf> {
    let target_dir = directory(target)?.canonicalize()?;
    for candidate in cache.into_iter().chain([temp]) {
        if !candidate.is_absolute() {
            continue;
        }
        // Checking for updates must not create any directories.
        let Some(parent) = candidate.ancestors().find(|p| p.exists()) else {
            continue;
        };
        let Ok(parent) = parent.canonicalize() else {
            continue;
        };
        if suitable_parent(&target_dir, &parent).unwrap_or(false) {
            return Ok(candidate);
        }
    }
    Err(io::ErrorKind::CrossesDevices.into())
}

pub(super) struct Download {
    pub(super) file: fs::File,
    prepared: Prepared,
}

/// Dropping this value cancels the update and removes its staging directory.
pub(super) struct Prepared {
    target: PathBuf,
    stage: TempDir,
}

pub(super) fn begin() -> io::Result<Download> {
    let target = portable_executable()?;
    let base = workspace_base(&target)?;
    stage(target, &base)
}

fn stage(target: PathBuf, base: &Path) -> io::Result<Download> {
    let mut dirs = fs::DirBuilder::new();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::DirBuilderExt;
        dirs.mode(0o700);
    }
    dirs.recursive(true).create(base)?;
    let base = base.canonicalize()?;
    let parent = directory(&target)?.canonicalize()?;
    if !suitable_parent(&parent, &base)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("owls-update-");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let stage = builder.tempdir_in(base)?;
    let file = fs::File::create_new(stage.path().join("next"))?;
    Ok(Download {
        file,
        prepared: Prepared { target, stage },
    })
}

pub(super) fn prepare(download: Download) -> io::Result<Prepared> {
    // The downloader verified this very file. Do not copy or reopen it.
    download
        .file
        .set_permissions(download.prepared.target.metadata()?.permissions())?;
    download.file.sync_all()?;
    Ok(download.prepared)
}

impl Prepared {
    pub(super) fn apply(self) -> io::Result<()> {
        let running = fs::File::open(&self.target)?;
        running.try_lock()?;
        // The installation may have changed while the download was in progress.
        if portable_executable()? != self.target {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let home = dirs::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or(io::ErrorKind::NotFound)?;
        self.replace(|exe| {
            let child = Command::new(exe)
                .current_dir(home)
                .arg("ui")
                .env(UPDATE_CHILD, "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()?;
            wait_until_ready(child, Duration::from_secs(20)).map(drop)
        })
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

    fn layout() -> io::Result<(TempDir, PathBuf, PathBuf)> {
        let root = tempfile::tempdir()?;
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        }
        let desktop = root.path().join("Desktop");
        fs::create_dir(&desktop)?;
        let exe = desktop.join(format!("owls{}", env::consts::EXE_SUFFIX));
        let cache = root.path().join("Owls").join("Cache").join("updates");
        Ok((root, exe, cache))
    }

    fn staged(exe: &Path, cache: &Path) -> io::Result<Prepared> {
        let mut download = stage(exe.to_owned(), cache)?;
        download.file.write_all(b"replacement")?;
        prepare(download)
    }

    #[test]
    fn replacement_must_reach_the_event_loop() -> io::Result<()> {
        const SCENARIO: &str = "OWLS_TEST_UPDATE_STARTUP";
        if let Ok(scenario) = env::var(SCENARIO) {
            if scenario == "exit" {
                std::process::exit(37);
            }
            if scenario == "ready" {
                acknowledge_startup();
            }
            // The parent keeps the pipe open until it accepts or stops this child.
            io::stdin().read_line(&mut String::new())?;
            std::process::exit(0);
        }
        for scenario in ["exit", "timeout", "ready"] {
            let (_root, exe, cache) = layout()?;
            fs::write(&exe, b"old")?;
            let result = staged(&exe, &cache)?.replace(|_| {
                let child = Command::new(env::current_exe()?)
                    .arg("--exact")
                    .arg("ui::updates::install::tests::replacement_must_reach_the_event_loop")
                    .env(SCENARIO, scenario)
                    .env(UPDATE_CHILD, "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()?;
                let mut started = wait_until_ready(
                    child,
                    if scenario == "timeout" {
                        Duration::from_millis(250)
                    } else {
                        Duration::from_secs(10)
                    },
                )?;
                assert!(started.wait()?.success());
                Ok(())
            });
            if scenario == "ready" {
                result?;
                assert_eq!(fs::read(&exe)?, b"replacement");
            } else {
                let reason = result.unwrap_err().kind();
                assert_eq!(
                    reason,
                    if scenario == "timeout" {
                        io::ErrorKind::TimedOut
                    } else {
                        io::ErrorKind::BrokenPipe
                    }
                );
                assert_eq!(fs::read(&exe)?, b"old");
            }
            assert_eq!(fs::read_dir(directory(&exe)?)?.count(), 1);
            assert_eq!(fs::read_dir(&cache)?.count(), 0);
        }
        Ok(())
    }

    // Exercise the platform's real mapped-file semantics in native CI. Only
    // the parent replaces a disposable copy, never the Cargo test executable.
    #[test]
    fn replace_while_copy_is_running() -> io::Result<()> {
        const CHILD: &str = "OWLS_TEST_WAIT_FOR_REPLACE";
        if env::var_os(CHILD).is_some() {
            io::stdin().read_line(&mut String::new())?;
            return Ok(());
        }
        let (_root, exe, cache) = layout()?;
        fs::copy(env::current_exe()?, &exe)?;
        let prepared = staged(&exe, &cache)?;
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
        result?;
        assert_eq!(fs::read_dir(directory(&exe)?)?.count(), 1);
        Ok(())
    }

    #[test]
    fn installation_swaps_only_the_binary_and_rolls_back_on_start_failure() {
        for fail in [false, true] {
            let (_root, exe, cache) = layout().unwrap();
            let desktop = directory(&exe).unwrap();
            let config = desktop.join("config.toml");
            fs::write(&exe, b"old").unwrap();
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o750)).unwrap();
            }
            let permissions = exe.metadata().unwrap().permissions();
            fs::write(&config, b"untouched").unwrap();
            let prepared = staged(&exe, &cache).unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"old");
            assert_eq!(fs::read_dir(desktop).unwrap().count(), 2);
            let result = prepared.replace(|path| {
                assert_eq!(path, exe);
                assert_eq!(fs::read(path).unwrap(), b"replacement");
                assert_eq!(fs::read_dir(desktop).unwrap().count(), 2);
                assert_eq!(path.metadata().unwrap().permissions(), permissions);
                if fail {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.is_err(), fail);
            let expected: &[u8] = if fail { b"old" } else { b"replacement" };
            assert_eq!(fs::read(&exe).unwrap(), expected);
            assert_eq!(fs::read(config).unwrap(), b"untouched");
            assert_eq!(fs::read_dir(desktop).unwrap().count(), 2);
            assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
        }
    }

    #[test]
    fn failed_rollback_keeps_the_previous_executable_for_recovery() {
        let (_root, exe, cache) = layout().unwrap();
        fs::write(&exe, b"old").unwrap();
        let prepared = staged(&exe, &cache).unwrap();
        let previous = prepared.stage.path().join("previous");
        let result = prepared.replace(|path| {
            fs::remove_file(path)?;
            fs::create_dir(path)?;
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert!(result.is_err());
        assert!(previous.starts_with(cache.canonicalize().unwrap()));
        assert_eq!(fs::read(previous).unwrap(), b"old");
        assert_eq!(fs::read_dir(directory(&exe).unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn cancellation_and_retry_never_create_desktop_files() -> io::Result<()> {
        let (_root, exe, cache) = layout()?;
        let desktop = directory(&exe)?;
        fs::write(&exe, b"old")?;
        let mut partial = stage(exe.clone(), &cache)?;
        partial.file.write_all(b"partial")?;
        assert_eq!(fs::read_dir(desktop)?.count(), 1);
        drop(partial);
        assert_eq!(fs::read_dir(&cache)?.count(), 0);
        let prepared = staged(&exe, &cache)?;
        assert_eq!(
            prepared.stage.path().parent(),
            Some(cache.canonicalize()?.as_path())
        );
        assert_eq!(fs::read_dir(desktop)?.count(), 1);
        drop(prepared);
        assert_eq!(fs::read(&exe)?, b"old");
        assert_eq!(fs::read_dir(desktop)?.count(), 1);
        assert_eq!(fs::read_dir(&cache)?.count(), 0);
        Ok(())
    }

    #[test]
    fn cache_selection_is_read_only_and_never_falls_back_to_the_exe_directory() -> io::Result<()> {
        let (root, exe, cache) = layout()?;
        let desktop = directory(&exe)?.to_owned();
        let temp = root.path().to_owned();
        assert_eq!(choose_base(&exe, Some(cache.clone()), temp.clone())?, cache);
        assert!(!cache.exists());
        assert_eq!(
            choose_base(&exe, Some(desktop.clone()), temp.clone())?,
            temp
        );
        assert!(choose_base(&exe, Some(desktop.join("Cache")), desktop).is_err());
        assert!(choose_base(&exe, Some(".".into()), "relative".into()).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn avoid_shared_or_cross_volume_update_directories() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let (root, exe, cache) = layout()?;
        let temp = root.path().to_owned();
        fs::create_dir_all(&cache)?;
        fs::set_permissions(&cache, fs::Permissions::from_mode(0o777))?;
        assert_eq!(choose_base(&exe, Some(cache.clone()), temp.clone())?, temp);
        assert!(stage(exe.clone(), &cache).is_err());
        let shared = Path::new("/dev/shm");
        if shared.is_dir() && !same_volume(&temp, shared)? {
            assert_eq!(choose_base(&exe, Some(shared.into()), temp.clone())?, temp);
            assert!(choose_base(&exe, None, shared.into()).is_err());
        }
        Ok(())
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
