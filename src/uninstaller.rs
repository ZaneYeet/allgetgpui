//! Pure-Rust Bulk Crap Uninstaller (BCU)-inspired categorization, compatibility,
//! and deep-clean leftover scanning helpers.
//!
//! Zero external crates and zero .NET overhead:
//! - Classifies installed entries into **Games** vs **Apps**.
//! - Detects entries that are **not** backed by Winget, Scoop, or Chocolatey repositories
//!   (e.g. `ARP\...`, `MSIX\...`, raw GUID registry entries).
//! - Scans AppData, LocalAppData, ProgramData, Program Files, and `HKCU\Software` /
//!   `HKLM\Software` for orphaned leftovers with color-coded confidence ratings.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::model::{InstalledApp, PackageManager};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Type of leftover artifact discovered during a deep-clean scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftoverKind {
    Folder,
    RegistryKey,
}

/// Confidence rating for whether a leftover safely belongs to the uninstalled app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LeftoverConfidence {
    /// Exact name/ID match — pre-selected for removal.
    Safe,
    /// Partial/stem match — user should review before deleting.
    Check,
    /// Broad match or HKLM system key — unchecked by default.
    Caution,
}

impl LeftoverConfidence {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Safe => "Safe",
            Self::Check => "Check",
            Self::Caution => "Caution",
        }
    }
}

/// A single leftover directory or registry key found during a deep-clean scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverItem {
    pub kind: LeftoverKind,
    pub path: String,
    pub confidence: LeftoverConfidence,
    pub app_name: String,
    pub selected: bool,
}

/// High-level category for installed software on the Installed page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppCategory {
    Apps,
    Games,
}

/// Optional category filter for the Installed page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstalledCategoryFilter {
    #[default]
    All,
    Apps,
    Games,
}

/// Classify an installed package as a game or a regular app.
#[must_use]
pub fn categorize_app(app: &InstalledApp) -> AppCategory {
    if is_likely_game(app.name.as_ref(), app.id.as_ref()) {
        AppCategory::Games
    } else {
        AppCategory::Apps
    }
}

/// Return `true` when an installed entry is managed by Winget, Scoop, or Chocolatey's
/// native package repositories (as opposed to raw Windows `ARP\...` / `MSIX\...` entries).
#[must_use]
pub fn is_package_manager_managed(app: &InstalledApp) -> bool {
    match app.manager {
        PackageManager::Scoop | PackageManager::Chocolatey => true,
        PackageManager::Winget => {
            let id = app.id.as_ref();
            let upper = id.to_ascii_uppercase();
            if upper.starts_with("ARP\\")
                || upper.starts_with("MSIX\\")
                || upper.starts_with("MSI\\")
                || id.starts_with('{')
            {
                return false;
            }
            // Genuine Winget repo IDs use `Publisher.Package` (or `XP...` / `9...` Store IDs).
            // Raw display-like strings with spaces or backslashes are unmanaged local entries.
            !id.contains('\\') && !id.contains(' ')
        }
    }
}

/// Heuristic detector for games and game clients/launchers.
#[must_use]
pub fn is_likely_game(name: &str, id: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let i = id.to_ascii_lowercase();

    // Strong ID-based signals from Windows registry / Winget list.
    const ID_MARKERS: &[&str] = &[
        "steam app",
        "steamlibrary",
        "epicgames",
        "gog.com",
        "riotgames",
        "blizzard",
        "ubisoft",
        "origin",
        "electronicarts",
        "xbox",
        "minecraft",
        "roblox",
        "itch.io",
        "playnite",
        "heroicgameslauncher",
        "gog.galaxy",
        "valve.steam",
        "aimlabs",
        "fortnite",
        "valorant",
        "genshin",
        "honkai",
        "league of legends",
        "counter-strike",
        "dota 2",
        "elden ring",
        "cyberpunk",
        "baldur",
        "stardew",
        "terraria",
        "factorio",
        "helldivers",
        "overwatch",
        "apex legends",
    ];
    if ID_MARKERS.iter().any(|m| i.contains(m)) {
        return true;
    }

    // Name-based signals for games and game launchers.
    const NAME_MARKERS: &[&str] = &[
        "steam",
        "epic games",
        "gog galaxy",
        "riot client",
        "battle.net",
        "ubisoft connect",
        "ea app",
        "origin",
        "minecraft",
        "roblox",
        "fortnite",
        "valorant",
        "aimlabs",
        "counter-strike",
        "dota 2",
        "league of legends",
        "genshin impact",
        "honkai",
        "zenless zone zero",
        "overwatch",
        "apex legends",
        "call of duty",
        "warzone",
        "destiny 2",
        "elden ring",
        "cyberpunk",
        "baldur's gate",
        "stardew valley",
        "terraria",
        "hollow knight",
        "rocket league",
        "among us",
        "fall guys",
        "gta v",
        "grand theft auto",
        "red dead",
        "witcher",
        "skyrim",
        "fallout",
        "doom",
        "quake",
        "palworld",
        "helldivers",
        "diablo",
        "hearthstone",
        "world of warcraft",
        "playnite",
        "heroic",
        "retroarch",
        "pcsx2",
        "rpcs3",
        "dolphin emulator",
        "ppsspp",
        "ryujinx",
        "cemu",
        "gamepass",
        "game pass",
        "xbox game",
    ];
    if NAME_MARKERS.iter().any(|m| n.contains(m)) {
        return true;
    }

    false
}

