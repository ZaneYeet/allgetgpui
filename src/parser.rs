use std::sync::Arc;

use crate::dedup::canonical_app_key;
use crate::model::{InstalledApp, PackageManager, PackageVariant, UpdateItem};
use crate::progress::ParsedProgress;

/// Column spans discovered from a WinGet header line (`Name  Id  Version  Available  Source`).
#[derive(Debug, Clone, Copy)]
struct ColumnLayout {
    id_start: usize,
    version_start: usize,
    available_start: Option<usize>,
    source_start: Option<usize>,
}

/// Strip ANSI escape sequences and spinner characters from CLI output lines without regex overhead.
#[must_use]
pub fn clean_cli_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            // Skip CSI sequence ESC [ ... final_byte
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\r' || ch == '\u{feff}' {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Extract percentage, byte counts (when present), and compact stage text from a live CLI line.
///
/// Works for winget (`45%`, `42.5 MB / 100 MB`), scoop (`Downloading ... 65%`, `Extracting`),
/// and chocolatey (`Progress: Downloading foo 1.0... 82%`).
#[must_use]
pub fn parse_progress_line(raw: &str) -> Option<ParsedProgress> {
    let cleaned = clean_cli_line(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Ignore lone spinner characters.
    if trimmed.len() == 1 && matches!(trimmed.as_bytes()[0], b'-' | b'\\' | b'|' | b'/') {
        return None;
    }

    // Extract percentage immediately preceding '%'.
    let mut percent: Option<f32> = None;
    for (idx, _) in trimmed.match_indices('%') {
        let prefix = &trimmed[..idx];
        let num_start = prefix
            .rfind(|c: char| !c.is_ascii_digit() && c != '.')
            .map_or(0, |pos| pos + 1);
        if num_start < idx
            && let Ok(val) = prefix[num_start..].parse::<f32>()
            && (0.0..=100.0).contains(&val)
        {
            percent = Some(val);
            break;
        }
    }

    // Extract byte progress from "X MB / Y MB" / "X KB / Y KB" / "X GB / Y GB".
    let mut bytes_done: Option<f64> = None;
    let mut bytes_total: Option<f64> = None;
    if let Some((left, right)) = trimmed.split_once('/') {
        let left_val = last_size_in_bytes(left);
        let right_val = first_size_in_bytes(right);
        if let (Some(done), Some(total)) = (left_val, right_val)
            && total > 0.0
        {
            bytes_done = Some(done);
            bytes_total = Some(total);
            if percent.is_none() {
                percent = Some(((done / total) * 100.0).clamp(0.0, 100.0) as f32);
            }
        }
    }

    let stage = if let Some(p) = percent {
        let lower = trimmed.to_ascii_lowercase();
        let verb = if lower.contains("extract") {
            "Extracting"
        } else if lower.contains("verif") || lower.contains("hash") {
            "Verifying"
        } else if lower.contains("install") || lower.contains("upgrad") {
            "Installing"
        } else {
            "Downloading"
        };
        Arc::from(format!("{verb} {p:.0}%"))
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("downloading") {
            Arc::from("Downloading…")
        } else if lower.contains("successfully verified") || lower.contains("verifying") {
            Arc::from("Verifying hash…")
        } else if lower.contains("extracting") {
            Arc::from("Extracting…")
        } else if lower.contains("starting package install") || lower.contains("installing") {
            Arc::from("Installing…")
        } else if lower.contains("successfully installed") || lower.contains("successfully updated")
        {
            Arc::from("Finishing…")
        } else if lower.contains("uninstalling") {
            Arc::from("Removing…")
        } else {
            return None;
        }
    };

    Some(ParsedProgress {
        percent,
        bytes_done,
        bytes_total,
        stage,
    })
}

fn size_multiplier(unit: &str) -> Option<f64> {
    match unit.to_ascii_uppercase().as_str() {
        "B" => Some(1.0),
        "KB" | "KIB" => Some(1024.0),
        "MB" | "MIB" => Some(1024.0 * 1024.0),
        "GB" | "GIB" => Some(1024.0 * 1024.0 * 1024.0),
        _ => None,
    }
}

fn last_size_in_bytes(segment: &str) -> Option<f64> {
    let mut parts = segment.split_whitespace().rev();
    let unit = parts.next()?;
    let num = parts.next()?.parse::<f64>().ok()?;
    Some(num * size_multiplier(unit)?)
}

fn first_size_in_bytes(segment: &str) -> Option<f64> {
    let mut parts = segment.split_whitespace();
    let num = parts.next()?.parse::<f64>().ok()?;
    let unit = parts.next()?;
    Some(num * size_multiplier(unit)?)
}

fn slice_chars(line: &str, start_char: usize, end_char: Option<usize>) -> &str {
    let mut char_indices = line.char_indices();
    let start_byte = match char_indices.nth(start_char) {
        Some((idx, _)) => idx,
        None => return "",
    };
    let Some(end_char) = end_char else {
        return line[start_byte..].trim();
    };
    if end_char <= start_char {
        return "";
    }
    let end_byte = line[start_byte..]
        .char_indices()
        .nth(end_char - start_char)
        .map_or(line.len(), |(offset, _)| start_byte + offset);
    line[start_byte..end_byte].trim()
}

fn detect_winget_header(line: &str) -> Option<ColumnLayout> {
    if !line.starts_with("Name") {
        return None;
    }
    let id_byte = line.find(" Id ")? + 1;
    let id_start = line[..id_byte].chars().count();

    let version_byte = line[id_byte..].find("Version")? + id_byte;
    let version_start = line[..version_byte].chars().count();

    let available_start = line[version_byte..]
        .find("Available")
        .map(|off| line[..version_byte + off].chars().count());

    let source_start = line[version_byte..]
        .find("Source")
        .map(|off| line[..version_byte + off].chars().count());

    Some(ColumnLayout {
        id_start,
        version_start,
        available_start,
        source_start,
    })
}

fn is_separator_line(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|c| c == '-' || c == '─' || c == ' ')
}

