//! Keep per-user preferences separate from daemon state.
use super::view::shortcuts::Shortcut;
use crate::config_file::{Backup, ConfigFile};
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

mod autostart;
pub(super) use autostart::{login_enabled, set_login_enabled};

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub ui: Preferences,
    pub shortcuts: Vec<Shortcut>,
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
    pub run_as_admin: bool,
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
            run_as_admin: false,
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

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn path() -> Result<PathBuf> {
    let dir = dirs::config_dir()
        .filter(|p| p.is_absolute())
        .ok_or("Missing settings directory")?;
    Ok(dir
        .join(if cfg!(windows) { "Owls" } else { "owls" })
        .join("config.toml"))
}

fn file(path: &Path) -> ConfigFile<'_> {
    ConfigFile::new(path, 1024 * 1024)
}

fn decode(source: Option<&[u8]>) -> Result<toml::Table> {
    let text =
        std::str::from_utf8(source.unwrap_or_default()).map_err(|_| "Invalid settings file")?;
    // A syntax error can include an entire line of user-supplied proxy settings.
    let mut doc = text
        .parse::<toml::Table>()
        .map_err(|_| "Invalid settings file")?;
    if doc.entry("version").or_insert(1.into()).as_integer() != Some(1) {
        return Err("Unsupported UI configuration version".into());
    }
    Ok(doc)
}

fn document(path: &Path) -> Result<toml::Table> {
    decode(file(path).read()?.as_deref())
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
    let source = file(path).read()?;
    let mut doc = decode(source.as_deref())?;
    let (section, item) = match key {
        "theme" | "language" => ("ui", toml::Value::from(input)),
        "close_to_tray" | "start_minimized" | "run_as_admin" => {
            ("ui", input.parse::<bool>()?.into())
        }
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
    save(path, source.as_deref(), doc, Backup::None)
}

pub fn arrange(path: &Path, shortcuts: &[Shortcut]) -> Result<Settings> {
    let source = file(path).read()?;
    let mut doc = decode(source.as_deref())?;
    if shortcuts.is_empty() {
        doc.remove("shortcuts");
    } else {
        doc.insert("shortcuts".into(), toml::Value::try_from(shortcuts)?);
    }
    save(path, source.as_deref(), doc, Backup::None)
}

/// Recovery is an explicit action. If someone repaired the file while the
/// dialog was open, reload it. Otherwise preserve its original bytes first.
pub fn recover(path: &Path) -> Result<Settings> {
    let Some(bytes) = file(path).read()? else {
        return Ok(Settings::default());
    };
    if let Ok(valid) = decode(Some(&bytes)).and_then(parse) {
        return Ok(valid);
    }
    save(path, Some(&bytes), decode(None)?, Backup::Recovery)
}

fn save(path: &Path, source: Option<&[u8]>, doc: toml::Table, backup: Backup) -> Result<Settings> {
    let data = toml::to_string_pretty(&doc)?;
    let settings = parse(doc)?;
    file(path).replace(source, data.as_bytes(), backup)?;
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
    fn administrator_startup_is_opt_in_and_independent_of_start_minimized() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        assert!(!update(&path, "start_minimized", "true")?.ui.run_as_admin);
        update(&path, "run_as_admin", "true")?;
        assert!(update(&path, "run_as_admin", "invalid").is_err());
        let prefs = parse(document(&path)?)?.ui;
        assert!(prefs.run_as_admin && prefs.start_minimized);
        let prefs = update(&path, "run_as_admin", "false")?.ui;
        assert!(!prefs.run_as_admin && prefs.start_minimized);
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
    fn recover_keeps_a_private_backup_and_never_replaces_an_external_repair() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let broken = b"version=1\n[network]\nhttp_proxy = 'broken\xff";
        fs::write(&path, broken)?;
        assert!(update(&path, "language", "zh").is_err());
        assert_eq!(recover(&path)?.ui.language, "system");
        let backups: Vec<_> = fs::read_dir(dir.path())?
            .flatten()
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "bak"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0])?, broken);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&backups[0])?.permissions().mode() & 0o077, 0);
        }
        let previous = file(&path).read()?;
        let fixed = "version=1\n[ui]\nlanguage='zh'\n# edited";
        fs::write(&path, fixed)?;
        assert!(save(&path, previous.as_deref(), decode(None)?, Backup::None).is_err());
        assert_eq!(recover(&path)?.ui.language, "zh");
        assert_eq!(fs::read_to_string(path)?, fixed);
        Ok(())
    }

    #[test]
    fn saving_the_home_layout_never_captures_hardware_commands() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let layout: Vec<Shortcut> =
            serde_json::from_str(r#"[{"key":"gpu_switch/","hidden":true},{"key":"charge/BAT1"}]"#)?;
        update(&path, "language", "zh")?;
        arrange(&path, &layout)?;
        let settings = parse(document(&path)?)?;
        assert_eq!(settings.shortcuts, layout);
        assert_eq!(settings.ui.language, "zh");
        assert!(!fs::read_to_string(&path)?.contains("value"));
        assert!(arrange(&path, &[])?.shortcuts.is_empty());
        assert!(!document(&path)?.contains_key("shortcuts"));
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
