use crate::core::{Failure, policy::Config};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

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

pub fn load(path: Option<&Path>) -> Result<Config, Failure> {
    let Some(path) = path else {
        return Ok(Config::default());
    };
    match fs::read_to_string(path) {
        Ok(text) => Config::parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(_) => Err(Failure::new(1, "Cannot read service config.toml")),
    }
}
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub fn save(path: &Path, config: &Config) -> Result<(), Failure> {
    let text = toml::to_string_pretty(config)
        .map_err(|_| Failure::new(1, "Cannot encode configuration"))?;
    let store = || -> io::Result<()> {
        if path.try_exists()? {
            let last = fs::read_to_string(path)?;
            Config::parse(&last).map_err(io::Error::other)?;
            replace(&path.with_added_extension("bak"), last.as_bytes())?;
        }
        replace(path, text.as_bytes())
    };
    store().map_err(|_| {
        Failure::new(
            1,
            "Cannot replace configuration. Check file permissions and TOML",
        )
    })
}