fn is_winget_footer(line: &str) -> bool {
    line.contains("upgrades available")
        || line.contains("package(s) have version numbers")
        || line.contains("No installed package found")
        || line.contains("No package found")
}

/// Parse `winget search` output into normalized package variants.
#[must_use]
pub fn parse_winget_search(output: &str) -> Vec<PackageVariant> {
    let mut results = Vec::new();
    let mut layout: Option<ColumnLayout> = None;
    let mut after_sep = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim_end();
        if line.is_empty() {
            continue;
        }
        if layout.is_none() {
            layout = detect_winget_header(line);
            continue;
        }
        if !after_sep {
            if is_separator_line(line) {
                after_sep = true;
            }
            continue;
        }
        if is_winget_footer(line) {
            break;
        }
        let Some(cols) = layout else { continue };
        let name = slice_chars(line, 0, Some(cols.id_start));
        let id = slice_chars(line, cols.id_start, Some(cols.version_start));
        let version_end = cols.source_start.or(cols.available_start);
        let version = slice_chars(line, cols.version_start, version_end);
        let source = cols
            .source_start
            .map_or("winget", |start| slice_chars(line, start, None));

        if id.is_empty() || name.is_empty() || id.contains(' ') {
            continue;
        }
        // WinGet sometimes prints Match column before Source; grab first whitespace-delimited token for version.
        let version_tok = version.split_whitespace().next().unwrap_or("");
        results.push(PackageVariant {
            manager: PackageManager::Winget,
            id: Arc::from(id),
            name: Arc::from(name),
            version: Arc::from(if version_tok.is_empty() { "latest" } else { version_tok }),
            source: Arc::from(if source.is_empty() { "winget" } else { source }),
        });
    }

    results
}

