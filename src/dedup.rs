use std::collections::HashMap;
use std::sync::Arc;

use crate::model::{GroupedPackage, InstalledApp, PackageManager, PackageVariant, UpdateItem};

/// Produce a compact canonical key used to merge the same app across WinGet, Scoop, and Choco.
///
/// Strips common installer suffixes (`.install`, `.portable`, `-portable`, `-setup`),
/// vendor prefixes in WinGet IDs (`Publisher.App`), and punctuation so entries like
/// `7zip.7zip`, `7-zip`, and `7zip.install` collapse into one search row.
#[must_use]
pub fn canonical_app_key(name: &str, id: &str) -> Arc<str> {
    let preferred = if !name.trim().is_empty() {
        name.trim()
    } else {
        id.trim()
    };

    let mut base = preferred.to_ascii_lowercase();

    // Strip common trailing edition/installer noise words.
    for suffix in [
        " (portable)",
        " portable",
        ".portable",
        "-portable",
        ".install",
        "-install",
        " installer",
        " setup",
        " (64-bit)",
        " (32-bit)",
        " x64",
        " x86",
        " (x64)",
        " (x86)",
        " (user)",
        " (system)",
    ] {
        if let Some(trimmed) = base.strip_suffix(suffix)
            && !trimmed.trim().is_empty()
        {
            base = trimmed.trim().to_string();
        }
    }

    let mut key = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch);
        }
    }

    if key.is_empty() {
        // Fall back to sanitized id segment after the last '.' or '/'.
        let tail = id
            .rsplit(['.', '/'])
            .next()
            .unwrap_or(id)
            .to_ascii_lowercase();
        for ch in tail.chars() {
            if ch.is_ascii_alphanumeric() {
                key.push(ch);
            }
        }
    }

    Arc::from(key)
}

/// Also compute a normalized key from the package ID tail (e.g., `Mozilla.Firefox` -> `firefox`).
fn id_tail_key(id: &str) -> String {
    let mut tail = id
        .rsplit(['.', '/'])
        .next()
        .unwrap_or(id)
        .to_ascii_lowercase();
    for suffix in ["install", "portable", "setup"] {
        if tail.len() > suffix.len()
            && let Some(stripped) = tail.strip_suffix(suffix)
        {
            tail = stripped.trim_end_matches(['-', '_', '.']).to_string();
        }
    }
    tail.chars().filter(char::is_ascii_alphanumeric).collect()
}

/// Check whether a package name/id looks like a niche/pre-release edition
/// (Developer, Nightly, Beta, Canary, ESR, Insider, Preview, etc.).
fn edition_penalty(name_lower: &str, id_lower: &str, query_lower: &str) -> u8 {
    const EDITION_MARKERS: [&str; 12] = [
        "developer",
        "nightly",
        "canary",
        "beta",
        "alpha",
        "esr",
        "insider",
        "preview",
        "unstable",
        "testing",
        "experimental",
        "extended support",
    ];
    let mut penalty = 0u8;
    for marker in EDITION_MARKERS {
        // If the user explicitly searched for that edition, do not penalize it.
        if query_lower.contains(marker) {
            continue;
        }
        if name_lower.contains(marker) || id_lower.contains(marker) {
            penalty = penalty.saturating_add(1);
        }
    }
    if !query_lower.contains("dev")
        && (name_lower.contains(" dev ")
            || name_lower.ends_with(" dev")
            || id_lower.ends_with(".dev")
            || id_lower.ends_with("-dev"))
    {
        penalty = penalty.saturating_add(1);
    }
    penalty
}

/// Expand common shorthand queries so e.g. `vscode` ranks `Microsoft Visual Studio Code` #1
/// and `whatsapp` matches the official Microsoft Store WhatsApp package.
fn query_aliases(query_compact: &str) -> &'static [&'static str] {
    match query_compact {
        "vscode" | "vsc" => &["visualstudiocode", "microsoftvisualstudiocode", "xp9khm4bk9fz7q"],
        "whatsapp" | "wa" => &["whatsapp", "9nksqgp7f2nh"],
        "choco" => &["chocolatey"],
        "obs" => &["obsstudio"],
        "pwsh" => &["powershell"],
        "gh" => &["githubcli"],
        _ => &[],
    }
}

