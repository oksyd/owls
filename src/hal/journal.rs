//! Private, single-operation records. Persist before issuing a command so
//! losing the service cannot silently lose recovery information.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub fn load<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !meta.is_file() || meta.len() > 16384 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&fs::read(path)?)
        .map(Some)
        .map_err(io::Error::other)
}

pub fn create(path: &Path, record: &impl Serialize) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&serde_json::to_vec(record).map_err(io::Error::other)?)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(all(target_os = "linux", not(test)))]
pub mod boot {
    fn valid(id: &str) -> bool {
        id.len() == 36
            && id.bytes().enumerate().all(|(n, c)| match n {
                8 | 13 | 18 | 23 => c == b'-',
                _ => c.is_ascii_hexdigit(),
            })
    }
    pub fn mark() -> Option<String> {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let id = id.trim();
        valid(id).then(|| id.into())
    }
    pub fn matches(id: &str) -> Option<bool> {
        valid(id).then_some(mark()? == id)
    }
}

#[cfg(all(windows, not(test)))]
pub mod boot {
    use windows::{
        Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*},
        core::{HSTRING, PCWSTR},
    };

    // A volatile HKLM key survives a service restart and a hybrid shutdown,
    // but disappears on full restart. No wall-clock comparisons or polling.
    fn path(nonce: u64) -> HSTRING {
        HSTRING::from(format!(r"SOFTWARE\OwlsGpuPending-{nonce}"))
    }
    pub fn mark() -> Option<String> {
        let nonce = crate::core::now_ms();
        let mut key = HKEY::default();
        let mut created = REG_CREATE_KEY_DISPOSITION::default();
        // SAFETY: fixed HKLM path prefix, valid output pointers, close only on success.
        unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                &path(nonce),
                None,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_READ | KEY_WOW64_64KEY,
                None,
                &mut key,
                Some(&mut created),
            )
            .ok()
            .ok()?;
            let _ = RegCloseKey(key);
        }
        (created == REG_CREATED_NEW_KEY).then(|| nonce.to_string())
    }
    pub fn matches(id: &str) -> Option<bool> {
        let mut key = HKEY::default();
        // SAFETY: the journal can only supply a numeric suffix, no paths.
        unsafe {
            let status = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                &path(id.parse().ok()?),
                None,
                KEY_READ | KEY_WOW64_64KEY,
                &mut key,
            );
            if status == ERROR_FILE_NOT_FOUND {
                return Some(false);
            }
            status.ok().ok()?;
            let _ = RegCloseKey(key);
        }
        Some(true)
    }
}

#[cfg(test)]
pub mod boot {
    pub fn mark() -> Option<String> {
        Some("test-boot".into())
    }
    pub fn matches(id: &str) -> Option<bool> {
        Some(id == "test-boot")
    }
}
