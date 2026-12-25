//! Crisp, zero-RAM deterministic app icons and verified-publisher hints.
//!
//! Renders consistent rounded monogram badges colored from the active theme
//! palette so every app in Discover, Updates, Installed, and Activity has a
//! recognizable icon with zero network stalls or image heap bloat.

use std::path::Path;

use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _, tag::Tag};
use gpui_kit::{
    App, Hsla, IntoElement, ObjectFit, ParentElement as _, Styled as _, StyledImage as _, div, img,
};

use crate::model::PackageManager;

/// Well-known publishers whose official WinGet IDs carry a verified publisher badge.
const TRUSTED_PUBLISHERS: &[&str] = &[
    "microsoft.",
    "mozilla.",
    "google.",
    "videolan.",
    "7zip.",
    "git.",
    "github.",
    "python.",
    "openjs.",
    "rustlang.",
    "jetbrains.",
    "valve.",
    "discord.",
    "spotify.",
    "adobe.",
    "brave.",
    "notepad++.",
    "burntsushi.",
    "obsproject.",
    "blenderfoundation.",
    "wiresharkfoundation.",
    "postgresql.",
    "docker.",
    "canonical.",
    "meta.",
    "whatsapp.",
    "telegram.",
    "apple.",
    "slacktechnologies.",
    "zoom.",
    "notion.",
    "figma.",
    "obsidian.",
    "epicgames.",
    "nvidia.",
    "amd.",
    "intel.",
    "realix.",
    "autohotkey.",
    "yt-dlp.",
    "handbrake.",
    "bitwarden.",
    "proton.",
    "agilebits.",
    "sumatrapdf.",
    "voidtools.",
    "sublimetext.",
    "postman.",
    "insomnia.",
    "tailscale.",
    "cloudflare.",
    "hashicorp.",
    "go.",
    "golang.",
    "oracle.",
    "eclipseadoptium.",
    "audacity.",
    "gimp.",
    "inkscape.",
    "krita.",
    "qbit",
    "winrar.",
    // AI, dev tools & modern productivity publishers
    "anthropic.",
    "openai.",
    "perplexity.",
    "anysphere.",
    "cursor.",
    "zedindustries.",
    "vercel.",
    "supabase.",
    "linear.",
    "raycast.",
    "warp.",
    "arcbrowser.",
    "thebrowsercompany.",
    "ollama.",
    "lmstudio.",
    "huggingface.",
    "signal.",
    "netflix.",
    "twitch.",
    "dropbox.",
    "slack.",
    "logitech.",
    "razer.",
    "steelseries.",
    "corsair.",
    "elgato.",
    "asus.",
    "lenovo.",
    "hp.",
    "dell.",
    "samsung.",
    "unity.",
    "unrealengine.",
    "godotengine.",
    "kicad.",
    "freecad.",
    "darktable.",
    "ffmpeg.",
    "gyan.",
    "btbn.",
    "chocolatey.",
];

/// Well-known official Microsoft Store package IDs (lowercase).
const TRUSTED_STORE_IDS: &[&str] = &[
    "9nksqgp7f2nh", // WhatsApp
    "9nt1r1c2hh7j", // ChatGPT (OpenAI)
    "9nblggh4nns1", // App Installer (WinGet)
    "9mz95kl8mr0l", // Snipping Tool
    "9n0dx20hk701", // Windows Terminal
    "9p1j8s7ccwwt", // Clipchamp
    "9ncbcszsjrsb", // Spotify (Store)
    "9pfhdd62mxs1", // Apple Music
    "9p8l4v5r7s90", // Netflix
    "9wzdnrfj3tjv", // Discord (Store)
    "9nzvdkpmr9rd", // Firefox (Store)
    "xp9khm4bk9fz7q", // Visual Studio Code (Store)
    "xpffh613w8v6lv", // WhatsApp Beta / Store alias
    "xp99vr1bpsbqj2", // Epic Games Store
    "xpdc2rh70k22mn", // Discord (Store alt)
    "xp89dcgq3k6vld", // PowerToys
];

/// Threshold below which a non-official package triggers a low-download caution prompt.
pub const LOW_DOWNLOADS_THRESHOLD: u64 = 10_000;

/// Safety/trust classification for a search result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTrustStatus {
    Verified,
    LowTrust,
    Suspicious,
}

/// Check if a package name or ID contains suspicious/risky keywords.
#[must_use]
pub fn has_suspicious_keywords(name: &str, id: &str) -> bool {
    const RISKY: &[&str] = &[
        "crack",
        "keygen",
        "patcher",
        "activator",
        "kms",
        "warez",
        "nulled",
        "cheat",
        "aimbot",
        "injector",
        "exploit",
        "trojan",
        "malware",
        "miner",
        "cryptojack",
        "bypass",
        "spoof",
        "stealer",
        "rat ",
        "tokengrabber",
    ];
    let n = name.to_ascii_lowercase();
    let i = id.to_ascii_lowercase();
    RISKY.iter().any(|k| n.contains(k) || i.contains(k))
}

