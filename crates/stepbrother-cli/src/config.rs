use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// User settings persisted between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Config {
    /// Last scanner URL that connected successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_url: Option<String>,
}

/// Loads the config file at [`config_path`].
///
/// A missing or invalid file yields the default config.
pub(crate) fn load() -> Config {
    let Some(path) = config_path() else {
        return Config::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Config::default();
    };
    toml::from_str(&text).unwrap_or_default()
}

/// Writes the config file, creating parent directories as needed.
pub(crate) fn save(config: &Config) -> Result<()> {
    let path = config_path().context("could not determine the config directory")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let text = toml::to_string(config).context("failed to serialize the config")?;
    std::fs::write(&path, text).with_context(|| format!("failed to write {}", path.display()))
}

/// Returns the config file path for the current platform.
pub(crate) fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.toml"))
}

fn config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        if let Some(appdata) = env_non_empty("APPDATA") {
            return Some(PathBuf::from(appdata).join("StepBrother"));
        }
        if let Some(profile) = env_non_empty("USERPROFILE") {
            return Some(
                PathBuf::from(profile)
                    .join("AppData")
                    .join("Roaming")
                    .join("StepBrother"),
            );
        }
        None
    } else if let Some(xdg) = env_non_empty("XDG_CONFIG_HOME") {
        Some(PathBuf::from(xdg).join("stepbrother"))
    } else {
        env_non_empty("HOME")
            .or_else(|| env_non_empty("USERPROFILE"))
            .map(|home| PathBuf::from(home).join(".config").join("stepbrother"))
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_through_toml() {
        let config = Config {
            device_url: Some("http://192.0.2.50/eSCL/".to_owned()),
        };

        let text = toml::to_string(&config).expect("serialize");
        let parsed: Config = toml::from_str(&text).expect("parse");

        assert_eq!(parsed, config);
    }

    #[test]
    fn default_config_has_no_device_url() {
        let parsed: Config = toml::from_str("").expect("parse empty");
        assert_eq!(parsed, Config::default());
        assert!(
            toml::to_string(&parsed)
                .expect("serialize")
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn config_path_ends_with_config_toml() {
        let path = config_path().expect("config path");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("config.toml")
        );
    }
}
