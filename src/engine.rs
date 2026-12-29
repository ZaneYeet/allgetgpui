//! Parallel, low-RAM execution engine for WinGet, Scoop, and Chocolatey.
//!
//! Improvements for responsiveness and live progress:
//! - Streams stdout splitting on **both `\n` and `\r`** so WinGet/Scoop inline
//!   progress bars emit real-time `%`, download speed, and ETA immediately.
//! - Drains stderr on a helper thread so child processes never deadlock on a full pipe.
//! - Tracks elapsed/speed/ETA via `ProgressTracker`.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::dedup::{deduplicate_search_results, deduplicate_updates};
use crate::elevation::ElevatedSession;
use crate::error::{ParcelError, Result};
use crate::logger;
use crate::model::{
    is_safe_package_id, is_safe_uninstall_id, GroupedPackage, InstalledApp, ManagerAvailability,
    PackageManager, PackageVariant, TaskKind, UpdateItem,
};
use crate::parser::{
    parse_choco_list, parse_choco_outdated, parse_choco_search, parse_progress_line,
    parse_scoop_list, parse_scoop_search, parse_scoop_status, parse_winget_list,
    parse_winget_search, parse_winget_upgrades,
};
use crate::progress::{ProgressSnapshot, ProgressTracker};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Build a hidden-window `Command` so console windows never flash on screen.
fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Resolve the executable path of a package manager without invoking `where.exe`.
fn locate_executable(manager: PackageManager) -> Option<Box<str>> {
    match manager {
        PackageManager::Winget => find_on_path(&["winget.exe"]).or_else(|| {
            dirs::data_local_dir()
                .map(|p| p.join("Microsoft").join("WindowsApps").join("winget.exe"))
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned().into_boxed_str())
        }),
        PackageManager::Scoop => find_on_path(&["scoop.cmd", "scoop.ps1"]).or_else(|| {
            dirs::home_dir()
                .map(|p| p.join("scoop").join("shims").join("scoop.cmd"))
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned().into_boxed_str())
        }),
        PackageManager::Chocolatey => find_on_path(&["choco.exe"]).or_else(|| {
            let fallback = PathBuf::from(r"C:\ProgramData\chocolatey\bin\choco.exe");
            fallback
                .exists()
                .then(|| fallback.to_string_lossy().into_owned().into_boxed_str())
        }),
        PackageManager::GitHub => Some("curl.exe".into()),
    }
}

fn find_on_path(names: &[&str]) -> Option<Box<str>> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned().into_boxed_str());
            }
        }
    }
    None
}

/// Probe which package managers are installed on this system.
#[must_use]
pub fn detect_managers() -> ManagerAvailability {
    let winget_path = locate_executable(PackageManager::Winget);
    let scoop_path = locate_executable(PackageManager::Scoop);
    let choco_path = locate_executable(PackageManager::Chocolatey);
    logger::info(&format!(
        "Detected managers: winget={}, scoop={}, choco={}",
        winget_path.is_some(),
        scoop_path.is_some(),
        choco_path.is_some()
    ));
    ManagerAvailability {
        winget: winget_path.is_some(),
        scoop: scoop_path.is_some(),
        chocolatey: choco_path.is_some(),
        github: true,
        winget_path,
        scoop_path,
        choco_path,
    }
}

/// Run a read-only CLI command and collect UTF-8 stdout (capped to avoid runaway memory).
fn run_capture(program: &str, args: &[&str]) -> Result<String> {
    const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
    let output = hidden_command(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    let slice = if output.stdout.len() > MAX_CAPTURE_BYTES {
        &output.stdout[..MAX_CAPTURE_BYTES]
    } else {
        &output.stdout[..]
    };
    Ok(String::from_utf8_lossy(slice).into_owned())
}

/// Search WinGet, Scoop, and Chocolatey **in parallel** and deduplicate to one row per app.
#[allow(dead_code)]
#[must_use]
pub fn search_all_parallel(
    query: &str,
    availability: &ManagerAvailability,
) -> (Vec<GroupedPackage>, Vec<String>) {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > 120 {
        return (Vec::new(), Vec::new());
    }

    let mut all_variants: Vec<PackageVariant> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    std::thread::scope(|scope| {
        let winget_handle = availability.winget_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(
                    exe,
                    &[
                        "search",
                        trimmed,
                        "--accept-source-agreements",
                        "--disable-interactivity",
                    ],
                )?;
                Ok::<_, ParcelError>(parse_winget_search(&raw))
            })
        });

        let scoop_handle = availability.scoop_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["search", trimmed])?;
                Ok::<_, ParcelError>(parse_scoop_search(&raw))
            })
        });

        let choco_handle = availability.choco_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["search", trimmed, "--limit-output"])?;
                Ok::<_, ParcelError>(parse_choco_search(&raw))
            })
        });

        for (label, handle) in [
            ("Winget", winget_handle),
            ("Scoop", scoop_handle),
            ("Chocolatey", choco_handle),
        ] {
            if let Some(h) = handle {
                match h.join() {
                    Ok(Ok(mut items)) => all_variants.append(&mut items),
                    Ok(Err(err)) => {
                        logger::warn(&format!("Search {label} error: {err}"));
                        warnings.push(format!("{label}: {err}"));
                    }
                    Err(_) => warnings.push(format!("{label}: worker exited unexpectedly")),
                }
            }
        }
    });

    (deduplicate_search_results(all_variants, trimmed), warnings)
}

