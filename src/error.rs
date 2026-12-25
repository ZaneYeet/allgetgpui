use thiserror::Error;

/// Errors produced by package manager discovery, execution, and IPC.
#[derive(Debug, Error)]
pub enum ParcelError {
    #[error("{manager} is not installed or not found on PATH")]
    ManagerUnavailable { manager: &'static str },

    #[error("Invalid package identifier: {0}")]
    InvalidPackageId(String),

    #[error("Process failed ({code}): {message}")]
    ProcessFailed { code: i32, message: String },

    #[error("Update skipped: {0}")]
    UpdateNotApplicable(String),

    #[error("Requires user scope: {0}")]
    RequiresUserScope(String),

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Administrator permission was declined or unavailable")]
    ElevationDeclined,

    #[error("Elevated helper error: {0}")]
    Helper(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ParcelError>;

/// Return a plain-English explanation for common package manager exit codes and failures.
#[must_use]
pub fn friendly_error_summary(raw: &str, package_id: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if let Some(guide) = special_update_guide("", package_id)
        && (lower.contains("1603") || lower.contains("-1978335184") || lower.contains("-1978335145"))
    {
        return guide.to_string();
    }
    if lower.contains("-1978335145") || lower.contains("portable package as it has been modified") {
        return "This portable package was modified locally. Close it and update manually or use --force in a terminal.".into();
    }
    if lower.contains("-1978335226") || lower.contains("installer log is available at:") {
        return "The app's installer/uninstaller exited with an error. Close any running instance and retry, or open the installer log.".into();
    }
    if lower.contains("0x80070020") || lower.contains("being used by another process") {
        return "App or installer files are currently locked by another process. Close the app and retry.".into();
    }
    if lower.contains("1603") || lower.contains("-1978335184") {
        return "Installer/uninstaller failed (MSI 1603). Close any open instance of the app and retry.".into();
    }
    if lower.contains("-1978335107") || lower.contains("not permitted from an administrator context") {
        return "This is a user-scope package. Run the update without Administrator elevation.".into();
    }
    if lower.contains("-1978335189") || lower.contains("does not apply to your system") {
        return "Newer version exists, but does not apply to your Windows version or CPU architecture.".into();
    }
    if lower.contains("access is denied") || lower.contains("elevation") {
        return "Permission denied. Retry and accept the one-time Administrator prompt.".into();
    }
    if lower.contains("timed out") || lower.contains("could not resolve") || lower.contains("connection") {
        return "Network error or timeout. Check your connection and retry.".into();
    }
    raw.to_string()
}

/// Guide for special package ecosystems that update better through their own native toolchain.
#[must_use]
pub fn special_update_guide(name: &str, package_id: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let id = package_id.to_ascii_lowercase();

    if id.contains("rustlang.rust") || id.contains("rustup") || n.contains("rust (msvc)") || n.contains("rust (gnu)") {
        return Some("Rust toolchains update cleanly via `rustup update` in a terminal (avoids WinGet MSI 1603 locks).");
    }
    if id.contains("nvm") || n.contains("node version manager") {
        return Some("Manage Node versions via `nvm install lts && nvm use lts` instead of upgrading in place.");
    }
    if id.contains("schniz.fnm") || id == "fnm" {
        return Some("Update Node runtimes with `fnm install --lts`.");
    }
    if id.contains("astral-sh.uv") || id == "uv" {
        return Some("Self-update with `uv self update`.");
    }
    if id.contains("anaconda") || id.contains("miniconda") || n.contains("conda") {
        return Some("Update Conda packages via `conda update conda` inside Anaconda Prompt.");
    }
    if id.contains("steam app") || id.contains("epicgames") || id.contains("riotgames") || id.contains("battle.net") {
        return Some("Games and launchers usually self-update faster inside their own client (Steam / Epic / Riot / Battle.net).");
    }
    if id.starts_with("msix\\") {
        return Some("Microsoft Store / MSIX package — updates automatically through Microsoft Store.");
    }
    None
}