/// Parse `winget list` output into installed apps.
#[must_use]
pub fn parse_winget_list(output: &str) -> Vec<InstalledApp> {
    let mut results = Vec::new();
    let mut layout: Option<ColumnLayout> = None;
    let mut after_sep = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim_end();
        if line.is_empty() {
            continue;
        }
        if layout.is_none() {
            layout = detect_winget_header(line);
            continue;
        }
        if !after_sep {
            if is_separator_line(line) {
                after_sep = true;
            }
            continue;
        }
        if is_winget_footer(line) {
            break;
        }
        let Some(cols) = layout else { continue };
        let name = slice_chars(line, 0, Some(cols.id_start));
        let id = slice_chars(line, cols.id_start, Some(cols.version_start));
        let version_end = cols.available_start.or(cols.source_start);
        let version = slice_chars(line, cols.version_start, version_end);
        let available = cols
            .available_start
            .map(|start| slice_chars(line, start, cols.source_start))
            .filter(|s| !s.is_empty());

        if id.is_empty() || name.is_empty() {
            continue;
        }
        results.push(InstalledApp {
            canonical_key: canonical_app_key(name, id),
            id: Arc::from(id),
            name: Arc::from(name),
            version: Arc::from(version),
            available_version: available.map(Arc::from),
            manager: PackageManager::Winget,
        });
    }

    results
}

/// Parse `winget upgrade` output into update items.
#[must_use]
pub fn parse_winget_upgrades(output: &str) -> Vec<UpdateItem> {
    let mut results = Vec::new();
    let mut layout: Option<ColumnLayout> = None;
    let mut after_sep = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim_end();
        if line.is_empty() {
            continue;
        }
        if layout.is_none() {
            layout = detect_winget_header(line);
            continue;
        }
        if !after_sep {
            if is_separator_line(line) {
                after_sep = true;
            }
            continue;
        }
        if is_winget_footer(line) {
            break;
        }
        let Some(cols) = layout else { continue };
        let Some(avail_start) = cols.available_start else {
            continue;
        };
        let name = slice_chars(line, 0, Some(cols.id_start));
        let id = slice_chars(line, cols.id_start, Some(cols.version_start));
        let installed = slice_chars(line, cols.version_start, Some(avail_start));
        let available = slice_chars(line, avail_start, cols.source_start);

        if id.is_empty() || name.is_empty() || available.is_empty() {
            continue;
        }
        results.push(UpdateItem {
            canonical_key: canonical_app_key(name, id),
            name: Arc::from(name),
            id: Arc::from(id),
            installed_version: Arc::from(installed),
            available_version: Arc::from(available),
            manager: PackageManager::Winget,
            original_manager: Some(PackageManager::Winget),
            alternates: Vec::new(),
            selected: false,
        });
    }

    results
}

/// Parse `scoop search` output (modern tabular format or legacy bucket lines).
#[must_use]
pub fn parse_scoop_search(output: &str) -> Vec<PackageVariant> {
    let mut results = Vec::new();
    let mut in_table = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim();
        if line.is_empty()
            || line.starts_with("Results from")
            || line.starts_with("Name")
            || line.starts_with("WARN")
            || line.starts_with("INFO")
            || is_separator_line(line)
        {
            if is_separator_line(line) {
                in_table = true;
            }
            continue;
        }

        // Legacy format: "7zip (24.09)"
        if !in_table && let Some((name, rest)) = line.split_once(" (") {
            let id = name.trim();
            let version = rest.trim_end_matches(')').trim();
            if !id.is_empty() && !id.contains(' ') {
                results.push(PackageVariant {
                    manager: PackageManager::Scoop,
                    id: Arc::from(id),
                    name: Arc::from(id),
                    version: Arc::from(version),
                    source: Arc::from("scoop"),
                });
            }
            continue;
        }

        // Modern table format: "7zip   24.09   main   ..."
        let mut parts = line.split_whitespace();
        let Some(id) = parts.next() else { continue };
        let version = parts.next().unwrap_or("latest");
        let bucket = parts.next().unwrap_or("scoop");
        if id.contains(':') || id.starts_with('\'') {
            continue;
        }
        results.push(PackageVariant {
            manager: PackageManager::Scoop,
            id: Arc::from(id),
            name: Arc::from(id),
            version: Arc::from(version),
            source: Arc::from(bucket),
        });
    }

    results
}

