use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Window, hsla, px, rgb};

use crate::model::ThemePreference;

/// Convert a hex RGB literal into GPUI's `Hsla` color space cleanly inside the theme layer.
fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

/// Apply allgetgpui's signature **Kraft & Obsidian** theme (inspired by the cardboard box icon).
///
/// Uses `Theme::change` + `Theme::update` so `colors`, `tokens`, and `gpui-base` projections
/// remain completely synchronized across every component and window.
pub fn apply_theme(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    let mode = match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::System => match window.as_ref().map(|w| w.appearance()) {
            Some(gpui_kit::WindowAppearance::Light | gpui_kit::WindowAppearance::VibrantLight) => {
                ThemeMode::Light
            }
            _ => ThemeMode::Dark,
        },
    };

    Theme::change(mode, window, cx);
    Theme::update(cx, |theme| {
        theme.shadow = !mode.is_dark();
        theme.radius = px(8.0);
        theme.radius_lg = px(12.0);

        // Cohesive motion tokens: snappy exponential ease-out matching M3 Standard / Emil Kowalski.
        theme.motion.duration_fast = std::time::Duration::from_millis(120);
        theme.motion.duration_normal = std::time::Duration::from_millis(160);
        theme.motion.duration_slow = std::time::Duration::from_millis(240);

        if mode.is_dark() {
            // Warm Obsidian + Kraft Amber accent (crisp, distinctive, high contrast)
            theme.colors.background = hex(0x131417);
            theme.colors.foreground = hex(0xF1F2F4);
            theme.colors.muted = hex(0x1D1F25);
            theme.colors.muted_foreground = hex(0x9499A6);
            theme.colors.border = hex(0x282B33);
            theme.colors.input = hex(0x2D313B);
            theme.colors.ring = hex(0xD99B58);

            theme.colors.sidebar = hex(0x17191E);
            theme.colors.sidebar_foreground = hex(0xE2E4E9);
            theme.colors.sidebar_border = hex(0x24272F);
            theme.colors.sidebar_accent = hex(0x252831);
            theme.colors.sidebar_accent_foreground = hex(0xF8F9FA);

            theme.colors.title_bar = hex(0x131417);
            theme.colors.title_bar_border = hex(0x22252C);
            theme.colors.status_bar = hex(0x17191E);
            theme.colors.status_bar_border = hex(0x24272F);

            theme.colors.list_hover = hex(0x1C1F26);
            theme.colors.list_active = hsla(31.0 / 360.0, 0.63, 0.60, 0.14);
            theme.colors.list_active_border = hex(0xD99B58);
            theme.colors.popover = hex(0x1B1D23);
            theme.colors.popover_foreground = hex(0xF1F2F4);

            // Signature Kraft Amber primary action
            theme.colors.primary = hex(0xD99B58);
            theme.colors.primary_hover = hex(0xE4AC6E);
            theme.colors.primary_active = hex(0xC98946);
            theme.colors.primary_foreground = hex(0x17110A);
            theme.colors.button_primary = hex(0xD99B58);
            theme.colors.button_primary_hover = hex(0xE4AC6E);
            theme.colors.button_primary_active = hex(0xC98946);
            theme.colors.button_primary_foreground = hex(0x17110A);
            theme.colors.progress_bar = hex(0xD99B58);

            theme.colors.secondary = hex(0x22252D);
            theme.colors.secondary_hover = hex(0x2B2F39);
            theme.colors.secondary_foreground = hex(0xE5E7EB);

            theme.colors.success = hex(0x34D399);
            theme.colors.info = hex(0x60A5FA);
            theme.colors.warning = hex(0xFBBF24);
            theme.colors.danger = hex(0xF87171);
            theme.colors.skeleton = hex(0x23262E);
        } else {
            // Warm Paper + Deep Kraft Copper accent
            theme.colors.background = hex(0xFFFFFF);
            theme.colors.foreground = hex(0x181715);
            theme.colors.muted = hex(0xF3F1EC);
            theme.colors.muted_foreground = hex(0x6B665D);
            theme.colors.border = hex(0xE6E2DA);
            theme.colors.input = hex(0xDEDAD0);
            theme.colors.ring = hex(0xA66527);

            theme.colors.sidebar = hex(0xF7F5F0);
            theme.colors.sidebar_foreground = hex(0x2B2823);
            theme.colors.sidebar_border = hex(0xE6E2DA);
            theme.colors.sidebar_accent = hex(0xEBE6DC);
            theme.colors.sidebar_accent_foreground = hex(0x181715);

            theme.colors.title_bar = hex(0xFFFFFF);
            theme.colors.title_bar_border = hex(0xE8E4DC);
            theme.colors.status_bar = hex(0xF7F5F0);
            theme.colors.status_bar_border = hex(0xE6E2DA);

            theme.colors.list_hover = hex(0xF8F6F2);
            theme.colors.popover = hex(0xFFFFFF);
            theme.colors.popover_foreground = hex(0x181715);

            theme.colors.primary = hex(0xA66527);
            theme.colors.primary_hover = hex(0x91561E);
            theme.colors.primary_active = hex(0x7D4817);
            theme.colors.primary_foreground = hex(0xFFFFFF);
            theme.colors.button_primary = hex(0xA66527);
            theme.colors.button_primary_hover = hex(0x91561E);
            theme.colors.button_primary_active = hex(0x7D4817);
            theme.colors.button_primary_foreground = hex(0xFFFFFF);
            theme.colors.progress_bar = hex(0xA66527);

            theme.colors.secondary = hex(0xEFECE6);
            theme.colors.secondary_hover = hex(0xE6E1D8);
            theme.colors.secondary_foreground = hex(0x2B2823);

            theme.colors.success = hex(0x059669);
            theme.colors.info = hex(0x2563EB);
            theme.colors.warning = hex(0xD97706);
            theme.colors.danger = hex(0xDC2626);
            theme.colors.skeleton = hex(0xECEAE4);
        }
    });
}