/// Classify a package for warning badges and install confirmation prompts.
#[must_use]
pub fn assess_app_trust(
    manager: PackageManager,
    name: &str,
    id: &str,
    downloads: Option<u64>,
) -> AppTrustStatus {
    if has_suspicious_keywords(name, id) {
        return AppTrustStatus::Suspicious;
    }
    if is_trusted_publisher(manager, id) {
        return AppTrustStatus::Verified;
    }
    if let Some(count) = downloads {
        if count >= LOW_DOWNLOADS_THRESHOLD {
            return AppTrustStatus::Verified;
        }
        return AppTrustStatus::LowTrust;
    }
    AppTrustStatus::LowTrust
}

/// Return `true` when `id` matches Microsoft Store's official product ID format
/// (12-char alphanumeric starting with `9`, or 14-char starting with `XP`).
#[must_use]
pub fn is_ms_store_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if !bytes.iter().all(u8::is_ascii_alphanumeric) {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    (lower.len() == 12 && lower.starts_with('9'))
        || (lower.len() == 14 && lower.starts_with("xp"))
}

/// Return true if a package ID belongs to a widely recognized official publisher or Store app.
#[must_use]
pub fn is_trusted_publisher(manager: PackageManager, id: &str) -> bool {
    if manager != PackageManager::Winget {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    TRUSTED_STORE_IDS.contains(&lower.as_str())
        || is_ms_store_id(&lower)
        || TRUSTED_PUBLISHERS.iter().any(|prefix| lower.starts_with(prefix))
}

/// Format a raw download count concisely (`111.8 M Downloads`, `4.2 M Downloads`, `812 K Downloads`).
#[must_use]
pub fn format_downloads(count: u64) -> String {
    if count >= 1_000_000_000 {
        format!("{:.1} B Downloads", count as f64 / 1_000_000_000.0)
    } else if count >= 1_000_000 {
        format!("{:.1} M Downloads", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.0} K Downloads", count as f64 / 1_000.0)
    } else {
        format!("{count} Downloads")
    }
}

/// Format package size concisely (`64.2 MB`, `1.2 GB`, `820 KB`).
#[must_use]
pub fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Pick a 1–2 letter crisp monogram for an app name.
fn app_monogram(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    match words.as_slice() {
        [] => "?".to_string(),
        [single] => single.chars().take(2).collect::<String>().to_ascii_uppercase(),
        [first, second, ..] => {
            let a = first.chars().next().unwrap_or('?');
            let b = second.chars().next().unwrap_or('?');
            format!("{a}{b}").to_ascii_uppercase()
        }
    }
}

/// Pick a stable, theme-derived accent tint from the canonical app key.
fn app_accent(canonical_key: &str, cx: &App) -> Hsla {
    let hash = canonical_key
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)));
    match hash % 6 {
        0 => cx.theme().blue,
        1 => cx.theme().cyan,
        2 => cx.theme().green,
        3 => cx.theme().yellow,
        4 => cx.theme().magenta,
        _ => cx.theme().primary,
    }
}

/// Render a crisp 32×32 app icon: uses the real cached icon image when available,
/// falling back cleanly to a deterministic theme-tinted monogram badge.
pub fn render_app_icon(
    name: &str,
    canonical_key: &str,
    icon_path: Option<&Path>,
    cx: &App,
) -> impl IntoElement {
    if let Some(path) = icon_path {
        return div()
            .size_8()
            .rounded_lg()
            .bg(cx.theme().muted.opacity(0.65))
            .border_1()
            .border_color(cx.theme().border)
            .overflow_hidden()
            .p_0p5()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(img(path.to_path_buf()).size_full().object_fit(ObjectFit::Contain))
            .into_any_element();
    }

    let accent = app_accent(canonical_key, cx);
    let label = app_monogram(name);

    div()
        .size_8()
        .rounded_lg()
        .bg(accent.opacity(0.14))
        .border_1()
        .border_color(accent.opacity(0.28))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_xs()
        .font_semibold()
        .text_color(accent)
        .child(label)
        .into_any_element()
}

/// Trust & download indicator pills shown next to app names.
///
/// Always displays **both** `Official` and `X.X M Downloads` when both are available,
/// guarantees official apps are **never** marked `Unverified`, hides meaningless `0 Downloads`
/// pills, and avoids flashing `Unverified` while metadata is still loading.
pub fn render_trust_badges(
    manager: PackageManager,
    name: &str,
    id: &str,
    downloads: Option<u64>,
    is_loading_meta: bool,
) -> Vec<Tag> {
    let mut badges = Vec::with_capacity(3);
    let official = is_trusted_publisher(manager, id);
    if official {
        badges.push(Tag::success().outline().small().child("Official"));
    }
    if let Some(count) = downloads
        && count > 0
    {
        badges.push(
            Tag::secondary()
                .small()
                .child(format_downloads(count)),
        );
    }
    if official {
        return badges;
    }
    match assess_app_trust(manager, name, id, downloads) {
        AppTrustStatus::Suspicious => {
            badges.push(Tag::danger().small().child("Caution"));
        }
        AppTrustStatus::LowTrust if !is_loading_meta => {
            badges.push(Tag::warning().outline().small().child("Unverified"));
        }
        _ => {}
    }
    badges
}
