use super::Linux;
use std::{fs, io::ErrorKind};

impl Linux {
    /// Only parse public distribution fields. Never source shell expressions,
    /// read hostname files or combine overrides with the vendor definition.
    pub(crate) fn distribution(&self) -> Option<String> {
        let text = match fs::read_to_string(self.root.join("etc/os-release")) {
            Ok(value) => value,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::read_to_string(self.root.join("usr/lib/os-release")).ok()?
            }
            Err(_) => return None,
        };
        let field = |key: &str| {
            let raw = text
                .lines()
                .rev()
                .find_map(|line| line.strip_prefix(key))?
                .trim();
            let value = match raw.chars().next()? {
                quote @ ('"' | '\'') => raw.strip_prefix(quote)?.strip_suffix(quote)?,
                _ => raw,
            };
            (!value.is_empty() && value.len() <= 64).then_some(value)
        };
        let name = field("NAME=")?;
        if !name
            .replace("GNU/Linux", "Linux")
            .chars()
            .all(|c| c.is_alphanumeric() || " .-_+!".contains(c))
        {
            return None;
        }
        let version = field("VERSION_ID=").filter(|v| {
            v.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
        });
        Some(match version {
            Some(version) => format!("{name} {version}"),
            None => name.to_owned(),
        })
    }
}
