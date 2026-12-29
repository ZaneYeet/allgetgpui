use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{Context, IntoElement, ParentElement as _, SharedString, Styled as _, Window, div};

use crate::model::{PackageManager, ThemePreference};
use crate::ui::ParcelApp;

/// Settings view: background auto-update, parallel concurrency, single-shot admin session,
/// theme, and package manager detection.
pub fn render_settings_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted_fg = cx.theme().muted_foreground;
    let success = cx.theme().success;
    let authorized = app.elevated.is_authorized();

    let interval_ix = match app.settings.auto_update_interval_minutes {
        30 => 0,
        60 => 1,
        360 => 2,
        720 => 3,
        _ => 4,
    };

    let parallel_ix = match app.settings.max_parallel_jobs {
        1..=2 => 0,
        3..=4 => 1,
        5..=6 => 2,
        _ => 3,
    };

    let theme_ix = match app.settings.theme {
        ThemePreference::Dark => 0,
        ThemePreference::Light => 1,
        ThemePreference::System => 2,
    };

    v_flex()
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(
            v_flex()
                .w_full()
                .px_6()
                .pt_5()
                .pb_4()
                .gap_0p5()
                .border_b_1()
                .border_color(border)
                .child(div().text_xl().font_semibold().text_color(fg).child("Settings"))
                .child(
                    div()
                        .text_sm()
                        .text_color(muted_fg)
                        .child("Tune background updates, concurrency, permissions, and appearance."),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .w_full()
                        .max_w(gpui_kit::rems(46.0))
                        .px_6()
                        .py_5()
                        .gap_6()
                        // Section: Auto-update & performance
                        .child(
                            v_flex()
                                .gap_4()
                                .child(section_title("Updates & performance", cx))
                                .child(setting_row(
                                    "Background auto-update",
                                    "Automatically check for updates and install Scoop (portable) and authorized apps in the background.",
                                    Switch::new("auto-update-switch")
                                        .checked(app.settings.auto_update_enabled)
                                        .on_change(cx.listener(|this, checked, _, cx| {
                                            this.settings.auto_update_enabled = *checked;
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Pause on metered network",
                                    "Ask before downloading updates when connected to a metered Wi-Fi or mobile data network.",
                                    Switch::new("metered-switch")
                                        .checked(app.settings.pause_auto_update_on_metered)
                                        .on_change(cx.listener(|this, checked, _, cx| {
                                            this.settings.pause_auto_update_on_metered = *checked;
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Check interval",
                                    "How often allgetgpui wakes from idle to scan for updates (0% CPU between checks).",
                                    TabBar::new("interval-tabs")
                                        .segmented()
                                        .small()
                                        .selected_index(interval_ix)
                                        .child(Tab::new().label("30m"))
                                        .child(Tab::new().label("1h"))
                                        .child(Tab::new().label("6h"))
                                        .child(Tab::new().label("12h"))
                                        .child(Tab::new().label("24h"))
                                        .on_click(cx.listener(|this, ix, _, cx| {
                                            this.settings.auto_update_interval_minutes = match ix {
                                                0 => 30,
                                                1 => 60,
                                                2 => 360,
                                                3 => 720,
                                                _ => 1440,
                                            };
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Parallel downloads",
                                    "Maximum concurrent package downloads and installs running at once.",
                                    TabBar::new("parallel-tabs")
                                        .segmented()
                                        .small()
                                        .selected_index(parallel_ix)
                                        .child(Tab::new().label("2"))
                                        .child(Tab::new().label("4"))
                                        .child(Tab::new().label("6"))
                                        .child(Tab::new().label("8"))
                                        .on_click(cx.listener(|this, ix, _, cx| {
                                            this.settings.max_parallel_jobs = match ix {
                                                0 => 2,
                                                1 => 4,
                                                2 => 6,
                                                _ => 8,
                                            };
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Silent installs",
                                    "Pass silent flags so installers skip setup wizards whenever supported.",
                                    Switch::new("silent-switch")
                                        .checked(app.settings.silent_installs)
                                        .on_change(cx.listener(|this, checked, _, cx| {
                                            this.settings.silent_installs = *checked;
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Start with Windows",
                                    "Launch quietly in the system tray at login so background auto-updates stay active.",
                                    Switch::new("autostart-switch")
                                        .checked(app.autostart_enabled)
                                        .on_change(cx.listener(|this, checked, window, cx| {
                                            this.set_autostart(*checked, window, cx);
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Hide to tray",
                                    "Keep allgetgpui running in the notification area when minimized or hidden.",
                                    Switch::new("close-to-tray-switch")
                                        .checked(app.settings.close_to_tray)
                                        .on_change(cx.listener(|this, checked, _, cx| {
                                            this.settings.close_to_tray = *checked;
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                ))
                                .child(setting_row(
                                    "Restore point before bulk updates",
                                    "Option to remember creating a Windows System Restore point before large batch upgrades.",
                                    Switch::new("restore-point-switch")
                                        .checked(app.settings.restore_point_before_bulk_update)
                                        .on_change(cx.listener(|this, checked, _, cx| {
                                            this.settings.restore_point_before_bulk_update = *checked;
                                            this.persist_settings();
                                            cx.notify();
                                        })),
                                    cx,
                                )),
                        )
                        // Divider
                        .child(div().w_full().h(gpui_kit::px(1.0)).bg(border))
                        // Section: One-time permissions
                        .child(
                            v_flex()
                                .gap_4()
                                .child(section_title("Permissions", cx))
                                .child(setting_row(
                                    "One-time admin session",
                                    if authorized {
                                        "Elevated helper is active. Winget and Chocolatey share this single session with zero repeated prompts."
                                    } else {
                                        "Authorize once via Windows UAC so Winget and Chocolatey installs never prompt repeatedly. Scoop (portable) stays unelevated."
                                    },
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(if authorized {
                                            Button::new("settings-lock-admin")
                                                .outline()
                                                .small()
                                                .icon(Icon::new(LucideIcon::ShieldCheck).text_color(success))
                                                .label("Release session")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.release_admin(cx);
                                                }))
                                        } else {
                                            Button::new("settings-auth-admin")
                                                .primary()
                                                .small()
                                                .icon(Icon::new(LucideIcon::ShieldCheck))
                                                .label("Authorize once…")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.authorize_admin_once(window, cx);
                                                }))
                                        }),
                                    cx,
                                )),
                        )
                        // Divider
                        .child(div().w_full().h(gpui_kit::px(1.0)).bg(border))
                        // Section: Appearance
                        .child(
                            v_flex()
                                .gap_4()
                                .child(section_title("Appearance", cx))
                                .child(setting_row(
                                    "Theme",
                                    "Match Windows or pick a fixed appearance.",
                                    TabBar::new("theme-tabs")
                                        .segmented()
                                        .small()
                                        .selected_index(theme_ix)
                                        .child(Tab::new().label("Dark"))
                                        .child(Tab::new().label("Light"))
                                        .child(Tab::new().label("System"))
                                        .on_click(cx.listener(|this, ix, window, cx| {
                                            let pref = match ix {
                                                0 => ThemePreference::Dark,
                                                1 => ThemePreference::Light,
                                                _ => ThemePreference::System,
                                            };
                                            this.set_theme(pref, window, cx);
                                        })),
                                    cx,
                                )),
                        )
                        // Divider
                        .child(div().w_full().h(gpui_kit::px(1.0)).bg(border))
                        // Section: Package managers detected
                        .child(
                            v_flex()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(section_title("Package managers", cx))
                                        .child(
                                            Tag::secondary().small().child(format!(
                                                "{} of 3 detected",
                                                app.availability.available_count()
                                            )),
                                        ),
                                )
                                .children(PackageManager::PRIORITY_ORDER.into_iter().map(|mgr| {
                                    let available = app.availability.is_available(mgr);
                                    let installing = app.installing_manager == Some(mgr);
                                    let path = app
                                        .availability
                                        .path_for(mgr)
                                        .unwrap_or("Not found on PATH");
                                    let weak = cx.entity().downgrade();
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .items_center()
                                        .gap_4()
                                        .py_2()
                                        .child(
                                            v_flex()
                                                .gap_0p5()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(fg)
                                                        .child(format!(
                                                            "{}. {}",
                                                            mgr.priority() + 1,
                                                            mgr.display_label()
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .truncate()
                                                        .child(SharedString::from(path.to_string())),
                                                ),
                                        )
                                        .child(if available {
                                            if mgr == PackageManager::Winget {
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(Tag::success().outline().small().child("Detected"))
                                                    .child(Tag::secondary().small().child("Core"))
                                                    .into_any_element()
                                            } else {
                                                let enabled = app.settings.is_manager_enabled(mgr);
                                                let app_count = app
                                                    .installed
                                                    .iter()
                                                    .filter(|i| i.manager == mgr)
                                                    .count();
                                                let weak_sw = weak.clone();
                                                h_flex()
                                                    .gap_2p5()
                                                    .items_center()
                                                    .child(if enabled {
                                                        Tag::success().outline().small().child("Enabled")
                                                    } else {
                                                        Tag::secondary().small().child("Disabled")
                                                    })
                                                    .child(
                                                        Switch::new(SharedString::from(format!(
                                                            "enable-mgr:{}",
                                                            mgr.as_str()
                                                        )))
                                                        .checked(enabled)
                                                        .on_change(move |checked, window, cx| {
                                                            if *checked || app_count == 0 {
                                                                let _ = weak_sw.update(cx, |this, cx| {
                                                                    this.set_manager_enabled(mgr, *checked, cx);
                                                                });
                                                            } else {
                                                                let title = format!("Disable {}?", mgr.display_label());
                                                                let desc = format!(
                                                                    "You have {app_count} app{} installed with {}. Updates for those apps will NOT be received while it is disabled.",
                                                                    if app_count == 1 { "" } else { "s" },
                                                                    mgr.display_label()
                                                                );
                                                                let w_ok = weak_sw.clone();
                                                                window.open_alert_dialog(cx, move |alert, _, _| {
                                                                    let w_in = w_ok.clone();
                                                                    alert
                                                                        .title(title.clone())
                                                                        .description(desc.clone())
                                                                        .confirm()
                                                                        .ok_text("Disable")
                                                                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                                                                        .on_ok(move |_, _, cx| {
                                                                            let _ = w_in.update(cx, |this, cx| {
                                                                                this.set_manager_enabled(mgr, false, cx);
                                                                            });
                                                                            true
                                                                        })
                                                                });
                                                            }
                                                        }),
                                                    )
                                                    .into_any_element()
                                            }
                                        } else {
                                            Button::new(SharedString::from(format!("install-mgr:{}", mgr.as_str())))
                                                .outline()
                                                .small()
                                                .loading(installing)
                                                .icon(Icon::new(LucideIcon::Download).xsmall())
                                                .label(if installing { "Installing…" } else { "Install…" })
                                                .on_click(move |_, window, cx| {
                                                    let title = format!("Install {}?", mgr.display_label());
                                                    let desc = match mgr {
                                                        PackageManager::Winget => "Opens the official Microsoft Store App Installer page for Winget.",
                                                        PackageManager::Scoop => "Runs the official https://get.scoop.sh installer in your user folder (no admin required).",
                                                        PackageManager::Chocolatey => "Runs the official https://community.chocolatey.org/install.ps1 script with Administrator permission.",
                                                        PackageManager::GitHub => "GitHub Releases support is built in (uses curl.exe).",
                                                    };
                                                    let weak_ok = weak.clone();
                                                    window.open_alert_dialog(cx, move |alert, _, _| {
                                                        let weak_inner = weak_ok.clone();
                                                        alert
                                                            .title(title.clone())
                                                            .description(desc)
                                                            .confirm()
                                                            .ok_text("Install")
                                                            .on_ok(move |_, window, cx| {
                                                                let _ = weak_inner.update(cx, |this, cx| {
                                                                    this.install_missing_manager(mgr, window, cx);
                                                                });
                                                                true
                                                            })
                                                    });
                                                })
                                                .into_any_element()
                                        })
                                }))
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .pt_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .child(format!(
                                                    "Current memory footprint: {:.1} MB Working Set  ·  v{}",
                                                    app.ram_mb,
                                                    env!("CARGO_PKG_VERSION")
                                                )),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .child(if let Some(info) = &app.available_self_update {
                                                    Button::new("install-self-update")
                                                        .primary()
                                                        .small()
                                                        .label(if app.installing_self_update {
                                                            "Downloading…".to_string()
                                                        } else {
                                                            format!("Update to v{}", info.version)
                                                        })
                                                        .loading(app.installing_self_update)
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.install_self_update(window, cx);
                                                        }))
                                                        .into_any_element()
                                                } else {
                                                    Button::new("check-self-update")
                                                        .outline()
                                                        .small()
                                                        .icon(Icon::new(LucideIcon::Download).xsmall())
                                                        .label(if app.checking_self_update {
                                                            "Checking…"
                                                        } else {
                                                            "Check app update"
                                                        })
                                                        .loading(app.checking_self_update)
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.check_for_self_update(window, cx);
                                                        }))
                                                        .into_any_element()
                                                })
                                                .child(
                                                    Button::new("open-log-file")
                                                        .ghost()
                                                        .small()
                                                        .icon(Icon::new(LucideIcon::FileText).xsmall())
                                                        .label("Open log")
                                                        .on_click(cx.listener(|this, _, _, _| {
                                                            this.open_log_file();
                                                        })),
                                                )
                                                .child(
                                                    Button::new("rescan-managers")
                                                        .outline()
                                                        .small()
                                                        .icon(Icon::new(LucideIcon::RefreshCw).xsmall())
                                                        .label("Rescan managers")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.rescan_managers(cx);
                                                        })),
                                                ),
                                        ),
                                ),
                        ),
                ),
        )
}

fn section_title(title: &'static str, cx: &gpui_kit::App) -> impl IntoElement {
    div()
        .text_sm()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .child(title)
}

fn setting_row(
    title: &'static str,
    description: &'static str,
    control: impl IntoElement,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .justify_between()
        .items_center()
        .gap_6()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(cx.theme().foreground)
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(description),
                ),
        )
        .child(div().flex_shrink_0().child(control))
}