/// Snapshot installed apps and available updates across all managers **in parallel**.
///
/// Updates always preserve the app's original package manager first, falling back to
/// `WinGet > Scoop > Chocolatey`.
#[must_use]
pub fn scan_installed_and_updates(
    availability: &ManagerAvailability,
) -> (Vec<InstalledApp>, Vec<UpdateItem>, Vec<String>) {
    let mut installed = Vec::new();
    let mut raw_updates = Vec::new();
    let mut warnings = Vec::new();

    std::thread::scope(|scope| {
        let winget_list = availability.winget_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(
                    exe,
                    &[
                        "list",
                        "--accept-source-agreements",
                        "--disable-interactivity",
                    ],
                )?;
                Ok::<_, ParcelError>(parse_winget_list(&raw))
            })
        });

        let winget_upg = availability.winget_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(
                    exe,
                    &[
                        "upgrade",
                        "--accept-source-agreements",
                        "--disable-interactivity",
                    ],
                )?;
                Ok::<_, ParcelError>(parse_winget_upgrades(&raw))
            })
        });

        let scoop_list = availability.scoop_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["list"])?;
                Ok::<_, ParcelError>(parse_scoop_list(&raw))
            })
        });

        let scoop_status = availability.scoop_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["status"])?;
                Ok::<_, ParcelError>(parse_scoop_status(&raw))
            })
        });

        let choco_list = availability.choco_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["list", "--limit-output"])?;
                Ok::<_, ParcelError>(parse_choco_list(&raw))
            })
        });

        let choco_outdated = availability.choco_path.as_deref().map(|exe| {
            scope.spawn(move || {
                let raw = run_capture(exe, &["outdated", "-r"])?;
                Ok::<_, ParcelError>(parse_choco_outdated(&raw))
            })
        });

        for (label, handle) in [
            ("Winget list", winget_list),
            ("Scoop list", scoop_list),
            ("Choco list", choco_list),
        ] {
            if let Some(h) = handle {
                match h.join() {
                    Ok(Ok(mut items)) => installed.append(&mut items),
                    Ok(Err(err)) => {
                        logger::warn(&format!("{label} error: {err}"));
                        warnings.push(format!("{label}: {err}"));
                    }
                    Err(_) => warnings.push(format!("{label}: worker exited unexpectedly")),
                }
            }
        }

        for (label, handle) in [
            ("Winget updates", winget_upg),
            ("Scoop status", scoop_status),
            ("Choco outdated", choco_outdated),
        ] {
            if let Some(h) = handle {
                match h.join() {
                    Ok(Ok(mut items)) => raw_updates.append(&mut items),
                    Ok(Err(err)) => {
                        logger::warn(&format!("{label} error: {err}"));
                        warnings.push(format!("{label}: {err}"));
                    }
                    Err(_) => warnings.push(format!("{label}: worker exited unexpectedly")),
                }
            }
        }
    });

    installed.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    // Also include tracked GitHub Release apps & updates (ETag-cached).
    // When an already-installed app has been linked to GitHub, replace its
    // unmanaged/duplicate entry so it shows strictly as `GitHub` (not `Unmanaged`/`Winget`).
    let (mut gh_installed, mut gh_updates) = crate::github::scan_github_installed_and_updates();
    if !gh_installed.is_empty() {
        let gh_keys: std::collections::HashSet<Arc<str>> = gh_installed
            .iter()
            .map(|a| a.canonical_key.clone())
            .collect();
        installed.retain(|i| !gh_keys.contains(&i.canonical_key));
        raw_updates.retain(|u| !gh_keys.contains(&u.canonical_key));
    }
    installed.append(&mut gh_installed);
    raw_updates.append(&mut gh_updates);
    installed.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    let updates = deduplicate_updates(raw_updates, &installed);
    logger::info(&format!(
        "Scan complete: {} installed, {} updates, {} warnings",
        installed.len(),
        updates.len(),
        warnings.len()
    ));
    (installed, updates, warnings)
}

/// Build CLI arguments for an install/update/uninstall invocation.
fn build_args(
    manager: PackageManager,
    kind: TaskKind,
    package_id: &str,
    silent: bool,
) -> Vec<String> {
    match manager {
        PackageManager::Winget => {
            let mut args = vec![
                match kind {
                    TaskKind::Install => "install",
                    TaskKind::Update => "upgrade",
                    TaskKind::Uninstall | TaskKind::ForceUninstall => "uninstall",
                }
                .to_string(),
                "--id".to_string(),
                package_id.to_string(),
                "--exact".to_string(),
                "--accept-source-agreements".to_string(),
                "--disable-interactivity".to_string(),
            ];
            // `--accept-package-agreements` is only valid on install/upgrade;
            // passing it to `winget uninstall` fails with -1978335230 (invalid CLI args).
            if matches!(kind, TaskKind::Install | TaskKind::Update) {
                args.push("--accept-package-agreements".to_string());
            }
            if silent {
                args.push("--silent".to_string());
            }
            args
        }
        PackageManager::Scoop => vec![
            match kind {
                TaskKind::Install => "install",
                TaskKind::Update => "update",
                TaskKind::Uninstall | TaskKind::ForceUninstall => "uninstall",
            }
            .to_string(),
            package_id.to_string(),
        ],
        PackageManager::Chocolatey => {
            let args = vec![
                match kind {
                    TaskKind::Install => "install",
                    TaskKind::Update => "upgrade",
                    TaskKind::Uninstall | TaskKind::ForceUninstall => "uninstall",
                }
                .to_string(),
                package_id.to_string(),
                "-y".to_string(),
                "--no-color".to_string(),
            ];
            // Note: do NOT pass --limit-output on install/upgrade because Choco hides
            // download % progress when --limit-output is set!
            let _ = silent;
            args
        }
        PackageManager::GitHub => Vec::new(),
    }
}

