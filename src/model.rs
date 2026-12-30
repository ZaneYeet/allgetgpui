use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

/// Supported Windows package managers, ordered by default priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    Winget = 0,
    Scoop = 1,
    Chocolatey = 2,
    GitHub = 3,
}

impl PackageManager {
    /// All managers in default priority order: WinGet, Scoop, Chocolatey, GitHub Releases.
    pub const PRIORITY_ORDER: [Self; 4] = [
        Self::Winget,
        Self::Scoop,
        Self::Chocolatey,
        Self::GitHub,
    ];

    /// Display label including `(portable)` suffix for Scoop.
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Winget => "Winget",
            Self::Scoop => "Scoop (portable)",
            Self::Chocolatey => "Chocolatey",
            Self::GitHub => "GitHub Releases",
        }
    }

    /// Short compact label for tight table columns and badges.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Winget => "Winget",
            Self::Scoop => "Scoop (portable)",
            Self::Chocolatey => "Choco",
            Self::GitHub => "GitHub",
        }
    }

    /// Numeric priority (lower wins).
    #[must_use]
    pub const fn priority(self) -> u8 {
        self as u8
    }

    /// Whether this manager normally requires administrator elevation for installs/updates.
    #[must_use]
    pub const fn usually_needs_admin(self) -> bool {
        matches!(self, Self::Chocolatey | Self::Winget)
    }

    /// Whether this manager should always run unelevated to preserve user-space permissions.
    #[must_use]
    pub const fn runs_unelevated(self) -> bool {
        matches!(self, Self::Scoop | Self::GitHub)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Winget => "winget",
            Self::Scoop => "scoop",
            Self::Chocolatey => "choco",
            Self::GitHub => "github",
        }
    }
}

/// One concrete package source option returned by a single package manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageVariant {
    pub manager: PackageManager,
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub version: Arc<str>,
    pub source: Arc<str>,
}

/// Deduplicated search result representing one logical app across managers.
///
/// `variants` is always sorted by priority (`WinGet > Scoop > Chocolatey`).
/// `selected_ix` points to the active variant chosen by the user in the row dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedPackage {
    pub canonical_key: Arc<str>,
    pub display_name: Arc<str>,
    pub variants: Vec<PackageVariant>,
    pub selected_ix: usize,
}

impl GroupedPackage {
    #[must_use]
    pub fn active(&self) -> &PackageVariant {
        &self.variants[self.selected_ix.min(self.variants.len().saturating_sub(1))]
    }

    pub fn select_manager(&mut self, manager: PackageManager) {
        if let Some(ix) = self.variants.iter().position(|v| v.manager == manager) {
            self.selected_ix = ix;
        }
    }
}

/// An installed application reported by a manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub version: Arc<str>,
    pub available_version: Option<Arc<str>>,
    pub manager: PackageManager,
    pub canonical_key: Arc<str>,
}

/// A deduplicated available update.
///
/// Keeps `original_manager` as the primary update source (falling back to
/// `WinGet > Scoop > Chocolatey` when an app is only known through another source).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateItem {
    pub canonical_key: Arc<str>,
    pub name: Arc<str>,
    pub id: Arc<str>,
    pub installed_version: Arc<str>,
    pub available_version: Arc<str>,
    pub manager: PackageManager,
    pub original_manager: Option<PackageManager>,
    pub alternates: Vec<PackageVariant>,
    pub selected: bool,
}

/// Type of package operation in the execution queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Install,
    Update,
    Uninstall,
    ForceUninstall,
}

impl TaskKind {
    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Uninstall => "Uninstall",
            Self::ForceUninstall => "Force Uninstall",
        }
    }

    #[must_use]
    pub const fn active_label(self) -> &'static str {
        match self {
            Self::Install => "Installing",
            Self::Update => "Updating",
            Self::Uninstall => "Uninstalling",
            Self::ForceUninstall => "Force removing",
        }
    }

    #[must_use]
    pub const fn done_label(self) -> &'static str {
        match self {
            Self::Install => "Installed",
            Self::Update => "Updated",
            Self::Uninstall | Self::ForceUninstall => "Removed",
        }
    }
}

/// Lifecycle state of a queued task.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Queued,
    Running {
        progress: Option<f32>,
        speed_bps: Option<f64>,
        eta_secs: Option<u64>,
        elapsed_secs: u64,
        stage: Arc<str>,
    },
    Completed,
    Skipped(Arc<str>),
    Failed(Arc<str>),
    Cancelled,
}

impl TaskStatus {
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        !self.is_active()
    }
}

/// One install/update/uninstall job tracked by the UI.
#[derive(Debug, Clone)]
pub struct TaskItem {
    pub task_id: u64,
    pub kind: TaskKind,
    pub manager: PackageManager,
    pub package_id: Arc<str>,
    pub package_name: Arc<str>,
    pub version: Option<Arc<str>>,
    pub status: TaskStatus,
    pub child_pid: Option<u32>,
    pub started_at: Option<SystemTime>,
    pub from_auto_update: bool,
}

/// Availability snapshot of the supported package managers on this machine.
#[derive(Debug, Clone, Default)]
pub struct ManagerAvailability {
    pub winget: bool,
    pub scoop: bool,
    pub chocolatey: bool,
    pub github: bool,
    pub winget_path: Option<Box<str>>,
    pub scoop_path: Option<Box<str>>,
    pub choco_path: Option<Box<str>>,
}

impl ManagerAvailability {
    #[must_use]
    pub fn is_available(&self, manager: PackageManager) -> bool {
        match manager {
            PackageManager::Winget => self.winget,
            PackageManager::Scoop => self.scoop,
            PackageManager::Chocolatey => self.chocolatey,
            PackageManager::GitHub => self.github,
        }
    }