/// Rank a grouped search result so main stable/official apps (e.g. `Mozilla Firefox`,
/// `Microsoft Visual Studio Code`, `WhatsApp`) always appear ahead of dev/beta/unofficial builds.
fn search_rank(group: &GroupedPackage, query_norm: &str, query_compact: &str) -> (u8, u8, u8, u8, u8, usize) {
    let active_id_lower = group.active().id.to_ascii_lowercase();
    let name_lower = group.display_name.to_ascii_lowercase();
    let key = group.canonical_key.as_ref();
    let id_tail = id_tail_key(&active_id_lower);
    let aliases = query_aliases(query_compact);

    let penalty = edition_penalty(&name_lower, &active_id_lower, query_norm);

    let matches_alias = aliases
        .iter()
        .any(|a| key == *a || id_tail == *a || active_id_lower == *a || name_lower.replace(' ', "") == *a);

    let match_tier = if query_norm.is_empty() {
        0
    } else if matches_alias
        || name_lower == query_norm
        || key == query_compact
        || id_tail == query_compact
        || name_lower
            .split_whitespace()
            .last()
            .is_some_and(|last| last == query_norm && name_lower.split_whitespace().count() <= 2)
    {
        // Exact app name, well-known alias (e.g. `vscode`), exact ID tail, or `Vendor App`.
        0
    } else if name_lower.starts_with(query_norm) || key.starts_with(query_compact) {
        1
    } else if name_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == query_norm)
    {
        2
    } else if name_lower.contains(query_norm) || key.contains(query_compact) {
        3
    } else {
        4
    };

    // Boost official publishers / official Microsoft Store packages ahead of community forks.
    let not_official = u8::from(!group.variants.iter().any(|v| {
        crate::ui::icons::is_trusted_publisher(v.manager, &v.id)
    }));

    let priority = group.variants.first().map_or(9, |v| v.manager.priority());
    let source_count_rank = 3u8.saturating_sub(group.variants.len().min(3) as u8);
    (
        penalty,
        match_tier,
        not_official,
        source_count_rank,
        priority,
        name_lower.len(),
    )
}

/// Deduplicate search variants into one `GroupedPackage` per app.
///
/// Default selected variant is always the highest-priority manager present:
/// `WinGet > Scoop > Chocolatey`.
/// All variants for an app remain available in `variants` so the user can switch
/// sources via the row dropdown.
#[must_use]
pub fn deduplicate_search_results(variants: Vec<PackageVariant>, query: &str) -> Vec<GroupedPackage> {
    let mut groups: Vec<GroupedPackage> = Vec::new();
    let mut by_key: HashMap<Arc<str>, usize> = HashMap::new();
    let mut by_id_tail: HashMap<String, usize> = HashMap::new();

    for variant in variants {
        let name_key = canonical_app_key(&variant.name, &variant.id);
        let tail_key = id_tail_key(&variant.id);

        let existing_ix = by_key.get(&name_key).copied().or_else(|| {
            if tail_key.len() >= 3 {
                by_id_tail.get(&tail_key).copied()
            } else {
                None
            }
        });

        if let Some(ix) = existing_ix {
            let group = &mut groups[ix];
            // Keep at most one variant per package manager per group (first/best match wins).
            if !group.variants.iter().any(|v| v.manager == variant.manager) {
                group.variants.push(variant);
            }
        } else {
            let ix = groups.len();
            by_key.insert(name_key.clone(), ix);
            if tail_key.len() >= 3 {
                by_id_tail.insert(tail_key, ix);
            }
            let display_name = if !variant.name.is_empty() {
                variant.name.clone()
            } else {
                variant.id.clone()
            };
            groups.push(GroupedPackage {
                canonical_key: name_key,
                display_name,
                variants: vec![variant],
                selected_ix: 0,
            });
        }
    }

    let query_norm = query.trim().to_ascii_lowercase();
    let query_compact: String = query_norm
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();

    for group in &mut groups {
        group
            .variants
            .sort_by_key(|variant| variant.manager.priority());
        // Always default to highest-priority manager (index 0: Winget > Scoop > Choco).
        group.selected_ix = 0;
        // Prefer the display name from the default (highest-priority) manager if non-empty.
        if let Some(first) = group.variants.first()
            && !first.name.trim().is_empty()
        {
            group.display_name = first.name.clone();
        }
    }

    groups.sort_by(|a, b| {
        search_rank(a, &query_norm, &query_compact)
            .cmp(&search_rank(b, &query_norm, &query_compact))
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });

    groups
}

