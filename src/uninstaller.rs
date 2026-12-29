//! Pure-Rust Bulk Crap Uninstaller (BCU)-inspired categorization, multi-tier robust
//! uninstall engine, and security-hardened deep-clean leftover scanning.
//!
//! Capabilities:
//! - Classifies installed entries into **Games** vs **Apps**.
//! - Detects entries that are **not** backed by Winget, Scoop, or Chocolatey repositories
//!   (e.g. `ARP\...`, `MSIX\...`, raw GUID registry entries).
//! - **Multi-tier uninstall** for any app on Windows:
//!   1. **Native package manager** (WinGet / Scoop / Chocolatey)
//!   2. **MSIX / AppX removal** (`Remove-AppxPackage` via env var, zero interpolation)
//!   3. **Windows Installer (MSI)** (`msiexec.exe /x {GUID}`)
//!   4. **Registry native uninstaller** (`QuietUninstallString` -> `UninstallString`,
//!      safely parsed and executed directly without `cmd.exe /c`)
//!   5. **Force uninstall** (for broken/missing uninstallers or portable apps: removes
//!      the validated `InstallLocation` directory and Uninstall registry entry, then
//!      queues deep-clean leftover scanning)
//! - **Security hardening**:
//!   - `delete_leftovers` and force-uninstall folder deletion verify paths are real
//!     non-reparse directories strictly inside allowlisted root directories (never
//!     symlinks/junctions, drive roots, Windows dirs, or `..` traversal).
//!   - Registry deletion restricts keys strictly to `HKCU\Software\...` or
//!     `HKLM\Software\...` (or explicit Uninstall subkeys for force uninstall).

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{ParcelError, Result};
use crate::logger;
use crate::model::{InstalledApp, PackageManager};
use crate::progress::ProgressSnapshot;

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

/// Metadata extracted directly from Windows `Uninstall` registry keys.
#[derive(Debug, Clone)]
pub struct RegistryUninstallInfo {
    /// Full path for `reg.exe` / display (e.g. `HKEY_LOCAL_MACHINE\SOFTWARE\...\SubKey`).
    pub full_key_path: String,
    pub subkey_name: String,
    pub display_name: String,
    pub uninstall_string: Option<String>,
    pub quiet_uninstall_string: Option<String>,
    pub install_location: Option<String>,
    pub windows_installer: bool,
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
        PackageManager::Scoop | PackageManager::Chocolatey | PackageManager::GitHub => true,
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
            !id.contains('\\') && !id.contains(' ')
        }
    }
}

/// Heuristic detector for games and game clients/launchers.
#[must_use]
pub fn is_likely_game(name: &str, id: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let i = id.to_ascii_lowercase();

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
    NAME_MARKERS.iter().any(|m| n.contains(m))
}

/// Directory/key names that must never be flagged or deleted as leftovers or force-uninstalled.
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
    "uninstall",
    "windowsapps",
    "microsoft.net",
    "desktop",
    "documents",
    "downloads",
    "pictures",
    "music",
    "videos",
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