/// Execute a package operation locally in the current process (unelevated or inside helper).
///
/// Splits stdout on both `\r` and `\n` so WinGet/Scoop inline progress bars update immediately,
/// and drains stderr concurrently so the child process can never deadlock on a full pipe.
pub fn execute_package_local(
    manager: PackageManager,
    kind: TaskKind,
    package_id: &str,
    silent: bool,
    cancel: Option<&AtomicBool>,
    on_pid: &mut dyn FnMut(u32),
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    let id_ok = match kind {
        TaskKind::Uninstall | TaskKind::ForceUninstall => is_safe_uninstall_id(package_id),
        TaskKind::Install | TaskKind::Update => is_safe_package_id(package_id),
    };
    if !id_ok {
        return Err(ParcelError::InvalidPackageId(package_id.to_string()));
    }

    // Force Uninstall bypasses package managers completely and removes files, registry
    // entries, and leftovers safely.
    if kind == TaskKind::ForceUninstall {
        return crate::uninstaller::force_uninstall_app(package_id, on_progress);
    }

    // GitHub Releases uses direct HTTPS asset download + install/extract (no CLI backend).
    if manager == PackageManager::GitHub {
        return match kind {
            TaskKind::Install | TaskKind::Update => {
                crate::github::install_github_app(package_id, on_progress)
            }
            TaskKind::Uninstall | TaskKind::ForceUninstall => {
                crate::github::uninstall_github_app(package_id)
            }
        };
    }

    // For unmanaged MSIX\ entries, jump straight to native Remove-AppxPackage.
    if kind == TaskKind::Uninstall && package_id.to_ascii_uppercase().starts_with("MSIX\\") {
        return crate::uninstaller::uninstall_via_system_fallbacks(
            package_id,
            silent,
            cancel,
            on_progress,
        );
    }

    let exe = match locate_executable(manager) {
        Some(path) => path,
        None if kind == TaskKind::Uninstall => {
            return crate::uninstaller::uninstall_via_system_fallbacks(
                package_id,
                silent,
                cancel,
                on_progress,
            );
        }
        None => {
            return Err(ParcelError::ManagerUnavailable {
                manager: manager.display_label(),
            });
        }
    };
    let args = build_args(manager, kind, package_id, silent);

    let mut tracker = ProgressTracker::new();
    on_progress(ProgressSnapshot::initial("Starting…"));

    let mut child = hidden_command(&exe)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    on_pid(child.id());

    // Drain stderr on a tiny thread to prevent deadlocks when a manager emits lots of warnings.
    let last_stderr = Arc::new(Mutex::new(String::new()));
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        let holder = last_stderr.clone();
        std::thread::Builder::new()
            .name("parcel-stderr".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                while let Ok(n) = err_pipe.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    if let Some(last) = chunk.lines().rev().find(|l| !l.trim().is_empty())
                        && let Ok(mut guard) = holder.lock()
                    {
                        guard.clear();
                        guard.push_str(last.trim());
                    }
                }
            })
            .ok()
    });

    let mut last_error_line = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut buf = [0u8; 2048];
        let mut line_buf: Vec<u8> = Vec::with_capacity(256);
        let mut last_heartbeat = Instant::now();

        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                let _ = child.kill();
                return Err(ParcelError::Cancelled);
            }

            let n = stdout.read(&mut buf)?;
            if n == 0 {
                if !line_buf.is_empty() {
                    let text = String::from_utf8_lossy(&line_buf);
                    if let Some(parsed) = parse_progress_line(&text)
                        && let Some(snap) = tracker.update(&parsed, Instant::now())
                    {
                        on_progress(snap);
                    }
                }
                break;
            }

            for &byte in &buf[..n] {
                if byte == b'\n' || byte == b'\r' {
                    if !line_buf.is_empty() {
                        let text = String::from_utf8_lossy(&line_buf);
                        let now = Instant::now();
                        if let Some(parsed) = parse_progress_line(&text)
                            && let Some(snap) = tracker.update(&parsed, now)
                        {
                            on_progress(snap);
                            last_heartbeat = now;
                        }
                        let trimmed = text.trim();
                        if !trimmed.is_empty() && trimmed.len() <= 200 {
                            last_error_line.clear();
                            last_error_line.push_str(trimmed);
                        }
                        line_buf.clear();
                    }
                } else if line_buf.len() < 1024 {
                    line_buf.push(byte);
                }
            }

            let now = Instant::now();
            if now.duration_since(last_heartbeat).as_secs() >= 1 {
                on_progress(tracker.heartbeat(now));
                last_heartbeat = now;
            }
        }
    }

    let status = child.wait()?;
    if let Some(Some(h)) = stderr_handle {
        let _ = h.join();
    }

    if status.success() {
        on_progress(ProgressSnapshot {
            percent: Some(100.0),
            speed_bps: None,
            eta_secs: Some(0),
            elapsed_secs: tracker.heartbeat(Instant::now()).elapsed_secs,
            stage: "Done".into(),
        });
        return Ok(());
    }

    let code = status.code().unwrap_or(-1);
    let stderr_tail = last_stderr.lock().map(|g| g.clone()).unwrap_or_default();
    let message = if !stderr_tail.is_empty() {
        stderr_tail
    } else if !last_error_line.is_empty() {
        last_error_line
    } else {
        format!("{} exited with code {code}", manager.display_label())
    };
    // WinGet error -1978335189 (0x8A15002B): update exists in source but does not apply
    // to this system's architecture, Windows version, or installer requirements.
    if manager == PackageManager::Winget
        && (code == -1_978_335_189
            || message
                .to_ascii_lowercase()
                .contains("does not apply to your system"))
    {
        return Err(ParcelError::UpdateNotApplicable(
            "Newer version does not apply to your system or requirements.".into(),
        ));
    }
    // WinGet error -1978335107 (0x8A15007D): user-scope package cannot be modified from
    // an elevated Administrator context — caller should retry unelevated.
    if manager == PackageManager::Winget
        && (code == -1_978_335_107
            || message
                .to_ascii_lowercase()
                .contains("not permitted from an administrator context"))
    {
        return Err(ParcelError::RequiresUserScope(
            "This package is installed in the user scope.".into(),
        ));
    }
    // WinGet error -1978335145: modified portable package requires `--force` to remove/upgrade.
    if manager == PackageManager::Winget
        && (code == -1_978_335_145
            || message
                .to_ascii_lowercase()
                .contains("portable package as it has been modified"))
    {
        return Err(ParcelError::ProcessFailed {
            code,
            message: format!(
                "{message} — Modified portable package. Retry with --force enabled or update manually."
            ),
        });
    }
    // WinGet error -1978335226 (0x8A150006): installer/uninstaller failed; log path is in message.
    if manager == PackageManager::Winget && code == -1_978_335_226 {
        return Err(ParcelError::ProcessFailed {
            code,
            message: format!(
                "{message} — Installer failed. Close any running instance of the app and retry, or check the installer log."
            ),
        });
    }
    // WinGet error -1978335184 (0x8A150030) wrapping MSI 1603 (ERROR_INSTALL_FAILURE):
    // usually means files are locked by a running app/editor or the existing MSI entry is stale.
    if manager == PackageManager::Winget
        && (code == -1_978_335_184 || message.contains("exit code: 1603"))
    {
        let hint = if package_id.to_ascii_lowercase().contains("rust") {
            "MSI error 1603: close cargo/rustc/rust-analyzer/editors holding Rust open, or update via `rustup update`."
        } else {
            "MSI error 1603: close any running instance of the app and retry, or uninstall the old version first."
        };
        return Err(ParcelError::ProcessFailed {
            code,
            message: format!("{message} — {hint}"),
        });
    }
    // For ANY failed Uninstall (especially unmanaged ARP/Steam/legacy/broken installers),
    // automatically fall back to our multi-tier Windows registry/MSI/MSIX uninstaller.
    if kind == TaskKind::Uninstall {
        logger::warn(&format!(
            "{} uninstall failed for {package_id} (code {code}); trying system fallback uninstallers",
            manager.display_label()
        ));
        if let Ok(()) = crate::uninstaller::uninstall_via_system_fallbacks(
            package_id,
            silent,
            cancel,
            on_progress,
        ) {
            on_progress(ProgressSnapshot {
                percent: Some(100.0),
                speed_bps: None,
                eta_secs: Some(0),
                elapsed_secs: tracker.heartbeat(Instant::now()).elapsed_secs,
                stage: "Done".into(),
            });
            return Ok(());
        }
    }

    Err(ParcelError::ProcessFailed { code, message })
}

