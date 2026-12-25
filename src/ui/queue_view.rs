use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::empty::{
    Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div,
};

use crate::model::{TaskItem, TaskStatus};
use crate::ui::icons::render_app_icon;
use crate::ui::search_view::source_tag;
use crate::ui::ParcelApp;

/// Live parallel queue & bounded activity history (max 50 completed items for low RAM).
pub fn render_queue_view(
    app: &ParcelApp,
    _window: &mut Window,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let muted_fg = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;

    let active_count = app.tasks.iter().filter(|t| t.status.is_active()).count();
    let has_terminal = app.tasks.iter().any(|t| t.status.is_terminal());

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
                                        .child("Activity"),
                                )
                                .when(active_count > 0, |this| {
                                    this.child(Tag::primary().small().child(format!("{active_count} active")))
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted_fg)
                                .child(format!(
                                    "Up to {} parallel operations · history capped at 50 entries",
                                    app.settings.max_parallel_jobs
                                )),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .when(active_count > 0 || app.queue_paused, |this| {
                            this.child(
                                Button::new("toggle-queue-pause")
                                    .outline()
                                    .small()
                                    .label(if app.queue_paused {
                                        "Resume queue"
                                    } else {
                                        "Pause queue"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_queue_paused(cx);
                                    })),
                            )
                        })
                        .when(has_terminal, |this| {
                            this.child(
                                Button::new("clear-history")
                                    .outline()
                                    .small()
                                    .label("Clear finished")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_finished_tasks(cx);
                                    })),
                            )
                        }),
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
                    if app.tasks.is_empty() {
                        this.child(
                            div().size_full().p_6().child(
                                Empty::new().header(
                                    EmptyHeader::new()
                                        .media(
                                            EmptyMedia::new()
                                                .with_variant(EmptyMediaVariant::Icon)
                                                .child(Icon::new(LucideIcon::Activity)),
                                        )
                                        .title(EmptyTitle::new().child("Queue is idle"))
                                        .description(EmptyDescription::new().child(
                                            "Install or update apps to watch live parallel downloads and progress bars here.",
                                        )),
                                ),
                            ),
                        )
                    } else {
                        let mut rows = Vec::with_capacity(app.tasks.len());
                        for task in app.tasks.iter().rev() {
                            rows.push(render_task_row(app, task, cx));
                        }
                        this.child(v_flex().w_full().children(rows))
                    }
                }),
        )
}

