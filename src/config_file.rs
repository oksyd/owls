//! Shared file handling for user preferences and service policy. The
//! callers own their schemas, size limits and backup retention policies.
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub(crate) enum Backup {
    /// Keep the last valid service configuration at config.toml.bak.
    Previous,
    #[cfg(feature = "desktop")]
    None,
    /// Explicit recovery keeps each damaged file under a unique name.
    #[cfg(feature = "desktop")]
    Recovery,
}

pub(crate) struct ConfigFile<'a> {
    path: &'a Path,
    limit: u64,
}

impl<'a> ConfigFile<'a> {
    pub(crate) fn new(path: &'a Path, limit: u64) -> Self {
        Self { path, limit }
    }

    pub(crate) fn read(&self) -> io::Result<Option<Vec<u8>>> {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let file = match options.open(self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > self.limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::new();
        file.take(self.limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > self.limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(bytes))
    }

    fn check(&self, source: Option<&[u8]>) -> io::Result<()> {
        if self.read()?.as_deref() != source {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(())
    }

    pub(crate) fn replace(
        &self,
        source: Option<&[u8]>,
        bytes: &[u8],
        backup: Backup,
    ) -> io::Result<()> {
        if bytes.len() as u64 > self.limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.check(source)?;
        let dir = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let stage = |mut file: NamedTempFile, data: &[u8]| -> io::Result<NamedTempFile> {
            file.write_all(data)?;
            file.as_file().sync_all()?;
            Ok(file)
        };
        let next = stage(NamedTempFile::new_in(dir)?, bytes)?;
        let Some(last) = source else {
            next.persist_noclobber(self.path).map_err(|e| e.error)?;
            return Ok(());
        };
        match backup {
            Backup::Previous => {
                let old = stage(NamedTempFile::new_in(dir)?, last)?;
                self.check(source)?;
                old.persist(self.path.with_added_extension("bak"))
                    .map_err(|e| e.error)?;
            }
            #[cfg(feature = "desktop")]
            Backup::Recovery => {
                let old = tempfile::Builder::new()
                    .prefix("config-")
                    .suffix(".bak")
                    .tempfile_in(dir)?;
                let old = stage(old, last)?;
                self.check(source)?;
                old.keep().map_err(|e| e.error)?;
            }
            #[cfg(feature = "desktop")]
            Backup::None => (),
        }
        // An external editor may have saved while the files were syncing.
        self.check(source)?;
        next.persist(self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_protects_first_writes_and_rejects_oversized_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let file = ConfigFile::new(&path, 8);
        file.replace(None, b"version1", Backup::Previous).unwrap();
        assert_eq!(
            file.replace(None, b"version2", Backup::Previous)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            file.replace(Some(b"version1"), b"too large", Backup::Previous)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(file.read().unwrap().unwrap(), b"version1");
        assert!(!path.with_added_extension("bak").exists());
    }
}