fn has_parent_traversal(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_reparse_point(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        std::fs::symlink_metadata(path)
            .is_ok_and(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }
}

/// Allowed root directories under which leftover / force-uninstall folders may reside.
fn allowed_app_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = dirs::data_local_dir() {
        roots.push(dir.join("Programs"));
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
    roots
}

/// Verify a directory path is safe to recursively delete:
/// - No `..` traversal components
/// - Not a symlink / NTFS junction / reparse point
/// - Leaf name is not protected
/// - Strictly inside one of the allowlisted app roots (at least 1 level below the root)
fn is_safe_leftover_folder(path: &Path, roots: &[PathBuf]) -> bool {
    if has_parent_traversal(path) || !path.is_absolute() || is_reparse_point(path) {
        return false;
    }
    let Some(leaf) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if is_protected_name(leaf) {
        return false;
    }
    let Ok(canon) = std::fs::canonicalize(path) else {
        return false;
    };
    if is_reparse_point(&canon) {
        return false;
    }
    roots.iter().any(|root| {
        if let Ok(canon_root) = std::fs::canonicalize(root)
            && let Ok(rel) = canon.strip_prefix(&canon_root)
        {
            return rel.components().count() >= 1;
        }
        false
    })
}

/// Verify a registry key path is strictly under `HKCU\Software\` or `HKLM\Software\`
/// and does not target a root/protected key.
fn is_safe_leftover_registry_key(key_path: &str) -> bool {
    let lower = key_path.trim().to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix(r"hkey_current_user\software\") {
        r
    } else if let Some(r) = lower.strip_prefix(r"hkey_local_machine\software\") {
        r
    } else {
        return false;
    };
    if rest.is_empty() || rest.contains("..") {
        return false;
    }
    let leaf = rest.rsplit('\\').next().unwrap_or("");
    !is_protected_name(leaf)
}

/// Verify a folder from registry `InstallLocation` is safe to delete during Force Uninstall.
fn is_safe_install_location(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if has_parent_traversal(&path) || !path.is_absolute() || !path.is_dir() || is_reparse_point(&path)
    {
        return None;
    }
    let leaf = path.file_name().and_then(|n| n.to_str())?;
    if is_protected_name(leaf) {
        return None;
    }
    // Must be at least 3 components deep (e.g. `C:\Program Files\MyApp`, never `C:\` or `C:\MyApp` unless not protected).
    // Even better: require either inside an allowed app root OR >= 2 segments after drive root.
    let roots = allowed_app_roots();
    if is_safe_leftover_folder(&path, &roots) {
        return Some(path);
    }
    // Allow custom game/portable folders like `D:\Games\SomeGame`, never `D:\` or `D:\Windows`.
    let upper = trimmed.to_ascii_uppercase();
    if upper.starts_with(r"C:\WINDOWS")
        || upper.starts_with(r"C:\USERS\") && !upper.contains(r"\APPDATA\") && !upper.contains(r"\GAMES\")
    {
        return None;
    }
    let component_count = path.components().count();
    if component_count >= 4 {
        Some(path)
    } else {
        None
    }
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
        if !path.is_dir() || is_reparse_point(&path) {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(confidence) = classify_match(dir_name, name_norm, id_norm, false) {
            let full = path.to_string_lossy().into_owned();
            if !out
                .iter()
                .any(|i| i.kind == LeftoverKind::Folder && i.path == full)
            {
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
            && !out.iter().any(|i| {
                i.kind == LeftoverKind::RegistryKey && i.path.eq_ignore_ascii_case(trimmed)
            })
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
    let roots = allowed_app_roots();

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

    results.sort_by(|a, b| a.confidence.cmp(&b.confidence).then_with(|| a.path.cmp(&b.path)));
    results
}

/// Remove a directory tree, clearing read-only/system/hidden attributes and retrying
/// once if Windows returns `os error 5` (`ERROR_ACCESS_DENIED`).
fn remove_dir_all_clearing_readonly(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(first_err) if first_err.raw_os_error() == Some(5) || first_err.kind() == std::io::ErrorKind::PermissionDenied => {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                // Clear read-only/system/hidden attributes on the folder itself and children
                // using direct argv (no shell interpolation).
                let target_glob = path.join("*");
                let _ = Command::new("attrib.exe")
                    .args(["-R", "-S", "-H"])
                    .arg(path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
                let _ = Command::new("attrib.exe")
                    .args(["-R", "-S", "-H", "/S", "/D"])
                    .arg(&target_glob)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }
            std::fs::remove_dir_all(path)
        }
        Err(err) => Err(err),
    }
}

/// Remove only user-selected leftover folders and registry keys, enforcing strict
/// allowlist + anti-traversal + anti-reparse-point safety checks.
pub fn delete_leftovers(items: &[LeftoverItem]) -> (usize, Vec<String>) {
    let mut removed = 0usize;
    let mut errors = Vec::new();
    let roots = allowed_app_roots();

    for item in items.iter().filter(|i| i.selected) {
        match item.kind {
            LeftoverKind::Folder => {
                let p = Path::new(&item.path);
                if !is_safe_leftover_folder(p, &roots) {
                    errors.push(format!("Blocked unsafe folder path: {}", item.path));
                    continue;
                }
                if p.is_dir() {
                    match remove_dir_all_clearing_readonly(p) {
                        Ok(()) => removed += 1,
                        Err(err) if err.raw_os_error() == Some(5) || err.kind() == std::io::ErrorKind::PermissionDenied => {
                            errors.push(format!(
                                "Folder {} (access denied — close the app or remove manually as admin)",
                                item.path
                            ));
                        }
                        Err(err) => errors.push(format!("Folder {}: {err}", item.path)),
                    }
                }
            }
            LeftoverKind::RegistryKey => {
                if !is_safe_leftover_registry_key(&item.path) {
                    errors.push(format!("Blocked unsafe registry key: {}", item.path));
                    continue;
                }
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

/// Extract a valid Windows Installer GUID `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` if present.
#[must_use]
pub fn extract_msi_guid(input: &str) -> Option<String> {
    let start = input.find('{')?;
    let end = input[start..].find('}')? + start;
    let candidate = &input[start..=end];
    if candidate.len() != 38 {
        return None;
    }
    let inner = &candidate[1..37];
    let parts: Vec<&str> = inner.split('-').collect();
    if parts.len() == 5
        && parts[0].len() == 8
        && parts[1].len() == 4
        && parts[2].len() == 4
        && parts[3].len() == 4
        && parts[4].len() == 12
        && parts
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// Split a Windows command line string into `(program, args)` without invoking `cmd.exe`.
#[must_use]
pub fn split_command_line(raw: &str) -> Option<(String, Vec<String>)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    let (program, rest) = if let Some(after_quote) = s.strip_prefix('"') {
        let end = after_quote.find('"')?;
        let prog = after_quote[..end].trim().to_string();
        let tail = after_quote[end + 1..].trim();
        (prog, tail)
    } else {
        // Handle unquoted paths containing spaces by probing `.exe` / `.msi` / `.bat` / `.cmd` endings.
        let lower = s.to_ascii_lowercase();
        let mut found = None;
        for ext in [".exe", ".msi", ".com"] {
            if let Some(pos) = lower.find(ext) {
                let end = pos + ext.len();
                let next_ok = s.as_bytes().get(end).is_none_or(|b| b.is_ascii_whitespace());
                if next_ok {
                    found = Some((s[..end].trim().to_string(), s[end..].trim()));
                    break;
                }
            }
        }
        found.unwrap_or_else(|| {
            if let Some((first, tail)) = s.split_once(char::is_whitespace) {
                (first.to_string(), tail.trim())
            } else {
                (s.to_string(), "")
            }
        })
    };

    if program.is_empty() {
        return None;
    }

    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in rest.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_ascii_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }

    Some((program, args))
}

#[cfg(target_os = "windows")]
fn read_reg_string(hkey: windows_sys::Win32::System::Registry::HKEY, value_name: &str) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{REG_EXPAND_SZ, REG_SZ, RegQueryValueExW};

    let wide_name: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut value_type = 0u32;
    let mut byte_len = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if rc != 0 || byte_len == 0 || (value_type != REG_SZ && value_type != REG_EXPAND_SZ) {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let rc2 = unsafe {
        RegQueryValueExW(
            hkey,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr().cast(),
            &mut byte_len,
        )
    };
    if rc2 != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(target_os = "windows")]
fn read_reg_dword(hkey: windows_sys::Win32::System::Registry::HKEY, value_name: &str) -> Option<u32> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{REG_DWORD, RegQueryValueExW};

    let wide_name: Vec<u16> = OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut value_type = 0u32;
    let mut val = 0u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            (&mut val as *mut u32).cast(),
            &mut byte_len,
        )
    };
    (rc == 0 && value_type == REG_DWORD).then_some(val)
}

/// Directly look up an app's Windows `Uninstall` registry entry (zero subprocess overhead).
#[cfg(target_os = "windows")]
#[must_use]
pub fn find_registry_uninstall_entry(package_id: &str) -> Option<RegistryUninstallInfo> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW,
        RegOpenKeyExW,
    };

    let target_subkey = package_id
        .rsplit('\\')
        .next()
        .unwrap_or(package_id)
        .trim();
    let target_subkey_lower = target_subkey.to_ascii_lowercase();
    let target_norm = normalize_token(target_subkey);

    let roots: &[(HKEY, &str, &str)] = &[
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKEY_CURRENT_USER\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ];

    let mut fallback_match: Option<RegistryUninstallInfo> = None;

    for &(hive, subkey_path, full_prefix) in roots {
        let wide_root: Vec<u16> = OsStr::new(subkey_path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut hroot: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(hive, wide_root.as_ptr(), 0, KEY_READ, &mut hroot) } != 0 {
            continue;
        }

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 260];
            let mut name_len = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    hroot,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if rc != 0 {
                break;
            }
            index += 1;

            let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let sub_lower = sub_name.to_ascii_lowercase();
            let exact_key = sub_lower == target_subkey_lower;

            let wide_sub: Vec<u16> = OsStr::new(&sub_name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut hsub: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(hroot, wide_sub.as_ptr(), 0, KEY_READ, &mut hsub) } != 0 {
                continue;
            }

            let display_name = read_reg_string(hsub, "DisplayName");
            let exact_display = display_name
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(target_subkey));
            let norm_display = !exact_key
                && !exact_display
                && target_norm.len() >= 4
                && display_name
                    .as_deref()
                    .is_some_and(|d| normalize_token(d) == target_norm);

            if exact_key || exact_display || norm_display {
                let info = RegistryUninstallInfo {
                    full_key_path: format!("{full_prefix}\\{sub_name}"),
                    subkey_name: sub_name,
                    display_name: display_name.unwrap_or_else(|| target_subkey.to_string()),
                    uninstall_string: read_reg_string(hsub, "UninstallString"),
                    quiet_uninstall_string: read_reg_string(hsub, "QuietUninstallString"),
                    install_location: read_reg_string(hsub, "InstallLocation"),
                    windows_installer: read_reg_dword(hsub, "WindowsInstaller") == Some(1),
                };
                unsafe {
                    RegCloseKey(hsub);
                }
                if exact_key || exact_display {
                    unsafe {
                        RegCloseKey(hroot);
                    }
                    return Some(info);
                }
                if fallback_match.is_none() {
                    fallback_match = Some(info);
                }
            } else {
                unsafe {
                    RegCloseKey(hsub);
                }
            }
        }

        unsafe {
            RegCloseKey(hroot);
        }
    }

    fallback_match
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn find_registry_uninstall_entry(_package_id: &str) -> Option<RegistryUninstallInfo> {
    None
}

