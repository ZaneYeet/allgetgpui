//! First-class **GitHub Releases** package source (`owner/repo`).
//!
//! Zero external crates — uses Windows' built-in `curl.exe` and `Expand-Archive`:
//! - Persists tracked GitHub apps in `%APPDATA%\allgetgpui\github_apps.json`.
//! - Supports `ETag` / `If-None-Match` so unchanged repos don't burn GitHub's 60 req/hr limit.
//! - Strictly validates `owner/repo` slugs and restricts downloads to
//!   `https://github.com/<owner>/<repo>/releases/download/...`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dedup::canonical_app_key;
use crate::error::{ParcelError, Result};
use crate::logger;
use crate::model::{InstalledApp, PackageManager, PackageVariant, UpdateItem};
use crate::progress::ProgressSnapshot;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A tracked GitHub Release app installed via `allgetgpui`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubApp {
    pub repo: String,
    pub name: String,
    pub version: String,
    pub asset_name: String,
    pub install_dir: Option<String>,
    pub etag: Option<String>,
}

/// Resolved latest Windows release asset from a GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRelease {
    pub repo: String,
    pub tag: String,
    pub asset_name: String,
    pub download_url: String,
    pub etag: Option<String>,
}

fn hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Return `%APPDATA%\allgetgpui\github_apps.json`.
#[must_use]
pub fn github_store_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("allgetgpui").join("github_apps.json"))
}

/// Load tracked GitHub apps from disk, automatically purging `allgetgpui` itself
/// (which is managed strictly by the Settings self-update backend).
#[must_use]
pub fn load_github_apps() -> Vec<GitHubApp> {
    let Some(path) = github_store_path() else {
        return Vec::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let mut apps: Vec<GitHubApp> = serde_json::from_slice(&bytes).unwrap_or_default();
    let before = apps.len();
    apps.retain(|a| !crate::model::is_self_app(&a.name, &a.repo));
    if apps.len() != before {
        save_github_apps(&apps);
    }
    apps
}

/// Atomically persist tracked GitHub apps to disk.
pub fn save_github_apps(apps: &[GitHubApp]) {
    let Some(path) = github_store_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_vec_pretty(apps) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, json).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// Parse and strictly validate a GitHub slug (`owner/repo`) from a URL or raw input (case-insensitive).
#[must_use]
pub fn parse_github_repo_slug(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_end_matches('/');
    let trimmed_lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(idx) = trimmed_lower.find("github.com/") {
        &trimmed[idx + "github.com/".len()..]
    } else {
        trimmed
    };
    let mut parts = rest.split('/');
    let owner = parts.next()?.trim();
    let repo_raw = parts.next()?.trim();
    let repo = if repo_raw.len() >= 4 && repo_raw[repo_raw.len() - 4..].eq_ignore_ascii_case(".git")
    {
        &repo_raw[..repo_raw.len() - 4]
    } else {
        repo_raw
    };
    if owner.is_empty() || repo.is_empty() || owner.len() > 64 || repo.len() > 100 {
        return None;
    }
    let valid_part = |s: &str| {
        !s.starts_with('-')
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_part(owner) || !valid_part(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn percent_encode_query(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for b in q.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0F));
        }
    }
    out
}

const fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

fn format_stars(stars: u64) -> String {
    if stars >= 1_000 {
        format!("★ {:.1}k", stars as f64 / 1_000.0)
    } else {
        format!("★ {stars}")
    }
}