/// Deduplicate available updates, **always preferring the original package manager**.
///
/// If an app is installed through a known manager (e.g. Scoop or Chocolatey), its update
/// stays bound to that original manager even if WinGet also lists the same app.
/// When the original manager is unknown/ambiguous, fallback order is `WinGet > Scoop > Chocolatey`.
#[must_use]
pub fn deduplicate_updates(
    raw_updates: Vec<UpdateItem>,
    installed: &[InstalledApp],
) -> Vec<UpdateItem> {
    // Build a lookup from canonical key -> original installed manager (preferring lowest priority
    // only if somehow installed via multiple managers).
    let mut origin_map: HashMap<Arc<str>, PackageManager> = HashMap::with_capacity(installed.len());
    for app in installed {
        origin_map
            .entry(app.canonical_key.clone())
            .and_modify(|existing| {
                if app.manager.priority() < existing.priority() {
                    *existing = app.manager;
                }
            })
            .or_insert(app.manager);
    }

    // Track per-canonical-key updates grouped across managers.
    let mut groups: Vec<Vec<UpdateItem>> = Vec::new();
    let mut by_key: HashMap<Arc<str>, usize> = HashMap::new();

    for mut item in raw_updates {
        if item.original_manager.is_none() {
            item.original_manager = origin_map.get(&item.canonical_key).copied();
        }
        if let Some(&ix) = by_key.get(&item.canonical_key) {
            if !groups[ix].iter().any(|u| u.manager == item.manager) {
                groups[ix].push(item);
            }
        } else {
            let ix = groups.len();
            by_key.insert(item.canonical_key.clone(), ix);
            groups.push(vec![item]);
        }
    }

    let mut result = Vec::with_capacity(groups.len());
    for mut candidates in groups {
        let original = candidates.iter().find_map(|c| c.original_manager);

        // Sort so original manager wins first, then WinGet > Scoop > Chocolatey.
        candidates.sort_by_key(|c| {
            let is_not_original = u8::from(Some(c.manager) != original);
            (is_not_original, c.manager.priority())
        });

        let mut primary = candidates.remove(0);
        primary.original_manager = original.or(Some(primary.manager));
        primary.alternates = candidates
            .into_iter()
            .map(|alt| PackageVariant {
                manager: alt.manager,
                id: alt.id,
                name: alt.name,
                version: alt.available_version,
                source: Arc::from(alt.manager.as_str()),
            })
            .collect();
        result.push(primary);
    }

    result.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(manager: PackageManager, id: &str, name: &str, version: &str) -> PackageVariant {
        PackageVariant {
            manager,
            id: Arc::from(id),
            name: Arc::from(name),
            version: Arc::from(version),
            source: Arc::from(manager.as_str()),
        }
    }

    #[test]
    fn search_dedup_defaults_to_winget_and_keeps_all_sources_ordered() {
        let raw = vec![
            variant(PackageManager::Chocolatey, "7zip.install", "7-Zip", "24.08"),
            variant(PackageManager::Scoop, "7zip", "7-Zip (portable)", "24.09"),
            variant(PackageManager::Winget, "7zip.7zip", "7-Zip", "24.09"),
        ];

        let grouped = deduplicate_search_results(raw, "7zip");
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].active().manager, PackageManager::Winget);
        assert_eq!(grouped[0].variants.len(), 3);
        assert_eq!(grouped[0].variants[1].manager, PackageManager::Scoop);
        assert_eq!(grouped[0].variants[2].manager, PackageManager::Chocolatey);
    }

    #[test]
    fn search_dedup_falls_back_to_scoop_when_winget_absent() {
        let raw = vec![
            variant(PackageManager::Chocolatey, "ripgrep", "ripgrep", "14.1.0"),
            variant(PackageManager::Scoop, "ripgrep", "ripgrep", "14.1.1"),
        ];

        let grouped = deduplicate_search_results(raw, "ripgrep");
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].active().manager, PackageManager::Scoop);
    }

    #[test]
    fn update_dedup_prefers_original_manager_over_winget() {
        let key = canonical_app_key("Git", "git");
        let installed = vec![InstalledApp {
            id: Arc::from("git"),
            name: Arc::from("Git"),
            version: Arc::from("2.45.0"),
            available_version: Some(Arc::from("2.47.0")),
            manager: PackageManager::Scoop,
            canonical_key: key.clone(),
        }];

        let raw = vec![
            UpdateItem {
                canonical_key: key.clone(),
                name: Arc::from("Git"),
                id: Arc::from("Git.Git"),
                installed_version: Arc::from("2.45.0"),
                available_version: Arc::from("2.47.0"),
                manager: PackageManager::Winget,
                original_manager: None,
                alternates: Vec::new(),
                selected: false,
            },
            UpdateItem {
                canonical_key: key,
                name: Arc::from("Git"),
                id: Arc::from("git"),
                installed_version: Arc::from("2.45.0"),
                available_version: Arc::from("2.47.0"),
                manager: PackageManager::Scoop,
                original_manager: None,
                alternates: Vec::new(),
                selected: false,
            },
        ];

        let updates = deduplicate_updates(raw, &installed);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].manager, PackageManager::Scoop);
        assert_eq!(updates[0].original_manager, Some(PackageManager::Scoop));
        assert_eq!(updates[0].alternates.len(), 1);
    }

    #[test]
    fn search_ranks_main_firefox_ahead_of_dev_and_nightly() {
        let raw = vec![
            variant(
                PackageManager::Winget,
                "Mozilla.Firefox.DeveloperEdition",
                "Firefox Developer Edition",
                "134.0",
            ),
            variant(
                PackageManager::Winget,
                "Mozilla.Firefox.Nightly",
                "Firefox Nightly",
                "135.0",
            ),
            variant(
                PackageManager::Winget,
                "Mozilla.Firefox.ESR",
                "Firefox ESR",
                "128.5",
            ),
            variant(
                PackageManager::Winget,
                "Mozilla.Firefox",
                "Mozilla Firefox",
                "133.0.3",
            ),
        ];

        let grouped = deduplicate_search_results(raw, "firefox");
        assert_eq!(grouped[0].display_name.as_ref(), "Mozilla Firefox");
    }
}