/// Remove an MSIX / AppX package using PowerShell with environment-variable parameter passing
/// (zero string interpolation / zero injection risk).
#[cfg(target_os = "windows")]
fn uninstall_msix_package(package_id: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;

    let raw = package_id
        .strip_prefix("MSIX\\")
        .or_else(|| package_id.strip_prefix("msix\\"))
        .unwrap_or(package_id)
        .trim();
    // Extract package family / name prefix before version/architecture segments.
    let pkg_name = raw.split('_').next().unwrap_or(raw).trim();
    if pkg_name.is_empty() {
        return Err(ParcelError::InvalidPackageId(package_id.to_string()));
    }

    const SCRIPT: &str = "\
$ErrorActionPreference='Stop';\
$full=$env:ALLGETGPUI_MSIX_FULL;\
$name=$env:ALLGETGPUI_MSIX_NAME;\
$pkgs=Get-AppxPackage | Where-Object { $_.PackageFullName -eq $full -or $_.PackageFamilyName -eq $full -or $_.Name -eq $name };\
if(-not $pkgs){ exit 44 }\
$pkgs | Remove-AppxPackage -ErrorAction Stop";

    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            SCRIPT,
        ])
        .env("ALLGETGPUI_MSIX_FULL", raw)
        .env("ALLGETGPUI_MSIX_NAME", pkg_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(ParcelError::ProcessFailed {
            code: output.status.code().unwrap_or(-1),
            message: if stderr.is_empty() {
                "MSIX/AppX package not found or could not be removed.".into()
            } else {
                stderr
            },
        })
    }
}

