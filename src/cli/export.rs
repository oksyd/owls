//! Client-side exports. No user-supplied paths are sent to the service.
use std::fs::OpenOptions;
use std::io::{Cursor, Write};

use crate::core::Failure;
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::cli::args::{Command, Firmware, Profile};

fn archive(report: &[u8]) -> Result<Vec<u8>, zip::result::ZipError> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("diagnostic.json", SimpleFileOptions::default())?;
    zip.write_all(report)?;
    Ok(zip.finish()?.into_inner())
}

pub fn save(cmd: &Command, result: &mut Value) -> Result<(), Failure> {
    let render = || serde_json::to_vec_pretty(result).map_err(|e| Failure::new(1, e.to_string()));
    let (path, bytes) = match cmd {
        Command::Doctor { export: Some(path) } => {
            let bytes = archive(&render()?).map_err(|e| Failure::new(1, e.to_string()))?;
            (path, bytes)
        }
        Command::Firmware {
            action: Some(Firmware::Export { output }),
        } => (output, render()?),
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