/// Search public GitHub repositories via the REST API (returns up to 8 top-starred matches).
#[must_use]
pub fn search_github_repos(query: &str) -> Vec<PackageVariant> {
    let trimmed = query.trim();
    if trimmed.len() < 2 {
        return Vec::new();
    }

    // If the user pasted a direct `github.com/owner/repo` URL or `owner/repo` slug,
    // resolve that exact repository directly (case-insensitive, 0 API calls!).
    if (trimmed.contains('/') || trimmed.to_ascii_lowercase().contains("github.com/"))
        && let Some(slug) = parse_github_repo_slug(trimmed)
    {
        if let Some(rel) = fetch_latest_windows_release(&slug, None) {
            let short_name = slug.split('/').nth(1).unwrap_or(&slug).to_string();
            return vec![PackageVariant {
                manager: PackageManager::GitHub,
                id: Arc::from(slug),
                name: Arc::from(short_name),
                version: Arc::from(rel.tag),
                source: Arc::from("github"),
            }];
        }
        return Vec::new();
    }

    // Only use the GitHub Search API for keyword queries >= 3 chars, with a minimal
    // 10s cooldown & small per-query in-memory cache so we stay far below rate limits.
    if trimmed.len() < 3 {
        return Vec::new();
    }
    static LAST_SEARCH: std::sync::Mutex<Option<(std::time::Instant, String, Vec<PackageVariant>)>> =
        std::sync::Mutex::new(None);
    let query_key = trimmed.to_ascii_lowercase();
    if let Ok(guard) = LAST_SEARCH.lock()
        && let Some((at, last_q, last_res)) = guard.as_ref()
    {
        if *last_q == query_key && at.elapsed() < std::time::Duration::from_secs(120) {
            return last_res.clone();
        }
        if at.elapsed() < std::time::Duration::from_secs(10) {
            return Vec::new();
        }
    }

    let enc = percent_encode_query(trimmed);
    let url = format!(
        "https://api.github.com/search/repositories?q={enc}+in:name,description&sort=stars&order=desc&per_page=8"
    );
    let Ok(output) = hidden_cmd("curl.exe")
        .args([
            "-s",
            "-L",
            "--max-time",
            "6",
            "-H",
            "User-Agent: allgetgpui",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return Vec::new();
    };
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let results: Vec<PackageVariant> = items
        .iter()
        .filter_map(|item| {
            let full_name = item.get("full_name")?.as_str()?;
            let slug = parse_github_repo_slug(full_name)?;
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(full_name);
            let stars = item
                .get("stargazers_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            Some(PackageVariant {
                manager: PackageManager::GitHub,
                id: Arc::from(slug),
                name: Arc::from(name),
                version: Arc::from(format_stars(stars)),
                source: Arc::from("github"),
            })
        })
        .collect();
    if let Ok(mut guard) = LAST_SEARCH.lock() {
        *guard = Some((std::time::Instant::now(), query_key, results.clone()));
    }
    results
}

/// Score a GitHub release asset for Windows desktop suitability (higher is better).
fn score_windows_asset(name: &str) -> Option<i32> {
    let lower = name.to_ascii_lowercase();
    // Skip clearly non-Windows or debug/checksum artifacts.
    for bad in [
        "linux", "darwin", "macos", "mac", "osx", "appimage", ".deb", ".rpm", ".dmg", ".pkg",
        ".tar.", ".tgz", ".apk", ".sha256", ".sha512", ".sig", ".asc", ".pdb", ".map", "blockmap",
        "android", "ios",
    ] {
        if lower.contains(bad) {
            return None;
        }
    }
    let mut score = if lower.ends_with(".msi") {
        40
    } else if lower.ends_with(".exe") {
        50
    } else if lower.ends_with(".zip") {
        20
    } else {
        return None;
    };

    if lower.contains("win64") || lower.contains("windows-x64") || lower.contains("x86_64") {
        score += 30;
    } else if lower.contains("x64") || lower.contains("amd64") || lower.contains("win") {
        score += 20;
    }
    if lower.contains("setup") || lower.contains("installer") {
        score += 15;
    }
    if lower.contains("arm64") || lower.contains("aarch64") {
        score -= 25;
    }
    if lower.contains("x86") && !lower.contains("x86_64") {
        score -= 10;
    }
    Some(score)
}

