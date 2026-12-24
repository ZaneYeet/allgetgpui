//! Compact on-disk cache of installed apps and available updates.
//!
//! Loads immediately on launch so the Updates view renders instantaneously
//! while a fresh background scan refreshes it in place.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::model::{InstalledApp, PackageManager, PackageVariant, UpdateItem};

#[derive(Debug, Serialize, Deserialize)]
struct CachedVariant {
    manager: PackageManager,
    id: String,
    name: String,
    version: String,
    source: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedInstalled {
    id: String,
    name: String,
    version: String,
    available_version: Option<String>,
    manager: PackageManager,
    canonical_key: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedUpdate {
    canonical_key: String,
    name: String,
    id: String,
    installed_version: String,
    available_version: String,
    manager: PackageManager,
    original_manager: Option<PackageManager>,
    alternates: Vec<CachedVariant>,
}

/// An update that was skipped because the specific version doesn't apply to this system.
///
/// Keyed by `(manager, id, version)` so the unsupported version stays hidden across
/// restarts while any newer version automatically reappears.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedUpdate {
    pub manager: PackageManager,
    pub id: String,
    pub version: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheEnvelope {
    saved_at_unix: u64,
    installed: Vec<CachedInstalled>,
    updates: Vec<CachedUpdate>,
    #[serde(default)]
    skipped: Vec<SkippedUpdate>,
}

/// Snapshot loaded from disk.
pub struct LoadedCache {
    pub saved_at_unix: u64,
    pub installed: Vec<InstalledApp>,
    pub updates: Vec<UpdateItem>,
    pub skipped: Vec<SkippedUpdate>,
}

/// Return `true` if this exact `(manager, id, version)` update was marked inapplicable.
#[must_use]
pub fn is_skipped_update(
    skipped: &[SkippedUpdate],
    manager: PackageManager,
    id: &str,
    version: &str,
) -> bool {
    skipped
        .iter()
        .any(|s| s.manager == manager && s.id == id && s.version == version)
}

/// Return `%LOCALAPPDATA%\allgetgpui\updates_cache.json`.
#[must_use]
pub fn cache_path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("allgetgpui").join("updates_cache.json"))
}

/// Load the cached snapshot if present and valid.
#[must_use]
pub fn load_cache() -> Option<LoadedCache> {
    let path = cache_path()?;
    let bytes = fs::read(path).ok()?;
    let env: CacheEnvelope = serde_json::from_slice(&bytes).ok()?;

    let installed = env
        .installed
        .into_iter()
        .map(|i| InstalledApp {
            id: Arc::from(i.id),
            name: Arc::from(i.name),
            version: Arc::from(i.version),
            available_version: i.available_version.map(Arc::from),
            manager: i.manager,
            canonical_key: Arc::from(i.canonical_key),
        })
        .collect();

    let skipped = env.skipped;
    let updates: Vec<UpdateItem> = env
        .updates
        .into_iter()
        .filter(|u| !is_skipped_update(&skipped, u.manager, &u.id, &u.available_version))
        .map(|u| UpdateItem {
            canonical_key: Arc::from(u.canonical_key),
            name: Arc::from(u.name),
            id: Arc::from(u.id),
            installed_version: Arc::from(u.installed_version),
            available_version: Arc::from(u.available_version),
            manager: u.manager,
            original_manager: u.original_manager,
            alternates: u
                .alternates
                .into_iter()
                .map(|a| PackageVariant {
                    manager: a.manager,
                    id: Arc::from(a.id),
                    name: Arc::from(a.name),
                    version: Arc::from(a.version),
                    source: Arc::from(a.source),
                })
                .collect(),
            selected: false,
        })
        .collect();

    Some(LoadedCache {
        saved_at_unix: env.saved_at_unix,
        installed,
        updates,
        skipped,
    })
}

/// Atomically persist installed apps, available updates, and skipped versions for the next launch.
pub fn save_cache(
    installed: &[InstalledApp],
    updates: &[UpdateItem],
    skipped: &[SkippedUpdate],
) {
    let Some(path) = cache_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let saved_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let env = CacheEnvelope {
        saved_at_unix,
        installed: installed
            .iter()
            .map(|i| CachedInstalled {
                id: i.id.as_ref().to_string(),
                name: i.name.as_ref().to_string(),
                version: i.version.as_ref().to_string(),
                available_version: i.available_version.as_ref().map(|v| v.as_ref().to_string()),
                manager: i.manager,
                canonical_key: i.canonical_key.as_ref().to_string(),
            })
            .collect(),
        updates: updates
            .iter()
            .map(|u| CachedUpdate {
                canonical_key: u.canonical_key.as_ref().to_string(),
                name: u.name.as_ref().to_string(),
                id: u.id.as_ref().to_string(),
                installed_version: u.installed_version.as_ref().to_string(),
                available_version: u.available_version.as_ref().to_string(),
                manager: u.manager,
                original_manager: u.original_manager,
                alternates: u
                    .alternates
                    .iter()
                    .map(|a| CachedVariant {
                        manager: a.manager,
                        id: a.id.as_ref().to_string(),
                        name: a.name.as_ref().to_string(),
                        version: a.version.as_ref().to_string(),
                        source: a.source.as_ref().to_string(),
                    })
                    .collect(),
            })
            .collect(),
        skipped: skipped.to_vec(),
    };

    let Ok(json) = serde_json::to_vec(&env) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// Format a cached Unix timestamp relative to now (e.g. `from cache · 4m ago`).
#[must_use]
pub fn format_cache_age(saved_at_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(saved_at_unix, |d| d.as_secs());
    let secs = now.saturating_sub(saved_at_unix);
    if secs < 60 {
        format!("cached {secs}s ago")
    } else if secs < 3600 {
        format!("cached {}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("cached {}h ago", secs / 3600)
    } else {
        format!("cached {}d ago", secs / 86_400)
    }
}