/// Parameters describing a single package operation to dispatch.
pub struct PackageCommand<'a> {
    pub manager: PackageManager,
    pub kind: TaskKind,
    pub package_id: &'a str,
    pub silent: bool,
    pub allow_uac_prompt: bool,
}

/// Processes that must NEVER be closed automatically during package updates/uninstalls.
const PROTECTED_PROCESSES: &[&str] = &[
    "allgetgpui",
    "explorer",
    "svchost",
    "winlogon",
    "csrss",
    "lsass",
    "dwm",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "taskmgr",
    "winget",
    "choco",
    "scoop",
    "services",
    "system",
    "wininit",
    "smss",
    "sihost",
    "searchhost",
    "startmenuexperiencehost",
];

fn normalize_proc_token(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Build safe normalized executable tokens for matching running processes to a WinGet/Scoop/Choco ID.
fn package_process_tokens(package_id: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let tail = package_id
        .rsplit(['.', '/', '\\'])
        .next()
        .unwrap_or(package_id);
    let tail_norm = normalize_proc_token(tail);
    if tail_norm.len() >= 3 {
        tokens.push(tail_norm.clone());
    }
    // Strip common packaging suffixes (`desktop`, `app`, `install`, `portable`).
    for suffix in ["desktop", "install", "portable", "setup", "lts"] {
        if let Some(stripped) = tail_norm.strip_suffix(suffix)
            && stripped.len() >= 4
        {
            tokens.push(stripped.to_string());
        }
    }
    // Known mismatches between package ID tail and exe name.
    let id_lower = package_id.to_ascii_lowercase();
    if id_lower == "microsoft.visualstudiocode" {
        tokens.push("code".to_string());
    } else if id_lower.contains("epicgameslauncher") {
        tokens.push("epicgameslauncher".to_string());
    } else if id_lower.contains("obsstudio") {
        tokens.push("obs64".to_string());
    } else if id_lower.contains("playnite") {
        tokens.push("playnitedesktopapp".to_string());
        tokens.push("playnitefullscreenapp".to_string());
    }
    tokens.sort();
    tokens.dedup();
    tokens
}

fn process_matches_package(proc_name: &str, tokens: &[String]) -> bool {
    let norm = normalize_proc_token(proc_name);
    if norm.len() < 3 || PROTECTED_PROCESSES.contains(&norm.as_str()) {
        return false;
    }
    tokens.iter().any(|tok| norm == *tok)
}

/// Return `true` if a running process matching `package_id` currently has a visible window.
#[cfg(target_os = "windows")]
#[must_use]
pub fn is_package_open_in_foreground(package_id: &str) -> bool {
    let tokens = package_process_tokens(package_id);
    if tokens.is_empty() {
        return false;
    }
    // Static script — zero user input interpolated into the command string.
    const SCRIPT: &str =
        "Get-Process | Where-Object { $_.MainWindowHandle -ne 0 } | ForEach-Object { $_.ProcessName }";
    let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .any(|line| process_matches_package(line.trim(), &tokens))
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn is_package_open_in_foreground(_package_id: &str) -> bool {
    false
}

/// Find and close running instances matching `package_id`, returning their unique executable
/// paths so updates can seamlessly reopen them afterward.
#[cfg(target_os = "windows")]
pub(crate) fn close_running_instances_for(package_id: &str) -> Vec<PathBuf> {
    let tokens = package_process_tokens(package_id);
    if tokens.is_empty() {
        return Vec::new();
    }

    // Static PowerShell script — zero user input interpolated into the command string.
    const SCRIPT: &str = "Get-Process | Where-Object { $_.Path } | ForEach-Object { \"$($_.Id)|$($_.ProcessName)|$($_.Path)\" }";
    let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };

    let self_pid = std::process::id();
    let mut matched: Vec<(u32, String, PathBuf)> = Vec::new();
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(pid_str), Some(name), Some(path_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(pid) = pid_str.trim().parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        if process_matches_package(name.trim(), &tokens) {
            matched.push((pid, name.trim().to_string(), PathBuf::from(path_str.trim())));
        }
    }

    if matched.is_empty() {
        return Vec::new();
    }

    let mut reopen_paths: Vec<PathBuf> = Vec::new();
    for (pid, name, exe_path) in &matched {
        logger::info(&format!(
            "Closing running instance before package operation: {name} (PID {pid})"
        ));
        // Try graceful close first so the app can flush its state.
        let _ = hidden_command("taskkill.exe")
            .args(["/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !reopen_paths.iter().any(|p| p == exe_path) {
            reopen_paths.push(exe_path.clone());
        }
    }

    std::thread::sleep(std::time::Duration::from_millis(800));

    // Force-close any matched PID still lingering so installers never hit locked files.
    for (pid, _name, _exe_path) in &matched {
        let _ = hidden_command("taskkill.exe")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
    reopen_paths
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn close_running_instances_for(_package_id: &str) -> Vec<PathBuf> {
    Vec::new()
}

/// Stop every running process whose executable resides inside `dir` (except self and
/// protected Windows system processes). Used right before force-removing `InstallLocation`.
#[cfg(target_os = "windows")]
pub(crate) fn close_processes_in_dir(dir: &std::path::Path) {
    let dir_prefix = dir
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();
    if dir_prefix.len() < 8 {
        return;
    }
    let dir_prefix = format!("{dir_prefix}\\");
    const SCRIPT: &str = "Get-Process | Where-Object { $_.Path } | ForEach-Object { \"$($_.Id)|$($_.ProcessName)|$($_.Path)\" }";
    let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return;
    };
    let self_pid = std::process::id();
    let mut pids = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(pid_str), Some(name), Some(path_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Ok(pid) = pid_str.trim().parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let norm_name = normalize_proc_token(name.trim());
        if PROTECTED_PROCESSES.contains(&norm_name.as_str()) {
            continue;
        }
        if path_str.trim().to_ascii_lowercase().starts_with(&dir_prefix) {
            logger::info(&format!(
                "Force-closing process in install dir: {} (PID {pid})",
                name.trim()
            ));
            let _ = hidden_command("taskkill.exe")
                .args(["/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            pids.push(pid);
        }
    }
    if !pids.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(600));
        for pid in pids {
            let _ = hidden_command("taskkill.exe")
                .args(["/F", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn close_processes_in_dir(_dir: &std::path::Path) {}

/// Reopen executables that were closed prior to an update.
///
/// **Security invariant:** Never spawn a user app while this process is elevated —
/// elevated privileges belong strictly to package updates, never to the updated app.
fn reopen_closed_instances(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    if crate::elevation::is_process_elevated() {
        logger::warn(
            "Skipping automatic app reopen because current process is elevated (refusing to grant admin privileges to updated app)",
        );
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(400));
    for exe in paths {
        if exe.is_file() {
            logger::info(&format!(
                "Reopening app unelevated (elevated=false) after update: {}",
                exe.display()
            ));
            let _ = Command::new(exe).spawn();
        }
    }
}

/// Dispatch a package operation:
/// - **Scoop** always runs unelevated directly in the UI process.
/// - **WinGet** & **Chocolatey** reuse the single persistent elevated helper when authorized.
/// - Automatically closes matching running instances before **Update** / **Uninstall** and
///   reopens them after a successful **Update**.
pub fn execute_package_smart(
    cmd: PackageCommand<'_>,
    elevated: &ElevatedSession,
    cancel: Arc<AtomicBool>,
    on_pid: &mut dyn FnMut(u32),
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ParcelError::Cancelled);
    }

    let kind = cmd.kind;
    let reopen_paths = if matches!(kind, TaskKind::Update | TaskKind::Uninstall | TaskKind::ForceUninstall) {
        let closed = close_running_instances_for(cmd.package_id);
        if !closed.is_empty() {
            on_progress(ProgressSnapshot::initial("Closed running app…"));
        }
        closed
    } else {
        Vec::new()
    };

    let result = execute_package_smart_inner(cmd, elevated, cancel, on_pid, on_progress);

    if result.is_ok() && !reopen_paths.is_empty() && kind == TaskKind::Update {
        reopen_closed_instances(&reopen_paths);
    }

    result
}

fn execute_package_smart_inner(
    cmd: PackageCommand<'_>,
    elevated: &ElevatedSession,
    cancel: Arc<AtomicBool>,
    on_pid: &mut dyn FnMut(u32),
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {

    if cmd.manager.runs_unelevated() {
        return execute_package_local(
            cmd.manager,
            cmd.kind,
            cmd.package_id,
            cmd.silent,
            Some(&cancel),
            on_pid,
            on_progress,
        );
    }

    // If helper is already authorized (single UAC prompt done once!), run through it.
    // If WinGet reports a user-scope package (-1978335107), retry seamlessly unelevated.
    if elevated.is_authorized() && !crate::elevation::is_process_elevated() {
        on_progress(ProgressSnapshot::initial("Starting (admin session)…"));
        match elevated.run_package(
            cmd.manager,
            cmd.kind,
            cmd.package_id,
            cmd.silent,
            on_pid,
            on_progress,
        ) {
            Ok(()) => return Ok(()),
            Err(err)
                if cmd.manager == PackageManager::Winget
                    && err.to_string().contains("Requires user scope:") =>
            {
                logger::info(&format!(
                    "Retrying user-scope WinGet {} {} unelevated",
                    cmd.kind.verb(),
                    cmd.package_id
                ));
                on_progress(ProgressSnapshot::initial("Retrying in user scope…"));
                return execute_package_local(
                    cmd.manager,
                    cmd.kind,
                    cmd.package_id,
                    cmd.silent,
                    Some(&cancel),
                    on_pid,
                    on_progress,
                );
            }
            Err(err) => return Err(err),
        }
    }

    // If this manager usually needs admin and we're allowed to prompt once, authorize now.
    if cmd.manager.usually_needs_admin()
        && cmd.allow_uac_prompt
        && !crate::elevation::is_process_elevated()
    {
        on_progress(ProgressSnapshot::initial("Waiting for one-time permission…"));
        match elevated.ensure_authorized() {
            Ok(()) => {
                match elevated.run_package(
                    cmd.manager,
                    cmd.kind,
                    cmd.package_id,
                    cmd.silent,
                    on_pid,
                    on_progress,
                ) {
                    Ok(()) => return Ok(()),
                    Err(err)
                        if cmd.manager == PackageManager::Winget
                            && err.to_string().contains("Requires user scope:") =>
                    {
                        logger::info(&format!(
                            "Retrying user-scope WinGet {} {} unelevated",
                            cmd.kind.verb(),
                            cmd.package_id
                        ));
                        on_progress(ProgressSnapshot::initial("Retrying in user scope…"));
                        return execute_package_local(
                            cmd.manager,
                            cmd.kind,
                            cmd.package_id,
                            cmd.silent,
                            Some(&cancel),
                            on_pid,
                            on_progress,
                        );
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(err) => {
                logger::warn(&format!("Elevation not obtained for {}: {err}", cmd.package_id));
                // For WinGet, user-scope packages can still succeed without elevation.
                if cmd.manager == PackageManager::Chocolatey {
                    return Err(err);
                }
            }
        }
    }

    execute_package_local(
        cmd.manager,
        cmd.kind,
        cmd.package_id,
        cmd.silent,
        Some(&cancel),
        on_pid,
        on_progress,
    )
}

/// Install a missing package manager from its official, hard-coded source (no user interpolation).
pub fn install_package_manager(manager: PackageManager) -> Result<()> {
    logger::info(&format!("Installing package manager {}", manager.display_label()));
    match manager {
        PackageManager::Winget => {
            // Open official Microsoft Store App Installer page (signed Microsoft source).
            let _ = Command::new("explorer.exe")
                .arg("ms-windows-store://pdp/?ProductId=9NBLGGH4NNS1")
                .spawn()?;
            Ok(())
        }
        PackageManager::Scoop => {
            let status = hidden_command("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
                     Set-ExecutionPolicy -ExecutionPolicy RemoteSigned -Scope CurrentUser -Force; \
                     Invoke-RestMethod -Uri https://get.scoop.sh | Invoke-Expression",
                ])
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(ParcelError::ProcessFailed {
                    code: status.code().unwrap_or(-1),
                    message: "Scoop installer failed. Check your connection and try again.".into(),
                })
            }
        }
        PackageManager::Chocolatey => {
            #[cfg(target_os = "windows")]
            {
                use std::ffi::OsStr;
                use std::os::windows::ffi::OsStrExt;
                use windows_sys::Win32::UI::Shell::ShellExecuteW;
                use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

                let verb: Vec<u16> = OsStr::new("runas")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let exe: Vec<u16> = OsStr::new("powershell.exe")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let script = "-NoProfile -ExecutionPolicy Bypass -Command \"[System.Net.ServicePointManager]::SecurityProtocol = [System.Net.ServicePointManager]::SecurityProtocol -bor 3072; iex ((New-Object System.Net.WebClient).DownloadString('https://community.chocolatey.org/install.ps1'))\"";
                let params: Vec<u16> = OsStr::new(script)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let rc = unsafe {
                    ShellExecuteW(
                        std::ptr::null_mut(),
                        verb.as_ptr(),
                        exe.as_ptr(),
                        params.as_ptr(),
                        std::ptr::null(),
                        SW_SHOWNORMAL,
                    )
                };
                if (rc as isize) <= 32 {
                    return Err(ParcelError::ElevationDeclined);
                }
                Ok(())
            }
            #[cfg(not(target_os = "windows"))]
            {
                Err(ParcelError::ManagerUnavailable {
                    manager: manager.display_label(),
                })
            }
        }
        PackageManager::GitHub => Ok(()),
    }
}

/// Metadata fetched from Chocolatey's public OData API (download count, size, and icon file).
#[derive(Debug, Clone)]
pub struct PackageMeta {
    pub canonical_key: String,
    pub package_id: String,
    pub downloads: Option<u64>,
    pub size_bytes: Option<u64>,
    pub icon_path: Option<PathBuf>,
}

/// Return `%LOCALAPPDATA%\allgetgpui\icons`.
#[must_use]
pub fn icons_cache_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("allgetgpui").join("icons"))
}

/// Fetch real download counts AND real icon files in **parallel** (up to 6 at a time)
/// using Windows built-in `curl.exe`.
///
/// Strictly validates package IDs with `is_safe_package_id`, requires `https://` icon URLs,
/// caps downloaded icon size at 256 KiB, and only keeps PNG/ICO/JPG/WEBP raster files.
#[must_use]
pub fn fetch_package_metadata_parallel(targets: &[(String, String)]) -> Vec<PackageMeta> {
    let mut results = Vec::new();
    let cache_dir = icons_cache_dir();
    if let Some(dir) = &cache_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    for chunk in targets.iter().take(18).collect::<Vec<_>>().chunks(6) {
        std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|(canonical_key, id)| {
                    let key = canonical_key.clone();
                    let pkg_id = id.clone();
                    let dir = cache_dir.clone();
                    scope.spawn(move || fetch_one_metadata(key, pkg_id, dir))
                })
                .collect();

            for h in handles {
                if let Ok(Some(meta)) = h.join() {
                    results.push(meta);
                }
            }
        });
    }

    results
}

/// Extract real Windows icons already installed on this PC (from Uninstall registry
/// `DisplayIcon` entries) into `%LOCALAPPDATA%\allgetgpui\icons\<canonical_key>.png`.
///
/// Runs cleanly via a single static PowerShell script (zero user input interpolated)
/// and skips any app whose icon is already cached on disk.
#[cfg(target_os = "windows")]
#[must_use]
pub fn extract_local_app_icons(
    targets: &[(String, String)],
) -> Vec<(String, PathBuf)> {
    let Some(cache_dir) = icons_cache_dir() else {
        return Vec::new();
    };
    let _ = std::fs::create_dir_all(&cache_dir);

    let todo: Vec<(String, String)> = targets
        .iter()
        .filter(|(key, _)| {
            !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && !["png", "ico", "jpg", "webp"]
                    .iter()
                    .any(|ext| cache_dir.join(format!("{key}.{ext}")).is_file())
        })
        .cloned()
        .collect();
    if todo.is_empty() {
        return Vec::new();
    }

    // Static script that dumps `DisplayName|DisplayIcon` from all Uninstall registry roots.
    const SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
$roots=@('HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKCU:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*');\
Get-ItemProperty $roots | Where-Object { $_.DisplayName -and $_.DisplayIcon } | ForEach-Object { \"$($_.DisplayName)|$($_.DisplayIcon)\" }";

    let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };

    let mut icon_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some((disp, raw_icon)) = line.split_once('|') {
            let clean_path = raw_icon
                .trim()
                .trim_matches('"')
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            if !clean_path.is_empty() && PathBuf::from(clean_path).is_file() {
                let key = crate::dedup::canonical_app_key(disp, disp);
                icon_map.entry(key.as_ref().to_string()).or_insert_with(|| clean_path.to_string());
            }
        }
    }

    let mut batch: Vec<(String, String, PathBuf)> = Vec::new();
    for (key, _name) in todo {
        if let Some(src_path) = icon_map.get(&key) {
            // Security audit hardening: reject delimiter/control chars before writing batch list.
            if src_path.contains(['|', '\r', '\n', '\0']) {
                continue;
            }
            let dest = cache_dir.join(format!("{key}.png"));
            batch.push((key, src_path.clone(), dest));
        }
    }
    if batch.is_empty() {
        return Vec::new();
    }

    // Pass `(src, dest)` pairs via a temp UTF-8 list file so zero paths are interpolated
    // into PowerShell code.
    let list_path = cache_dir.join("_extract_list.txt");
    let list_content: String = batch
        .iter()
        .map(|(_, src, dest)| format!("{src}|{}\n", dest.display()))
        .collect();
    if std::fs::write(&list_path, list_content).is_err() {
        return Vec::new();
    }

    const EXTRACT_SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
Add-Type -AssemblyName System.Drawing;\
$list=$env:ALLGETGPUI_ICON_LIST;\
Get-Content -LiteralPath $list -Encoding UTF8 | ForEach-Object {\
  $p=$_ -split '\\|',2;\
  if($p.Count -eq 2 -and (Test-Path -LiteralPath $p[0])){\
    $ic=[System.Drawing.Icon]::ExtractAssociatedIcon($p[0]);\
    if($null -ne $ic){$bm=$ic.ToBitmap();$bm.Save($p[1],[System.Drawing.Imaging.ImageFormat]::Png);$bm.Dispose();$ic.Dispose()}\
  }\
}";

    let _ = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", EXTRACT_SCRIPT])
        .env("ALLGETGPUI_ICON_LIST", &list_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = std::fs::remove_file(&list_path);

    batch
        .into_iter()
        .filter_map(|(key, _, dest)| dest.is_file().then_some((key, dest)))
        .collect()
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn extract_local_app_icons(_targets: &[(String, String)]) -> Vec<(String, PathBuf)> {
    Vec::new()
}

/// Launch an installed application directly from `allgetgpui` without elevating it.
///
/// **Security invariants:**
/// - Hard-blocks launching if `allgetgpui` itself is running elevated.
/// - Zero user input interpolated into PowerShell scripts; uses `Command::arg` directly.
#[cfg(target_os = "windows")]
pub fn launch_installed_app(name: &str, package_id: &str) -> Result<()> {
    if crate::elevation::is_process_elevated() {
        logger::warn(&format!(
            "Refusing to launch app while elevated: {name} ({package_id})"
        ));
        return Err(ParcelError::Helper(
            "Refusing to launch user apps with Administrator privileges.".into(),
        ));
    }

    let name_key = crate::dedup::canonical_app_key(name, package_id);
    let tail_raw = package_id
        .rsplit(['.', '\\', '/'])
        .next()
        .unwrap_or(package_id);
    let tail_key = normalize_proc_token(tail_raw);

    // 1. Check Windows Start Apps (`Get-StartApps`) — covers desktop shortcuts AND MSIX/Store apps.
    const START_APPS_SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
Get-StartApps | ForEach-Object { \"$($_.Name)|$($_.AppID)\" }";

    if let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", START_APPS_SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        let mut best: Option<(u8, usize, String)> = None;
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Some((disp, app_id)) = line.split_once('|') else {
                continue;
            };
            let app_id = app_id.trim();
            if app_id.is_empty() || app_id.contains(['\r', '\n', '\0']) {
                continue;
            }
            let disp_key = normalize_proc_token(disp);
            let disp_lower = disp.trim().to_ascii_lowercase();
            let name_lower = name.trim().to_ascii_lowercase();
            let rank = if disp_lower == name_lower || disp_key == name_key.as_ref() {
                Some(0u8)
            } else if tail_key.len() >= 4 && disp_key == tail_key {
                Some(1u8)
            } else if name_key.len() >= 5 && disp_key.contains(name_key.as_ref()) {
                Some(2u8)
            } else if tail_key.len() >= 5 && disp_key.contains(&tail_key) {
                Some(3u8)
            } else {
                None
            };
            if let Some(tier) = rank {
                let candidate = (tier, disp.len(), app_id.to_string());
                if best
                    .as_ref()
                    .is_none_or(|b| (candidate.0, candidate.1) < (b.0, b.1))
                {
                    best = Some(candidate);
                }
            }
        }

        if let Some((_, _, app_id)) = best {
            logger::info(&format!(
                "Launching app unelevated via AppsFolder: {name} -> {app_id}"
            ));
            Command::new("explorer.exe")
                .arg(format!("shell:AppsFolder\\{app_id}"))
                .spawn()?;
            return Ok(());
        }
    }

    // 2. Fallback: look up `DisplayIcon` executable in Uninstall registry keys.
    const REG_SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
$roots=@('HKLM:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKLM:\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*','HKCU:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*');\
Get-ItemProperty $roots | Where-Object { $_.DisplayName -and $_.DisplayIcon } | ForEach-Object { \"$($_.DisplayName)|$($_.DisplayIcon)\" }";

    if let Ok(output) = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", REG_SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Some((disp, raw_icon)) = line.split_once('|') else {
                continue;
            };
            let disp_key = crate::dedup::canonical_app_key(disp, disp);
            if disp_key.as_ref() != name_key.as_ref() {
                continue;
            }
            let exe = raw_icon
                .trim()
                .trim_matches('"')
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"');
            let lower_exe = exe.to_ascii_lowercase();
            let path = PathBuf::from(exe);
            if lower_exe.ends_with(".exe")
                && !lower_exe.contains("unins")
                && !lower_exe.ends_with("setup.exe")
                && path.is_file()
            {
                logger::info(&format!(
                    "Launching app unelevated via exe: {name} -> {}",
                    path.display()
                ));
                Command::new(&path).spawn()?;
                return Ok(());
            }
        }
    }

    Err(ParcelError::Helper(format!(
        "No launchable shortcut or executable found for “{name}” (it may be a CLI tool or runtime)."
    )))
}

#[cfg(not(target_os = "windows"))]
pub fn launch_installed_app(name: &str, _package_id: &str) -> Result<()> {
    Err(ParcelError::Helper(format!(
        "Launching “{name}” is only supported on Windows."
    )))
}

/// Newer release metadata fetched from `ZaneYeet/allgetgpui` GitHub Releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateInfo {
    pub version: String,
    pub download_url: String,
}

