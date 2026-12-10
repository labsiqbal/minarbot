use crate::{address, connection::Result};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};
use url::Url;

const MAX_RECENT: usize = 6;

/// The phone remembers the server it connected to last and up to six recent origins.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub server: Option<String>,
    #[serde(default)]
    pub recent: Vec<String>,
}

impl Settings {
    fn valid_origin(saved: &str) -> bool {
        address(saved).is_ok_and(|url| url.as_str() == saved)
    }

    /// A missing or unreadable file starts fresh: the phone asks for the server again.
    pub fn load(path: &Path) -> Self {
        let settings = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Settings>(&bytes).unwrap_or_default(),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    log::warn!("Could not read {}: {error}", path.display());
                }
                Settings::default()
            }
        };
        let mut recent = Vec::new();
        for entry in settings.recent {
            if Self::valid_origin(&entry) && !recent.contains(&entry) {
                recent.push(entry);
                if recent.len() == MAX_RECENT {
                    break;
                }
            }
        }
        Settings {
            server: settings.server.filter(|saved| Self::valid_origin(saved)),
            recent,
        }
    }

    pub fn server(&self) -> Option<Url> {
        self.server.as_deref().and_then(|saved| address(saved).ok())
    }

    pub fn record_server(&mut self, origin: String) {
        self.server = Some(origin.clone());
        self.recent.retain(|saved| saved != &origin);
        self.recent.insert(0, origin);
        self.recent.truncate(MAX_RECENT);
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let directory = path.parent().ok_or("Missing settings directory.")?;
        fs::create_dir_all(directory)?;
        let partial = path.with_extension("json.partial");
        fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&partial, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_only_a_valid_server_origin() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("settings.json");
        assert!(Settings::load(&path).server().is_none());
        Settings {
            server: Some("https://server.example:4317/".into()),
            ..Settings::default()
        }
        .save(&path)?;
        assert_eq!(
            Settings::load(&path).server().map(String::from).as_deref(),
            Some("https://server.example:4317/")
        );
        for invalid in [
            r#"{"server":"http://server.example/"}"#,
            r#"{"server":"https://server.example/path"}"#,
            "not json",
        ] {
            fs::write(&path, invalid)?;
            assert!(Settings::load(&path).server.is_none(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn loads_legacy_settings_without_recent() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"server":"https://nuc.example:4317/"}"#)?;
        let loaded = Settings::load(&path);
        assert_eq!(loaded.server.as_deref(), Some("https://nuc.example:4317/"));
        assert!(loaded.recent.is_empty());

        fs::write(
            &path,
            r#"{"server":"https://nuc.example:4317/","recent":["http://bad.example/","https://nuc.example:4317/","https://nuc.example:4317/","https://omarchy.example:4317/path"]}"#,
        )?;
        let filtered = Settings::load(&path);
        assert_eq!(filtered.recent, vec!["https://nuc.example:4317/"]);
        Ok(())
    }

    #[test]
    fn record_server_deduplicates_orders_and_caps_at_six() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("settings.json");
        let mut settings = Settings::default();
        for index in 1..=7 {
            settings.record_server(format!("https://s{index}.example:4317/"));
        }
        assert_eq!(settings.server.as_deref(), Some("https://s7.example:4317/"));
        assert_eq!(
            settings.recent,
            vec![
                "https://s7.example:4317/",
                "https://s6.example:4317/",
                "https://s5.example:4317/",
                "https://s4.example:4317/",
                "https://s3.example:4317/",
                "https://s2.example:4317/",
            ]
        );

        // Re-recording an existing origin promotes it to the front without duplicating.
        settings.record_server("https://s4.example:4317/".into());
        assert_eq!(settings.server.as_deref(), Some("https://s4.example:4317/"));
        assert_eq!(
            settings.recent,
            vec![
                "https://s4.example:4317/",
                "https://s7.example:4317/",
                "https://s6.example:4317/",
                "https://s5.example:4317/",
                "https://s3.example:4317/",
                "https://s2.example:4317/",
            ]
        );

        settings.save(&path)?;
        let reloaded = Settings::load(&path);
        assert_eq!(reloaded.server, settings.server);
        assert_eq!(reloaded.recent, settings.recent);
        Ok(())
    }
}