/// Parse `scoop list` output into installed portable apps.
#[must_use]
pub fn parse_scoop_list(output: &str) -> Vec<InstalledApp> {
    let mut results = Vec::new();
    let mut after_sep = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim();
        if line.is_empty() || line.starts_with("Installed apps") || line.starts_with("Name") {
            continue;
        }
        if is_separator_line(line) {
            after_sep = true;
            continue;
        }
        if !after_sep {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let version = parts.next().unwrap_or("");
        results.push(InstalledApp {
            canonical_key: canonical_app_key(name, name),
            id: Arc::from(name),
            name: Arc::from(name),
            version: Arc::from(version),
            available_version: None,
            manager: PackageManager::Scoop,
        });
    }

    results
}

/// Parse `scoop status` output into available portable updates.
#[must_use]
pub fn parse_scoop_status(output: &str) -> Vec<UpdateItem> {
    let mut results = Vec::new();
    let mut after_sep = false;

    for raw in output.lines() {
        let cleaned = clean_cli_line(raw);
        let line = cleaned.trim();
        if line.is_empty()
            || line.starts_with("Updates are available")
            || line.starts_with("Everything is ok")
            || line.starts_with("Name")
            || line.starts_with("WARN")
        {
            continue;
        }
        if is_separator_line(line) {
            after_sep = true;
            continue;
        }
        if !after_sep {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let Some(installed) = parts.next() else { continue };
        let Some(available) = parts.next() else { continue };
        if installed == available || available == "missing" {
            continue;
        }
        results.push(UpdateItem {
            canonical_key: canonical_app_key(name, name),
            name: Arc::from(name),
            id: Arc::from(name),
            installed_version: Arc::from(installed),
            available_version: Arc::from(available),
            manager: PackageManager::Scoop,
            original_manager: Some(PackageManager::Scoop),
            alternates: Vec::new(),
            selected: false,
        });
    }

    results
}

/// Parse `choco search --limit-output` (`id|version`) lines.
#[must_use]
pub fn parse_choco_search(output: &str) -> Vec<PackageVariant> {
    output
        .lines()
        .filter_map(|raw| {
            let cleaned = clean_cli_line(raw);
            let line = cleaned.trim();
            let (id, version) = line.split_once('|')?;
            let id = id.trim();
            let version = version.trim();
            if id.is_empty() || version.is_empty() || id.contains(' ') {
                return None;
            }
            Some(PackageVariant {
                manager: PackageManager::Chocolatey,
                id: Arc::from(id),
                name: Arc::from(id),
                version: Arc::from(version),
                source: Arc::from("chocolatey"),
            })
        })
        .collect()
}

/// Parse `choco list --limit-output` (`id|version`) lines.
#[must_use]
pub fn parse_choco_list(output: &str) -> Vec<InstalledApp> {
    output
        .lines()
        .filter_map(|raw| {
            let cleaned = clean_cli_line(raw);
            let line = cleaned.trim();
            let (id, version) = line.split_once('|')?;
            let id = id.trim();
            let version = version.trim();
            if id.is_empty() || version.is_empty() || id.contains(' ') {
                return None;
            }
            Some(InstalledApp {
                canonical_key: canonical_app_key(id, id),
                id: Arc::from(id),
                name: Arc::from(id),
                version: Arc::from(version),
                available_version: None,
                manager: PackageManager::Chocolatey,
            })
        })
        .collect()
}

/// Parse `choco outdated -r` (`id|current|available|pinned`) lines.
#[must_use]
pub fn parse_choco_outdated(output: &str) -> Vec<UpdateItem> {
    output
        .lines()
        .filter_map(|raw| {
            let cleaned = clean_cli_line(raw);
            let line = cleaned.trim();
            let mut parts = line.split('|');
            let id = parts.next()?.trim();
            let installed = parts.next()?.trim();
            let available = parts.next()?.trim();
            let pinned = parts.next().map_or("false", str::trim);
            if id.is_empty()
                || installed.is_empty()
                || available.is_empty()
                || id.contains(' ')
                || pinned.eq_ignore_ascii_case("true")
                || installed == available
            {
                return None;
            }
            Some(UpdateItem {
                canonical_key: canonical_app_key(id, id),
                name: Arc::from(id),
                id: Arc::from(id),
                installed_version: Arc::from(installed),
                available_version: Arc::from(available),
                manager: PackageManager::Chocolatey,
                original_manager: Some(PackageManager::Chocolatey),
                alternates: Vec::new(),
                selected: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_winget_search_table() {
        let sample = "\
Name               Id                     Version   Source
-----------------------------------------------------------
7-Zip              7zip.7zip              24.09     winget
Visual Studio Code Microsoft.VisualStudio 1.96.2    winget
1 package(s) found.
";
        let rows = parse_winget_search(sample);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id.as_ref(), "7zip.7zip");
        assert_eq!(rows[0].version.as_ref(), "24.09");
        assert_eq!(rows[1].name.as_ref(), "Visual Studio Code");
    }

    #[test]
    fn parses_winget_upgrade_table() {
        let sample = "\
Name        Id         Version   Available Source
-------------------------------------------------
Git         Git.Git    2.45.0    2.47.1    winget
Ripgrep     BurntSushi 14.0.0    14.1.1    winget
2 upgrades available.
";
        let rows = parse_winget_upgrades(sample);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].installed_version.as_ref(), "2.45.0");
        assert_eq!(rows[0].available_version.as_ref(), "2.47.1");
        assert_eq!(rows[0].original_manager, Some(PackageManager::Winget));
    }

    #[test]
    fn parses_scoop_status_and_search() {
        let search = "\
Results from local buckets...

Name    Version   Source   Binaries
----    -------   ------   --------
7zip    24.09     main     7z.exe
ripgrep 14.1.1    main     rg.exe
";
        let found = parse_scoop_search(search);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id.as_ref(), "7zip");

        let status = "\
Updates are available for:
Name    Installed Version Latest Version Missing Dependencies
----    ----------------- -------------- --------------------
git     2.45.0            2.47.1
";
        let updates = parse_scoop_status(status);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id.as_ref(), "git");
        assert_eq!(updates[0].available_version.as_ref(), "2.47.1");
    }

    #[test]
    fn parses_choco_pipe_delimited_outputs() {
        let found = parse_choco_search("7zip.install|24.09\nfirefox|133.0.3\n");
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].id.as_ref(), "firefox");

        let outdated = parse_choco_outdated("7zip.install|24.08|24.09|false\npinned|1.0|2.0|true\n");
        assert_eq!(outdated.len(), 1);
        assert_eq!(outdated[0].available_version.as_ref(), "24.09");
    }

    #[test]
    fn parses_progress_percent_and_size_ratios() {
        let p1 = parse_progress_line("  ██████▒▒▒▒ 62%").expect("percent");
        assert_eq!(p1.percent, Some(62.0));
        assert_eq!(p1.stage.as_ref(), "Downloading 62%");

        let p2 = parse_progress_line("50 MB / 200 MB").expect("ratio");
        assert_eq!(p2.percent, Some(25.0));
        assert!(p2.bytes_done.unwrap_or(0.0) > 49.0 * 1024.0 * 1024.0);
        assert!(p2.bytes_total.unwrap_or(0.0) > 199.0 * 1024.0 * 1024.0);
    }
}
