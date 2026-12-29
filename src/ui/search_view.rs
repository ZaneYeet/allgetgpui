use std::sync::Arc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div,
};

use crate::model::{GroupedPackage, PackageManager, TaskKind, TaskStatus};
use crate::ui::icons::{
    AppTrustStatus, assess_app_trust, format_downloads, format_size, render_app_icon,
    render_trust_badges,
};
use crate::ui::skeletons::render_package_skeleton_rows;
use crate::ui::ParcelApp;

/// Render the Discover view: parallel search across WinGet, Scoop, and Chocolatey,
/// collapsed to one row per app with an inline source dropdown.
pub fn render_search_view(app: &ParcelApp, _window: &mut Window, cx: &mut Context<ParcelApp>) -> impl IntoElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;

    let query_empty = app.last_search_query.is_empty();
    let is_searching = app.is_searching;
    let results_count = app.search_results.len();

    v_flex()
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(
            // Header & search bar band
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
                                    div()
                                        .text_xl()
                                        .font_semibold()
                                        .text_color(fg)
                                        .child("Discover"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child("Searches Winget, Scoop (portable), Chocolatey, and GitHub Releases (paste owner/repo or URL)."),
                                ),
                        )
                        .when(!query_empty && !is_searching, |this| {
                            this.child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .when(app.meta_inflight > 0, |this| {
                                        this.child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .child(Spinner::new().xsmall())
                                                .child("Loading icons & downloads…"),
                                        )
                                    })
                                    .child(
                                        Tag::secondary().small().child(format!(
                                            "{results_count} {}",
                                            if results_count == 1 { "app" } else { "apps" }
                                        )),
                                    ),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    Input::new(&app.search_input)
                                        .cleanable(true)
                                        .prefix(
                                            Icon::new(LucideIcon::Search)
                                                .small()
                                                .text_color(muted_fg),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("run-search")
                                .primary()
                                .label(if is_searching { "Searching…" } else { "Search" })
                                .icon(if is_searching {
                                    Icon::new(LucideIcon::LoaderCircle)
                                } else {
                                    Icon::new(LucideIcon::Search)
                                })
                                .loading(is_searching)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.trigger_search(window, cx);
                                })),
                        ),
                )
                // Quick-pick chips for instant one-click discovery when idle
                .when(query_empty && !is_searching, |this| {
                    this.child(
                        h_flex()
                            .gap_1p5()
                            .flex_wrap()
                            .items_center()
                            .child(div().text_xs().text_color(muted_fg).mr_1().child("Quick search"))
                            .children(["7zip", "git", "vscode", "firefox", "vlc", "ripgrep", "nodejs"].into_iter().map(|term| {
                                Button::new(SharedString::from(format!("quick-search:{term}")))
                                    .ghost()
                                    .xsmall()
                                    .label(term)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.quick_search(term, window, cx);
                                    }))
                            })),
                    )
                }),
        )
        // Main scrollable results region
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar()
                .map(|this| {
                    if is_searching {
                        this.child(render_package_skeleton_rows(
                            8,
                            "Searching Winget, Scoop (portable), and Chocolatey…",
                            false,
                            cx,
                        ))
                    } else if query_empty {
                        this.child(
                            div()
                                .size_full()
                                .p_6()
                                .child(
                                    Empty::new().header(
                                        EmptyHeader::new()
                                            .media(
                                                EmptyMedia::new()
                                                    .with_variant(EmptyMediaVariant::Icon)
                                                    .child(Icon::new(LucideIcon::PackageSearch)),
                                            )
                                            .title(EmptyTitle::new().child("Search once across three stores"))
                                            .description(EmptyDescription::new().child(
                                                "Results are grouped into one row per app with Winget selected by default. Use the source dropdown to pick Scoop (portable) or Chocolatey.",
                                            )),
                                    ),
                                ),
                        )
                    } else if app.search_results.is_empty() {
                        this.child(
                            div()
                                .size_full()
                                .p_6()
                                .child(
                                    Empty::new().header(
                                        EmptyHeader::new()
                                            .media(
                                                EmptyMedia::new()
                                                    .with_variant(EmptyMediaVariant::Icon)
                                                    .child(Icon::new(LucideIcon::SearchX)),
                                            )
                                            .title(EmptyTitle::new().child(format!("No apps matched “{}”", app.last_search_query)))
                                            .description(EmptyDescription::new().child(
                                                "Check the spelling or verify that at least one package manager is available in Settings.",
                                            )),
                                    ),
                                ),
                        )
                    } else {
                        let mut rows = Vec::with_capacity(app.search_results.len());
                        for group in &app.search_results {
                            rows.push(render_search_row(app, group, cx));
                        }
                        this.child(
                            v_flex()
                                .w_full()
                                // Column header matching row spines
                                .child(
                                    h_flex()
                                        .w_full()
                                        .px_6()
                                        .py_2()
                                        .gap_4()
                                        .bg(muted.opacity(0.45))
                                        .border_b_1()
                                        .border_color(border)
                                        .text_xs()
                                        .font_medium()
                                        .text_color(muted_fg)
                                        .child(div().w_8().flex_shrink_0())
                                        .child(div().flex_1().min_w_0().child("Application"))
                                        .child(div().w_24().flex_shrink_0().text_right().child("Version"))
                                        .child(div().w_40().flex_shrink_0().child("Source"))
                                        .child(div().w_32().flex_shrink_0().text_right().child("Action")),
                                )
                                .children(rows),
                        )
                    }
                }),
        )
}