/// Directory/key names that must never be flagged or deleted as leftovers.
const PROTECTED_NAMES: &[&str] = &[
    "windows",
    "system32",
    "syswow64",
    "microsoft",
    "common files",
    "program files",
    "program files (x86)",
    "programdata",
    "users",
    "appdata",
    "local",
    "locallow",
    "roaming",
    "programs",
    "packages",
    "temp",
    "cache",
    "google",
    "nvidia",
    "amd",
    "intel",
    "steam",
    "mozilla",
    "adobe",
    "policies",
    "classes",
    "clients",
    "wow6432node",
    "registeredapplications",
];

fn normalize_token(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn is_protected_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let norm = normalize_token(name);
    norm.len() < 4
        || PROTECTED_NAMES.contains(&lower.as_str())
        || PROTECTED_NAMES.contains(&norm.as_str())
}

/// Extract normalized match tokens `(exact_name_norm, id_tail_norm)` for leftover matching.
fn leftover_tokens(app_name: &str, package_id: &str) -> (String, String) {
    let name_norm = normalize_token(app_name);
    let id_tail = package_id
        .rsplit(['.', '\\', '/'])
        .next()
        .unwrap_or(package_id);
    let id_norm = normalize_token(id_tail);
    (name_norm, id_norm)
}

fn classify_match(
    candidate_name: &str,
    name_norm: &str,
    id_norm: &str,
    is_hklm: bool,
) -> Option<LeftoverConfidence> {
    if is_protected_name(candidate_name) {
        return None;
    }
    let cand_norm = normalize_token(candidate_name);
    if cand_norm.len() < 4 {
        return None;
    }
    let exact = (!name_norm.is_empty() && name_norm.len() >= 4 && cand_norm == name_norm)
        || (!id_norm.is_empty() && id_norm.len() >= 4 && cand_norm == id_norm);
    if exact {
        return Some(if is_hklm {
            LeftoverConfidence::Check
        } else {
            LeftoverConfidence::Safe
        });
    }
    // Partial substring match only when our app token is distinctive (>= 6 chars).
    let partial = (name_norm.len() >= 6 && cand_norm.contains(name_norm))
        || (id_norm.len() >= 6 && cand_norm.contains(id_norm));
    if partial {
        return Some(if is_hklm {
            LeftoverConfidence::Caution
        } else {
            LeftoverConfidence::Check
        });
    }
    None
}

fn scan_dir_children(
    root: &Path,
    app_name: &str,
    name_norm: &str,
    id_norm: &str,
    out: &mut Vec<LeftoverItem>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(confidence) = classify_match(dir_name, name_norm, id_norm, false) {
            let full = path.to_string_lossy().into_owned();
            if !out.iter().any(|i| i.kind == LeftoverKind::Folder && i.path == full) {
                out.push(LeftoverItem {
                    kind: LeftoverKind::Folder,
                    path: full,
                    confidence,
                    app_name: app_name.to_string(),
                    selected: confidence == LeftoverConfidence::Safe,
                });
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn scan_registry_root(
    hive_root: &str,
    is_hklm: bool,
    app_name: &str,
    name_norm: &str,
    id_norm: &str,
    out: &mut Vec<LeftoverItem>,
) {
    use std::os::windows::process::CommandExt;

    let output = Command::new("reg.exe")
        .args(["query", hive_root, "/k", "/f", app_name])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let Ok(out_bytes) = output else {
        return;
    };
    let text = String::from_utf8_lossy(&out_bytes.stdout);
    let prefix = format!("{hive_root}\\").to_ascii_lowercase();
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.to_ascii_lowercase().starts_with(&prefix) {
            continue;
        }
        let Some(key_name) = trimmed.rsplit('\\').next() else {
            continue;
        };
        if let Some(confidence) = classify_match(key_name, name_norm, id_norm, is_hklm)
            && !out
                .iter()
                .any(|i| i.kind == LeftoverKind::RegistryKey && i.path.eq_ignore_ascii_case(trimmed))
        {
            out.push(LeftoverItem {
                kind: LeftoverKind::RegistryKey,
                path: trimmed.to_string(),
                confidence,
                app_name: app_name.to_string(),
                selected: confidence == LeftoverConfidence::Safe,
            });
        }
    }
}

/// Scan common Windows folders and registry software hives for leftovers matching `(app_name, package_id)`.
#[must_use]
pub fn scan_leftovers(targets: &[(String, String)]) -> Vec<LeftoverItem> {
    let mut results = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Some(dir) = dirs::data_local_dir() {
        roots.push(dir);
    }
    if let Some(dir) = dirs::config_dir() {
        roots.push(dir);
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(pd));
    }
    if let Ok(pf) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(pf));
    }
    if let Ok(pfx86) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(pfx86));
    }

    for (app_name, package_id) in targets {
        let (name_norm, id_norm) = leftover_tokens(app_name, package_id);
        if name_norm.len() < 4 && id_norm.len() < 4 {
            continue;
        }
        for root in &roots {
            scan_dir_children(root, app_name, &name_norm, &id_norm, &mut results);
        }
        #[cfg(target_os = "windows")]
        {
            scan_registry_root(
                r"HKEY_CURRENT_USER\Software",
                false,
                app_name,
                &name_norm,
                &id_norm,
                &mut results,
            );
            scan_registry_root(
                r"HKEY_LOCAL_MACHINE\Software",
                true,
                app_name,
                &name_norm,
                &id_norm,
                &mut results,
            );
        }
    }

    // Sort highest confidence first (Safe -> Check -> Caution), then path.
    results.sort_by(|a, b| a.confidence.cmp(&b.confidence).then_with(|| a.path.cmp(&b.path)));
    results
}