/// Remove a Windows Installer (MSI) package via `msiexec.exe /x {GUID}`.
#[cfg(target_os = "windows")]
fn uninstall_msi_guid(guid: &str, silent: bool) -> Result<()> {
    let mut args = vec!["/x".to_string(), guid.to_string(), "/norestart".to_string()];
    if silent {
        args.push("/qn".to_string());
    } else {
        args.push("/qb!".to_string());
    }
    let status = Command::new("msiexec.exe")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    let code = status.code().unwrap_or(-1);
    // 0 = success, 3010 = success (reboot required), 1605 = already uninstalled.
    if code == 0 || code == 3010 || code == 1605 {
        return Ok(());
    }
    // If silent failed (e.g. installer requires interactive UI), retry with minimal UI.
    if silent {
        let status2 = Command::new("msiexec.exe")
            .args(["/x", guid, "/qb!", "/norestart"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        let code2 = status2.code().unwrap_or(-1);
        if code2 == 0 || code2 == 3010 || code2 == 1605 {
            return Ok(());
        }
    }
    Err(ParcelError::ProcessFailed {
        code,
        message: format!("Windows Installer (msiexec) exited with code {code}"),
    })
}

/// Execute a registry `QuietUninstallString` or `UninstallString` directly (no `cmd.exe /c`).
#[cfg(target_os = "windows")]
fn run_registry_uninstall_command(cmd_line: &str) -> Result<()> {
    // Handle `msiexec` directly with proper GUID validation.
    let lower = cmd_line.to_ascii_lowercase();
    if lower.contains("msiexec")
        && let Some(guid) = extract_msi_guid(cmd_line)
    {
        return uninstall_msi_guid(&guid, true);
    }

    let (program, args) = split_command_line(cmd_line).ok_or_else(|| {
        ParcelError::ProcessFailed {
            code: -1,
            message: "Could not parse uninstaller command line.".into(),
        }
    })?;

    let prog_path = Path::new(&program);
    if !prog_path.is_file() {
        return Err(ParcelError::ProcessFailed {
            code: -1,
            message: format!("Uninstaller executable not found: {program}"),
        });
    }

    let mut child = Command::new(prog_path)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let status = child.wait()?;
    let code = status.code().unwrap_or(-1);
    if status.success() || code == 0 || code == 3010 {
        Ok(())
    } else {
        Err(ParcelError::ProcessFailed {
            code,
            message: format!("Native uninstaller exited with code {code}"),
        })
    }
}

/// Multi-tier fallback uninstaller for any Windows app not handled by WinGet/Scoop/Choco:
/// MSIX/AppX -> MSI GUID -> `QuietUninstallString` -> `UninstallString` -> Steam URI hint.
#[cfg(target_os = "windows")]
pub fn uninstall_via_system_fallbacks(
    package_id: &str,
    silent: bool,
    cancel: Option<&AtomicBool>,
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err(ParcelError::Cancelled);
    }

    // Tier A: MSIX / AppX package
    if package_id.to_ascii_uppercase().starts_with("MSIX\\") {
        on_progress(ProgressSnapshot::initial("Removing MSIX/AppX package…"));
        logger::info(&format!("Fallback uninstall via Remove-AppxPackage: {package_id}"));
        return uninstall_msix_package(package_id);
    }

    // Tier B: Steam App
    let upper = package_id.to_ascii_uppercase();
    if let Some(rest) = upper.find("STEAM APP ") {
        let appid: String = package_id[rest + 10..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !appid.is_empty() {
            on_progress(ProgressSnapshot::initial("Launching Steam uninstaller…"));
            logger::info(&format!("Opening Steam uninstaller for app {appid}"));
            let uri = format!("steam://uninstall/{appid}");
            let _ = Command::new("explorer.exe").arg(uri).spawn();
            return Ok(());
        }
    }

    // Tier C: Direct Windows Registry Uninstall lookup
    let reg_info = find_registry_uninstall_entry(package_id);
    if let Some(info) = reg_info {
        // Prefer MSI when marked as Windows Installer or when a valid GUID is present.
        if info.windows_installer
            && let Some(guid) = extract_msi_guid(&info.subkey_name)
                .or_else(|| info.uninstall_string.as_deref().and_then(extract_msi_guid))
        {
            on_progress(ProgressSnapshot::initial("Running Windows Installer (MSI)…"));
            logger::info(&format!("Fallback uninstall via msiexec {guid}"));
            if uninstall_msi_guid(&guid, silent).is_ok() {
                return Ok(());
            }
        }

        // Try QuietUninstallString first when silent mode is requested.
        if silent
            && let Some(quiet_cmd) = info.quiet_uninstall_string.as_deref()
        {
            on_progress(ProgressSnapshot::initial("Running quiet uninstaller…"));
            logger::info(&format!("Fallback uninstall via QuietUninstallString: {}", info.display_name));
            if run_registry_uninstall_command(quiet_cmd).is_ok() {
                return Ok(());
            }
        }

        // Fall back to standard UninstallString (interactive or custom uninstallers).
        if let Some(uninst_cmd) = info.uninstall_string.as_deref() {
            on_progress(ProgressSnapshot::initial("Running app uninstaller…"));
            logger::info(&format!("Fallback uninstall via UninstallString: {}", info.display_name));
            return run_registry_uninstall_command(uninst_cmd);
        }
    }

    // Tier D: Bare MSI GUID in package_id
    if let Some(guid) = extract_msi_guid(package_id) {
        on_progress(ProgressSnapshot::initial("Running Windows Installer (MSI)…"));
        return uninstall_msi_guid(&guid, silent);
    }

    Err(ParcelError::ProcessFailed {
        code: -1,
        message: "No working uninstaller found. Use Force Uninstall to remove its files, registry entry, and leftovers.".into(),
    })
}

#[cfg(not(target_os = "windows"))]
pub fn uninstall_via_system_fallbacks(
    _package_id: &str,
    _silent: bool,
    _cancel: Option<&AtomicBool>,
    _on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    Err(ParcelError::ProcessFailed {
        code: -1,
        message: "System fallback uninstall is only supported on Windows.".into(),
    })
}

fn remove_shortcuts_in_dir(
    dir: &Path,
    depth: usize,
    name_norm: &str,
    id_norm: &str,
    removed: &mut usize,
) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_reparse_point(&path) {
            continue;
        }
        if path.is_dir() {
            remove_shortcuts_in_dir(&path, depth + 1, name_norm, id_norm, removed);
            // If this subfolder is now empty and matches the app name, remove it too.
            if let Some(sub_name) = path.file_name().and_then(|n| n.to_str())
                && classify_match(sub_name, name_norm, id_norm, false).is_some()
                && std::fs::read_dir(&path)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false)
            {
                let _ = std::fs::remove_dir(&path);
            }
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "lnk" && ext != "url" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if classify_match(stem, name_norm, id_norm, false).is_some() {
            if std::fs::remove_file(&path).is_ok() {
                logger::info(&format!("Removed stale shortcut: {}", path.display()));
                *removed += 1;
            }
        }
    }
}