    #[must_use]
    pub fn path_for(&self, manager: PackageManager) -> Option<&str> {
        match manager {
            PackageManager::Winget => self.winget_path.as_deref(),
            PackageManager::Scoop => self.scoop_path.as_deref(),
            PackageManager::Chocolatey => self.choco_path.as_deref(),
            PackageManager::GitHub => Some("api.github.com"),
        }
    }

    #[must_use]
    pub fn available_count(&self) -> usize {
        usize::from(self.winget)
            + usize::from(self.scoop)
            + usize::from(self.chocolatey)
            + usize::from(self.github)
    }
}

/// UI color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    System,
}

/// Per-package update policy persisted in settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePolicy {
    #[default]
    AutoUpdate,
    ManualOnly,
    PinVersion,
    IgnoreThisUpdate,
}

/// Persistent user preferences saved in `%APPDATA%\allgetgpui\settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub auto_update_enabled: bool,
    pub auto_update_interval_minutes: u32,
    pub pause_auto_update_on_metered: bool,
    pub max_parallel_jobs: usize,
    pub silent_installs: bool,
    pub theme: ThemePreference,
    pub pre_elevate_on_action: bool,
    pub close_to_tray: bool,
    pub restore_point_before_bulk_update: bool,
    pub scoop_enabled: bool,
    pub choco_enabled: bool,
    pub github_enabled: bool,
    /// Map of `"<manager>:<id>"` -> policy.
    pub package_policies: HashMap<String, UpdatePolicy>,
    /// Pinned/ignored versions keyed by `"<manager>:<id>"` -> version string.
    pub ignored_versions: HashMap<String, String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_update_enabled: true,
            auto_update_interval_minutes: 60,
            pause_auto_update_on_metered: true,
            max_parallel_jobs: 4,
            silent_installs: true,
            theme: ThemePreference::Dark,
            pre_elevate_on_action: true,
            close_to_tray: true,
            restore_point_before_bulk_update: false,
            scoop_enabled: true,
            choco_enabled: true,
            github_enabled: true,
            package_policies: HashMap::new(),
            ignored_versions: HashMap::new(),
        }
    }
}

impl AppSettings {
    /// WinGet is the core manager and is always enabled; others can be toggled by the user.
    #[must_use]
    pub const fn is_manager_enabled(&self, manager: PackageManager) -> bool {
        match manager {
            PackageManager::Winget => true,
            PackageManager::Scoop => self.scoop_enabled,
            PackageManager::Chocolatey => self.choco_enabled,
            PackageManager::GitHub => self.github_enabled,
        }
    }
}

/// Return `true` when an entry refers to `allgetgpui` itself (tracked via Settings self-update).
#[must_use]
pub fn is_self_app(name: &str, id: &str) -> bool {
    let n = name.trim();
    let i = id.trim();
    n.eq_ignore_ascii_case("allgetgpui")
        || i.eq_ignore_ascii_case("zaneyeet/allgetgpui")
        || i.eq_ignore_ascii_case("zaneyeet.allgetgpui")
}

/// Check that a package ID contains only safe identifier characters before passing to a CLI.
///
/// Arguments are always passed directly via `Command::arg` (never through `cmd.exe`),
/// and rejecting whitespace/control/metacharacters provides defense in depth.
#[must_use]
pub fn is_safe_package_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('-')
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '+' | '/' | '@'))
}

/// Check that an uninstall identifier (which may be a native Windows `ARP\...`,
/// `MSIX\...`, `{GUID}`, or display-like ID) contains no shell metacharacters or control bytes.
#[must_use]
pub fn is_safe_uninstall_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 260
        && !id.starts_with('-')
        && id.chars().all(|ch| {
            !ch.is_control()
                && !matches!(
                    ch,
                    '"' | '\'' | '`' | '&' | '|' | ';' | '<' | '>' | '%' | '$' | '^'
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoop_display_label_includes_portable_suffix() {
        assert_eq!(PackageManager::Scoop.display_label(), "Scoop (portable)");
    }

    #[test]
    fn manager_priority_orders_winget_then_scoop_then_choco() {
        assert!(PackageManager::Winget.priority() < PackageManager::Scoop.priority());
        assert!(PackageManager::Scoop.priority() < PackageManager::Chocolatey.priority());
    }

    #[test]
    fn safe_package_id_accepts_valid_and_rejects_flags_or_shell_chars() {
        assert!(is_safe_package_id("Microsoft.VisualStudioCode"));
        assert!(is_safe_package_id("7zip/7zip"));
        assert!(is_safe_package_id("git.install"));
        assert!(!is_safe_package_id(""));
        assert!(!is_safe_package_id("--force"));
        assert!(!is_safe_package_id("foo & calc"));
    }

    #[test]
    fn safe_uninstall_id_accepts_arp_msix_and_guid_entries() {
        assert!(is_safe_uninstall_id(
            r"ARP\Machine\X64\{34F9D67D-A486-4814-8AC0-062AA8D6A709}_is1"
        ));
        assert!(is_safe_uninstall_id(r"ARP\Machine\X64\Steam App 714010"));
        assert!(is_safe_uninstall_id(
            r"MSIX\AdvancedMicroDevicesInc-2.AMDRadeonSoftware_10.25.10397.0_x64__0a9344xs7nr4m"
        ));
        assert!(!is_safe_uninstall_id(""));
        assert!(!is_safe_uninstall_id("--id"));
        assert!(!is_safe_uninstall_id("foo & calc.exe"));
        assert!(!is_safe_uninstall_id("foo;rm -rf /"));
    }
}
