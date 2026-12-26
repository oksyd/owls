//! Client-side exports. No user-supplied paths are sent to the service.
use std::fs::OpenOptions;
use std::io::{Cursor, Write};

use crate::core::Failure;
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::cli::args::{Command, Firmware, Profile};

// The local JSON view includes driver messages, custom names and readings.
// Build the shareable report from known fields so new local details remain
// private by default. Neither raw events nor device identifiers belong here.
fn redacted(local: &Value) -> Value {
    fn fields(value: &Value, keys: &[&str]) -> Value {
        let mut result = json!({});
        for key in keys {
            if let Some(item) = value.get(*key).filter(|v| !v.is_array() && !v.is_object()) {
                result[*key] = item.clone();
            }
        }
        result
    }

    let mut report = fields(
        local,
        &[
            "schema_version",
            "owls_version",
            "code",
            "success",
            "simulated",
            "service",
            "os",
            "ac_connected",
        ],
    );
    for (name, keys) in [
        ("device", &["type", "vendor", "model", "os", "kernel"][..]),
        ("motherboard", &["vendor", "model", "revision", "bios"]),
        (
            "configuration",
            &[
                "profile_count",
                "rule_count",
                "automation_enabled",
                "automation_paused",
            ],
        ),
    ] {
        if local[name].is_object() {
            report[name] = fields(&local[name], keys);
        }
    }
    for (name, keys) in [
        (
            "capabilities",
            &[
                "kind", "status", "readable", "writable", "verified", "reboot", "access",
                "guidance",
            ][..],
        ),
        ("sensors", &["type", "status"]),
    ] {
        if let Some(items) = local[name].as_array() {
            report[name] = Value::Array(items.iter().map(|item| fields(item, keys)).collect());
        }
    }
    report
}

fn archive(report: &[u8]) -> Result<Vec<u8>, zip::result::ZipError> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("diagnostic.json", SimpleFileOptions::default())?;
    zip.write_all(report)?;
    Ok(zip.finish()?.into_inner())
}

pub fn save(cmd: &Command, result: &mut Value) -> Result<(), Failure> {
    let render = |value: &Value| {
        serde_json::to_vec_pretty(value).map_err(|e| Failure::new(1, e.to_string()))
    };
    let (path, bytes) = match cmd {
        Command::Doctor { export: Some(path) } => {
            let bytes =
                archive(&render(&redacted(result))?).map_err(|e| Failure::new(1, e.to_string()))?;
            (path, bytes)
        }
        Command::Firmware {
            action: Some(Firmware::Export { output }),
        } => (output, render(result)?),
        Command::Profile {
            action: Some(Profile::Export { output, .. }),
        } => {
            let text = result["data"]
                .as_str()
                .ok_or_else(|| Failure::new(12, "Missing profile data"))?;
            (output, text.as_bytes().to_owned())
        }
        _ => return Ok(()),
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut file| file.write_all(&bytes))
        .map_err(|err| Failure::new(1, format!("Cannot save {}: {err}", path.display())))?;
    result["export"] = json!(path.to_string_lossy());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use zip::ZipArchive;

    #[test]
    fn exported_report_excludes_paths_messages_custom_names_and_values() {
        let local = json!({
            "schema_version": 1, "message": "private", "alerts": ["private"],
            "controllers": ["private"], "conflicts": ["private"],
            "device": {"model": "Laptop", "serial": "private"},
            "configuration": {"profile_count": 1, "future_field": "private"},
            "capabilities": [{
                "kind": "fan_curve", "access": "blocked", "status": "conflict",
                "id": "private", "device": "private", "condition": "private",
                "source": "private", "controller": "private",
                "current": "private", "default": "private", "choices": ["private"]
            }],
            "sensors": [{"type": "fan", "name": "private", "source": "private"}],
            "cooling": {"fans": [{"curve": "private"}]},
            "gpu": [{"id": "private"}], "batteries": [{"model": "private"}],
        });
        let report = redacted(&local);
        assert!(!report.to_string().contains("private"));
        assert_eq!(report["configuration"]["profile_count"], 1);
        assert_eq!(report["device"]["model"], "Laptop");
        assert_eq!(report["capabilities"][0]["access"], "blocked");
        assert_eq!(report["sensors"][0]["type"], "fan");
        assert_eq!(local["capabilities"][0]["condition"], "private");
    }

    #[test]
    fn diagnostic_is_a_single_readable_local_file() {
        let bytes = archive(br#"{"schema_version":1}"#).unwrap();
        let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), 1);
        let mut file = zip.by_name("diagnostic.json").unwrap();
        let mut contents = String::new();
        file.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, r#"{"schema_version":1}"#);
    }
}