fn render_search_row(
    app: &ParcelApp,
    group: &GroupedPackage,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement + use<> {
    let active = group.active();
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted_fg = cx.theme().muted_foreground;
    let list_hover = cx.theme().list_hover;

    let key = group.canonical_key.clone();
    let active_manager = active.manager;
    let active_id = active.id.clone();
    let active_name = group.display_name.clone();
    let active_version = active.version.clone();
    let variant_count = group.variants.len();
    let variants_for_menu = group.variants.clone();
    let weak_app = cx.entity().downgrade();

    let matching_task = app.active_task_for(active_manager, &active_id);
    let already_installed = app.is_installed(active_manager, &active_id);
    let choco_downloads = app
        .download_counts
        .get(group.canonical_key.as_ref())
        .copied()
        .or_else(|| {
            group
                .variants
                .iter()
                .find(|v| v.manager == PackageManager::Chocolatey)
                .and_then(|v| app.download_counts.get(&v.id.to_ascii_lowercase()).copied())
        });
    let has_meta = app.download_counts.contains_key(group.canonical_key.as_ref())
        || app.app_icons.contains_key(group.canonical_key.as_ref());
    let row_loading_meta = app.meta_inflight > 0 && !has_meta;
    let trust_status = assess_app_trust(active_manager, &active_name, &active_id, choco_downloads);
    let trust_badges = render_trust_badges(
        active_manager,
        &active_name,
        &active_id,
        choco_downloads,
        row_loading_meta,
    );
    let row_id = ElementId::from(SharedString::from(format!("search-row:{}", group.canonical_key)));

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
        // Real cached app icon (monogram fallback while loading)
        .child(render_app_icon(
            &group.display_name,
            &group.canonical_key,
            app.icon_for(&group.canonical_key),
            cx,
        ))
        // App name + package ID + downloads / verified badge
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .text_color(fg)
                                .truncate()
                                .child(SharedString::from(group.display_name.as_ref().to_string())),
                        )
                        .when(row_loading_meta, |h| {
                            h.child(Spinner::new().xsmall())
                        })
                        .children(trust_badges),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted_fg)
                                .truncate()
                                .child(SharedString::from(match app.size_for(&group.canonical_key) {
                                    Some(bytes) => {
                                        format!("{}  ·  {}", active.id, format_size(bytes))
                                    }
                                    None => active.id.as_ref().to_string(),
                                })),
                        ),
                ),
        )
        // Version column (right-aligned for easy scanning)
        .child(
            div()
                .w_24()
                .flex_shrink_0()
                .text_xs()
                .text_color(muted_fg)
                .text_right()
                .truncate()
                .child(SharedString::from(active.version.as_ref().to_string())),
        )
        // Source column: dropdown when multiple managers have this app, clean tag when single
        .child(
            div().w_40().flex_shrink_0().map(|this| {
                if variant_count > 1 {
                    let trigger_id =
                        SharedString::from(format!("source-dd:{}", group.canonical_key));
                    let label = SharedString::from(format!(
                        "{} ({variant_count})",
                        active_manager.short_label()
                    ));
                    this.child(
                        Button::new(trigger_id)
                            .outline()
                            .small()
                            .w_full()
                            .label(label)
                            .icon(Icon::new(LucideIcon::ChevronDown).xsmall())
                            .dropdown_menu(move |mut menu, _, _| {
                                for variant in &variants_for_menu {
                                    let is_selected = variant.manager == active_manager;
                                    let row_key = key.clone();
                                    let target_manager = variant.manager;
                                    let weak = weak_app.clone();
                                    let item_label = SharedString::from(format!(
                                        "{}  ·  {}",
                                        target_manager.display_label(),
                                        variant.version
                                    ));
                                    menu = menu.item(
                                        PopupMenuItem::new(item_label)
                                            .checked(is_selected)
                                            .on_click(move |_, _, cx| {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.select_search_source(
                                                        &row_key,
                                                        target_manager,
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
                    this.child(source_tag(active_manager))
                }
            }),
        )
        // Action / live inline progress column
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
                                    h_flex()
                                        .justify_between()
                                        .text_xs()
                                        .text_color(muted_fg)
                                        .child(
                                            div()
                                                .truncate()
                                                .child(SharedString::from(snap.compact_label())),
                                        ),
                                )
                                .child(
                                    Progress::new(SharedString::from(format!(
                                        "search-prog:{}",
                                        task.task_id
                                    )))
                                    .xsmall()
                                    .loading(false)
                                    .value(progress.unwrap_or(3.0)),
                                ),
                        )
                    }
                    TaskStatus::Completed => this.child({
                        let open_name = active_name.clone();
                        let open_id = active_id.clone();
                        Button::new(SharedString::from(format!(
                            "open-done:{}:{active_id}",
                            active_manager.as_str()
                        )))
                        .outline()
                        .small()
                        .label("Open")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_installed_app(open_name.clone(), open_id.clone(), window, cx);
                        }))
                    }),
                    TaskStatus::Skipped(_) => this.child(
                        div()
                            .text_xs()
                            .text_color(muted_fg)
                            .child("Skipped"),
                    ),
                    TaskStatus::Failed(msg) => {
                        let copy_text = msg.as_ref().to_string();
                        this.child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new(SharedString::from(format!("copy-search-err:{}:{active_id}", active_manager.as_str())))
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
                                .child(render_install_btn(active_manager, active_id, active_name, active_version, trust_status, choco_downloads, "Retry", cx)),
                        )
                    }
                    TaskStatus::Cancelled => this.child(
                        render_install_btn(active_manager, active_id, active_name, active_version, trust_status, choco_downloads, "Retry", cx),
                    ),
                }
            } else if already_installed {
                this.child({
                    let open_name = active_name.clone();
                    let open_id = active_id.clone();
                    Button::new(SharedString::from(format!(
                        "open-search:{}:{}",
                        active_manager.as_str(),
                        active_id
                    )))
                    .outline()
                    .small()
                    .label("Open")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_installed_app(open_name.clone(), open_id.clone(), window, cx);
                    }))
                })
            } else {
                this.child(render_install_btn(active_manager, active_id, active_name, active_version, trust_status, choco_downloads, "Install", cx))
            }
        }))
}

