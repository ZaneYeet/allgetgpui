use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, rems,
};

use crate::model::{TaskKind, TaskStatus, UpdateItem, UpdatePolicy};
use crate::ui::icons::{format_size, render_app_icon};
use crate::ui::search_view::source_tag;
use crate::ui::skeletons::render_package_skeleton_rows;
use crate::ui::ParcelApp;

/// Microsoft Store-style updates screen: update 1 app, selected subset, or all at once.
///
/// Always prefers each app's original package manager before falling back to
/// `Winget > Scoop (portable) > Chocolatey`.
pub fn render_updates_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;

    let is_scanning = app.is_scanning_updates;
    let total = app.updates.len();
    let selected_count = app.updates.iter().filter(|u| u.selected).count();
    let all_selected = total > 0 && selected_count == total;
    let some_selected = selected_count > 0 && selected_count < total;

    v_flex()
        .size_full()
        .min_w_0()
        .min_h_0()
        // Header band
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
                        .gap_4()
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
                                                .child("Updates"),
                                        )
                                        .when(total > 0 && !is_scanning, |this| {
                                            this.child(
                                                Tag::primary()
                                                    .small()
                                                    .child(format!("{total}")),
                                            )
                                        })
                                        .when(app.meta_inflight > 0, |this| {
                                            this.child(
                                                h_flex()
                                                    .gap_1()
                                                    .items_center()
                                                    .text_xs()
                                                    .text_color(muted_fg)
                                                    .child(Spinner::new().xsmall())
                                                    .child("Loading details…"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child(format!(
                                            "Uses original manager first, then Winget, Scoop (portable), Chocolatey · {}",
                                            app.last_scan_label()
                                        )),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("check-updates")
                                        .outline()
                                        .label(if is_scanning { "Checking…" } else { "Check again" })
                                        .icon(if is_scanning {
                                            Icon::new(LucideIcon::LoaderCircle)
                                        } else {
                                            Icon::new(LucideIcon::RefreshCw)
                                        })
                                        .loading(is_scanning)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_scan(cx);
                                        })),
                                )
                                .when(selected_count > 0, |this| {
                                    this.child(
                                        Button::new("update-selected")
                                            .outline()
                                            .label(format!("Update selected ({selected_count})"))
                                            .icon(Icon::new(LucideIcon::Download))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.update_selected(window, cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("update-all")
                                        .primary()
                                        .label("Update all")
                                        .icon(Icon::new(LucideIcon::Zap))
                                        .disabled(total == 0 || is_scanning)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.update_all(window, cx);
                                        })),
                                ),
                        ),
                )
                // Optional metered-network confirmation banner (never auto-updates on metered Wi-Fi/data)
                .when(app.metered_updates_pending && total > 0, |this| {
                    this.child(
                        h_flex()
                            .w_full()
                            .gap_3()
                            .items_center()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Alert::warning(
                                        "metered-net-alert",
                                        "Metered connection detected. Auto-update paused to save data — install updates now?",
                                    )
                                    .small(),
                                ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("metered-update-now")
                                            .primary()
                                            .small()
                                            .label("Update now")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.approve_metered_updates(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("metered-dismiss")
                                            .ghost()
                                            .small()
                                            .label("Later")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.dismiss_metered_prompt(cx);
                                            })),
                                    ),
                            ),
                    )
                }),
        )
        // Body: ghost skeleton, empty state, or selectable update table
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .map(|this| {
                    if is_scanning && app.updates.is_empty() && app.last_scan_label() == "scanning now" {
                        this.child(render_package_skeleton_rows(
                            7,
                            "Checking Winget, Scoop (portable), and Chocolatey for updates…",
                            true,
                            cx,
                        ))
                    } else if total == 0 {
                        this.child(
                            div()
                                .size_full()
                                .p_6()
                                .child(
                                    Empty::new()
                                        .header(
                                            EmptyHeader::new()
                                                .media(
                                                    EmptyMedia::new()
                                                        .with_variant(EmptyMediaVariant::Icon)
                                                        .child(Icon::new(LucideIcon::CircleCheck)),
                                                )
                                                .title(EmptyTitle::new().child("No updates available"))
                                                .description(EmptyDescription::new().child(format!(
                                                    "Everything is up to date across Winget, Scoop (portable), and Chocolatey ({}).",
                                                    app.last_scan_label()
                                                ))),
                                        )
                                        .child(
                                            Button::new("empty-check-updates")
                                                .outline()
                                                .icon(Icon::new(LucideIcon::RefreshCw))
                                                .label("Check for updates")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.trigger_scan(cx);
                                                })),
                                        ),
                                ),
                        )
                    } else {
                        let mut rows = Vec::with_capacity(app.updates.len());
                        for item in &app.updates {
                            rows.push(render_update_row(app, item, cx));
                        }
                        this.child(
                            v_flex()
                                .w_full()
                                // Toolbar / column header with Select All checkbox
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
                                            Checkbox::new("select-all-updates")
                                                .checked(all_selected)
                                                .indeterminate(some_selected)
                                                .accessibility_label("Select all updates")
                                                .on_change(cx.listener(|this, checked, _, cx| {
                                                    this.set_all_updates_selected(*checked, cx);
                                                })),
                                        )
                                        .child(div().w_8().flex_shrink_0())
                                        .child(div().flex_1().min_w_0().child("Application"))
                                        .child(div().w(rems(9.0)).flex_shrink_0().child("Version"))
                                        .child(div().w_40().flex_shrink_0().child("Manager"))
                                        .child(div().w_32().flex_shrink_0().text_right().child("Action")),
                                )
                                .children(rows),
                        )
                    }
                }),
        )
}