fn parse_semver_triple(v: &str) -> (u64, u64, u64) {
    let mut parts = v
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .filter_map(|p| p.parse::<u64>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// Check GitHub Releases (`ZaneYeet/allgetgpui`) for a newer version than `CARGO_PKG_VERSION`.
///
/// Uses GitHub's `releases/latest` HTTP 302 redirect (`Location: .../releases/tag/vX.Y.Z`)
/// instead of `api.github.com`, avoiding GitHub's 60 req/hr unauthenticated API rate limit.
#[must_use]
pub fn check_self_update() -> Option<SelfUpdateInfo> {
    const LATEST_URL: &str = "https://github.com/ZaneYeet/allgetgpui/releases/latest";
    const TAG_PREFIX: &str = "/releases/tag/";

    let output = hidden_command("curl.exe")
        .args(["-s", "-I", "--max-time", "8", "-H", "User-Agent: allgetgpui", LATEST_URL])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let headers = String::from_utf8_lossy(&output.stdout);
    let location = headers.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case("location").then(|| v.trim())
    })?;
    let tag_idx = location.to_ascii_lowercase().find(TAG_PREFIX)?;
    let tag = location[tag_idx + TAG_PREFIX.len()..].trim();
    if tag.is_empty()
        || !tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }

    let remote_ver = tag.trim_start_matches(['v', 'V']);
    let current_ver = env!("CARGO_PKG_VERSION");
    if parse_semver_triple(remote_ver) <= parse_semver_triple(current_ver) {
        return None;
    }

    Some(SelfUpdateInfo {
        version: remote_ver.to_string(),
        download_url: format!(
            "https://github.com/ZaneYeet/allgetgpui/releases/download/{tag}/allgetgpui-installer.exe"
        ),
    })
}