/// Rate-limit-free lookup using GitHub's web redirect (`releases/latest`) and
/// `releases/expanded_assets/<tag>` fragment — never touches `api.github.com`.
fn fetch_latest_windows_release_web(slug: &str) -> Option<GitHubRelease> {
    const TAG_PREFIX: &str = "/releases/tag/";
    let latest_url = format!("https://github.com/{slug}/releases/latest");
    let head = hidden_cmd("curl.exe")
        .args(["-s", "-I", "--max-time", "8", "-H", "User-Agent: allgetgpui", &latest_url])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !head.status.success() {
        return None;
    }
    let headers = String::from_utf8_lossy(&head.stdout);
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

    // Use the canonical owner/repo casing returned by GitHub's Location redirect header
    // (e.g. `zaneyeet/allgetgpui` -> `ZaneYeet/allgetgpui`) so href matching always succeeds.
    let canonical_slug = parse_github_repo_slug(location).unwrap_or_else(|| slug.to_string());

    let assets_url = format!("https://github.com/{canonical_slug}/releases/expanded_assets/{tag}");
    let body_out = hidden_cmd("curl.exe")
        .args(["-s", "-L", "--max-time", "8", "-H", "User-Agent: allgetgpui", &assets_url])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !body_out.status.success() {
        return None;
    }
    let html = String::from_utf8_lossy(&body_out.stdout);
    let html_lower = html.to_ascii_lowercase();
    let href_needle = format!("/{canonical_slug}/releases/download/{tag}/").to_ascii_lowercase();

    let mut best: Option<(i32, String, String)> = None;
    let mut search_from = 0usize;
    while let Some(rel_pos) = html_lower[search_from..].find(&href_needle) {
        let start = search_from + rel_pos + href_needle.len();
        let after = &html[start..];
        let end = after
            .find(|c: char| matches!(c, '"' | '\'' | '?' | '#' | ' ' | '<'))
            .unwrap_or(after.len());
        let name = &after[..end];
        search_from = start + end;
        if name.is_empty() || name.contains('/') {
            continue;
        }
        let Some(score) = score_windows_asset(name) else {
            continue;
        };
        let dl_url = format!("https://github.com/{canonical_slug}/releases/download/{tag}/{name}");
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, name.to_string(), dl_url));
        }
    }

    let (_, asset_name, download_url) = best?;
    Some(GitHubRelease {
        repo: canonical_slug,
        tag: tag.to_string(),
        asset_name,
        download_url,
        etag: None,
    })
}

/// Fetch the latest Windows release asset for `owner/repo`.
///
/// Always uses GitHub's rate-limit-free web endpoints (`releases/latest` redirect +
/// `releases/expanded_assets/<tag>`). Never consumes `api.github.com` quota.
#[must_use]
pub fn fetch_latest_windows_release(repo: &str, _etag: Option<&str>) -> Option<GitHubRelease> {
    let slug = parse_github_repo_slug(repo)?;
    fetch_latest_windows_release_web(&slug)
}

/// Scan tracked GitHub apps for installed entries and available updates.
#[must_use]
pub fn scan_github_installed_and_updates() -> (Vec<InstalledApp>, Vec<UpdateItem>) {
    let mut tracked = load_github_apps();
    if tracked.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mut installed = Vec::with_capacity(tracked.len());
    let mut updates = Vec::new();
    let mut changed = false;

    for app in &mut tracked {
        let key = canonical_app_key(&app.name, &app.repo);
        let mut avail: Option<Arc<str>> = None;

        if let Some(rel) = fetch_latest_windows_release(&app.repo, app.etag.as_deref()) {
            if rel.etag.is_some() && rel.etag != app.etag {
                app.etag = rel.etag;
                changed = true;
            }
            let tag_norm = rel.tag.trim().trim_start_matches(['v', 'V']);
            let cur_norm = app.version.trim().trim_start_matches(['v', 'V']);
            if !rel.tag.is_empty() && !tag_norm.eq_ignore_ascii_case(cur_norm) {
                let tag_arc: Arc<str> = Arc::from(rel.tag.as_str());
                avail = Some(tag_arc.clone());
                updates.push(UpdateItem {
                    canonical_key: key.clone(),
                    name: Arc::from(app.name.as_str()),
                    id: Arc::from(app.repo.as_str()),
                    installed_version: Arc::from(app.version.as_str()),
                    available_version: tag_arc,
                    manager: PackageManager::GitHub,
                    original_manager: Some(PackageManager::GitHub),
                    alternates: Vec::new(),
                    selected: false,
                });
            }
        }

        installed.push(InstalledApp {
            id: Arc::from(app.repo.as_str()),
            name: Arc::from(app.name.as_str()),
            version: Arc::from(app.version.as_str()),
            available_version: avail,
            manager: PackageManager::GitHub,
            canonical_key: key,
        });
    }

    if changed {
        save_github_apps(&tracked);
    }
    (installed, updates)
}

