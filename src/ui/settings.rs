//! Keep per-user preferences separate from daemon state.
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub ui: Preferences,
    pub monitor: Intervals,
    pub privacy: Privacy,
    pub network: Network,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Privacy {
    pub check_updates: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Network {
    pub http_proxy: String,
}

#[derive(Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub theme: String,
    pub language: String,
    pub start_minimized: bool,
    pub close_to_tray: bool,
}

#[derive(Deserialize)]
#[serde(default)]
pub struct Intervals {
    pub overview_interval_ms: u64,
    pub realtime_interval_ms: u64,
    pub tray_interval_ms: u64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            language: "system".into(),
            start_minimized: false,
            close_to_tray: true,
        }
    }
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            overview_interval_ms: 2000,
            realtime_interval_ms: 1000,
            tray_interval_ms: 10000,
        }
    }
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn path() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
    #[cfg(windows)]
    let dir = env::var_os("APPDATA").map(PathBuf::from);
    let dir = dir
        .filter(|p| p.is_absolute())
        .ok_or("Missing settings directory")?;
    Ok(dir
        .join(if cfg!(windows) { "Owls" } else { "owls" })
        .join("config.toml"))
}

fn document(path: &Path) -> Result<toml::Table> {
    let text = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    // A syntax error can include an entire line of user-supplied proxy settings.
    let mut doc = text
        .parse::<toml::Table>()
        .map_err(|_| "Invalid settings file")?;
    if doc.entry("version").or_insert(1.into()).as_integer() != Some(1) {
        return Err("Unsupported UI configuration version".into());
    }
    Ok(doc)
}

fn parse(doc: toml::Table) -> Result<Settings> {
    let settings: Settings = doc.try_into().map_err(|_| "Invalid settings")?;
    if !matches!(settings.ui.theme.as_str(), "system" | "dark" | "light")
        || !matches!(settings.ui.language.as_str(), "system" | "zh" | "en")
    {
        return Err("Invalid theme or language".into());
    }
    Ok(settings)
}

pub fn load() -> Result<Settings> {
    parse(document(&path()?)?)
}

pub fn update(path: &Path, key: &str, input: &str) -> Result<Settings> {
    let mut doc = document(path)?;
    let (section, item) = match key {
        "theme" | "language" => ("ui", toml::Value::from(input)),
        "close_to_tray" | "start_minimized" => ("ui", input.parse::<bool>()?.into()),
        "check_updates" => ("privacy", input.parse::<bool>()?.into()),
        "http_proxy" => {
            super::updates::validate_proxy(input.trim())?;
            ("network", input.trim().into())
        }
        _ => return Err("Unknown setting".into()),
    };
    doc.entry(section)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .ok_or("Invalid UI settings")?
        .insert(key.into(), item);
    let data = toml::to_string_pretty(&doc)?;
    let settings = parse(doc)?;
    let directory = path.parent().ok_or("Missing parent directory")?;
    fs::create_dir_all(directory)?;
    let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
    tmp.write_all(data.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_is_persisted_and_invalid_values_do_not_replace_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        assert_eq!(parse(document(&path)?)?.ui.language, "system");
        for language in ["zh", "en", "system"] {
            update(&path, "language", language)?;
            assert!(update(&path, "language", "invalid").is_err());
            assert_eq!(parse(document(&path)?)?.ui.language, language);
        }
        Ok(())
    }

    #[test]
    fn update_preferences_are_opt_in_and_invalid_proxies_are_never_saved() -> Result<()> {
        let path = tempfile::tempdir()?;
        let p = path.path().join("config.toml");
        let initial = parse(document(&p)?)?;
        assert!(!initial.privacy.check_updates && initial.network.http_proxy.is_empty());
        update(&p, "theme", "light")?;
        update(&p, "check_updates", "true")?;
        let config = update(&p, "http_proxy", " http://proxy.example.com:8080 ")?;
        assert!(config.privacy.check_updates);
        assert_eq!(config.ui.theme, "light");
        assert_eq!(config.network.http_proxy, "http://proxy.example.com:8080");
        let saved = fs::read(&p)?;
        assert!(update(&p, "http_proxy", "http://user:password@proxy:8080").is_err());
        assert_eq!(fs::read(&p)?, saved);
        assert!(update(&p, "http_proxy", "")?.network.http_proxy.is_empty());
        assert!(!update(&p, "check_updates", "false")?.privacy.check_updates);
        Ok(())
    }

    #[test]
    fn settings_preserve_other_sections_and_reject_bad_versions() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("config.toml");
        fs::write(&p, "version=1\n[privacy]\ncheck_updates=false")?;
        assert_eq!(update(&p, "theme", "dark")?.ui.theme, "dark");
        assert!(update(&p, "start_minimized", "true")?.ui.start_minimized);
        let prefs = update(&p, "close_to_tray", "false")?.ui;
        assert!(prefs.start_minimized && !prefs.close_to_tray && prefs.theme == "dark");
        assert_eq!(
            document(&p)?["privacy"]["check_updates"].as_bool(),
            Some(false)
        );
        fs::write(&p, "version=2")?;
        assert!(update(&p, "language", "zh").is_err());
        assert_eq!(fs::read_to_string(p)?, "version=2");
        Ok(())
    }
}