/// Download the verified GitHub Release installer (`https://github.com/ZaneYeet/allgetgpui/releases/download/...`)
/// and launch it silently to update `allgetgpui` in place.
///
/// - `launch_foreground = true`: reopens the main window after updating (`/S /LAUNCH`).
/// - `launch_foreground = false`: restarts only the tray/background service (`/S /LAUNCHMIN`).
pub fn download_and_run_self_update(
    info: &SelfUpdateInfo,
    launch_foreground: bool,
) -> Result<()> {
    const ALLOWED_PREFIX: &str =
        "https://github.com/ZaneYeet/allgetgpui/releases/download/";
    if !info
        .download_url
        .to_ascii_lowercase()
        .starts_with(&ALLOWED_PREFIX.to_ascii_lowercase())
    {
        return Err(ParcelError::Helper(
            "Refusing to download self-update from untrusted URL.".into(),
        ));
    }

    let Some(dir) = dirs::data_local_dir().map(|d| d.join("allgetgpui").join("updates")) else {
        return Err(ParcelError::Helper(
            "Could not resolve local data directory for update.".into(),
        ));
    };
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join("allgetgpui-installer.exe");
    let tmp = dir.join("allgetgpui-installer.exe.tmp");

    let status = hidden_command("curl.exe")
        .args([
            "-s",
            "-L",
            "--max-time",
            "60",
            "-o",
        ])
        .arg(&tmp)
        .arg(&info.download_url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;

    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(ParcelError::Helper("Failed to download self-update installer.".into()));
    }

    // Verify minimum size and Windows PE `MZ` header before executing.
    let bytes = std::fs::read(&tmp)?;
    if bytes.len() < 4096 || bytes[0] != 0x4D || bytes[1] != 0x5A {
        let _ = std::fs::remove_file(&tmp);
        return Err(ParcelError::Helper(
            "Downloaded self-update installer is invalid or corrupted.".into(),
        ));
    }
    let _ = std::fs::remove_file(&dest);
    std::fs::rename(&tmp, &dest)?;

    let launch_flag = if launch_foreground {
        "/LAUNCH"
    } else {
        "/LAUNCHMIN"
    };
    logger::info(&format!(
        "Launching self-update installer for v{} ({launch_flag}): {}",
        info.version,
        dest.display()
    ));
    Command::new(&dest).args(["/S", launch_flag]).spawn()?;
    Ok(())
}

