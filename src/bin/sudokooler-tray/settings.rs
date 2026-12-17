//! Persistent user preferences for `sudokooler-tray`.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use sudokooler::devices::TempUnit;

/// User preferences persisted to `%APPDATA%\sudokooler\settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraySettings {
    #[serde(default)]
    pub temp_unit: Option<TempUnit>,
}

#[cfg(windows)]
fn settings_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(|dir| Path::new(&dir).join("sudokooler").join("settings.toml"))
}

/// Loads `TraySettings` from `path`, returning defaults if missing or unreadable.
pub fn load_from(path: &Path) -> TraySettings {
    let Ok(raw) = fs::read_to_string(path) else {
        return TraySettings::default();
    };

    toml::from_str::<TraySettings>(&raw).unwrap_or_default()
}

/// Saves `settings` to `path`, creating parent directories as needed.
pub fn save_to(path: &Path, settings: &TraySettings) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create settings dir '{}'", parent.display()))?;
    }
    let body = toml::to_string_pretty(settings).context("failed to serialize tray settings")?;
    fs::write(path, body)
        .with_context(|| format!("failed to write settings '{}'", path.display()))?;
    Ok(())
}

/// Loads `TraySettings` from the default user-config path.
#[cfg(windows)]
pub fn load() -> TraySettings {
    match settings_path() {
        Some(path) => load_from(&path),
        None => TraySettings::default(),
    }
}

/// Saves `TraySettings` to the default user-config path.
#[cfg(windows)]
pub fn save(settings: &TraySettings) -> Result<()> {
    let path = settings_path().context("user config directory environment variable not set")?;
    save_to(&path, settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_returns_default_settings() {
        let missing = std::env::temp_dir().join("sudokooler_nonexistent_settings_12345.toml");
        assert_eq!(load_from(&missing), TraySettings::default());
    }

    #[test]
    fn round_trips_settings_toml() {
        let dir = std::env::temp_dir().join(format!("sudokooler_test_{}", std::process::id()));
        let path = dir.join("settings.toml");
        let expected = TraySettings {
            temp_unit: Some(TempUnit::F),
        };
        save_to(&path, &expected).unwrap();
        assert_eq!(load_from(&path), expected);
        let _ = fs::remove_dir_all(&dir);
    }
}