/// Download and install/update a Windows release asset from GitHub (`owner/repo`).
pub fn install_github_app(
    repo: &str,
    on_progress: &mut dyn FnMut(ProgressSnapshot),
) -> Result<()> {
    let Some(slug) = parse_github_repo_slug(repo) else {
        return Err(ParcelError::InvalidPackageId(repo.to_string()));
    };

    on_progress(ProgressSnapshot::initial("Fetching latest GitHub release…"));
    let Some(rel) = fetch_latest_windows_release(&slug, None) else {
        return Err(ParcelError::Helper(format!(
            "No Windows installer/zip asset found on latest release of {slug}."
        )));
    };

    let Some(dl_dir) = dirs::data_local_dir().map(|d| d.join("allgetgpui").join("downloads")) else {
        return Err(ParcelError::Helper(
            "Could not resolve local data directory.".into(),
        ));
    };
    fs::create_dir_all(&dl_dir)?;

    let safe_asset: String = rel
        .asset_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_asset.is_empty() {
        return Err(ParcelError::Helper("Invalid GitHub release asset filename.".into()));
    }
    let dest = dl_dir.join(&safe_asset);
    let tmp = dl_dir.join(format!("{safe_asset}.tmp"));

    on_progress(ProgressSnapshot {
        percent: Some(25.0),
        speed_bps: None,
        eta_secs: None,
        elapsed_secs: 0,
        stage: format!("Downloading {}…", rel.asset_name),
    });

    let status = hidden_cmd("curl.exe")
        .args(["-s", "-L", "--max-time", "180", "-o"])
        .arg(&tmp)
        .arg(&rel.download_url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(ParcelError::Helper(format!(
            "Failed to download {} from GitHub.",
            rel.asset_name
        )));
    }

    let bytes = fs::read(&tmp)?;
    let lower = safe_asset.to_ascii_lowercase();
    let valid_magic = if lower.ends_with(".exe") {
        bytes.len() > 4096 && bytes.starts_with(b"MZ")
    } else if lower.ends_with(".zip") {
        bytes.len() > 64 && bytes.starts_with(b"PK")
    } else if lower.ends_with(".msi") {
        bytes.len() > 4096 && bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0])
    } else {
        false
    };
    if !valid_magic {
        let _ = fs::remove_file(&tmp);
        return Err(ParcelError::Helper(format!(
            "Downloaded file {} failed header verification.",
            rel.asset_name
        )));
    }
    let _ = fs::remove_file(&dest);
    fs::rename(&tmp, &dest)?;

    let short_name = slug.split('/').nth(1).unwrap_or(&slug).to_string();
    let mut install_dir: Option<String> = None;

    on_progress(ProgressSnapshot {
        percent: Some(70.0),
        speed_bps: None,
        eta_secs: None,
        elapsed_secs: 0,
        stage: format!("Installing {short_name}…"),
    });

    let mut install_succeeded = false;
    if lower.ends_with(".msi") {
        let st = hidden_cmd("msiexec.exe")
            .args(["/i"])
            .arg(&dest)
            .args(["/qn", "/norestart"])
            .status()?;
        if !st.success() {
            return Err(ParcelError::ProcessFailed {
                code: st.code().unwrap_or(-1),
                message: format!("MSI installer failed for {slug}."),
            });
        }
        install_succeeded = true;
    } else if lower.ends_with(".exe") {
        // Run directly (no shell interpolation); standard silent switch first.
        let st = Command::new(&dest).arg("/S").status()?;
        if st.success() {
            install_succeeded = true;
        } else {
            logger::warn(&format!(
                "Silent install returned {:?} for {slug}; keeping downloaded file at {}",
                st.code(),
                dest.display()
            ));
        }
    } else if lower.ends_with(".zip") {
        let Some(base) = dirs::data_local_dir().map(|d| d.join("Programs")) else {
            return Err(ParcelError::Helper("Could not resolve Programs folder.".into()));
        };
        let target_dir = base.join(&short_name);
        fs::create_dir_all(&target_dir)?;
        const EXTRACT_SCRIPT: &str =
            "Expand-Archive -LiteralPath $env:ALLGETGPUI_ZIP -DestinationPath $env:ALLGETGPUI_DEST -Force";
        let st = hidden_cmd("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", EXTRACT_SCRIPT])
            .env("ALLGETGPUI_ZIP", &dest)
            .env("ALLGETGPUI_DEST", &target_dir)
            .status()?;
        if !st.success() {
            return Err(ParcelError::Helper(format!(
                "Failed to extract portable zip for {slug}."
            )));
        }
        install_dir = Some(target_dir.to_string_lossy().into_owned());
        install_succeeded = true;
    }

    // Purge the downloaded installer/archive once installation succeeds to save disk space.
    if install_succeeded && fs::remove_file(&dest).is_ok() {
        logger::info(&format!(
            "Purged downloaded installer after successful install: {}",
            dest.display()
        ));
    }

    let mut tracked = load_github_apps();
    tracked.retain(|a| !a.repo.eq_ignore_ascii_case(&slug));
    tracked.push(GitHubApp {
        repo: slug,
        name: short_name,
        version: rel.tag,
        asset_name: rel.asset_name,
        install_dir,
        etag: rel.etag,
    });
    save_github_apps(&tracked);

    on_progress(ProgressSnapshot {
        percent: Some(100.0),
        speed_bps: None,
        eta_secs: Some(0),
        elapsed_secs: 0,
        stage: "Done".into(),
    });
    Ok(())
}