fn fetch_one_metadata(
    canonical_key: String,
    package_id: String,
    cache_dir: Option<PathBuf>,
) -> Option<PackageMeta> {
    if !is_safe_package_id(&package_id) {
        return None;
    }
    let lower_id = package_id.to_ascii_lowercase();
    let url = format!(
        "https://community.chocolatey.org/api/v2/FindPackagesById()?id='{lower_id}'"
    );
    let output = hidden_command("curl.exe")
        .args(["-s", "-L", "--max-time", "5", &url])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        logger::warn(&format!("Metadata fetch failed for {lower_id}"));
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    let downloads = parse_odata_download_count(&body);
    let size_bytes = parse_odata_tag(&body, "PackageSize")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&b| b > 0);
    let icon_url = parse_odata_tag(&body, "IconUrl")
        .filter(|u| u.starts_with("https://") && !u.to_ascii_lowercase().ends_with(".svg"));

    let icon_path = match (icon_url, cache_dir) {
        (Some(url), Some(dir)) => download_and_cache_icon(&dir, &canonical_key, url),
        _ => None,
    };

    if downloads.is_none() && size_bytes.is_none() && icon_path.is_none() {
        return None;
    }
    Some(PackageMeta {
        canonical_key,
        package_id: lower_id,
        downloads,
        size_bytes,
        icon_path,
    })
}

