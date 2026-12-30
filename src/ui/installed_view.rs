use std::sync::Arc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, rems,
};

use crate::model::{InstalledApp, PackageManager, TaskKind, UpdatePolicy};
use crate::ui::icons::render_app_icon;
use crate::ui::search_view::source_tag;
use crate::ui::skeletons::render_package_skeleton_rows;
use crate::ui::ParcelApp;
use crate::uninstaller::{
    AppCategory, InstalledCategoryFilter, LeftoverConfidence, LeftoverKind, categorize_app,
    is_package_manager_managed,
};

/// Installed apps inventory with BCU-inspired bulk uninstall, Apps/Games categorization,
/// and a filter for apps not managed by Winget, Scoop, or Chocolatey repositories.
pub fn render_installed_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;

    let filter_text = app.installed_filter_text.to_ascii_lowercase();
    let filter_mgr = app.installed_source_filter;
    let filter_cat = app.installed_category_filter;
    let unmanaged_only = app.installed_unmanaged_only;

    let total_games = app
        .installed
        .iter()
        .filter(|a| categorize_app(a) == AppCategory::Games)
        .count();
    let total_unmanaged = app
        .installed
        .iter()
        .filter(|a| !is_package_manager_managed(a))
        .count();

    let filtered: Vec<&InstalledApp> = app
        .installed
        .iter()
        .filter(|entry| {
            let mgr_ok = filter_mgr.is_none_or(|m| entry.manager == m);
            let cat_ok = match filter_cat {
                InstalledCategoryFilter::All => true,
                InstalledCategoryFilter::Apps => categorize_app(entry) == AppCategory::Apps,
                InstalledCategoryFilter::Games => categorize_app(entry) == AppCategory::Games,
            };
            let compat_ok = !unmanaged_only || !is_package_manager_managed(entry);
            let txt_ok = filter_text.is_empty()
                || entry.name.to_ascii_lowercase().contains(&filter_text)
                || entry.id.to_ascii_lowercase().contains(&filter_text);
            mgr_ok && cat_ok && compat_ok && txt_ok
        })
        .collect();

    let filtered_keys: Vec<(PackageManager, Arc<str>)> = filtered
        .iter()
        .map(|e| (e.manager, e.id.clone()))
        .collect();
    let selected_in_view = filtered_keys
        .iter()
        .filter(|k| app.installed_selected.contains(*k))
        .count();
    let total_selected = app.installed_selected.len();
    let all_selected = !filtered.is_empty() && selected_in_view == filtered.len();
    let some_selected = selected_in_view > 0 && selected_in_view < filtered.len();

    let source_tab_index = match filter_mgr {
        None => 0,
        Some(PackageManager::Winget) => 1,
        Some(PackageManager::Scoop) => 2,
        Some(PackageManager::Chocolatey) => 3,
        Some(PackageManager::GitHub) => 4,
    };

    let cat_tab_index = match filter_cat {
        InstalledCategoryFilter::All => 0,
        InstalledCategoryFilter::Apps => 1,
        InstalledCategoryFilter::Games => 2,
    };

    let weak_bulk = cx.entity().downgrade();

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
                .gap_3()
                .border_b_1()
                .border_color(border)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xl()
                                                .font_semibold()
                                                .text_color(fg)
                                                .child("Installed"),
                                        )
                                        .child(
                                            Tag::secondary()
                                                .small()
                                                .child(format!("{}", filtered.len())),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child("Categorized into Apps & Games with bulk uninstall and unmanaged filtering."),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(total_selected > 0, |this| {
                                    let selected_ids: Vec<String> = app
                                        .installed_selected
                                        .iter()
                                        .map(|(m, id)| format!("{} ({})", id, m.as_str()))
                                        .collect();
                                    this.child(
                                        Button::new("bulk-uninstall-btn")
                                            .danger()
                                            .icon(Icon::new(LucideIcon::Trash).small())
                                            .label(format!("Uninstall selected ({total_selected})"))
                                            .on_click(move |_, window, cx| {
                                                let title = format!(
                                                    "Uninstall {total_selected} selected item{}?",
                                                    if total_selected == 1 { "" } else { "s" }
                                                );
                                                let preview = if selected_ids.len() <= 8 {
                                                    selected_ids.join(", ")
                                                } else {
                                                    format!(
                                                        "{}, and {} more",
                                                        selected_ids[..8].join(", "),
                                                        selected_ids.len() - 8
                                                    )
                                                };
                                                let desc = format!(
                                                    "Packages to remove: {preview}\n\nUser settings and data are kept unless you enable Deep clean."
                                                );
                                                let weak_ok = weak_bulk.clone();
                                                window.open_alert_dialog(cx, move |alert, _, _| {
                                                    let weak_inner = weak_ok.clone();
                                                    alert
                                                        .title(title.clone())
                                                        .description(desc.clone())
                                                        .confirm()
                                                        .ok_text("Uninstall all")
                                                        .ok_variant(ButtonVariant::Danger)
                                                        .on_ok(move |_, window, cx| {
                                                            let _ = weak_inner.update(cx, |this, cx| {
                                                                this.uninstall_selected_installed(window, cx);
                                                            });
                                                            true
                                                        })
                                                });
                                            }),
                                    )
                                })
                                .child(
                                    Button::new("export-installed")
                                        .outline()
                                        .small()
                                        .label("Export")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.export_installed_manifest(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("import-installed")
                                        .outline()
                                        .small()
                                        .label("Import")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.import_installed_manifest(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("refresh-installed")
                                        .outline()
                                        .label(if app.is_scanning_updates {
                                            "Refreshing…"
                                        } else {
                                            "Refresh"
                                        })
                                        .icon(Icon::new(LucideIcon::RefreshCw))
                                        .loading(app.is_scanning_updates)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_scan(cx);
                                        })),
                                ),
                        ),
                )
                // Row 1: search input + source tabs
                .child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&app.installed_filter_input)
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(LucideIcon::Search)
                                            .small()
                                            .text_color(muted_fg),
                                    ),
                            ),
                        )
                        .child(
                            TabBar::new("installed-source-tabs")
                                .segmented()
                                .small()
                                .selected_index(source_tab_index)
                                .child(Tab::new().label("All"))
                                .child(Tab::new().label("Winget"))
                                .child(Tab::new().label("Scoop (portable)"))
                                .child(Tab::new().label("Choco"))
                                .child(Tab::new().label("GitHub"))
                                .on_click(cx.listener(|this, ix, _, cx| {
                                    this.installed_source_filter = match ix {
                                        1 => Some(PackageManager::Winget),
                                        2 => Some(PackageManager::Scoop),
                                        3 => Some(PackageManager::Chocolatey),
                                        4 => Some(PackageManager::GitHub),
                                        _ => None,
                                    };
                                    cx.notify();
                                })),
                        ),
                )
                // Row 2: category tabs (All / Apps / Games) + unmanaged filter chip
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    TabBar::new("installed-category-tabs")
                                        .segmented()
                                        .small()
                                        .selected_index(cat_tab_index)
                                        .child(Tab::new().label("All"))
                                        .child(Tab::new().label("Apps"))
                                        .child(Tab::new().label(format!("Games ({total_games})")))
                                        .on_click(cx.listener(|this, ix, _, cx| {
                                            this.installed_category_filter = match ix {
                                                1 => InstalledCategoryFilter::Apps,
                                                2 => InstalledCategoryFilter::Games,
                                                _ => InstalledCategoryFilter::All,
                                            };
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("installed-unmanaged-toggle")
                                        .small()
                                        .map(|b| {
                                            if unmanaged_only {
                                                b.primary()
                                            } else {
                                                b.outline()
                                            }
                                        })
                                        .icon(Icon::new(LucideIcon::Package).xsmall())
                                        .label(format!(
                                            "Not in Winget/Scoop/Choco ({total_unmanaged})"
                                        ))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.installed_unmanaged_only =
                                                !this.installed_unmanaged_only;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("installed-deep-clean-toggle")
                                        .small()
                                        .map(|b| {
                                            if app.deep_clean_after_uninstall {
                                                b.primary()
                                            } else {
                                                b.outline()
                                            }
                                        })
                                        .icon(Icon::new(LucideIcon::Trash).xsmall())
                                        .label(if app.deep_clean_after_uninstall {
                                            "Deep clean: On"
                                        } else {
                                            "Deep clean: Off"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.deep_clean_after_uninstall =
                                                !this.deep_clean_after_uninstall;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                // Inline bar for linking or editing a GitHub repo link for an installed app
                .when_some(
                    app.link_github_target.clone(),
                    |this, (target_name, target_ver, editing_old)| {
                        let is_edit = editing_old.is_some();
                        let label_text = if is_edit {
                            format!("Edit link for “{target_name}” ({target_ver}) →")
                        } else {
                            format!("Link “{target_name}” ({target_ver}) →")
                        };
                        let btn_text = if app.is_linking_github {
                            if is_edit { "Saving…" } else { "Linking…" }
                        } else if is_edit {
                            "Save"
                        } else {
                            "Link"
                        };
                        this.child(
                            h_flex()
                                .w_full()
                                .p_2p5()
                                .gap_2()
                                .items_center()
                                .rounded_lg()
                                .bg(muted.opacity(0.6))
                                .border_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(fg)
                                        .flex_shrink_0()
                                        .child(SharedString::from(label_text)),
                                )
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&app.link_github_input).cleanable(true),
                                    ),
                                )
                                .child(
                                    Button::new("link-gh-submit")
                                        .primary()
                                        .small()
                                        .label(btn_text)
                                        .loading(app.is_linking_github)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_link_github(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("link-gh-cancel")
                                        .ghost()
                                        .small()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_link_github(cx);
                                        })),
                                ),
                        )
                    },
                )
                // BCU-style Deep Clean leftover review panel (skippable in 1 click)
                .when(app.is_scanning_leftovers || !app.leftover_items.is_empty(), |this| {
                    let selected_leftovers = app
                        .leftover_items
                        .iter()
                        .filter(|i| i.selected)
                        .count();
                    this.child(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_2()
                            .rounded_lg()
                            .bg(muted.opacity(0.6))
                            .border_1()
                            .border_color(border)
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .when(app.is_scanning_leftovers, |h| {
                                                h.child(Spinner::new().xsmall())
                                            })
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_semibold()
                                                    .text_color(fg)
                                                    .child(if app.is_scanning_leftovers {
                                                        "Scanning for leftover files & registry keys…"
                                                            .to_string()
                                                    } else {
                                                        format!(
                                                            "Deep clean found {} leftover item{}",
                                                            app.leftover_items.len(),
                                                            if app.leftover_items.len() == 1 {
                                                                ""
                                                            } else {
                                                                "s"
                                                            }
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .when(selected_leftovers > 0, |h| {
                                                h.child(
                                                    Button::new("delete-leftovers-btn")
                                                        .danger()
                                                        .small()
                                                        .label(format!(
                                                            "Delete selected ({selected_leftovers})"
                                                        ))
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.delete_selected_leftovers(
                                                                    window, cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                            })
                                            .child(
                                                Button::new("skip-leftovers-btn")
                                                    .ghost()
                                                    .small()
                                                    .label("Skip")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.dismiss_leftovers(cx);
                                                    })),
                                            ),
                                    ),
                            )
                            .children(app.leftover_items.iter().enumerate().take(12).map(
                                |(ix, item)| {
                                    let conf_tag = match item.confidence {
                                        LeftoverConfidence::Safe => {
                                            Tag::success().small().child("Safe")
                                        }
                                        LeftoverConfidence::Check => {
                                            Tag::warning().outline().small().child("Check")
                                        }
                                        LeftoverConfidence::Caution => {
                                            Tag::danger().outline().small().child("Caution")
                                        }
                                    };
                                    let kind_label = match item.kind {
                                        LeftoverKind::Folder => "Folder",
                                        LeftoverKind::RegistryKey => "Registry",
                                    };
                                    h_flex()
                                        .w_full()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            Checkbox::new(SharedString::from(format!(
                                                "leftover-cb:{ix}"
                                            )))
                                            .checked(item.selected)
                                            .on_change(cx.listener(
                                                move |this, checked, _, cx| {
                                                    this.toggle_leftover_selected(
                                                        ix, *checked, cx,
                                                    );
                                                },
                                            )),
                                        )
                                        .child(conf_tag)
                                        .child(Tag::secondary().small().child(kind_label))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .truncate()
                                                .child(SharedString::from(item.path.clone())),
                                        )
                                },
                            )),
                    )
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .map(|this| {
                    if app.is_scanning_updates && app.installed.is_empty() {
                        this.child(render_package_skeleton_rows(
                            8,
                            "Scanning installed packages across all managers…",
                            false,
                            cx,
                        ))
                    } else if filtered.is_empty() {
                        this.child(
                            div().size_full().p_6().child(
                                Empty::new().header(
                                    EmptyHeader::new()
                                        .media(
                                            EmptyMedia::new()
                                                .with_variant(EmptyMediaVariant::Icon)
                                                .child(Icon::new(LucideIcon::Package)),
                                        )
                                        .title(EmptyTitle::new().child("No installed apps shown"))
                                        .description(EmptyDescription::new().child(
                                            "Try clearing your filters or press Refresh to scan your system.",
                                        )),
                                ),
                            ),
                        )
                    } else {
                        let select_keys = filtered_keys.clone();
                        this.child(
                            v_flex()
                                .w_full()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .px_6()
                                        .py_2()
                                        .gap_4()
                                        .items_center()
                                        .bg(muted.opacity(0.45))
                                        .border_b_1()
                                        .border_color(border)
                                        .text_xs()
                                        .font_medium()
                                        .text_color(muted_fg)
                                        .child(
                                            Checkbox::new("select-all-installed")
                                                .checked(all_selected)
                                                .indeterminate(some_selected)
                                                .accessibility_label("Select all visible apps")
                                                .on_change(cx.listener(
                                                    move |this, checked, _, cx| {
                                                        this.set_installed_selected_batch(
                                                            select_keys.clone(),
                                                            *checked,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                        .child(div().w_8().flex_shrink_0())
                                        .child(div().flex_1().min_w_0().child("Application"))
                                        .child(
                                            div()
                                                .w(rems(7.0))
                                                .flex_shrink_0()
                                                .text_right()
                                                .child("Version"),
                                        )
                                        .child(div().w(rems(9.0)).flex_shrink_0().child("Manager"))
                                        .child(
                                            div()
                                                .w(rems(14.5))
                                                .flex_shrink_0()
                                                .text_right()
                                                .child("Action"),
                                        ),
                                )
                                .children(filtered.into_iter().map(|entry| {
                                    let border = cx.theme().border;
                                    let fg = cx.theme().foreground;
                                    let muted_fg = cx.theme().muted_foreground;
                                    let list_hover = cx.theme().list_hover;
                                    let id = entry.id.clone();
                                    let id_cb = entry.id.clone();
                                    let name = entry.name.clone();
                                    let mgr = entry.manager;
                                    let is_selected =
                                        app.installed_selected.contains(&(mgr, id.clone()));
                                    let is_self = crate::model::is_self_app(&name, &id);
                                    let is_manual_only = app.package_policy_for(mgr, &id) == UpdatePolicy::ManualOnly;
                                    let is_game = categorize_app(entry) == AppCategory::Games;
                                    let is_unmanaged = !is_self && !is_package_manager_managed(entry);
                                    let row_id = ElementId::from(SharedString::from(format!(
                                        "inst:{}:{id}",
                                        mgr.as_str()
                                    )));
                                    let weak = cx.entity().downgrade();

                                    h_flex()
                                        .id(row_id)
                                        .w_full()
                                        .px_6()
                                        .py_2p5()
                                        .gap_4()
                                        .items_center()
                                        .border_b_1()
                                        .border_color(border)
                                        .hover(|el| el.bg(list_hover))
                                        .child(
                                            Checkbox::new(SharedString::from(format!(
                                                "inst-cb:{}:{id}",
                                                mgr.as_str()
                                            )))
                                            .checked(is_selected)
                                            .accessibility_label(format!("Select {name}"))
                                            .on_change(cx.listener(move |this, checked, _, cx| {
                                                this.toggle_installed_selected(
                                                    mgr,
                                                    id_cb.clone(),
                                                    *checked,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(render_app_icon(
                                            &entry.name,
                                            &entry.canonical_key,
                                            app.icon_for(&entry.canonical_key),
                                            cx,
                                        ))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_0p5()
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_medium()
                                                                .text_color(fg)
                                                                .truncate()
                                                                .child(SharedString::from(
                                                                    entry.name.as_ref().to_string(),
                                                                )),
                                                        )
                                                        .when(is_self, |this| {
                                                            this.child(
                                                                Tag::primary()
                                                                    .small()
                                                                    .child("Self-update"),
                                                            )
                                                        })
                                                        .when(is_manual_only, |this| {
                                                            this.child(
                                                                Tag::secondary()
                                                                    .outline()
                                                                    .small()
                                                                    .child("No auto-update"),
                                                            )
                                                        })
                                                        .when(is_game, |this| {
                                                            this.child(
                                                                Tag::primary()
                                                                    .small()
                                                                    .child("Game"),
                                                            )
                                                        })
                                                        .when(is_unmanaged, |this| {
                                                            this.child(
                                                                Tag::secondary()
                                                                    .small()
                                                                    .child("Unmanaged"),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .truncate()
                                                        .child(SharedString::from(
                                                            entry.id.as_ref().to_string(),
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(rems(7.0))
                                                .flex_shrink_0()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .text_right()
                                                .truncate()
                                                .child(SharedString::from(
                                                    entry.version.as_ref().to_string(),
                                                )),
                                        )
                                        .child(
                                            div()
                                                .w(rems(9.0))
                                                .flex_shrink_0()
                                                .child(source_tag(mgr)),
                                        )
                                        .child(
                                            h_flex()
                                                .w(rems(14.5))
                                                .flex_shrink_0()
                                                .gap_1()
                                                .justify_end()
                                                .items_center()
                                                .when(!is_self, |h| {
                                                    let au_id = id.clone();
                                                    let au_ver = entry.version.clone();
                                                    let lnk_name = name.as_ref().to_string();
                                                    let lnk_ver = entry.version.as_ref().to_string();
                                                    let is_gh = mgr == PackageManager::GitHub;
                                                    let old_repo = entry.id.as_ref().to_string();
                                                    h.child(
                                                        Button::new(SharedString::from(format!(
                                                            "auto-upd:{}:{id}",
                                                            mgr.as_str()
                                                        )))
                                                        .ghost()
                                                        .small()
                                                        .label(if is_manual_only { "Auto: Off" } else { "Auto: On" })
                                                        .tooltip(if is_manual_only {
                                                            "Re-enable background auto-updates for this app"
                                                        } else {
                                                            "Stop background auto-updates for this app"
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                let next = if is_manual_only {
                                                                    None
                                                                } else {
                                                                    Some(UpdatePolicy::ManualOnly)
                                                                };
                                                                this.set_package_policy(
                                                                    mgr,
                                                                    &au_id,
                                                                    &au_ver,
                                                                    next,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                    )
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "link-gh:{}:{id}",
                                                            mgr.as_str()
                                                        )))
                                                        .ghost()
                                                        .small()
                                                        .label(if is_gh { "Edit link" } else { "Link" })
                                                        .tooltip(if is_gh {
                                                            "Edit the GitHub repo URL for this app"
                                                        } else {
                                                            "Link this app to a GitHub repo for updates"
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if is_gh {
                                                                    this.begin_edit_github_link(
                                                                        lnk_name.clone(),
                                                                        lnk_ver.clone(),
                                                                        old_repo.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                } else {
                                                                    this.begin_link_github(
                                                                        lnk_name.clone(),
                                                                        lnk_ver.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
                                                            },
                                                        )),
                                                    )
                                                })
                                                .child({
                                                    let open_name = name.clone();
                                                    let open_id = id.clone();
                                                    Button::new(SharedString::from(format!(
                                                        "open-inst:{}:{id}",
                                                        mgr.as_str()
                                                    )))
                                                    .outline()
                                                    .small()
                                                    .label("Open")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_installed_app(
                                                                open_name.clone(),
                                                                open_id.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                })
                                                .child(if is_self {
                                                    Button::new(SharedString::from(format!(
                                                        "self-uninst:{}:{id}",
                                                        mgr.as_str()
                                                    )))
                                                    .ghost()
                                                    .small()
                                                    .disabled(true)
                                                    .label("Use system uninstaller")
                                                    .into_any_element()
                                                } else {
                                                    Button::new(SharedString::from(format!(
                                                        "uninst:{}:{id}",
                                                        mgr.as_str()
                                                    )))
                                                    .ghost()
                                                    .small()
                                                    .icon(Icon::new(LucideIcon::Trash).xsmall())
                                                    .label("Uninstall")
                                                    .on_click(move |_, window, cx| {
                                                        let title =
                                                            format!("Uninstall “{name}”?");
                                                        let desc = if is_unmanaged {
                                                            format!(
                                                                "Removes {id} via {} and automatically falls back to MSIX/AppX, MSI, or registry uninstallers if needed.",
                                                                mgr.display_label()
                                                            )
                                                        } else {
                                                            format!(
                                                                "This will remove {id} using {}.",
                                                                mgr.display_label()
                                                            )
                                                        };
                                                        let weak_ok = weak.clone();
                                                        let id_ok = id.clone();
                                                        let name_ok = name.clone();
                                                        window.open_alert_dialog(
                                                            cx,
                                                            move |alert, _, _| {
                                                                let weak_inner = weak_ok.clone();
                                                                let id_inner = id_ok.clone();
                                                                let name_inner = name_ok.clone();
                                                                alert
                                                                    .title(title.clone())
                                                                    .description(desc.clone())
                                                                    .confirm()
                                                                    .ok_text("Uninstall")
                                                                    .ok_variant(
                                                                        ButtonVariant::Danger,
                                                                    )
                                                                    .on_ok(move |_, window, cx| {
                                                                        let _ = weak_inner.update(
                                                                            cx,
                                                                            |this, cx| {
                                                                                if this.deep_clean_after_uninstall {
                                                                                    this.deep_clean_pending.push((
                                                                                        name_inner.as_ref().to_string(),
                                                                                        id_inner.as_ref().to_string(),
                                                                                    ));
                                                                                }
                                                                                this.enqueue_task(
                                                                                    TaskKind::Uninstall,
                                                                                    mgr,
                                                                                    id_inner.clone(),
                                                                                    name_inner.clone(),
                                                                                    None,
                                                                                    false,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        );
                                                                        true
                                                                    })
                                                            },
                                                        );
                                                    })
                                                    .into_any_element()
                                                })
                                                .when(is_unmanaged, |h| {
                                                    let weak_force = cx.entity().downgrade();
                                                    let id_f = entry.id.clone();
                                                    let name_f = entry.name.clone();
                                                    h.child(
                                                        Button::new(SharedString::from(format!(
                                                            "force-uninst:{}:{id_f}",
                                                            mgr.as_str()
                                                        )))
                                                        .ghost()
                                                        .xsmall()
                                                        .tooltip("Force uninstall (removes folder, registry entry & leftovers even without an installer)")
                                                        .icon(
                                                            Icon::new(LucideIcon::Zap)
                                                                .xsmall(),
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            let title = format!(
                                                                "Force uninstall “{name_f}”?"
                                                            );
                                                            let desc = format!(
                                                                "Use this if “{name_f}” has no installer or its uninstaller is broken.\n\nThis will stop matching processes, safely delete its install folder (if verified), remove its Uninstall registry entry, and scan for leftovers."
                                                            );
                                                            let weak_ok = weak_force.clone();
                                                            let id_ok = id_f.clone();
                                                            let name_ok = name_f.clone();
                                                            window.open_alert_dialog(
                                                                cx,
                                                                move |alert, _, _| {
                                                                    let weak_inner = weak_ok.clone();
                                                                    let id_inner = id_ok.clone();
                                                                    let name_inner = name_ok.clone();
                                                                    alert
                                                                        .title(title.clone())
                                                                        .description(desc.clone())
                                                                        .confirm()
                                                                        .ok_text("Force remove")
                                                                        .ok_variant(
                                                                            ButtonVariant::Danger,
                                                                        )
                                                                        .on_ok(
                                                                            move |_, window, cx| {
                                                                                let _ = weak_inner.update(
                                                                                    cx,
                                                                                    |this, cx| {
                                                                                        this.deep_clean_pending.push((
                                                                                            name_inner.as_ref().to_string(),
                                                                                            id_inner.as_ref().to_string(),
                                                                                        ));
                                                                                        this.enqueue_task(
                                                                                            TaskKind::ForceUninstall,
                                                                                            mgr,
                                                                                            id_inner.clone(),
                                                                                            name_inner.clone(),
                                                                                            None,
                                                                                            false,
                                                                                            window,
                                                                                            cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                                true
                                                                            },
                                                                        )
                                                                },
                                                            );
                                                        }),
                                                    )
                                                }),
                                        )
                                })),
                        )
                    }
                }),
        )
}