/// Link an already-installed app to a GitHub repository (`owner/repo` or full URL)
/// so `allgetgpui` tracks and updates it from GitHub Releases.
pub fn link_existing_app_to_github(
    app_name: &str,
    current_version: &str,
    repo_input: &str,
) -> Result<GitHubApp> {
    let Some(slug) = parse_github_repo_slug(repo_input) else {
        return Err(ParcelError::InvalidPackageId(format!(
            "Invalid GitHub repo (use owner/repo or https://github.com/owner/repo): {repo_input}"
        )));
    };
    // `allgetgpui` itself is tracked via the Settings self-update backend, never in `github_apps.json`.
    if crate::model::is_self_app(app_name, &slug) {
        logger::info("Skipping github_apps.json for self-app allgetgpui (tracked via Settings self-update)");
        return Ok(GitHubApp {
            repo: "ZaneYeet/allgetgpui".to_string(),
            name: "allgetgpui".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            asset_name: "allgetgpui-installer.exe".to_string(),
            install_dir: None,
            etag: None,
        });
    }
    let Some(rel) = fetch_latest_windows_release(&slug, None) else {
        return Err(ParcelError::Helper(format!(
            "Could not find a Windows release asset (.exe/.msi/.zip) on {slug}."
        )));
    };

    let clean_ver = current_version.trim();
    let version = if clean_ver.is_empty() || clean_ver.eq_ignore_ascii_case("unknown") {
        rel.tag.clone()
    } else {
        clean_ver.to_string()
    };

    let entry = GitHubApp {
        repo: slug.clone(),
        name: app_name.trim().to_string(),
        version,
        asset_name: rel.asset_name,
        install_dir: None,
        etag: rel.etag,
    };

    let mut tracked = load_github_apps();
    tracked.retain(|a| !a.repo.eq_ignore_ascii_case(&slug));
    tracked.push(entry.clone());
    save_github_apps(&tracked);
    logger::info(&format!("Linked existing app “{app_name}” to GitHub repo {slug}"));
    Ok(entry)
}

