use crate::{
    config_file::{Backup, ConfigFile},
    core::{Failure, policy::Config},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

#[cfg(windows)]
pub fn system_path() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Owls/config.toml")
}
#[cfg(not(windows))]
pub fn system_path() -> PathBuf {
    PathBuf::from("/etc/owls/config.toml")
}

const MAX_BYTES: u64 = 16 * 1024 * 1024;

fn read(path: &Path) -> Result<Option<String>, Failure> {
    let error = || Failure::new(1, "Cannot read service config.toml");
    ConfigFile::new(path, MAX_BYTES)
        .read()
        .map_err(|_| error())?
        .map(String::from_utf8)
        .transpose()
        .map_err(|_| error())
}

/// Hold the exact observed bytes, including comments and malformed edits.
/// Only monitoring uses the metadata shortcut. Writes compare the contents.
#[derive(Default)]
pub struct Document {
    source: Option<String>,
    stamp: Option<(SystemTime, u64, Instant)>,
    unreadable: bool,
}

impl Document {
    pub fn poll(&mut self, path: &Path, force: bool) -> Option<Result<Config, Failure>> {
        let metadata = fs::metadata(path);
        if !force && !self.unreadable {
            if let (Ok(meta), Some((modified, len, checked))) = (&metadata, self.stamp)
                && meta.len() == len
                && meta.modified().ok() == Some(modified)
                // Some editors preserve timestamps across atomic replacements.
                && checked.elapsed() < Duration::from_secs(5)
            {
                return None;
            }
            if self.source.is_none()
                && metadata
                    .as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                return None;
            }
        }
        self.stamp = metadata
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len(), Instant::now())));
        let source = match read(path) {
            Err(_) if self.unreadable => return None,
            Err(error) => {
                self.unreadable = true;
                return Some(Err(error));
            }
            Ok(source) => source,
        };
        if !self.unreadable && source == self.source {
            return None;
        }
        self.unreadable = false;
        self.source = source;
        Some(
            self.source
                .as_deref()
                .map_or_else(|| Ok(Config::default()), Config::parse),
        )
    }

    pub fn save(&mut self, path: &Path, config: &Config) -> Result<(), Failure> {
        self.source = Some(save(path, config, self.source.as_deref())?);
        self.stamp = None;
        Ok(())
    }
}

pub fn conflict() -> Failure {
    Failure::new(
        6,
        "Service configuration changed on disk. Review the current settings",
    )
}

fn save(path: &Path, config: &Config, source: Option<&str>) -> Result<String, Failure> {
    let text = toml::to_string_pretty(config)
        .map_err(|_| Failure::new(1, "Cannot encode configuration"))?;
    ConfigFile::new(path, MAX_BYTES)
        .replace(source.map(str::as_bytes), text.as_bytes(), Backup::Previous)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => conflict(),
            io::ErrorKind::InvalidData => Failure::new(1, "Cannot encode configuration"),
            _ => Failure::new(
                1,
                "Cannot replace configuration. Check file permissions and TOML",
            ),
        })?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_length_edit_with_restored_timestamp_cannot_replace_either_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let backup = path.with_added_extension("bak");
        fs::write(&path, "version=1\n# before").unwrap();
        fs::write(&backup, "original backup").unwrap();
        let mut document = Document::default();
        let loaded = document.poll(&path, true).unwrap().unwrap();
        let edited = "version=1\n# edited";
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, edited).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(document.save(&path, &loaded).unwrap_err().code, 6);
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        assert_eq!(fs::read_to_string(&backup).unwrap(), "original backup");
        assert!(document.poll(&path, true).unwrap().is_ok());
        assert!(document.poll(&path, true).is_none());
    }
}