#[allow(clippy::too_many_arguments)]
fn render_install_btn(
    manager: PackageManager,
    id: Arc<str>,
    name: Arc<str>,
    version: Arc<str>,
    trust_status: AppTrustStatus,
    downloads: Option<u64>,
    label: &'static str,
    cx: &mut Context<ParcelApp>,
) -> Button {
    let btn_id = SharedString::from(format!("install:{}:{id}", manager.as_str()));
    let weak = cx.entity().downgrade();
    Button::new(btn_id)
        .primary()
        .small()
        .label(label)
        .icon(Icon::new(LucideIcon::Download).xsmall())
        .on_click(move |_, window, cx| {
            if trust_status == AppTrustStatus::Verified {
                let _ = weak.update(cx, |this, cx| {
                    this.enqueue_task(
                        TaskKind::Install,
                        manager,
                        id.clone(),
                        name.clone(),
                        Some(version.clone()),
                        false,
                        window,
                        cx,
                    );
                });
                return;
            }

            let title = if trust_status == AppTrustStatus::Suspicious {
                format!("Warning: suspicious package “{name}”")
            } else {
                format!("Verify “{name}” before installing?")
            };
            let dl_note = match downloads {
                Some(count) => format!("It only has {}.", format_downloads(count)),
                None => "It has no verified download count yet.".to_string(),
            };
            let desc = if trust_status == AppTrustStatus::Suspicious {
                format!(
                    "“{id}” matched risky keywords and does not have an Official badge. {dl_note} Verify the publisher and make sure Windows Defender or your antivirus scans any downloaded file before installing."
                )
            } else {
                format!(
                    "“{id}” ({}) does not have an Official badge. {dl_note} Check the package ID and consider scanning with Windows Defender or your antivirus if you don't recognize the publisher.",
                    manager.display_label()
                )
            };

            let weak_ok = weak.clone();
            let id_ok = id.clone();
            let name_ok = name.clone();
            let ver_ok = version.clone();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let weak_inner = weak_ok.clone();
                let id_inner = id_ok.clone();
                let name_inner = name_ok.clone();
                let ver_inner = ver_ok.clone();
                alert
                    .title(title.clone())
                    .description(desc.clone())
                    .confirm()
                    .ok_text("Install anyway")
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let _ = weak_inner.update(cx, |this, cx| {
                            this.enqueue_task(
                                TaskKind::Install,
                                manager,
                                id_inner.clone(),
                                name_inner.clone(),
                                Some(ver_inner.clone()),
                                false,
                                window,
                                cx,
                            );
                        });
                        true
                    })
            });
        })
}

pub fn source_tag(manager: PackageManager) -> Tag {
    match manager {
        PackageManager::Winget => Tag::secondary().small().child("Winget"),
        PackageManager::Scoop => Tag::info().outline().small().child("Scoop (portable)"),
        PackageManager::Chocolatey => Tag::secondary().outline().small().child("Chocolatey"),
        PackageManager::GitHub => Tag::secondary().outline().small().child("GitHub"),
    }
}
