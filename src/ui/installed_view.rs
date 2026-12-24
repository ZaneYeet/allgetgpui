use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, rems,
};

use crate::model::{InstalledApp, PackageManager, TaskKind};
use crate::ui::icons::render_app_icon;
use crate::ui::search_view::source_tag;
use crate::ui::skeletons::render_package_skeleton_rows;
use crate::ui::ParcelApp;

/// Installed apps inventory with instant local filtering, source pills, and safe uninstall.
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
    let filtered: Vec<&InstalledApp> = app
        .installed
        .iter()
        .filter(|entry| {
            let mgr_ok = filter_mgr.is_none_or(|m| entry.manager == m);
            let txt_ok = filter_text.is_empty()
                || entry.name.to_ascii_lowercase().contains(&filter_text)
                || entry.id.to_ascii_lowercase().contains(&filter_text);
            mgr_ok && txt_ok
        })
        .collect();

    let tab_index = match filter_mgr {
        None => 0,
        Some(PackageManager::Winget) => 1,
        Some(PackageManager::Scoop) => 2,
        Some(PackageManager::Chocolatey) => 3,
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
                .gap_3()
                .border_b_1()
                .border_color(border)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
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
                                        .child(Tag::secondary().small().child(format!("{}", filtered.len()))),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child("Applications tracked across Winget, Scoop (portable), and Chocolatey."),
                                ),
                        )
                        .child(
                            Button::new("refresh-installed")
                                .outline()
                                .label(if app.is_scanning_updates { "Refreshing…" } else { "Refresh" })
                                .icon(Icon::new(LucideIcon::RefreshCw))
                                .loading(app.is_scanning_updates)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.trigger_scan(cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&app.installed_filter_input)
                                    .cleanable(true)
                                    .prefix(Icon::new(LucideIcon::Search).small().text_color(muted_fg)),
                            ),
                        )
                        .child(
                            TabBar::new("installed-source-tabs")
                                .segmented()
                                .small()
                                .selected_index(tab_index)
                                .child(Tab::new().label("All"))
                                .child(Tab::new().label("Winget"))
                                .child(Tab::new().label("Scoop (portable)"))
                                .child(Tab::new().label("Choco"))
                                .on_click(cx.listener(|this, ix, _, cx| {
                                    this.installed_source_filter = match ix {
                                        1 => Some(PackageManager::Winget),
                                        2 => Some(PackageManager::Scoop),
                                        3 => Some(PackageManager::Chocolatey),
                                        _ => None,
                                    };
                                    cx.notify();
                                })),
                        ),
                ),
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
                                            "Try clearing your filter or press Refresh to scan your system.",
                                        )),
                                ),
                            ),
                        )
                    } else {
                        this.child(
                            v_flex()
                                .w_full()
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
                                        .child(div().w(rems(7.0)).flex_shrink_0().text_right().child("Version"))
                                        .child(div().w(rems(9.0)).flex_shrink_0().child("Manager"))
                                        .child(div().w(rems(7.0)).flex_shrink_0().text_right().child("Action")),
                                )
                                .children(filtered.into_iter().map(|entry| {
                                    let border = cx.theme().border;
                                    let fg = cx.theme().foreground;
                                    let muted_fg = cx.theme().muted_foreground;
                                    let list_hover = cx.theme().list_hover;
                                    let id = entry.id.clone();
                                    let name = entry.name.clone();
                                    let mgr = entry.manager;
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
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(fg)
                                                        .truncate()
                                                        .child(SharedString::from(entry.name.as_ref().to_string())),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .truncate()
                                                        .child(SharedString::from(entry.id.as_ref().to_string())),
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
                                                .child(SharedString::from(entry.version.as_ref().to_string())),
                                        )
                                        .child(div().w(rems(9.0)).flex_shrink_0().child(source_tag(mgr)))
                                        .child(
                                            div().w(rems(7.0)).flex_shrink_0().flex().justify_end().child(
                                                Button::new(SharedString::from(format!(
                                                    "uninst:{}:{id}",
                                                    mgr.as_str()
                                                )))
                                                .ghost()
                                                .small()
                                                .icon(Icon::new(LucideIcon::Trash).xsmall())
                                                .label("Remove")
                                                .on_click(move |_, window, cx| {
                                                    let title = format!("Uninstall “{name}”?");
                                                    let desc = format!(
                                                        "This will remove {id} using {}.",
                                                        mgr.display_label()
                                                    );
                                                    let weak_ok = weak.clone();
                                                    let id_ok = id.clone();
                                                    let name_ok = name.clone();
                                                    window.open_alert_dialog(cx, move |alert, _, _| {
                                                        let weak_inner = weak_ok.clone();
                                                        let id_inner = id_ok.clone();
                                                        let name_inner = name_ok.clone();
                                                        alert
                                                            .title(title.clone())
                                                            .description(desc.clone())
                                                            .confirm()
                                                            .ok_text("Uninstall")
                                                            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                                                            .on_ok(move |_, window, cx| {
                                                                let _ = weak_inner.update(cx, |this, cx| {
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
                                                                });
                                                                true
                                                            })
                                                    });
                                                }),
                                            ),
                                        )
                                })),
                        )
                    }
                }),
        )
}

use gpui_kit::prelude::FluentBuilder as _;