fn render_task_row(
    app: &ParcelApp,
    task: &TaskItem,
    cx: &mut Context<ParcelApp>,
) -> impl IntoElement + use<> {
    let border = cx.theme().border;
    let fg = cx.theme().foreground;
    let muted_fg = cx.theme().muted_foreground;
    let success = cx.theme().success;
    let danger = cx.theme().danger;
    let task_id = task.task_id;

    v_flex()
        .id(ElementId::from(SharedString::from(format!("task-row:{task_id}"))))
        .w_full()
        .px_6()
        .py_3()
        .gap_2()
        .border_b_1()
        .border_color(border)
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2p5()
                        .items_center()
                        .child(render_app_icon(
                            &task.package_name,
                            &task.package_id,
                            app.icon_for(&crate::dedup::canonical_app_key(
                                &task.package_name,
                                &task.package_id,
                            )),
                            cx,
                        ))
                        .child(match &task.status {
                            TaskStatus::Queued | TaskStatus::Running { .. } => {
                                Spinner::new().small().into_any_element()
                            }
                            TaskStatus::Completed => Icon::new(LucideIcon::CircleCheck)
                                .small()
                                .text_color(success)
                                .into_any_element(),
                            TaskStatus::Skipped(_) => Icon::new(LucideIcon::Info)
                                .small()
                                .text_color(muted_fg)
                                .into_any_element(),
                            TaskStatus::Failed(_) => Icon::new(LucideIcon::CircleX)
                                .small()
                                .text_color(danger)
                                .into_any_element(),
                            TaskStatus::Cancelled => Icon::new(LucideIcon::CircleMinus)
                                .small()
                                .text_color(muted_fg)
                                .into_any_element(),
                        })
                        .child(
                            v_flex()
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
                                                .child(SharedString::from(format!(
                                                    "{} {}",
                                                    task.kind.verb(),
                                                    task.package_name
                                                ))),
                                        )
                                        .when(task.from_auto_update, |this| {
                                            this.child(Tag::secondary().small().child("Auto"))
                                        }),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted_fg)
                                        .truncate()
                                        .child(SharedString::from(match &task.version {
                                            Some(ver) => format!("{}  ·  {ver}", task.package_id),
                                            None => task.package_id.as_ref().to_string(),
                                        })),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_shrink_0()
                        .child(source_tag(task.manager))
                        .map(|this| match &task.status {
                            TaskStatus::Queued | TaskStatus::Running { .. } => this.child(
                                Button::new(SharedString::from(format!("cancel-task:{task_id}")))
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cancel_task(task_id, cx);
                                    })),
                            ),
                            TaskStatus::Completed => this.child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(success)
                                    .child(task.kind.done_label()),
                            ),
                            TaskStatus::Skipped(_) => this.child(
                                div().text_xs().text_color(muted_fg).child("Skipped"),
                            ),
                            TaskStatus::Cancelled => this.child(
                                div().text_xs().text_color(muted_fg).child("Cancelled"),
                            ),
                            TaskStatus::Failed(_) => this.child(
                                div().text_xs().font_medium().text_color(danger).child("Failed"),
                            ),
                        }),
                ),
        )
        .map(|this| match &task.status {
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
                            Progress::new(SharedString::from(format!("queue-prog:{task_id}")))
                                .small()
                                .loading(false)
                                .value(progress.unwrap_or(3.0)),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .text_xs()
                                .text_color(muted_fg)
                                .child(SharedString::from(snap.display_label()))
                                .when_some(*progress, |this, p| {
                                    this.child(format!("{p:.0}%"))
                                }),
                        ),
                )
            }
            TaskStatus::Skipped(msg) => this.child(
                div()
                    .text_xs()
                    .text_color(muted_fg)
                    .child(SharedString::from(msg.as_ref().to_string())),
            ),
            TaskStatus::Failed(msg) => {
                let raw_text = msg.as_ref().to_string();
                let friendly = crate::error::friendly_error_summary(&raw_text, &task.package_id);
                let copy_text = raw_text.clone();
                let show_logs = app.expanded_log_tasks.contains(&task_id);
                let retry_kind = task.kind;
                let retry_mgr = task.manager;
                let retry_id = task.package_id.clone();
                let retry_name = task.package_name.clone();
                let retry_ver = task.version.clone();
                this.child(
                    v_flex()
                        .w_full()
                        .gap_1p5()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .text_color(danger)
                                        .child(SharedString::from(friendly)),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "retry-task:{task_id}"
                                            )))
                                            .outline()
                                            .xsmall()
                                            .label("Retry")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.enqueue_task(
                                                    retry_kind,
                                                    retry_mgr,
                                                    retry_id.clone(),
                                                    retry_name.clone(),
                                                    retry_ver.clone(),
                                                    false,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "logs-err:{task_id}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .label(if show_logs {
                                                "Hide logs"
                                            } else {
                                                "Show logs"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.toggle_task_logs(task_id, cx);
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "copy-err:{task_id}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .icon(Icon::new(LucideIcon::Copy).xsmall())
                                            .label("Copy")
                                            .tooltip("Copy raw error log")
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(
                                                    gpui_kit::ClipboardItem::new_string(
                                                        copy_text.clone(),
                                                    ),
                                                );
                                            }),
                                        ),
                                ),
                        )
                        .when(show_logs, |v| {
                            v.child(
                                div()
                                    .w_full()
                                    .p_2()
                                    .rounded_md()
                                    .bg(cx.theme().muted.opacity(0.6))
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .child(SharedString::from(raw_text)),
                            )
                        }),
                )
            }
            _ => this,
        })
}