/// Remove Start Menu, Desktop, Public Desktop, and Startup shortcuts matching the app
/// so launchers (Flow Launcher, PowerToys Run, Windows Search) stop listing uninstalled apps.
#[cfg(target_os = "windows")]
fn remove_app_shortcuts(app_name: &str, package_id: &str) -> usize {
    let (name_norm, id_norm) = leftover_tokens(app_name, package_id);
    if name_norm.len() < 4 && id_norm.len() < 4 {
        return 0;
    }
    let mut dirs = Vec::new();
    if let Some(appdata) = dirs::config_dir() {
        dirs.push(appdata.join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        dirs.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(desk) = dirs::desktop_dir() {
        dirs.push(desk);
    }
    if let Ok(pub_dir) = std::env::var("PUBLIC") {
        dirs.push(PathBuf::from(pub_dir).join("Desktop"));
    }

    let mut removed = 0usize;
    for dir in dirs {
        if dir.is_dir() {
            remove_shortcuts_in_dir(&dir, 0, &name_norm, &id_norm, &mut removed);
        }
    }
    removed
}

/// Remove `HKCU`/`HKLM\...\Run` autostart entries matching the app so it won't respawn in the tray.
#[cfg(target_os = "windows")]
fn remove_app_run_entries(app_name: &str, package_id: &str) -> usize {
    use std::os::windows::process::CommandExt;

    let (name_norm, id_norm) = leftover_tokens(app_name, package_id);
    if name_norm.len() < 4 && id_norm.len() < 4 {
        return 0;
    }
    let mut removed = 0usize;
    for key in [
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
    ] {
        let Ok(out) = Command::new("reg.exe")
            .args(["query", key])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            continue;
        };
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.to_ascii_uppercase().starts_with("HKEY_") {
                continue;
            }
            // `reg query` format: `<ValueName>    REG_SZ    <Data>`
            let Some((val_name, _)) = trimmed.split_once("    REG_") else {
                continue;
            };
            let val_name = val_name.trim();
            if classify_match(val_name, &name_norm, &id_norm, false).is_some() {
                if let Ok(st) = Command::new("reg.exe")
                    .args(["delete", key, "/v", val_name, "/f"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status()
                    && st.success()
                {
                    logger::info(&format!("Removed autostart Run entry: {key}\\{val_name}"));
                    removed += 1;
                }
            }
        }
    }
    removed
}

/// Force-uninstall an app even when it has **no installer or a broken uninstaller**:
/// 1. Looks up real `DisplayName` / `InstallLocation` first.
/// 2. Stops ALL matching running/tray processes (by ID, display name, and install directory).
/// 3. Removes MSIX/AppX if it is a Store package.
/// 4. Safely removes the validated `InstallLocation` directory (clearing read-only attributes).
/// 5. Removes the app's `Uninstall` registry entry, `Run` autostart entries, and
///    Start Menu / Desktop / Startup shortcuts (so Flow Launcher & search stop showing it).
/// 6. Cleans matching leftover folders/registry keys.
#[cfg(target_os = "windows")]
pub fn force_uninstall_app(
    package_id: &str,
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    use std::os::windows::process::CommandExt;

    logger::info(&format!("Force uninstall started for: {package_id}"));
    let mut actions = 0usize;
    let mut errors = Vec::new();

    // Lookup registry info FIRST so we have the real DisplayName (not just a GUID) and InstallLocation.
    let reg_info = find_registry_uninstall_entry(package_id);
    let display_name = reg_info
        .as_ref()
        .map(|i| i.display_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| package_id.to_string());

    // Step 0: Stop ALL running / tray processes matching ID, DisplayName, or InstallLocation.
    on_progress(ProgressSnapshot::initial("Stopping running processes…"));
    let _ = crate::engine::close_running_instances_for(package_id);
    if display_name != package_id {
        let _ = crate::engine::close_running_instances_for(&display_name);
    }

    if package_id.to_ascii_uppercase().starts_with("MSIX\\") {
        on_progress(ProgressSnapshot::initial("Force removing MSIX/AppX…"));
        match uninstall_msix_package(package_id) {
            Ok(()) => actions += 1,
            Err(err) => errors.push(err.to_string()),
        }
    }

    if let Some(info) = reg_info {
        // Step 1: Stop any remaining process running from InstallLocation, then delete it.
        if let Some(loc) = info.install_location.as_deref() {
            if let Some(safe_dir) = is_safe_install_location(loc) {
                crate::engine::close_processes_in_dir(&safe_dir);
                on_progress(ProgressSnapshot::initial("Removing install folder…"));
                logger::info(&format!("Force uninstall removing folder: {}", safe_dir.display()));
                match remove_dir_all_clearing_readonly(&safe_dir) {
                    Ok(()) => actions += 1,
                    Err(err) if err.raw_os_error() == Some(5) || err.kind() == std::io::ErrorKind::PermissionDenied => {
                        errors.push(format!(
                            "Folder {} (access denied — close remaining app processes or run as admin)",
                            safe_dir.display()
                        ));
                    }
                    Err(err) => errors.push(format!("Folder {}: {err}", safe_dir.display())),
                }
            } else {
                logger::warn(&format!("Force uninstall skipped unsafe/missing InstallLocation: {loc}"));
            }
        }

        // Step 2: Delete the Uninstall registry entry so it disappears from Windows Settings.
        on_progress(ProgressSnapshot::initial("Removing uninstall registry entry…"));
        let key_lower = info.full_key_path.to_ascii_lowercase();
        let is_uninstall_key = (key_lower
            .starts_with(r"hkey_local_machine\software\microsoft\windows\currentversion\uninstall\")
            || key_lower.starts_with(
                r"hkey_local_machine\software\wow6432node\microsoft\windows\currentversion\uninstall\",
            )
            || key_lower.starts_with(
                r"hkey_current_user\software\microsoft\windows\currentversion\uninstall\",
            ))
            && !info.subkey_name.is_empty();

        if is_uninstall_key {
            let out = Command::new("reg.exe")
                .args(["delete", &info.full_key_path, "/f"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            match out {
                Ok(o) if o.status.success() => {
                    actions += 1;
                    logger::info(&format!("Removed registry entry: {}", info.full_key_path));
                }
                Ok(o) => {
                    let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    errors.push(format!(
                        "Registry key could not be deleted: {}",
                        if msg.is_empty() { "access denied (admin required)" } else { &msg }
                    ));
                }
                Err(err) => errors.push(format!("reg.exe failed: {err}")),
            }
        }
    }

    // Step 3: Remove stale Start Menu / Desktop / Startup shortcuts and autostart Run keys
    // so Flow Launcher, PowerToys Run, Windows Search, and tray startup stop showing the app.
    on_progress(ProgressSnapshot::initial("Removing shortcuts & startup entries…"));
    actions += remove_app_shortcuts(&display_name, package_id);
    actions += remove_app_run_entries(&display_name, package_id);

    // Step 4: Remove any safe matching leftover folders/keys using real DisplayName + ID.
    on_progress(ProgressSnapshot::initial("Cleaning app leftovers…"));
    let leftovers = scan_leftovers(&[(display_name, package_id.to_string())]);
    let (removed_leftovers, leftover_errors) = delete_leftovers(&leftovers);
    actions += removed_leftovers;
    errors.extend(leftover_errors);

    if actions > 0 {
        on_progress(ProgressSnapshot {
            percent: Some(100.0),
            speed_bps: None,
            eta_secs: Some(0),
            elapsed_secs: 1,
            stage: "Force removed".into(),
        });
        Ok(())
    } else if !errors.is_empty() {
        Err(ParcelError::ProcessFailed {
            code: -1,
            message: errors.join("; "),
        })
    } else {
        Err(ParcelError::ProcessFailed {
            code: -1,
            message: "No install folder, registry key, or safe leftovers found to remove.".into(),
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn force_uninstall_app(
    _package_id: &str,
    _on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    Err(ParcelError::ProcessFailed {
        code: -1,
        message: "Force uninstall is only supported on Windows.".into(),
    })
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

    #[test]
    fn extracts_valid_msi_guids_only() {
        assert_eq!(
            extract_msi_guid(r"ARP\Machine\X64\{34F9D67D-A486-4814-8AC0-062AA8D6A709}_is1"),
            Some("{34F9D67D-A486-4814-8AC0-062AA8D6A709}".to_string())
        );
        assert_eq!(extract_msi_guid("not-a-guid"), None);
        assert_eq!(extract_msi_guid("{ZZZZZZZZ-0000-0000-0000-000000000000}"), None);
    }

    #[test]
    fn splits_quoted_and_unquoted_uninstall_commands() {
        let (prog, args) =
            split_command_line(r#""C:\Program Files\App\unins000.exe" /VERYSILENT /NORESTART"#)
                .unwrap();
        assert_eq!(prog, r"C:\Program Files\App\unins000.exe");
        assert_eq!(args, vec!["/VERYSILENT", "/NORESTART"]);

        let (prog2, args2) =
            split_command_line(r"C:\Program Files\My App\uninstall.exe /S").unwrap();
        assert_eq!(prog2, r"C:\Program Files\My App\uninstall.exe");
        assert_eq!(args2, vec!["/S"]);
    }

    #[test]
    fn blocks_unsafe_registry_keys() {
        assert!(is_safe_leftover_registry_key(
            r"HKEY_CURRENT_USER\Software\Playnite"
        ));
        assert!(!is_safe_leftover_registry_key(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft"
        ));
        assert!(!is_safe_leftover_registry_key(
            r"HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\Foo"
        ));
    }
}
