use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::Button;
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled as _,
    Window, div,
};

use crate::model::{PackageManager, UpdatePolicy};
use crate::ui::search_view::source_tag;
use crate::ui::ParcelApp;

/// Dedicated **Ignored** tab so users can inspect and recover manually ignored,
/// pinned, or auto-skipped updates (`-1978335189` / `-1978335145`).
pub fn render_ignored_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let list_hover = cx.theme().list_hover;

    let mut policy_items: Vec<(String, PackageManager, String, UpdatePolicy, Option<String>)> = app
        .settings
        .package_policies
        .iter()
        .filter(|(_, pol)| {
            matches!(
                pol,
                UpdatePolicy::ManualOnly
                    | UpdatePolicy::IgnoreThisUpdate
                    | UpdatePolicy::PinVersion
            )
        })
        .filter_map(|(key, pol)| {
            let (mgr_str, id) = key.split_once(':')?;
            let mgr = match mgr_str {
                "winget" => PackageManager::Winget,
                "scoop" => PackageManager::Scoop,
                "choco" => PackageManager::Chocolatey,
                "github" => PackageManager::GitHub,
                _ => return None,
            };
            let ignored_ver = app.settings.ignored_versions.get(key).cloned();
            Some((key.clone(), mgr, id.to_string(), *pol, ignored_ver))
        })
        .collect();
    policy_items.sort_by(|a, b| a.2.to_ascii_lowercase().cmp(&b.2.to_ascii_lowercase()));

    let total = policy_items.len() + app.skipped_updates.len();

    v_flex()
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(
            h_flex()
                .w_full()
                .px_6()
                .pt_5()
                .pb_4()
                .justify_between()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(border)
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
                                        .child("Ignored"),
                                )
                                .when(total > 0, |h| {
                                    h.child(Tag::secondary().small().child(format!("{total}")))
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted_fg)
                                .child("Recover manually ignored, pinned, or auto-skipped updates."),
                        ),
                )
                .when(total > 0, |h| {
                    h.child(
                        Button::new("restore-all-ignored")
                            .outline()
                            .small()
                            .icon(Icon::new(LucideIcon::RefreshCw).xsmall())
                            .label("Restore all")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.restore_all_ignored(cx);
                            })),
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
                .child(
                    v_flex()
                        .w_full()
                        .gap_5()
                        .p_6()
                        .map(|v| {
                            if total == 0 {
                                v.child(
                                    div().w_full().pt_10().child(
                                        Empty::new().header(
                                            EmptyHeader::new()
                                                .media(
                                                    EmptyMedia::new()
                                                        .with_variant(EmptyMediaVariant::Icon)
                                                        .child(Icon::new(LucideIcon::CircleCheck)),
                                                )
                                                .title(EmptyTitle::new().child("No ignored updates"))
                                                .description(EmptyDescription::new().child(
                                                    "Apps you ignore, pin, or that get auto-skipped will appear here so you can restore them anytime.",
                                                )),
                                        ),
                                    ),
                                )
                            } else {
                                v.when(!policy_items.is_empty(), |v| {
                                    v.child(
                                        v_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(muted_fg)
                                                    .child(format!(
                                                        "IGNORED & PINNED ({})",
                                                        policy_items.len()
                                                    )),
                                            )
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .border_color(border)
                                                    .bg(muted.opacity(0.25))
                                                    .children(policy_items.into_iter().enumerate().map(
                                                        |(ix, (key, mgr, id, pol, ver))| {
                                                            let badge = match pol {
                                                                UpdatePolicy::ManualOnly => {
                                                                    Tag::secondary()
                                                                        .outline()
                                                                        .small()
                                                                        .child("Manual only")
                                                                }
                                                                UpdatePolicy::PinVersion => {
                                                                    Tag::warning()
                                                                        .outline()
                                                                        .small()
                                                                        .child("Pinned")
                                                                }
                                                                _ => Tag::secondary()
                                                                    .small()
                                                                    .child("Ignored"),
                                                            };
                                                            let subtitle = match (pol, ver) {
                                                                (UpdatePolicy::ManualOnly, _) => {
                                                                    "Auto-update disabled (still shown in Updates)".to_string()
                                                                }
                                                                (_, Some(v)) => {
                                                                    format!("Ignored version: {v}")
                                                                }
                                                                (_, None) => {
                                                                    "Updates paused for this app".to_string()
                                                                }
                                                            };
                                                            h_flex()
                                                                .w_full()
                                                                .px_4()
                                                                .py_2p5()
                                                                .gap_3()
                                                                .items_center()
                                                                .justify_between()
                                                                .when(ix > 0, |r| {
                                                                    r.border_t_1().border_color(border)
                                                                })
                                                                .hover(|r| r.bg(list_hover))
                                                                .child(
                                                                    v_flex()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .gap_0p5()
                                                                        .child(
                                                                            h_flex()
                                                                                .gap_2()
                                                                                .items_center()
                                                                                .child(
                                                                                    div()
                                                                                        .text_sm()
                                                                                        .font_medium()
                                                                                        .text_color(fg)
                                                                                        .truncate()
                                                                                        .child(SharedString::from(id)),
                                                                                )
                                                                                .child(badge)
                                                                                .child(source_tag(mgr)),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_xs()
                                                                                .text_color(muted_fg)
                                                                                .child(subtitle),
                                                                        ),
                                                                )
                                                                .child(
                                                                    Button::new(SharedString::from(format!(
                                                                        "restore-pol:{ix}"
                                                                    )))
                                                                    .outline()
                                                                    .small()
                                                                    .label("Restore")
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            this.restore_policy_update(
                                                                                &key, cx,
                                                                            );
                                                                        },
                                                                    )),
                                                                )
                                                        },
                                                    )),
                                            ),
                                    )
                                })
                                .when(!app.skipped_updates.is_empty(), |v| {
                                    v.child(
                                        v_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(muted_fg)
                                                    .child(format!(
                                                        "AUTO-SKIPPED ({})",
                                                        app.skipped_updates.len()
                                                    )),
                                            )
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .rounded_lg()
                                                    .border_1()
                                                    .border_color(border)
                                                    .bg(muted.opacity(0.25))
                                                    .children(
                                                        app.skipped_updates
                                                            .iter()
                                                            .enumerate()
                                                            .map(|(ix, s)| {
                                                                let mgr = s.manager;
                                                                let id = s.id.clone();
                                                                let ver = s.version.clone();
                                                                let id_disp = id.clone();
                                                                let ver_disp = if ver.is_empty() {
                                                                    "Auto-skipped (inapplicable or modified portable)".to_string()
                                                                } else {
                                                                    format!("Skipped version: {ver}")
                                                                };
                                                                h_flex()
                                                                    .w_full()
                                                                    .px_4()
                                                                    .py_2p5()
                                                                    .gap_3()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .when(ix > 0, |r| {
                                                                        r.border_t_1().border_color(border)
                                                                    })
                                                                    .hover(|r| r.bg(list_hover))
                                                                    .child(
                                                                        v_flex()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .gap_0p5()
                                                                            .child(
                                                                                h_flex()
                                                                                    .gap_2()
                                                                                    .items_center()
                                                                                    .child(
                                                                                        div()
                                                                                            .text_sm()
                                                                                            .font_medium()
                                                                                            .text_color(fg)
                                                                                            .truncate()
                                                                                            .child(SharedString::from(id_disp)),
                                                                                    )
                                                                                    .child(
                                                                                        Tag::warning()
                                                                                            .outline()
                                                                                            .small()
                                                                                            .child("Skipped"),
                                                                                    )
                                                                                    .child(source_tag(mgr)),
                                                                            )
                                                                            .child(
                                                                                div()
                                                                                    .text_xs()
                                                                                    .text_color(muted_fg)
                                                                                    .child(ver_disp),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        Button::new(SharedString::from(format!(
                                                                            "restore-skip:{ix}"
                                                                        )))
                                                                        .outline()
                                                                        .small()
                                                                        .label("Restore")
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                this.restore_skipped_update(
                                                                                    mgr, &id, &ver, cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    )
                                                            }),
                                                    ),
                                            ),
                                    )
                                })
                            }
                        }),
                ),
        )
}