fn download_and_cache_icon(dir: &std::path::Path, canonical_key: &str, url: &str) -> Option<PathBuf> {
    const MAX_ICON_BYTES: usize = 256 * 1024;
    if canonical_key.is_empty()
        || !canonical_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }

    // Reuse cached icon immediately if already on disk.
    for ext in ["png", "ico", "jpg", "webp"] {
        let existing = dir.join(format!("{canonical_key}.{ext}"));
        if existing.is_file() {
            return Some(existing);
        }
    }

    let output = hidden_command("curl.exe")
        .args([
            "-s",
            "-L",
            "--max-time",
            "5",
            "--max-filesize",
            "262144",
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.len() < 16 || output.stdout.len() > MAX_ICON_BYTES {
        return None;
    }

    let bytes = &output.stdout;
    let ext = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        "ico"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        return None;
    };

    let dest = dir.join(format!("{canonical_key}.{ext}"));
    let tmp = dir.join(format!("{canonical_key}.{ext}.tmp"));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, &dest).is_ok() {
        Some(dest)
    } else {
        let _ = std::fs::remove_file(&tmp);
        None
    }
}

fn parse_odata_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<d:{tag}");
    let close = format!("</d:{tag}>");
    // Prefer the last entry in FindPackagesById() (newest version) when multiple exist.
    let start = xml.rfind(&open)?;
    let after_open = xml[start..].find('>')? + start + 1;
    let end = xml[after_open..].find(&close)? + after_open;
    let val = xml[after_open..end].trim();
    (!val.is_empty()).then_some(val)
}

fn parse_odata_download_count(xml: &str) -> Option<u64> {
    parse_odata_tag(xml, "DownloadCount")?.parse::<u64>().ok()
}

/// Search each available manager independently and invoke `on_chunk` as soon as each returns.
///
/// This makes search feel dramatically faster: WinGet results render in ~1s without waiting
/// for slower managers like Chocolatey.
pub fn search_all_streaming(
    query: &str,
    availability: &ManagerAvailability,
    mut on_chunk: impl FnMut(Vec<PackageVariant>) + Send,
) {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.len() > 120 {
        return;
    }

    let (tx, rx) = std::sync::mpsc::channel::<Vec<PackageVariant>>();
    std::thread::scope(|scope| {
        if let Some(exe) = availability.winget_path.as_deref() {
            let tx_w = tx.clone();
            scope.spawn(move || {
                if let Ok(raw) = run_capture(
                    exe,
                    &[
                        "search",
                        trimmed,
                        "--accept-source-agreements",
                        "--disable-interactivity",
                    ],
                ) {
                    let _ = tx_w.send(parse_winget_search(&raw));
                }
            });
        }
        if let Some(exe) = availability.scoop_path.as_deref() {
            let tx_s = tx.clone();
            scope.spawn(move || {
                if let Ok(raw) = run_capture(exe, &["search", trimmed]) {
                    let _ = tx_s.send(parse_scoop_search(&raw));
                }
            });
        }
        if let Some(exe) = availability.choco_path.as_deref() {
            let tx_c = tx.clone();
            scope.spawn(move || {
                if let Ok(raw) = run_capture(exe, &["search", trimmed, "--limit-output"]) {
                    let _ = tx_c.send(parse_choco_search(&raw));
                }
            });
        }
        if availability.github {
            let tx_g = tx.clone();
            scope.spawn(move || {
                let items = crate::github::search_github_repos(trimmed);
                if !items.is_empty() {
                    let _ = tx_g.send(items);
                }
            });
        }
        drop(tx);

        while let Ok(chunk) = rx.recv() {
            if !chunk.is_empty() {
                on_chunk(chunk);
            }
        }
    });
}
