use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _,
    Window, div,
};

use crate::ui::ParcelApp;
use crate::uninstaller::{LeftoverConfidence, LeftoverItem, LeftoverKind};

/// Dedicated **Deep Cleaner** tab that automatically scans uninstalled apps and groups
/// discovered leftover folders/registry keys **by uninstalled app** (not as a flat file list).
pub fn render_deep_cleaner_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let list_hover = cx.theme().list_hover;

    let selected_leftovers = app.leftover_items.iter().filter(|i| i.selected).count();

    // Group leftover items by `app_name` while preserving original indices for toggling.
    let mut groups: Vec<(String, Vec<(usize, &LeftoverItem)>)> = Vec::new();
    for (ix, item) in app.leftover_items.iter().enumerate() {
        if let Some((_, items)) = groups.iter_mut().find(|(n, _)| n == &item.app_name) {
            items.push((ix, item));
        } else {
            groups.push((item.app_name.clone(), vec![(ix, item)]));
        }
    }

    let has_unscanned = !app.recently_uninstalled.is_empty() && !app.is_scanning_leftovers;

    v_flex()
        .size_full()
        .min_w_0()
        .min_h_0()
        // Header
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
                                                .child("Deep Cleaner"),
                                        )
                                        .when(!groups.is_empty(), |h| {
                                            h.child(Tag::secondary().small().child(format!(
                                                "{} app{}",
                                                groups.len(),
                                                if groups.len() == 1 { "" } else { "s" }
                                            )))
                                        }),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child("Automatically scans uninstalled apps and groups leftover folders & registry keys by app."),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .when(has_unscanned, |h| {
                                    h.child(
                                        Button::new("dc-rescan-all")
                                            .outline()
                                            .small()
                                            .icon(Icon::new(LucideIcon::RefreshCw).xsmall())
                                            .label("Rescan uninstalled")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let targets = this
                                                    .recently_uninstalled
                                                    .iter()
                                                    .map(|e| (e.name.clone(), e.id.clone()))
                                                    .collect();
                                                this.trigger_leftover_scan(targets, cx);
                                            })),
                                    )
                                })
                                .when(selected_leftovers > 0, |h| {
                                    h.child(
                                        Button::new("dc-delete-selected")
                                            .danger()
                                            .small()
                                            .icon(Icon::new(LucideIcon::Trash).xsmall())
                                            .label(format!(
                                                "Delete selected ({selected_leftovers})"
                                            ))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.delete_selected_leftovers(window, cx);
                                            })),
                                    )
                                }),
                        ),
                )
                // Manual scan input for any previously uninstalled app
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&app.deep_clean_input)
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(LucideIcon::Search)
                                            .small()
                                            .text_color(muted_fg),
                                    ),
                            ),
                        )
                        .child(
                            Button::new("dc-scan-manual")
                                .outline()
                                .label(if app.is_scanning_leftovers {
                                    "Scanning…"
                                } else {
                                    "Scan app"
                                })
                                .disabled(app.is_scanning_leftovers)
                                .loading(app.is_scanning_leftovers)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.scan_manual_deep_clean(cx);
                                })),
                        ),
                ),
        )
        // Body: grouped by uninstalled app name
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
                        .gap_4()
                        .p_6()
                        .map(|v| {
                            if app.is_scanning_leftovers {
                                v.child(
                                    h_flex()
                                        .w_full()
                                        .p_6()
                                        .gap_2()
                                        .items_center()
                                        .justify_center()
                                        .text_sm()
                                        .text_color(muted_fg)
                                        .child(Spinner::new().small())
                                        .child(
                                            "Scanning AppData, ProgramData, Program Files, and Registry…",
                                        ),
                                )
                            } else if !groups.is_empty() {
                                v.child(
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(muted_fg)
                                                .child(format!(
                                                    "LEFTOVERS GROUPED BY UNINSTALLED APP ({} APP{}, {} ITEM{})",
                                                    groups.len(),
                                                    if groups.len() == 1 { "" } else { "S" },
                                                    app.leftover_items.len(),
                                                    if app.leftover_items.len() == 1 { "" } else { "S" }
                                                )),
                                        )
                                        .child(
                                            Button::new("dc-clear-results")
                                                .ghost()
                                                .xsmall()
                                                .label("Clear")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.dismiss_leftovers(cx);
                                                })),
                                        ),
                                )
                                .children(groups.into_iter().enumerate().map(
                                    |(gix, (app_name, items))| {
                                        let total_in_group = items.len();
                                        let selected_in_group =
                                            items.iter().filter(|(_, i)| i.selected).count();
                                        let all_checked =
                                            total_in_group > 0 && selected_in_group == total_in_group;
                                        let some_checked =
                                            selected_in_group > 0 && selected_in_group < total_in_group;
                                        let group_key_cb = app_name.clone();
                                        let display_name = app_name.clone();

                                        v_flex()
                                            .w_full()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(border)
                                            .overflow_hidden()
                                            // Group header: one row per uninstalled app with Select All checkbox
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .px_4()
                                                    .py_2p5()
                                                    .gap_3()
                                                    .items_center()
                                                    .justify_between()
                                                    .bg(muted.opacity(0.55))
                                                    .border_b_1()
                                                    .border_color(border)
                                                    .child(
                                                        h_flex()
                                                            .gap_2p5()
                                                            .items_center()
                                                            .min_w_0()
                                                            .child(
                                                                Checkbox::new(SharedString::from(
                                                                    format!("dc-grp-cb:{gix}"),
                                                                ))
                                                                .checked(all_checked)
                                                                .indeterminate(some_checked)
                                                                .on_change(cx.listener(
                                                                    move |this, checked, _, cx| {
                                                                        this.toggle_leftover_group(
                                                                            &group_key_cb,
                                                                            *checked,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .font_semibold()
                                                                    .text_color(fg)
                                                                    .truncate()
                                                                    .child(SharedString::from(
                                                                        display_name,
                                                                    )),
                                                            ),
                                                    )
                                                    .child(
                                                        Tag::secondary().small().child(format!(
                                                            "{selected_in_group}/{total_in_group} selected"
                                                        )),
                                                    ),
                                            )
                                            // Individual leftover folders/keys under this app
                                            .children(items.into_iter().enumerate().map(
                                                |(row_ix, (item_ix, item))| {
                                                    let conf_tag = match item.confidence {
                                                        LeftoverConfidence::Safe => {
                                                            Tag::success().small().child("Safe")
                                                        }
                                                        LeftoverConfidence::Check => {
                                                            Tag::warning()
                                                                .outline()
                                                                .small()
                                                                .child("Check")
                                                        }
                                                        LeftoverConfidence::Caution => {
                                                            Tag::danger()
                                                                .outline()
                                                                .small()
                                                                .child("Caution")
                                                        }
                                                    };
                                                    let kind_label = match item.kind {
                                                        LeftoverKind::Folder => "Folder",
                                                        LeftoverKind::RegistryKey => "Registry",
                                                    };
                                                    h_flex()
                                                        .w_full()
                                                        .px_4()
                                                        .py_2()
                                                        .gap_2p5()
                                                        .items_center()
                                                        .when(row_ix > 0, |r| {
                                                            r.border_t_1().border_color(border)
                                                        })
                                                        .hover(|r| r.bg(list_hover))
                                                        .child(
                                                            Checkbox::new(SharedString::from(
                                                                format!("dc-lo-cb:{item_ix}"),
                                                            ))
                                                            .checked(item.selected)
                                                            .on_change(cx.listener(
                                                                move |this, checked, _, cx| {
                                                                    this.toggle_leftover_selected(
                                                                        item_ix, *checked, cx,
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                        .child(conf_tag)
                                                        .child(
                                                            Tag::secondary()
                                                                .small()
                                                                .child(kind_label),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .text_xs()
                                                                .text_color(muted_fg)
                                                                .truncate()
                                                                .child(SharedString::from(
                                                                    item.path.clone(),
                                                                )),
                                                        )
                                                },
                                            ))
                                    },
                                ))
                            } else {
                                v.child(
                                    div().w_full().pt_10().child(
                                        Empty::new().header(
                                            EmptyHeader::new()
                                                .media(
                                                    EmptyMedia::new()
                                                        .with_variant(EmptyMediaVariant::Icon)
                                                        .child(Icon::new(LucideIcon::Trash)),
                                                )
                                                .title(
                                                    EmptyTitle::new()
                                                        .child("No leftovers found"),
                                                )
                                                .description(EmptyDescription::new().child(
                                                    "Uninstalled apps are scanned automatically. You can also type any previously uninstalled app name above and click Scan app.",
                                                )),
                                        ),
                                    ),
                                )
                            }
                        }),
                ),
        )
}
