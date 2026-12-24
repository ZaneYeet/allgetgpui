use std::fs;
use std::path::PathBuf;

use crate::model::AppSettings;

/// Return `%APPDATA%\allgetgpui\settings.json`, falling back to a local config directory.
#[must_use]
pub fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("allgetgpui").join("settings.json"))
}

/// Load settings from disk, returning sensible defaults when absent or invalid.
#[must_use]
pub fn load_settings() -> AppSettings {
    let Some(path) = settings_path() else {
        return AppSettings::default();
    };
    let Ok(bytes) = fs::read(path) else {
        return AppSettings::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Persist settings atomically to `%APPDATA%\Parcel\settings.json`.
pub fn save_settings(settings: &AppSettings) -> std::io::Result<()> {
    let Some(path) = settings_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(settings)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}
