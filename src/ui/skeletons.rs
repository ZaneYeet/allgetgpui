use gpui_kit::component::{ActiveTheme as _, h_flex, shimmer::ShimmerText, skeleton::Skeleton, v_flex};
use gpui_kit::{IntoElement, ParentElement as _, SharedString, Styled as _, rems};
use std::time::Duration;

/// Ghost loading rows shaped to match the exact horizontal spine of Search, Updates, and Installed rows.
///
/// Keeps layout stable with zero jump when real CLI results replace the skeleton.
pub fn render_package_skeleton_rows(
    count: usize,
    label: impl Into<SharedString>,
    show_checkbox: bool,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted_fg = cx.theme().muted_foreground;

    v_flex()
        .w_full()
        .gap_0()
        .child(
            h_flex()
                .px_6()
                .py_3()
                .border_b_1()
                .border_color(border)
                .child(
                    ShimmerText::new(label)
                        .duration(Duration::from_millis(1600))
                        .spread(0.35)
                        .text_sm()
                        .text_color(muted_fg),
                ),
        )
        .children((0..count).map(|_| {
            h_flex()
                .w_full()
                .px_6()
                .py_3()
                .gap_4()
                .items_center()
                .border_b_1()
                .border_color(border)
                .when(show_checkbox, |this| {
                    this.child(Skeleton::new().size_4().rounded_sm())
                })
                .child(Skeleton::new().size_8().rounded_md().flex_shrink_0())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(Skeleton::new().h_3p5().w_48().rounded_sm())
                        .child(Skeleton::new().secondary().h_3().w_64().rounded_sm()),
                )
                .child(Skeleton::new().secondary().h_5().w_20().rounded_sm().flex_shrink_0())
                .child(Skeleton::new().secondary().h_6().w(rems(7.0)).rounded_md().flex_shrink_0())
                .child(Skeleton::new().h_7().w_20().rounded_md().flex_shrink_0())
        }))
}

use gpui_kit::prelude::FluentBuilder as _;