/// Update the GitHub repository URL/slug for an already-linked app.
///
/// Validates the new repo via GitHub's rate-limit-free web endpoints, preserves
/// the existing app's version and `install_dir`, and replaces the old entry.
pub fn update_github_app_link(
    old_repo: &str,
    app_name: &str,
    current_version: &str,
    new_repo_input: &str,
) -> Result<GitHubApp> {
    let Some(new_slug) = parse_github_repo_slug(new_repo_input) else {
        return Err(ParcelError::InvalidPackageId(format!(
            "Invalid GitHub repo (use owner/repo or https://github.com/owner/repo): {new_repo_input}"
        )));
    };
    let Some(rel) = fetch_latest_windows_release(&new_slug, None) else {
        return Err(ParcelError::Helper(format!(
            "Could not find a Windows release asset (.exe/.msi/.zip) on {new_slug}."
        )));
    };

    let mut tracked = load_github_apps();
    let existing = tracked
        .iter()
        .find(|a| a.repo.eq_ignore_ascii_case(old_repo))
        .cloned();
    tracked.retain(|a| {
        !a.repo.eq_ignore_ascii_case(old_repo) && !a.repo.eq_ignore_ascii_case(&new_slug)
    });

    let clean_ver = current_version.trim();
    let version = if clean_ver.is_empty() || clean_ver.eq_ignore_ascii_case("unknown") {
        rel.tag.clone()
    } else {
        clean_ver.to_string()
    };

    let entry = GitHubApp {
        repo: new_slug.clone(),
        name: existing
            .as_ref()
            .map(|e| e.name.clone())
            .unwrap_or_else(|| app_name.trim().to_string()),
        version,
        asset_name: rel.asset_name,
        install_dir: existing.and_then(|e| e.install_dir),
        etag: rel.etag,
    };
    tracked.push(entry.clone());
    save_github_apps(&tracked);
    logger::info(&format!(
        "Updated GitHub link for “{app_name}”: {old_repo} -> {new_slug}"
    ));
    Ok(entry)
}

/// Remove a tracked GitHub app from `github_apps.json` and delete its portable folder if any.
pub fn uninstall_github_app(repo: &str) -> Result<()> {
    let mut tracked = load_github_apps();
    let idx = tracked
        .iter()
        .position(|a| a.repo.eq_ignore_ascii_case(repo));
    let Some(i) = idx else {
        return Err(ParcelError::Helper(format!(
            "GitHub app {repo} is not currently tracked."
        )));
    };
    let app = tracked.remove(i);
    if let Some(dir_str) = app.install_dir {
        let dir = Path::new(&dir_str);
        if dir.is_dir()
            && dirs::data_local_dir()
                .map(|d| dir.starts_with(d.join("Programs")))
                .unwrap_or(false)
        {
            let _ = fs::remove_dir_all(dir);
        }
    }
    save_github_apps(&tracked);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_slugs_from_url_and_raw() {
        assert_eq!(
            parse_github_repo_slug("https://github.com/obsproject/obs-studio"),
            Some("obsproject/obs-studio".into())
        );
        assert_eq!(
            parse_github_repo_slug("https://github.com/ZaneYeet/allgetgpui/releases/latest"),
            Some("ZaneYeet/allgetgpui".into())
        );
        assert_eq!(
            parse_github_repo_slug("BurntSushi/ripgrep.git"),
            Some("BurntSushi/ripgrep".into())
        );
        assert_eq!(parse_github_repo_slug("../bad/repo"), None);
        assert_eq!(parse_github_repo_slug("justoneword"), None);
    }

    #[test]
    fn prefers_windows_x64_installer_assets() {
        assert!(score_windows_asset("app-linux-x64.tar.gz").is_none());
        assert!(score_windows_asset("app-macos.dmg").is_none());
        let exe = score_windows_asset("app-setup-win64.exe").unwrap();
        let zip = score_windows_asset("app-win64.zip").unwrap();
        assert!(exe > zip);
    }
}
