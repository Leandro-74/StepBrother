use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// User settings persisted between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Config {
    /// Last scanner URL that connected successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_url: Option<String>,
    /// Named scan presets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<PresetConfig>,
}

impl Config {
    /// Returns the preset with the given name, if any.
    pub(crate) fn preset(&self, name: &str) -> Option<&PresetConfig> {
        self.presets.iter().find(|preset| preset.name == name)
    }
}

/// A named set of scan defaults stored in the config file.
///
/// Every field is optional; unset fields fall back to the explicit CLI
/// argument or the built-in default. String values are validated when
/// the preset is applied (`auto|platen|adf|adf-duplex`,
/// `color|grayscale|black-and-white`, `a4|a5|letter|legal`,
/// `jpeg|pdf`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PresetConfig {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpi: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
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

/// Returns the default folder for finished scans:
/// `StepBrother` inside the user's Documents folder.
pub(crate) fn default_output_dir() -> PathBuf {
    if cfg!(windows) {
        let documents = env_non_empty("USERPROFILE")
            .or_else(|| env_non_empty("HOME"))
            .map(|home| PathBuf::from(home).join("Documents"))
            .unwrap_or_else(|| PathBuf::from("Documents"));
        documents.join("StepBrother")
    } else if let Some(documents) = env_non_empty("XDG_DOCUMENTS_DIR") {
        PathBuf::from(documents).join("StepBrother")
    } else if let Some(home) = env_non_empty("HOME").or_else(|| env_non_empty("USERPROFILE")) {
        let home = PathBuf::from(home);
        let localized = home.join("Documentos");
        let base = if localized.is_dir() {
            localized
        } else {
            home.join("Documents")
        };
        base.join("StepBrother")
    } else {
        PathBuf::from("Documents").join("StepBrother")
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
            presets: Vec::new(),
        };

        let text = toml::to_string(&config).expect("serialize");
        let parsed: Config = toml::from_str(&text).expect("parse");

        assert_eq!(parsed, config);
    }

    #[test]
    fn presets_round_trip_and_lookup_by_name() {
        let text = r#"
device_url = "http://192.0.2.50/eSCL/"

[[presets]]
name = "office-docs"
device_url = "http://192.0.2.51/"
source = "auto"
dpi = 300
color = "grayscale"
page_size = "a4"
format = "pdf"
output_dir = "/tmp/scans"

[[presets]]
name = "quick-photo"
dpi = 600
"#;
        let config: Config = toml::from_str(text).expect("parse");

        assert_eq!(config.preset("office-docs").expect("preset").dpi, Some(300));
        assert_eq!(
            config
                .preset("office-docs")
                .expect("preset")
                .source
                .as_deref(),
            Some("auto")
        );
        assert_eq!(config.preset("quick-photo").expect("preset").dpi, Some(600));
        assert!(config.preset("missing").is_none());

        let serialized = toml::to_string(&config).expect("serialize");
        let parsed: Config = toml::from_str(&serialized).expect("reparse");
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
    fn default_output_dir_ends_with_stepbrother() {
        let dir = default_output_dir();
        assert_eq!(
            dir.file_name().and_then(|name| name.to_str()),
            Some("StepBrother")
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