/// Remove only user-selected leftover folders and registry keys, double-checking safety rules.
pub fn delete_leftovers(items: &[LeftoverItem]) -> (usize, Vec<String>) {
    let mut removed = 0usize;
    let mut errors = Vec::new();

    for item in items.iter().filter(|i| i.selected) {
        let leaf = item.path.rsplit(['\\', '/']).next().unwrap_or("");
        if is_protected_name(leaf) {
            errors.push(format!("Skipped protected item: {}", item.path));
            continue;
        }
        match item.kind {
            LeftoverKind::Folder => {
                let p = Path::new(&item.path);
                if p.is_dir() {
                    match std::fs::remove_dir_all(p) {
                        Ok(()) => removed += 1,
                        Err(err) => errors.push(format!("Folder {}: {err}", item.path)),
                    }
                }
            }
            LeftoverKind::RegistryKey => {
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::process::CommandExt;
                    let status = Command::new("reg.exe")
                        .args(["delete", &item.path, "/f"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped())
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                    match status {
                        Ok(out) if out.status.success() => removed += 1,
                        Ok(out) => {
                            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
                            errors.push(format!(
                                "Registry {}: {}",
                                item.path,
                                if msg.is_empty() {
                                    "access denied (try after admin prompt)".to_string()
                                } else {
                                    msg
                                }
                            ));
                        }
                        Err(err) => errors.push(format!("Registry {}: {err}", item.path)),
                    }
                }
            }
        }
    }

    (removed, errors)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn fake_app(id: &str, name: &str, manager: PackageManager) -> InstalledApp {
        InstalledApp {
            id: Arc::from(id),
            name: Arc::from(name),
            version: Arc::from("1.0.0"),
            available_version: None,
            manager,
            canonical_key: Arc::from("test"),
        }
    }

    #[test]
    fn categorizes_steam_and_launchers_as_games() {
        let aimlabs = fake_app(
            r"ARP\Machine\X64\Steam App 714010",
            "Aimlabs",
            PackageManager::Winget,
        );
        assert_eq!(categorize_app(&aimlabs), AppCategory::Games);
        assert!(!is_package_manager_managed(&aimlabs));

        let steam = fake_app("Valve.Steam", "Steam", PackageManager::Winget);
        assert_eq!(categorize_app(&steam), AppCategory::Games);
        assert!(is_package_manager_managed(&steam));
    }

    #[test]
    fn identifies_unmanaged_arp_and_msix_entries() {
        let amd = fake_app(
            r"MSIX\AdvancedMicroDevicesInc-2.AMDRadeonSoftware_10.25.10397.0_x64",
            "AMD Radeon Software",
            PackageManager::Winget,
        );
        assert_eq!(categorize_app(&amd), AppCategory::Apps);
        assert!(!is_package_manager_managed(&amd));

        let animizo = fake_app(
            r"ARP\Machine\X64\{34F9D67D-A486-4814-8AC0-062AA8D6A709}_is1",
            "AnimizoFX",
            PackageManager::Winget,
        );
        assert!(!is_package_manager_managed(&animizo));

        let abdm = fake_app(
            "amir1376.ABDownloadManager",
            "AB Download Manager",
            PackageManager::Winget,
        );
        assert_eq!(categorize_app(&abdm), AppCategory::Apps);
        assert!(is_package_manager_managed(&abdm));

        let scoop_app = fake_app("ripgrep", "ripgrep", PackageManager::Scoop);
        assert!(is_package_manager_managed(&scoop_app));
    }
}