fn render_update_row(
    app: &ParcelApp,
    item: &UpdateItem,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement + use<> {
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted_fg = cx.theme().muted_foreground;
    let list_hover = cx.theme().list_hover;
    let success = cx.theme().success;

    let key = item.canonical_key.clone();
    let key_for_dd = item.canonical_key.clone();
    let id = item.id.clone();
    let name = item.name.clone();
    let available = item.available_version.clone();
    let manager = item.manager;
    let has_alternates = !item.alternates.is_empty();
    let alternates = item.alternates.clone();
    let weak_app = cx.entity().downgrade();

    let matching_task = app.active_task_for(manager, &id);
    let policy = app.package_policy_for(manager, &id);
    let semver_badge = semver_risk_tag(&item.installed_version, &item.available_version);
    let special_guide = crate::error::special_update_guide(&item.name, &item.id);
    let notes_url = match manager {
        crate::model::PackageManager::Chocolatey => {
            format!("https://community.chocolatey.org/packages/{}", item.id)
        }
        crate::model::PackageManager::Scoop => {
            format!("https://scoop.sh/#/apps?q={}", item.id)
        }
        crate::model::PackageManager::Winget => {
            format!("https://winget.run/pkg/{}", item.id.replace('.', "/"))
        }
        crate::model::PackageManager::GitHub => {
            format!("https://github.com/{}/releases", item.id)
        }
    };
    let id_for_pol = id.clone();
    let ver_for_pol = available.clone();
    let weak_pol = cx.entity().downgrade();
    let row_id = ElementId::from(SharedString::from(format!("upd-row:{}", item.canonical_key)));

    h_flex()
        .id(row_id)
        .w_full()
        .px_6()
        .py_3()
        .gap_4()
        .items_center()
        .border_b_1()
        .border_color(border)
        .hover(|el| el.bg(list_hover))
        .child(
            Checkbox::new(SharedString::from(format!("upd-cb:{}", item.canonical_key)))
                .checked(item.selected)
                .accessibility_label(format!("Select {}", item.name))
                .on_change(cx.listener(move |this, checked, _, cx| {
                    this.toggle_update_selected(&key, *checked, cx);
                })),
        )
        .child(render_app_icon(
            &item.name,
            &item.canonical_key,
            app.icon_for(&item.canonical_key),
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
                                .child(SharedString::from(item.name.as_ref().to_string())),
                        )
                        .when_some(semver_badge, |h, tag| h.child(tag))
                        .when(policy == UpdatePolicy::ManualOnly, |h| {
                            h.child(Tag::secondary().outline().small().child("Manual"))
                        })
                        .when(policy == UpdatePolicy::PinVersion, |h| {
                            h.child(Tag::warning().outline().small().child("Pinned"))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_fg)
                        .truncate()
                        .child(SharedString::from(match (app.size_for(&item.canonical_key), special_guide) {
                            (Some(bytes), Some(guide)) => format!("{}  ·  {}  ·  {guide}", item.id, format_size(bytes)),
                            (Some(bytes), None) => format!("{}  ·  {}", item.id, format_size(bytes)),
                            (None, Some(guide)) => format!("{}  ·  {guide}", item.id),
                            (None, None) => item.id.as_ref().to_string(),
                        })),
                ),
        )
        // Version transition column
        .child(
            h_flex()
                .w(rems(9.0))
                .flex_shrink_0()
                .gap_1()
                .items_center()
                .text_xs()
                .child(
                    div()
                        .text_color(muted_fg)
                        .truncate()
                        .child(SharedString::from(item.installed_version.as_ref().to_string())),
                )
                .child(Icon::new(LucideIcon::ArrowRight).xsmall().text_color(muted_fg))
                .child(
                    div()
                        .font_medium()
                        .text_color(fg)
                        .truncate()
                        .child(SharedString::from(item.available_version.as_ref().to_string())),
                ),
        )
        // Manager column (original manager preferred; dropdown when alternates exist)
        .child(div().w_40().flex_shrink_0().map(|this| {
            if has_alternates {
                let current_label = SharedString::from(manager.short_label());
                let current_id = item.id.clone();
                let current_ver = item.available_version.clone();
                let original = item.original_manager;
                this.child(
                    Button::new(SharedString::from(format!("upd-src:{}", item.canonical_key)))
                        .outline()
                        .small()
                        .w_full()
                        .label(current_label)
                        .icon(Icon::new(LucideIcon::ChevronDown).xsmall())
                        .dropdown_menu(move |mut menu, _, _| {
                            let orig_tag = if original == Some(manager) { " (original)" } else { "" };
                            menu = menu.item(
                                PopupMenuItem::new(SharedString::from(format!(
                                    "{}{orig_tag}  ·  {current_ver}",
                                    manager.display_label()
                                )))
                                .checked(true),
                            );
                            for alt in &alternates {
                                let alt_mgr = alt.manager;
                                let alt_id = alt.id.clone();
                                let alt_ver = alt.version.clone();
                                let row_key = key_for_dd.clone();
                                let cur_mgr = manager;
                                let cur_id_copy = current_id.clone();
                                let cur_ver_copy = current_ver.clone();
                                let weak = weak_app.clone();
                                let alt_tag = if original == Some(alt_mgr) { " (original)" } else { "" };
                                menu = menu.item(
                                    PopupMenuItem::new(SharedString::from(format!(
                                        "{}{alt_tag}  ·  {alt_ver}",
                                        alt_mgr.display_label()
                                    )))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.switch_update_source(
                                                &row_key,
                                                alt_mgr,
                                                alt_id.clone(),
                                                alt_ver.clone(),
                                                cur_mgr,
                                                cur_id_copy.clone(),
                                                cur_ver_copy.clone(),
                                                cx,
                                            );
                                        });
                                    }),
                                );
                            }
                            menu
                        }),
                )
            } else {
                this.child(source_tag(manager))
            }
        }))
        // Action / live progress column
        .child(div().w_32().flex_shrink_0().flex().justify_end().map(|this| {
            if let Some(task) = matching_task {
                match &task.status {
                    TaskStatus::Queued => this.child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(muted_fg)
                            .child(Spinner::new().xsmall())
                            .child("Queued"),
                    ),
                    TaskStatus::Running {
                        progress,
                        speed_bps,
                        eta_secs,
                        elapsed_secs,
                        stage,
                    } => {
                        let snap = crate::progress::ProgressSnapshot {
                            percent: *progress,
                            speed_bps: *speed_bps,
                            eta_secs: *eta_secs,
                            elapsed_secs: *elapsed_secs,
                            stage: stage.as_ref().to_string(),
                        };
                        this.child(
                            v_flex()
                                .w_full()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted_fg)
                                        .truncate()
                                        .child(SharedString::from(snap.compact_label())),
                                )
                                .child(
                                    Progress::new(SharedString::from(format!(
                                        "upd-prog:{}",
                                        task.task_id
                                    )))
                                    .xsmall()
                                    .loading(false)
                                    .value(progress.unwrap_or(3.0)),
                                ),
                        )
                    }
                    TaskStatus::Completed => this.child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .text_xs()
                            .text_color(success)
                            .child(Icon::new(LucideIcon::Check).xsmall())
                            .child("Updated"),
                    ),
                    TaskStatus::Skipped(_) => this.child(
                        div()
                            .text_xs()
                            .text_color(muted_fg)
                            .child("Not applicable"),
                    ),
                    TaskStatus::Failed(msg) => {
                        let copy_text = msg.as_ref().to_string();
                        this.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new(SharedString::from(format!("copy-upd-err:{}:{id}", manager.as_str())))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(LucideIcon::Copy).xsmall())
                                        .tooltip("Copy error message")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(
                                                gpui_kit::ClipboardItem::new_string(copy_text.clone()),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("retry-upd:{}:{id}", manager.as_str())))
                                        .outline()
                                        .small()
                                        .label("Retry")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.enqueue_task(
                                                TaskKind::Update,
                                                manager,
                                                id.clone(),
                                                name.clone(),
                                                Some(available.clone()),
                                                false,
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                    }
                    TaskStatus::Cancelled => this.child(
                        Button::new(SharedString::from(format!("retry-upd:{}:{id}", manager.as_str())))
                            .outline()
                            .small()
                            .label("Retry")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.enqueue_task(
                                    TaskKind::Update,
                                    manager,
                                    id.clone(),
                                    name.clone(),
                                    Some(available.clone()),
                                    false,
                                    window,
                                    cx,
                                );
                            })),
                    ),
                }
            } else {
                this.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new(SharedString::from(format!("upd-menu:{}:{id}", manager.as_str())))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(LucideIcon::ChevronDown).xsmall())
                                .tooltip("Release notes & update policy")
                                .dropdown_menu(move |menu, _, _| {
                                    let notes_url = notes_url.clone();
                                    let id_man = id_for_pol.clone();
                                    let ver_man = ver_for_pol.clone();
                                    let id_pin = id_for_pol.clone();
                                    let ver_pin = ver_for_pol.clone();
                                    let id_ign = id_for_pol.clone();
                                    let ver_ign = ver_for_pol.clone();
                                    let id_clr = id_for_pol.clone();
                                    let ver_clr = ver_for_pol.clone();
                                    let w_man = weak_pol.clone();
                                    let w1 = weak_pol.clone();
                                    let w2 = weak_pol.clone();
                                    let w3 = weak_pol.clone();
                                    menu.item(
                                        PopupMenuItem::new("Open release notes / page")
                                            .icon(Icon::new(LucideIcon::FileText).xsmall())
                                            .on_click(move |_, _, _| {
                                                if notes_url.starts_with("https://") {
                                                    let _ = std::process::Command::new("explorer.exe")
                                                        .arg(&notes_url)
                                                        .spawn();
                                                }
                                            }),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new("Stop auto-update (manual only)")
                                            .checked(policy == UpdatePolicy::ManualOnly)
                                            .on_click(move |_, _, cx| {
                                                let _ = w_man.update(cx, |this, cx| {
                                                    this.set_package_policy(
                                                        manager,
                                                        &id_man,
                                                        &ver_man,
                                                        Some(UpdatePolicy::ManualOnly),
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Pin current version")
                                            .checked(policy == UpdatePolicy::PinVersion)
                                            .on_click(move |_, _, cx| {
                                                let _ = w1.update(cx, |this, cx| {
                                                    this.set_package_policy(
                                                        manager,
                                                        &id_pin,
                                                        &ver_pin,
                                                        Some(UpdatePolicy::PinVersion),
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Ignore this update")
                                            .on_click(move |_, _, cx| {
                                                let _ = w2.update(cx, |this, cx| {
                                                    this.set_package_policy(
                                                        manager,
                                                        &id_ign,
                                                        &ver_ign,
                                                        Some(UpdatePolicy::IgnoreThisUpdate),
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Auto-update (default)")
                                            .checked(policy == UpdatePolicy::AutoUpdate)
                                            .on_click(move |_, _, cx| {
                                                let _ = w3.update(cx, |this, cx| {
                                                    this.set_package_policy(
                                                        manager,
                                                        &id_clr,
                                                        &ver_clr,
                                                        None,
                                                        cx,
                                                    );
                                                });
                                            }),
                                    )
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("upd-btn:{}:{id}", manager.as_str())))
                                .outline()
                                .small()
                                .label("Update")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.request_update_with_prompt(
                                        manager,
                                        id.clone(),
                                        name.clone(),
                                        available.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
            }
        }))
}

/// Classify a version transition as `Major`, `Minor`, or `Patch` risk badge.
fn semver_risk_tag(installed: &str, available: &str) -> Option<Tag> {
    let parse_parts = |v: &str| -> Vec<u64> {
        v.trim_start_matches(['v', 'V'])
            .split(['.', '-', '+'])
            .take(3)
            .filter_map(|p| p.parse::<u64>().ok())
            .collect()
    };
    let a = parse_parts(installed);
    let b = parse_parts(available);
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if b[0] > a[0] {
        Some(Tag::danger().outline().small().child("Major"))
    } else if a.len() >= 2 && b.len() >= 2 && b[1] > a[1] {
        Some(Tag::warning().outline().small().child("Minor"))
    } else if a.len() >= 3 && b.len() >= 3 && b[2] > a[2] {
        Some(Tag::success().outline().small().child("Patch"))
    } else {
        None
    }
}
