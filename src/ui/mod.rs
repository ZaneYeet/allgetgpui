mod deep_cleaner_view;
pub mod icons;
mod ignored_view;
mod installed_view;
mod queue_view;
mod search_view;
mod settings_view;
mod skeletons;
mod updates_view;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::animation::ease_out_cubic;
use gpui_kit::component::badge::Badge;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AppContext as _, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, div,
};

use crate::autostart::{is_autostart_enabled, set_autostart_enabled};
use crate::cache;
use crate::dedup::deduplicate_search_results;
use crate::elevation::ElevatedSession;
use crate::engine::{
    PackageCommand, SelfUpdateInfo, check_self_update, detect_managers,
    download_and_run_self_update, execute_package_smart, extract_local_app_icons,
    fetch_package_metadata_parallel, icons_cache_dir, install_package_manager,
    is_package_open_in_foreground, launch_installed_app, scan_installed_and_updates,
    search_all_streaming,
};
use crate::logger;
use crate::memory::working_set_mb;
use crate::model::{
    AppSettings, GroupedPackage, InstalledApp, ManagerAvailability, PackageManager,
    PackageVariant, TaskItem, TaskKind, TaskStatus, ThemePreference, UpdateItem, UpdatePolicy,
};
use crate::network::{NetworkCost, NetworkSpeedMonitor, detect_network_cost};
use crate::progress::ProgressSnapshot;
use crate::settings::{load_settings, save_settings};
use crate::theme::apply_theme;
use crate::tray::{self, TrayCommand};
use crate::uninstaller::{
    InstalledCategoryFilter, LeftoverItem, delete_leftovers, scan_leftovers,
};

const CARDBOARD_BOX_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">
  <path d="M3 8.5L12 13L21 8.5V17.5L12 22L3 17.5V8.5Z" fill="#C99662" stroke="#7A4F28" stroke-width="1.4" stroke-linejoin="round"/>
  <path d="M12 13L21 8.5V17.5L12 22V13Z" fill="#B07D4B" stroke="#7A4F28" stroke-width="1.4" stroke-linejoin="round"/>
  <path d="M3 8.5L12 4L21 8.5L12 13L3 8.5Z" fill="#DEB07E" stroke="#7A4F28" stroke-width="1.4" stroke-linejoin="round"/>
  <path d="M7.5 6.2L16.5 10.7L14.3 11.8L5.3 7.3L7.5 6.2Z" fill="#E8D4B2"/>
  <path d="M12 13V17.5" stroke="#7A4F28" stroke-width="1.2" stroke-linecap="round"/>
</svg>"##;

/// Collect up to 18 `(canonical_key, candidate_choco_id)` pairs missing downloads or icons.
fn collect_meta_targets(state: &ParcelApp, groups: &[GroupedPackage]) -> Vec<(String, String)> {
    groups
        .iter()
        .take(18)
        .filter(|g| {
            let key = g.canonical_key.as_ref();
            !state.download_counts.contains_key(key) || !state.app_icons.contains_key(key)
        })
        .map(|g| {
            let candidate = g
                .variants
                .iter()
                .find(|v| v.manager == PackageManager::Chocolatey)
                .map(|v| v.id.as_ref().to_string())
                .unwrap_or_else(|| {
                    g.active()
                        .id
                        .rsplit(['.', '/'])
                        .next()
                        .unwrap_or(g.canonical_key.as_ref())
                        .to_ascii_lowercase()
                });
            (g.canonical_key.as_ref().to_string(), candidate)
        })
        .collect()
}

/// Fetch real app icons, sizes, and download counts in parallel on background threads.
fn spawn_metadata_fetch(
    state: &mut ParcelApp,
    targets: Vec<(String, String)>,
    cx: &mut Context<ParcelApp>,
) {
    if targets.is_empty() {
        return;
    }
    state.meta_inflight = state.meta_inflight.saturating_add(1);
    cx.spawn(async move |this, cx| {
        let metas = cx
            .background_spawn(async move { fetch_package_metadata_parallel(&targets) })
            .await;
        let _ = this.update(cx, |state, cx| {
            state.meta_inflight = state.meta_inflight.saturating_sub(1);
            if state.download_counts.len() > 400 {
                state.download_counts.clear();
            }
            for meta in metas {
                if let Some(count) = meta.downloads {
                    state.download_counts.insert(meta.canonical_key.clone(), count);
                    state.download_counts.insert(meta.package_id.clone(), count);
                }
                if let Some(bytes) = meta.size_bytes {
                    state.app_sizes.insert(meta.canonical_key.clone(), bytes);
                    state.app_sizes.insert(meta.package_id, bytes);
                }
                if let Some(icon) = meta.icon_path {
                    state.app_icons.insert(meta.canonical_key, icon);
                }
            }
            cx.notify();
        });
    })
    .detach();
}

const MAX_TASK_HISTORY: usize = 50;

type UpdateTarget = (PackageManager, Arc<str>, Arc<str>, Arc<str>);

#[derive(Debug, Clone)]
pub struct DeferredUpdate {
    pub manager: PackageManager,
    pub package_id: Arc<str>,
    pub package_name: Arc<str>,
    pub version: Arc<str>,
    /// Timestamp when the app was first observed closed; updates after 2 minutes.
    pub closed_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct UninstalledEntry {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSection {
    Discover,
    Updates,
    Ignored,
    Installed,
    DeepCleaner,
    Activity,
    Settings,
}

/// Events streamed from background worker threads back to the UI thread.
enum WorkerEvent {
    Started {
        task_id: u64,
        pid: u32,
    },
    Progress {
        task_id: u64,
        snapshot: ProgressSnapshot,
    },
    Finished {
        task_id: u64,
        result: std::result::Result<(), String>,
    },
}

/// Primary retained state entity for Parcel.
pub struct ParcelApp {
    pub section: ActiveSection,
    pub settings: AppSettings,
    pub availability: ManagerAvailability,
    pub elevated: ElevatedSession,

    // Search state
    pub search_input: Entity<InputState>,
    pub last_search_query: String,
    pub search_results: Vec<GroupedPackage>,
    pub download_counts: HashMap<String, u64>,
    pub app_sizes: HashMap<String, u64>,
    pub app_icons: HashMap<String, std::path::PathBuf>,
    pub meta_inflight: usize,
    pub is_searching: bool,
    search_revision: u64,

    // Installed & updates state
    pub installed: Vec<InstalledApp>,
    pub installed_filter_input: Entity<InputState>,
    pub installed_filter_text: String,
    pub installed_source_filter: Option<PackageManager>,
    pub installed_category_filter: InstalledCategoryFilter,
    pub installed_unmanaged_only: bool,
    pub installed_selected: HashSet<(PackageManager, Arc<str>)>,
    pub link_github_target: Option<(String, String, Option<String>)>,
    pub link_github_input: Entity<InputState>,
    pub is_linking_github: bool,
    pub deep_clean_after_uninstall: bool,
    pub deep_clean_pending: Vec<(String, String)>,
    pub deep_clean_input: Entity<InputState>,
    pub recently_uninstalled: Vec<UninstalledEntry>,
    pub leftover_items: Vec<LeftoverItem>,
    pub is_scanning_leftovers: bool,
    pub updates: Vec<UpdateItem>,
    pub deferred_updates: Vec<DeferredUpdate>,
    pub skipped_updates: Vec<cache::SkippedUpdate>,
    pub is_scanning_updates: bool,
    pub metered_updates_pending: bool,
    pub installing_manager: Option<PackageManager>,
    cache_saved_at: Option<u64>,
    last_scan_at: Option<Instant>,
    scan_revision: u64,

    // Parallel execution queue
    pub tasks: Vec<TaskItem>,
    pub queue_paused: bool,
    pub expanded_log_tasks: HashSet<u64>,
    auto_completed_batch: usize,
    manual_completed_batch: usize,
    next_task_id: u64,
    cancel_flags: HashMap<u64, Arc<AtomicBool>>,
    worker_tx: Sender<WorkerEvent>,
    worker_rx: Receiver<WorkerEvent>,
    active_poll_task: Option<Task<()>>,

    // Live diagnostics & tray
    pub ram_mb: f32,
    pub net_speed_bps: f64,
    pub autostart_enabled: bool,
    pub available_self_update: Option<SelfUpdateInfo>,
    pub checking_self_update: bool,
    pub installing_self_update: bool,

    // Lifetime guards
    _auto_update_task: Task<()>,
    _deferred_update_task: Task<()>,
    _self_update_task: Task<()>,
    _batch_notify_task: Task<()>,
    _ram_task: Task<()>,
    _net_speed_task: Task<()>,
    _tray_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl ParcelApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = load_settings();
        apply_theme(settings.theme, Some(window), cx);

        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search Winget, Scoop, Chocolatey, or paste owner/repo from GitHub…")
        });
        let installed_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter installed apps…")
        });
        let deep_clean_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type an already-uninstalled app name (e.g. Playnite, Discord)…")
        });
        let link_github_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste owner/repo or https://github.com/owner/repo…")
        });
        let link_github_sub =
            cx.subscribe_in(&link_github_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_link_github(window, cx);
                }
            });

        let search_sub = cx.subscribe_in(&search_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.trigger_search(window, cx);
            }
        });

        let deep_clean_sub =
            cx.subscribe_in(&deep_clean_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.scan_manual_deep_clean(cx);
                }
            });

        let filter_sub =
            cx.subscribe_in(&installed_filter_input, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.installed_filter_text = state.read(cx).value().to_string();
                    cx.notify();
                }
            });

        let (worker_tx, worker_rx) = mpsc::channel();
        let (tray_tx, tray_rx) = mpsc::channel();
        tray::spawn_tray(tray_tx);

        // Lightweight tray command listener (250ms poll, zero allocations when idle).
        let _tray_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;

            let mut cmds = Vec::new();
            while let Ok(cmd) = tray_rx.try_recv() {
                cmds.push(cmd);
            }
            if cmds.is_empty() {
                continue;
            }
            let alive = this
                .update(cx, |state, cx| {
                    for cmd in cmds {
                        match cmd {
                            TrayCommand::Open => {
                                tray::show_main_window();
                                cx.notify();
                            }
                            TrayCommand::CheckUpdates => {
                                state.section = ActiveSection::Updates;
                                tray::show_main_window();
                                state.trigger_scan(cx);
                            }
                            TrayCommand::ToggleAutostart => {
                                let next = !is_autostart_enabled();
                                if set_autostart_enabled(next).is_ok() {
                                    state.autostart_enabled = next;
                                }
                                cx.notify();
                            }
                            TrayCommand::Exit => {
                                logger::info("Exiting via system tray menu");
                                state.elevated.shutdown();
                                tray::remove_tray();
                                cx.quit();
                            }
                        }
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        });

        // Low-frequency RAM readout updater (every 8s, zero allocation).
        let _ram_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(8))
                .await;
            let mb = working_set_mb();
            let alive = this
                .update(cx, |state, cx| {
                    if (state.ram_mb - mb).abs() >= 0.2 {
                        state.ram_mb = mb;
                        cx.notify();
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        });

        // Low-frequency live internet download speed monitor (every 1.5s, zero subprocesses).
        let _net_speed_task = cx.spawn(async move |this, cx| {
            let mut monitor = NetworkSpeedMonitor::new();
            let _ = monitor.sample_download_bps();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                let bps = monitor.sample_download_bps();
                let alive = this
                    .update(cx, |state, cx| {
                        let prev = state.net_speed_bps;
                        let both_idle = prev < 1024.0 && bps < 1024.0;
                        if !both_idle && (prev - bps).abs() >= 512.0 {
                            state.net_speed_bps = bps;
                            cx.notify();
                        } else if prev >= 1024.0 && bps < 1024.0 {
                            state.net_speed_bps = 0.0;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        // One-shot background check for a newer `allgetgpui` release on GitHub (~20s after launch).
        let _self_update_task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(20))
                .await;
            let update = cx
                .background_spawn(async move { check_self_update() })
                .await;
            if let Some(info) = update {
                let _ = this.update_in(cx, |state, window, cx| {
                    let ver = info.version.clone();
                    state.available_self_update = Some(info);
                    let weak_upd = cx.entity().downgrade();
                    tray::show_system_notification(
                        &format!("allgetgpui v{ver} is available"),
                        "A newer release is ready on GitHub. Open Settings to update.",
                    );
                    window.push_notification(
                        Notification::info(format!("allgetgpui v{ver} is available"))
                            .message("A newer release is ready on GitHub.")
                            .delivery(NotificationDelivery::InAppAndSystem)
                            .autohide(false)
                            .action(move |_, _, _| {
                                Button::new("notif-self-update")
                                    .primary()
                                    .small()
                                    .label("Update now")
                                    .on_click({
                                        let wb = weak_upd.clone();
                                        move |_, window, cx| {
                                            let _ = wb.update(cx, |this, cx| {
                                                this.install_self_update(window, cx);
                                            });
                                        }
                                    })
                            }),
                        cx,
                    );
                    cx.notify();
                });
            }
        });

        // Lightweight watcher that emits a SINGLE batched notification when a queue of
        // auto-updates or installs finishes — never spams 10 separate toasts.
        let _batch_notify_task = cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            let ready = this
                .read_with(cx, |state, _| {
                    let active = state.tasks.iter().any(|t| t.status.is_active());
                    if active {
                        (0, 0)
                    } else {
                        (state.auto_completed_batch, state.manual_completed_batch)
                    }
                })
                .unwrap_or((0, 0));
            if ready == (0, 0) {
                continue;
            }
            let ok = this
                .update_in(cx, |state, window, cx| {
                    let auto_n = std::mem::take(&mut state.auto_completed_batch);
                    let manual_n = std::mem::take(&mut state.manual_completed_batch);
                    if auto_n > 0 {
                        let title = if auto_n == 1 {
                            "1 app was auto-updated".to_string()
                        } else {
                            format!("{auto_n} apps were auto-updated")
                        };
                        tray::show_system_notification(
                            &title,
                            "Open allgetgpui → Activity to see which apps were updated.",
                        );
                        let weak_open = cx.entity().downgrade();
                        window.push_notification(
                            Notification::success(title)
                                .message("Click Open Activity to see which apps were updated.")
                                .delivery(NotificationDelivery::InAppAndSystem)
                                .autohide(false)
                                .action(move |_, _, _| {
                                    Button::new("notif-open-activity-auto")
                                        .primary()
                                        .small()
                                        .label("Open Activity")
                                        .on_click({
                                            let w = weak_open.clone();
                                            move |_, _, cx| {
                                                let _ = w.update(cx, |this, cx| {
                                                    this.section = ActiveSection::Activity;
                                                    tray::show_main_window();
                                                    cx.notify();
                                                });
                                            }
                                        })
                                }),
                            cx,
                        );
                    }
                    if manual_n > 0 {
                        let title = if manual_n == 1 {
                            "1 app installed / updated".to_string()
                        } else {
                            format!("{manual_n} apps installed / updated")
                        };
                        tray::show_system_notification(
                            &title,
                            "Open allgetgpui → Activity to view completed tasks.",
                        );
                        let weak_open = cx.entity().downgrade();
                        window.push_notification(
                            Notification::success(title)
                                .message("Click Open Activity to view completed tasks.")
                                .delivery(NotificationDelivery::InAppAndSystem)
                                .action(move |_, _, _| {
                                    Button::new("notif-open-activity-manual")
                                        .outline()
                                        .small()
                                        .label("Open Activity")
                                        .on_click({
                                            let w = weak_open.clone();
                                            move |_, _, cx| {
                                                let _ = w.update(cx, |this, cx| {
                                                    this.section = ActiveSection::Activity;
                                                    tray::show_main_window();
                                                    cx.notify();
                                                });
                                            }
                                        })
                                }),
                            cx,
                        );
                    }
                    cx.notify();
                })
                .is_ok();
            if !ok {
                break;
            }
        });

        // Deferred update watcher: checks every 20s only when deferred items exist (0% CPU idle).
        // Automatically updates an app once it has been closed for at least 2 minutes.
        let _deferred_update_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(20))
                .await;

            let ids: Vec<(PackageManager, Arc<str>, Arc<str>, Arc<str>)> = this
                .read_with(cx, |state, _| {
                    state
                        .deferred_updates
                        .iter()
                        .map(|d| {
                            (
                                d.manager,
                                d.package_id.clone(),
                                d.package_name.clone(),
                                d.version.clone(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                continue;
            }

            let open_states: Vec<(Arc<str>, bool)> = cx
                .background_spawn(async move {
                    ids.into_iter()
                        .map(|(_, id, _, _)| {
                            let open = is_package_open_in_foreground(&id);
                            (id, open)
                        })
                        .collect()
                })
                .await;

            let alive = this
                .update(cx, |state, cx| {
                    let now = Instant::now();
                    let mut ready: Vec<DeferredUpdate> = Vec::new();
                    state.deferred_updates.retain_mut(|d| {
                        let is_open = open_states
                            .iter()
                            .find(|(id, _)| id == &d.package_id)
                            .is_some_and(|(_, open)| *open);
                        if is_open {
                            d.closed_at = None;
                            true
                        } else {
                            let closed_since = *d.closed_at.get_or_insert(now);
                            if now.duration_since(closed_since) >= Duration::from_secs(120) {
                                ready.push(d.clone());
                                false
                            } else {
                                true
                            }
                        }
                    });
                    for item in ready {
                        logger::info(&format!(
                            "Deferred update ready (closed >= 2m): {}",
                            item.package_id
                        ));
                        state.enqueue_task_inner(
                            TaskKind::Update,
                            item.manager,
                            item.package_id,
                            item.package_name,
                            Some(item.version),
                            true,
                            false,
                            cx,
                        );
                    }
                    cx.notify();
                })
                .is_ok();
            if !alive {
                break;
            }
        });

        // Background auto-update scheduler: checks shortly after launch (15s) — retrying
        // quickly if the initial scan is still running — then sleeps for the configured interval.
        let _auto_update_task = cx.spawn_in(window, async move |this, cx| {
            let mut wait_secs = 15u64;
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(wait_secs))
                    .await;

                let status = this.read_with(cx, |state, _| {
                    (
                        state.settings.auto_update_enabled,
                        state.is_scanning_updates,
                        state.settings.auto_update_interval_minutes.max(15),
                    )
                });
                let Ok((enabled, scanning, interval_mins)) = status else {
                    break;
                };
                if !enabled {
                    wait_secs = 60;
                    continue;
                }
                if scanning {
                    // Initial or manual scan still in flight; re-check soon instead of
                    // waiting a full interval.
                    wait_secs = 5;
                    continue;
                }
                let ok = this
                    .update_in(cx, |state, window, cx| {
                        state.run_background_auto_update(window, cx);
                    })
                    .is_ok();
                if !ok {
                    break;
                }
                wait_secs = u64::from(interval_mins) * 60;
            }
        });

        // Load persisted updates cache immediately so the UI feels instant on launch.
        let (cached_installed, cached_updates, cached_skipped, cache_saved_at) =
            match cache::load_cache() {
                Some(c) => {
                    logger::info(&format!(
                        "Loaded cache: {} installed, {} updates, {} skipped",
                        c.installed.len(),
                        c.updates.len(),
                        c.skipped.len()
                    ));
                    (c.installed, c.updates, c.skipped, Some(c.saved_at_unix))
                }
                None => (Vec::new(), Vec::new(), Vec::new(), None),
            };

        let mut app_icons = HashMap::new();
        if let Some(dir) = icons_cache_dir()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                {
                    app_icons.insert(stem.to_string(), path);
                }
            }
        }

        let mut app = Self {
            section: ActiveSection::Updates,
            settings,
            availability: ManagerAvailability::default(),
            elevated: ElevatedSession::new(),
            search_input,
            last_search_query: String::new(),
            search_results: Vec::new(),
            download_counts: HashMap::new(),
            app_sizes: HashMap::new(),
            app_icons,
            meta_inflight: 0,
            is_searching: false,
            search_revision: 0,
            installed: cached_installed,
            installed_filter_input,
            installed_filter_text: String::new(),
            installed_source_filter: None,
            installed_category_filter: InstalledCategoryFilter::All,
            installed_unmanaged_only: false,
            installed_selected: HashSet::new(),
            link_github_target: None,
            link_github_input,
            is_linking_github: false,
            deep_clean_after_uninstall: false,
            deep_clean_pending: Vec::new(),
            deep_clean_input,
            recently_uninstalled: Vec::new(),
            leftover_items: Vec::new(),
            is_scanning_leftovers: false,
            updates: cached_updates,
            deferred_updates: Vec::new(),
            skipped_updates: cached_skipped,
            is_scanning_updates: false,
            metered_updates_pending: false,
            installing_manager: None,
            cache_saved_at,
            last_scan_at: None,
            scan_revision: 0,
            tasks: Vec::new(),
            queue_paused: false,
            expanded_log_tasks: HashSet::new(),
            auto_completed_batch: 0,
            manual_completed_batch: 0,
            next_task_id: 1,
            cancel_flags: HashMap::new(),
            worker_tx,
            worker_rx,
            active_poll_task: None,
            ram_mb: working_set_mb(),
            net_speed_bps: 0.0,
            autostart_enabled: is_autostart_enabled(),
            available_self_update: None,
            checking_self_update: false,
            installing_self_update: false,
            _auto_update_task,
            _deferred_update_task,
            _self_update_task,
            _batch_notify_task,
            _ram_task,
            _net_speed_task,
            _tray_task,
            _subscriptions: vec![search_sub, filter_sub, deep_clean_sub, link_github_sub],
        };

        // Detect package managers off the UI thread, then immediately kick off first update scan.
        app.rescan_managers_and_scan(cx);

        // Close button hides to system tray when `close_to_tray` is enabled.
        let weak_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let hide = weak_close
                .read_with(cx, |state, _| state.settings.close_to_tray)
                .unwrap_or(false);
            if hide {
                tray::hide_main_window();
                false
            } else {
                tray::remove_tray();
                true
            }
        });

        app
    }

    pub fn rescan_managers(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let availability = cx
                .background_spawn(async move { detect_managers() })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.availability = availability;
                cx.notify();
            });
        })
        .detach();
    }

    fn rescan_managers_and_scan(&mut self, cx: &mut Context<Self>) {
        self.is_scanning_updates = true;
        cx.spawn(async move |this, cx| {
            let availability = cx
                .background_spawn(async move { detect_managers() })
                .await;
            let alive = this
                .update(cx, |state, cx| {
                    state.availability = availability;
                    state.trigger_scan(cx);
                })
                .is_ok();
            let _ = alive;
        })
        .detach();
    }

    pub fn quick_search(&mut self, term: &str, window: &mut Window, cx: &mut Context<Self>) {
        let term_string = term.to_string();
        self.search_input.update(cx, |input, cx| {
            input.set_value(term_string.clone(), window, cx);
        });
        self.trigger_search(window, cx);
    }

    fn effective_availability(&self) -> ManagerAvailability {
        let mut a = self.availability.clone();
        if !self.settings.scoop_enabled {
            a.scoop = false;
            a.scoop_path = None;
        }
        if !self.settings.choco_enabled {
            a.chocolatey = false;
            a.choco_path = None;
        }
        if !self.settings.github_enabled {
            a.github = false;
        }
        a
    }

    pub fn set_manager_enabled(
        &mut self,
        manager: PackageManager,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        match manager {
            PackageManager::Winget => return,
            PackageManager::Scoop => self.settings.scoop_enabled = enabled,
            PackageManager::Chocolatey => self.settings.choco_enabled = enabled,
            PackageManager::GitHub => self.settings.github_enabled = enabled,
        }
        self.persist_settings();
        self.trigger_scan(cx);
        cx.notify();
    }

    pub fn trigger_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().trim().to_string();
        if query.is_empty() {
            self.last_search_query.clear();
            self.search_results.clear();
            self.is_searching = false;
            cx.notify();
            return;
        }

        self.search_revision = self.search_revision.wrapping_add(1);
        let rev = self.search_revision;
        self.last_search_query = query.clone();
        self.is_searching = true;
        self.section = ActiveSection::Discover;
        let availability = self.effective_availability();
        cx.notify();

        let (search_tx, search_rx) = mpsc::channel::<Vec<PackageVariant>>();
        let query_bg = query.clone();
        let avail_bg = availability;
        std::thread::Builder::new()
            .name("allgetgpui-search".into())
            .spawn(move || {
                search_all_streaming(&query_bg, &avail_bg, |chunk| {
                    let _ = search_tx.send(chunk);
                });
            })
            .ok();

        cx.spawn(async move |this, cx| {
            let mut accumulated: Vec<PackageVariant> = Vec::new();
            let mut got_any = false;
            loop {
                let mut chunks = Vec::new();
                while let Ok(chunk) = search_rx.try_recv() {
                    chunks.push(chunk);
                }
                let disconnected = if chunks.is_empty() {
                    matches!(
                        search_rx.try_recv(),
                        Err(mpsc::TryRecvError::Disconnected)
                    )
                } else {
                    false
                };

                if !chunks.is_empty() {
                    got_any = true;
                    for mut c in chunks {
                        accumulated.append(&mut c);
                    }
                    let merged = deduplicate_search_results(accumulated.clone(), &query);
                    let alive = this
                        .update(cx, |state, cx| {
                            if state.search_revision != rev {
                                return;
                            }
                            let lookup_targets = collect_meta_targets(state, &merged);
                            state.search_results = merged;
                            state.is_searching = false;
                            spawn_metadata_fetch(state, lookup_targets, cx);
                            cx.notify();
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }

                if disconnected {
                    let _ = this.update(cx, |state, cx| {
                        if state.search_revision == rev {
                            if !got_any {
                                state.search_results.clear();
                            }
                            state.is_searching = false;
                            cx.notify();
                        }
                    });
                    break;
                }

                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
            }
        })
        .detach();
    }

    pub fn icon_for(&self, canonical_key: &str) -> Option<&std::path::Path> {
        self.app_icons.get(canonical_key).map(std::path::PathBuf::as_path)
    }

    pub fn size_for(&self, canonical_key: &str) -> Option<u64> {
        self.app_sizes.get(canonical_key).copied()
    }

    pub fn select_search_source(
        &mut self,
        canonical_key: &Arc<str>,
        manager: PackageManager,
        cx: &mut Context<Self>,
    ) {
        if let Some(group) = self
            .search_results
            .iter_mut()
            .find(|g| &g.canonical_key == canonical_key)
        {
            group.select_manager(manager);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn switch_update_source(
        &mut self,
        canonical_key: &Arc<str>,
        new_mgr: PackageManager,
        new_id: Arc<str>,
        new_ver: Arc<str>,
        old_mgr: PackageManager,
        old_id: Arc<str>,
        old_ver: Arc<str>,
        cx: &mut Context<Self>,
    ) {
        if let Some(item) = self
            .updates
            .iter_mut()
            .find(|u| &u.canonical_key == canonical_key)
        {
            item.alternates.retain(|alt| alt.manager != new_mgr);
            item.alternates.push(PackageVariant {
                manager: old_mgr,
                id: old_id,
                name: item.name.clone(),
                version: old_ver,
                source: Arc::from(old_mgr.as_str()),
            });
            item.alternates.sort_by_key(|a| a.manager.priority());
            item.manager = new_mgr;
            item.id = new_id;
            item.available_version = new_ver;
            cx.notify();
        }
    }

    pub fn trigger_scan(&mut self, cx: &mut Context<Self>) {
        self.scan_revision = self.scan_revision.wrapping_add(1);
        let rev = self.scan_revision;
        self.is_scanning_updates = true;
        let availability = self.effective_availability();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (installed, mut new_updates, _warnings) = cx
                .background_spawn(async move { scan_installed_and_updates(&availability) })
                .await;

            let _ = this.update(cx, |state, cx| {
                if state.scan_revision != rev {
                    return;
                }
                // Preserve checkbox selections across refreshes by domain identity.
                let selected_keys: Vec<Arc<str>> = state
                    .updates
                    .iter()
                    .filter(|u| u.selected)
                    .map(|u| u.canonical_key.clone())
                    .collect();
                for upd in &mut new_updates {
                    if selected_keys.iter().any(|k| k == &upd.canonical_key) {
                        upd.selected = true;
                    }
                }
                // Suppress versions known to be inapplicable for this machine (-1978335189),
                // and prune stale skip records if a newer version is now available.
                state.filter_and_prune_skipped(&mut new_updates);
                state.installed = installed;
                state.updates = new_updates;
                state.is_scanning_updates = false;
                state.cache_saved_at = None;
                state.last_scan_at = Some(Instant::now());
                let icon_targets: Vec<(String, String)> = state
                    .updates
                    .iter()
                    .take(18)
                    .filter(|u| !state.app_icons.contains_key(u.canonical_key.as_ref()))
                    .map(|u| {
                        let tail = u
                            .id
                            .rsplit(['.', '/'])
                            .next()
                            .unwrap_or(u.canonical_key.as_ref())
                            .to_ascii_lowercase();
                        (u.canonical_key.as_ref().to_string(), tail)
                    })
                    .collect();
                let inst_clone = state.installed.clone();
                let upd_clone = state.updates.clone();
                let skip_clone = state.skipped_updates.clone();
                cx.background_spawn(async move {
                    cache::save_cache(&inst_clone, &upd_clone, &skip_clone);
                })
                .detach();
                spawn_metadata_fetch(state, icon_targets, cx);
                // Extract real icons already on this PC for installed apps (zero network cost).
                let local_targets: Vec<(String, String)> = state
                    .installed
                    .iter()
                    .filter(|i| !state.app_icons.contains_key(i.canonical_key.as_ref()))
                    .map(|i| {
                        (
                            i.canonical_key.as_ref().to_string(),
                            i.name.as_ref().to_string(),
                        )
                    })
                    .collect();
                if !local_targets.is_empty() {
                    cx.spawn(async move |this, cx| {
                        let extracted = cx
                            .background_spawn(async move {
                                extract_local_app_icons(&local_targets)
                            })
                            .await;
                        if extracted.is_empty() {
                            return;
                        }
                        let _ = this.update(cx, |state, cx| {
                            for (key, path) in extracted {
                                state.app_icons.insert(key, path);
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Filter out updates matching a skipped `(manager, id, version)` record.
    ///
    /// If a newer/different version is now reported for a previously skipped `(manager, id)`,
    /// the old skip record is removed so the supported update appears automatically.
    fn filter_and_prune_skipped(&mut self, new_updates: &mut Vec<UpdateItem>) {
        // Any package now reporting a different version clears its old skip entry.
        self.skipped_updates.retain(|s| {
            !new_updates.iter().any(|u| {
                u.manager == s.manager
                    && u.id.as_ref() == s.id.as_str()
                    && u.available_version.as_ref() != s.version.as_str()
            })
        });
        new_updates.retain(|u| {
            if crate::model::is_self_app(&u.name, &u.id) {
                return false;
            }
            if cache::is_skipped_update(
                &self.skipped_updates,
                u.manager,
                u.id.as_ref(),
                u.available_version.as_ref(),
            ) {
                return false;
            }
            let pkey = format!("{}:{}", u.manager.as_str(), u.id);
            match self.settings.package_policies.get(&pkey).copied() {
                Some(UpdatePolicy::IgnoreThisUpdate) => {
                    self.settings.ignored_versions.get(&pkey).map(String::as_str)
                        != Some(u.available_version.as_ref())
                }
                _ => true,
            }
        });
    }

    fn apply_auto_update_policy(
        &mut self,
        cost: NetworkCost,
        pause_on_metered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cost.is_offline() {
            logger::info("Background auto-update skipped: offline");
            return;
        }
        if pause_on_metered && cost.is_metered() && !self.updates.is_empty() {
            let count = self.updates.len();
            logger::info(&format!(
                "Metered connection detected; notifying user before updating {count} app(s)"
            ));
            self.metered_updates_pending = true;
            tray::show_system_notification(
                &format!(
                    "{count} update{} waiting (metered network)",
                    if count == 1 { "" } else { "s" }
                ),
                "Allow downloading updates on metered data, or wait for an unmetered network.",
            );
            let weak_allow = cx.entity().downgrade();
            window.push_notification(
                Notification::warning(format!(
                    "{count} update{} waiting (metered network)",
                    if count == 1 { "" } else { "s" }
                ))
                .message(
                    "Allow downloading updates on metered data, or wait for an unmetered network.",
                )
                .delivery(NotificationDelivery::InAppAndSystem)
                .autohide(false)
                .action(move |_, _, _cx| {
                    Button::new("notif-metered-allow")
                        .primary()
                        .small()
                        .label("Update now")
                        .on_click({
                            let weak_btn = weak_allow.clone();
                            move |_, window, cx| {
                                let _ = weak_btn.update(cx, |this, cx| {
                                    this.approve_metered_updates(window, cx);
                                });
                            }
                        })
                }),
                cx,
            );
            cx.notify();
            return;
        }

        self.metered_updates_pending = false;
        if self.updates.is_empty() {
            logger::info("Background auto-update check complete: no updates available");
            return;
        }

        let authorized = self.elevated.is_authorized();
        // Run Scoop (always unelevated), any manager when admin session is already authorized,
        // and WinGet unelevated (no UAC prompt) so user-scope updates install in the background.
        let to_run: Vec<UpdateTarget> = self
            .updates
            .iter()
            .filter(|u| {
                let pkey = format!("{}:{}", u.manager.as_str(), u.id);
                let policy = self.settings.package_policies.get(&pkey).copied();
                !matches!(
                    policy,
                    Some(
                        UpdatePolicy::ManualOnly
                            | UpdatePolicy::PinVersion
                            | UpdatePolicy::IgnoreThisUpdate
                    )
                ) && (u.manager.runs_unelevated()
                    || authorized
                    || u.manager == PackageManager::Winget)
            })
            .map(|u| {
                (
                    u.manager,
                    u.id.clone(),
                    u.name.clone(),
                    u.available_version.clone(),
                )
            })
            .collect();

        logger::info(&format!(
            "Background auto-update ({cost:?}, authorized={authorized}): queuing {} of {} update(s)",
            to_run.len(),
            self.updates.len()
        ));

        for (mgr, id, name, ver) in to_run {
            self.enqueue_task_inner(
                TaskKind::Update,
                mgr,
                id,
                name,
                Some(ver),
                true,
                false,
                cx,
            );
        }
        cx.notify();
    }

    fn run_background_auto_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_scanning_updates {
            return;
        }
        let pause_on_metered = self.settings.pause_auto_update_on_metered;
        let reuse_fresh_scan = self
            .last_scan_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(60));
        let availability = self.effective_availability();

        cx.spawn_in(window, async move |this, cx| {
            let cost = if pause_on_metered {
                cx.background_spawn(async move { detect_network_cost() })
                    .await
            } else {
                NetworkCost::Unmetered
            };

            if cost.is_offline() {
                logger::info("Background auto-update skipped: offline");
                return;
            }

            if reuse_fresh_scan {
                let _ = this.update_in(cx, |state, window, cx| {
                    state.apply_auto_update_policy(cost, pause_on_metered, window, cx);
                });
                return;
            }

            let (installed, mut new_updates, _) = cx
                .background_spawn(async move { scan_installed_and_updates(&availability) })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.filter_and_prune_skipped(&mut new_updates);
                state.installed = installed;
                state.updates = new_updates;
                state.cache_saved_at = None;
                state.last_scan_at = Some(Instant::now());
                let inst_clone = state.installed.clone();
                let upd_clone = state.updates.clone();
                let skip_clone = state.skipped_updates.clone();
                cx.background_spawn(async move {
                    cache::save_cache(&inst_clone, &upd_clone, &skip_clone);
                })
                .detach();

                state.apply_auto_update_policy(cost, pause_on_metered, window, cx);
            });
        })
        .detach();
    }

    pub fn dismiss_metered_prompt(&mut self, cx: &mut Context<Self>) {
        self.metered_updates_pending = false;
        cx.notify();
    }

    pub fn approve_metered_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.metered_updates_pending = false;
        self.update_all(window, cx);
    }

    pub fn install_missing_manager(
        &mut self,
        manager: PackageManager,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.installing_manager.is_some() {
            return;
        }
        self.installing_manager = Some(manager);
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { install_package_manager(manager) })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.installing_manager = None;
                match result {
                    Ok(()) => {
                        let msg = if manager == PackageManager::Winget {
                            "Microsoft Store opened for App Installer. Click Rescan managers after installing."
                        } else if manager == PackageManager::Chocolatey {
                            "Chocolatey installer launched. Click Rescan managers once it completes."
                        } else {
                            "Scoop (portable) installed successfully."
                        };
                        window.push_notification(
                            Notification::success(format!("{} setup", manager.display_label()))
                                .message(msg),
                            cx,
                        );
                        state.rescan_managers(cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("Could not install {}", manager.display_label()))
                                .message(err.to_string()),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_update_selected(
        &mut self,
        canonical_key: &Arc<str>,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(item) = self
            .updates
            .iter_mut()
            .find(|u| &u.canonical_key == canonical_key)
        {
            item.selected = checked;
            cx.notify();
        }
    }

    pub fn set_all_updates_selected(&mut self, checked: bool, cx: &mut Context<Self>) {
        for item in &mut self.updates {
            item.selected = checked;
        }
        cx.notify();
    }

    pub fn begin_link_github(
        &mut self,
        app_name: String,
        current_version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.link_github_target = Some((app_name, current_version, None));
        self.link_github_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.notify();
    }

    pub fn begin_edit_github_link(
        &mut self,
        app_name: String,
        current_version: String,
        old_repo: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefill = old_repo.clone();
        self.link_github_target = Some((app_name, current_version, Some(old_repo)));
        self.link_github_input.update(cx, |input, cx| {
            input.set_value(prefill, window, cx);
        });
        cx.notify();
    }

    pub fn cancel_link_github(&mut self, cx: &mut Context<Self>) {
        self.link_github_target = None;
        self.is_linking_github = false;
        cx.notify();
    }

    pub fn submit_link_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((app_name, cur_ver, editing_old_repo)) = self.link_github_target.clone() else {
            return;
        };
        let repo_input = self.link_github_input.read(cx).value().trim().to_string();
        if repo_input.is_empty() || self.is_linking_github {
            return;
        }
        self.is_linking_github = true;
        cx.notify();

        let is_edit = editing_old_repo.is_some();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    if let Some(old_repo) = editing_old_repo {
                        crate::github::update_github_app_link(
                            &old_repo,
                            &app_name,
                            &cur_ver,
                            &repo_input,
                        )
                    } else {
                        crate::github::link_existing_app_to_github(
                            &app_name,
                            &cur_ver,
                            &repo_input,
                        )
                    }
                })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.is_linking_github = false;
                match res {
                    Ok(linked) => {
                        state.link_github_target = None;
                        let title = if is_edit {
                            format!("Updated GitHub link for {}", linked.name)
                        } else {
                            format!("Linked {} to GitHub", linked.name)
                        };
                        window.push_notification(
                            Notification::success(title).message(format!(
                                "Tracking {} for Windows release updates.",
                                linked.repo
                            )),
                            cx,
                        );
                        state.trigger_scan(cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error("Could not link GitHub repo")
                                .message(err.to_string()),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_installed_selected(
        &mut self,
        manager: PackageManager,
        id: Arc<str>,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if checked {
            self.installed_selected.insert((manager, id));
        } else {
            self.installed_selected.remove(&(manager, id));
        }
        cx.notify();
    }

    pub fn set_installed_selected_batch(
        &mut self,
        items: Vec<(PackageManager, Arc<str>)>,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if checked {
            for key in items {
                self.installed_selected.insert(key);
            }
        } else {
            for key in items {
                self.installed_selected.remove(&key);
            }
        }
        cx.notify();
    }

    pub fn uninstall_selected_installed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys: Vec<(PackageManager, Arc<str>)> =
            self.installed_selected.drain().collect();
        let targets: Vec<(PackageManager, Arc<str>, Arc<str>)> = keys
            .into_iter()
            .filter_map(|(mgr, id)| {
                self.installed
                    .iter()
                    .find(|a| a.manager == mgr && a.id == id)
                    .map(|a| (a.manager, a.id.clone(), a.name.clone()))
            })
            .collect();
        for (mgr, id, name) in targets {
            if self.deep_clean_after_uninstall {
                self.deep_clean_pending
                    .push((name.as_ref().to_string(), id.as_ref().to_string()));
            }
            self.enqueue_task(
                TaskKind::Uninstall,
                mgr,
                id,
                name,
                None,
                false,
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub fn trigger_leftover_scan(
        &mut self,
        targets: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        self.is_scanning_leftovers = true;
        self.leftover_items.clear();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { scan_leftovers(&targets) })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.is_scanning_leftovers = false;
                state.leftover_items = found;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_leftover_selected(&mut self, ix: usize, checked: bool, cx: &mut Context<Self>) {
        if let Some(item) = self.leftover_items.get_mut(ix) {
            item.selected = checked;
            cx.notify();
        }
    }

    pub fn toggle_leftover_group(&mut self, app_name: &str, checked: bool, cx: &mut Context<Self>) {
        for item in &mut self.leftover_items {
            if item.app_name == app_name {
                item.selected = checked;
            }
        }
        cx.notify();
    }

    pub fn auto_scan_uninstalled_if_needed(&mut self, cx: &mut Context<Self>) {
        if self.is_scanning_leftovers || self.recently_uninstalled.is_empty() {
            return;
        }
        let targets: Vec<(String, String)> = self
            .recently_uninstalled
            .iter()
            .filter(|e| {
                !self
                    .leftover_items
                    .iter()
                    .any(|item| item.app_name == e.name)
            })
            .map(|e| (e.name.clone(), e.id.clone()))
            .collect();
        if !targets.is_empty() {
            self.trigger_leftover_scan(targets, cx);
        }
    }

    pub fn scan_manual_deep_clean(&mut self, cx: &mut Context<Self>) {
        let name = self.deep_clean_input.read(cx).value().trim().to_string();
        if name.len() < 3 {
            return;
        }
        self.trigger_leftover_scan(vec![(name.clone(), name)], cx);
    }

    pub fn dismiss_leftovers(&mut self, cx: &mut Context<Self>) {
        self.leftover_items.clear();
        self.is_scanning_leftovers = false;
        cx.notify();
    }

    pub fn delete_selected_leftovers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.leftover_items);
        cx.spawn_in(window, async move |this, cx| {
            let (removed, errors) = cx
                .background_spawn(async move { delete_leftovers(&items) })
                .await;
            let _ = this.update_in(cx, |_, window, cx| {
                if errors.is_empty() {
                    window.push_notification(
                        Notification::success("Deep clean complete")
                            .message(format!(
                                "Removed {removed} leftover item{}.",
                                if removed == 1 { "" } else { "s" }
                            )),
                        cx,
                    );
                } else {
                    window.push_notification(
                        Notification::warning("Deep clean finished with notes")
                            .message(format!(
                                "Removed {removed}; {} could not be removed (first: {}).",
                                errors.len(),
                                errors[0]
                            )),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn export_installed_manifest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = dirs::data_local_dir().map(|d| d.join("allgetgpui")) else {
            return;
        };
        let path = dir.join("installed_manifest.json");
        let entries: Vec<serde_json::Value> = self
            .installed
            .iter()
            .filter(|a| crate::uninstaller::is_package_manager_managed(a))
            .map(|a| {
                serde_json::json!({
                    "manager": a.manager,
                    "id": a.id.as_ref(),
                    "name": a.name.as_ref(),
                    "version": a.version.as_ref(),
                })
            })
            .collect();
        let count = entries.len();
        let res = std::fs::create_dir_all(&dir)
            .and_then(|()| {
                let bytes = serde_json::to_vec_pretty(&serde_json::json!({ "packages": entries }))
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                std::fs::write(&path, bytes)
            });
        match res {
            Ok(()) => {
                window.push_notification(
                    Notification::success(format!("Exported {count} apps"))
                        .message(format!("Saved to {}", path.display())),
                    cx,
                );
            }
            Err(err) => {
                window.push_notification(
                    Notification::error("Export failed").message(err.to_string()),
                    cx,
                );
            }
        }
    }

    pub fn import_installed_manifest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = dirs::data_local_dir().map(|d| d.join("allgetgpui").join("installed_manifest.json")) else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            window.push_notification(
                Notification::warning("No manifest found")
                    .message(format!("Export first to create {}", path.display())),
                cx,
            );
            return;
        };
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            window.push_notification(
                Notification::error("Invalid manifest JSON").message("Could not parse installed_manifest.json"),
                cx,
            );
            return;
        };
        let Some(arr) = val.get("packages").and_then(|v| v.as_array()) else {
            return;
        };
        let mut queued = 0usize;
        for item in arr {
            let Some(id_str) = item.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !crate::model::is_safe_package_id(id_str) {
                continue;
            }
            let Ok(manager) = serde_json::from_value::<PackageManager>(
                item.get("manager").cloned().unwrap_or(serde_json::Value::Null),
            ) else {
                continue;
            };
            let name_str = item.get("name").and_then(|v| v.as_str()).unwrap_or(id_str);
            let id_arc: Arc<str> = Arc::from(id_str);
            if !self.is_installed(manager, &id_arc) {
                self.enqueue_task(
                    TaskKind::Install,
                    manager,
                    id_arc,
                    Arc::from(name_str),
                    None,
                    false,
                    window,
                    cx,
                );
                queued += 1;
            }
        }
        window.push_notification(
            Notification::success(format!("Import complete: {queued} queued"))
                .message("Missing packages from installed_manifest.json were queued in Activity."),
            cx,
        );
        cx.notify();
    }

    /// Check if an app is currently open in the foreground before updating.
    ///
    /// If open, prompts the user to choose **Update now** (closes & reopens it) or
    /// **Update later** (auto-updates 2 minutes after the user closes the app).
    #[allow(clippy::too_many_arguments)]
    pub fn request_update_with_prompt(
        &mut self,
        manager: PackageManager,
        package_id: Arc<str>,
        package_name: Arc<str>,
        version: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id_check = package_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let is_open = cx
                .background_spawn(async move { is_package_open_in_foreground(&id_check) })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                if !is_open {
                    state.enqueue_task(
                        TaskKind::Update,
                        manager,
                        package_id.clone(),
                        package_name.clone(),
                        Some(version.clone()),
                        false,
                        window,
                        cx,
                    );
                    return;
                }

                let title = format!("“{package_name}” is currently open");
                let desc = format!(
                    "Updating now will close “{package_name}” and reopen it when finished. Choose Update later to automatically update 2 minutes after you close it."
                );
                let weak_ok = cx.entity().downgrade();
                let weak_later = cx.entity().downgrade();
                let id_now = package_id.clone();
                let name_now = package_name.clone();
                let ver_now = version.clone();
                let id_later = package_id.clone();
                let name_later = package_name.clone();
                let ver_later = version.clone();

                window.open_alert_dialog(cx, move |alert, _, _| {
                    let w1 = weak_ok.clone();
                    let id1 = id_now.clone();
                    let n1 = name_now.clone();
                    let v1 = ver_now.clone();
                    let w2 = weak_later.clone();
                    let id2 = id_later.clone();
                    let n2 = name_later.clone();
                    let v2 = ver_later.clone();
                    alert
                        .title(title.clone())
                        .description(desc.clone())
                        .confirm()
                        .ok_text("Update now")
                        .cancel_text("Update later")
                        .on_ok(move |_, window, cx| {
                            let _ = w1.update(cx, |this, cx| {
                                this.enqueue_task(
                                    TaskKind::Update,
                                    manager,
                                    id1.clone(),
                                    n1.clone(),
                                    Some(v1.clone()),
                                    false,
                                    window,
                                    cx,
                                );
                            });
                            true
                        })
                        .on_cancel(move |_, window, cx| {
                            let _ = w2.update(cx, |this, cx| {
                                if !this
                                    .deferred_updates
                                    .iter()
                                    .any(|d| d.manager == manager && d.package_id == id2)
                                {
                                    this.deferred_updates.push(DeferredUpdate {
                                        manager,
                                        package_id: id2.clone(),
                                        package_name: n2.clone(),
                                        version: v2.clone(),
                                        closed_at: None,
                                    });
                                }
                                window.push_notification(
                                    Notification::info(format!("Deferred update for {n2}"))
                                        .message(
                                            "Will update automatically 2 minutes after you close the app.",
                                        ),
                                    cx,
                                );
                                cx.notify();
                            });
                            true
                        })
                });
            });
        })
        .detach();
    }

    pub fn update_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<UpdateTarget> = self
            .updates
            .iter()
            .filter(|u| u.selected)
            .map(|u| {
                (
                    u.manager,
                    u.id.clone(),
                    u.name.clone(),
                    u.available_version.clone(),
                )
            })
            .collect();
        for (mgr, id, name, ver) in items {
            self.enqueue_task(TaskKind::Update, mgr, id, name, Some(ver), false, window, cx);
        }
    }

    pub fn update_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items: Vec<UpdateTarget> = self
            .updates
            .iter()
            .map(|u| {
                (
                    u.manager,
                    u.id.clone(),
                    u.name.clone(),
                    u.available_version.clone(),
                )
            })
            .collect();
        for (mgr, id, name, ver) in items {
            self.enqueue_task(TaskKind::Update, mgr, id, name, Some(ver), false, window, cx);
        }
    }

    pub fn authorize_admin_once(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let elevated = self.elevated.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { elevated.ensure_authorized() })
                .await;
            let _ = this.update_in(cx, |_, window, cx| match result {
                Ok(()) => {
                    window.push_notification(
                        Notification::success("Admin session authorized")
                            .message("Winget and Chocolatey share this single session without repeated prompts."),
                        cx,
                    );
                    cx.notify();
                }
                Err(err) => {
                    window.push_notification(
                        Notification::warning("Permission not granted")
                            .message(err.to_string()),
                        cx,
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn release_admin(&mut self, cx: &mut Context<Self>) {
        let elevated = self.elevated.clone();
        cx.background_spawn(async move {
            elevated.shutdown();
        })
        .detach();
        cx.notify();
    }

    pub fn set_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.theme = pref;
        self.persist_settings();
        apply_theme(pref, Some(window), cx);
        cx.notify();
    }

    pub fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if cx.theme().is_dark() {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        self.set_theme(next, window, cx);
    }

    pub fn persist_settings(&self) {
        let _ = save_settings(&self.settings);
    }

    pub fn set_autostart(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        match set_autostart_enabled(enabled) {
            Ok(()) => {
                self.autostart_enabled = enabled;
                cx.notify();
            }
            Err(err) => {
                logger::error(&format!("Failed to toggle autostart: {err}"));
                window.push_notification(
                    Notification::error("Could not update startup setting")
                        .message(err.to_string()),
                    cx,
                );
            }
        }
    }

    pub fn open_installed_app(
        &mut self,
        name: Arc<str>,
        id: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_bg = name.clone();
        let id_bg = id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move { launch_installed_app(&name_bg, &id_bg) })
                .await;
            if let Err(err) = res {
                let _ = this.update_in(cx, |_, window, cx| {
                    window.push_notification(
                        Notification::warning(format!("Could not open {name}"))
                            .message(err.to_string()),
                        cx,
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn check_for_self_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checking_self_update {
            return;
        }
        self.checking_self_update = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let update = cx
                .background_spawn(async move { check_self_update() })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.checking_self_update = false;
                match update {
                    Some(info) => {
                        let ver = info.version.clone();
                        state.available_self_update = Some(info);
                        window.push_notification(
                            Notification::success(format!("Update found: v{ver}"))
                                .message("Click Update now in Settings to install from GitHub."),
                            cx,
                        );
                    }
                    None => {
                        state.available_self_update = None;
                        window.push_notification(
                            Notification::info("You're up to date").message(format!(
                                "allgetgpui v{} is the latest GitHub release.",
                                env!("CARGO_PKG_VERSION")
                            )),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install_self_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.available_self_update.clone() else {
            return;
        };
        if self.installing_self_update {
            return;
        }
        self.installing_self_update = true;
        cx.notify();

        let launch_foreground = tray::is_main_window_visible();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    download_and_run_self_update(&info, launch_foreground)
                })
                .await;
            let _ = this.update_in(cx, |state, window, cx| {
                state.installing_self_update = false;
                match res {
                    Ok(()) => {
                        logger::info("Self-update installer launched; exiting current instance");
                        state.elevated.shutdown();
                        tray::remove_tray();
                        std::thread::sleep(Duration::from_millis(250));
                        cx.quit();
                        std::process::exit(0);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error("Self-update failed").message(err.to_string()),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_log_file(&self) {
        if crate::elevation::is_process_elevated() {
            logger::warn("Refusing to launch notepad.exe while elevated");
            return;
        }
        if let Some(path) = logger::log_path() {
            let _ = std::process::Command::new("notepad.exe").arg(path).spawn();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_task(
        &mut self,
        kind: TaskKind,
        manager: PackageManager,
        package_id: Arc<str>,
        package_name: Arc<str>,
        version: Option<Arc<str>>,
        from_auto_update: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.enqueue_task_inner(
            kind,
            manager,
            package_id,
            package_name,
            version,
            from_auto_update,
            self.settings.pre_elevate_on_action,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_task_inner(
        &mut self,
        kind: TaskKind,
        manager: PackageManager,
        package_id: Arc<str>,
        package_name: Arc<str>,
        version: Option<Arc<str>>,
        from_auto_update: bool,
        allow_uac_prompt: bool,
        cx: &mut Context<Self>,
    ) {
        // Prevent duplicate active task for the same package & manager.
        if self.tasks.iter().any(|t| {
            t.status.is_active()
                && t.manager == manager
                && t.package_id == package_id
                && t.kind == kind
        }) {
            return;
        }

        let task_id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1);

        self.tasks.push(TaskItem {
            task_id,
            kind,
            manager,
            package_id,
            package_name,
            version,
            status: TaskStatus::Queued,
            child_pid: None,
            started_at: None,
            from_auto_update,
        });
        self.trim_task_history();
        self.pump_queue(allow_uac_prompt, cx);
        self.ensure_worker_poll(cx);
        cx.notify();
    }

    pub fn set_package_policy(
        &mut self,
        manager: PackageManager,
        id: &Arc<str>,
        version: &Arc<str>,
        policy: Option<UpdatePolicy>,
        cx: &mut Context<Self>,
    ) {
        let pkey = format!("{}:{}", manager.as_str(), id);
        match policy {
            Some(UpdatePolicy::IgnoreThisUpdate) => {
                self.settings
                    .package_policies
                    .insert(pkey.clone(), UpdatePolicy::IgnoreThisUpdate);
                self.settings
                    .ignored_versions
                    .insert(pkey, version.as_ref().to_string());
                self.updates.retain(|u| !(u.manager == manager && &u.id == id));
            }
            Some(p) => {
                self.settings.package_policies.insert(pkey.clone(), p);
                self.settings.ignored_versions.remove(&pkey);
            }
            None => {
                self.settings.package_policies.remove(&pkey);
                self.settings.ignored_versions.remove(&pkey);
            }
        }
        self.persist_settings();
        cx.notify();
    }

    pub fn package_policy_for(&self, manager: PackageManager, id: &str) -> UpdatePolicy {
        let pkey = format!("{}:{}", manager.as_str(), id);
        self.settings
            .package_policies
            .get(&pkey)
            .copied()
            .unwrap_or(UpdatePolicy::AutoUpdate)
    }

    pub fn restore_policy_update(&mut self, key: &str, cx: &mut Context<Self>) {
        self.settings.package_policies.remove(key);
        self.settings.ignored_versions.remove(key);
        self.persist_settings();
        self.trigger_scan(cx);
    }

    pub fn restore_skipped_update(
        &mut self,
        manager: PackageManager,
        id: &str,
        version: &str,
        cx: &mut Context<Self>,
    ) {
        self.skipped_updates
            .retain(|s| !(s.manager == manager && s.id == id && s.version == version));
        cache::save_cache(&self.installed, &self.updates, &self.skipped_updates);
        self.trigger_scan(cx);
    }

    pub fn restore_all_ignored(&mut self, cx: &mut Context<Self>) {
        self.settings.package_policies.clear();
        self.settings.ignored_versions.clear();
        self.skipped_updates.clear();
        self.persist_settings();
        cache::save_cache(&self.installed, &self.updates, &self.skipped_updates);
        self.trigger_scan(cx);
    }

    pub fn toggle_queue_paused(&mut self, cx: &mut Context<Self>) {
        self.queue_paused = !self.queue_paused;
        if !self.queue_paused {
            self.pump_queue(self.settings.pre_elevate_on_action, cx);
        }
        cx.notify();
    }

    pub fn toggle_task_logs(&mut self, task_id: u64, cx: &mut Context<Self>) {
        if !self.expanded_log_tasks.remove(&task_id) {
            self.expanded_log_tasks.insert(task_id);
        }
        cx.notify();
    }

    fn pump_queue(&mut self, allow_uac_prompt: bool, cx: &mut Context<Self>) {
        if self.queue_paused {
            return;
        }
        let running = self
            .tasks
            .iter()
            .filter(|t| matches!(t.status, TaskStatus::Running { .. }))
            .count();
        let limit = self.settings.max_parallel_jobs.clamp(1, 8);
        if running >= limit {
            return;
        }

        let mut available_slots = limit - running;
        // WinGet locks its internal source DB exclusively (0x80070020 when two winget
        // installs/upgrades overlap). Run at most 1 WinGet job at a time while Scoop
        // and Chocolatey still run concurrently alongside it.
        let mut winget_running = self.tasks.iter().any(|t| {
            t.manager == PackageManager::Winget && matches!(t.status, TaskStatus::Running { .. })
        });
        let silent = self.settings.silent_installs;

        for task in &mut self.tasks {
            if available_slots == 0 {
                break;
            }
            if !matches!(task.status, TaskStatus::Queued) {
                continue;
            }
            if task.manager == PackageManager::Winget && winget_running {
                continue;
            }
            if task.manager == PackageManager::Winget {
                winget_running = true;
            }

            let task_id = task.task_id;
            let manager = task.manager;
            let kind = task.kind;
            let package_id = task.package_id.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            self.cancel_flags.insert(task_id, cancel.clone());
            task.status = TaskStatus::Running {
                progress: Some(3.0),
                speed_bps: None,
                eta_secs: None,
                elapsed_secs: 0,
                stage: Arc::from("Starting 3%"),
            };
            task.started_at = Some(SystemTime::now());
            available_slots -= 1;

            let tx = self.worker_tx.clone();
            let elevated = self.elevated.clone();
            let allow_uac = allow_uac_prompt && !task.from_auto_update;

            let tx_err = self.worker_tx.clone();
            if let Err(err) = std::thread::Builder::new()
                .name(format!("allgetgpui-job-{task_id}"))
                .spawn(move || {
                    let result = execute_package_smart(
                        PackageCommand {
                            manager,
                            kind,
                            package_id: &package_id,
                            silent,
                            allow_uac_prompt: allow_uac,
                        },
                        &elevated,
                        cancel,
                        &mut |pid| {
                            let _ = tx.send(WorkerEvent::Started { task_id, pid });
                        },
                        &mut |snapshot| {
                            let _ = tx.send(WorkerEvent::Progress {
                                task_id,
                                snapshot,
                            });
                        },
                    );
                    let _ = tx.send(WorkerEvent::Finished {
                        task_id,
                        result: result.map_err(|err| err.to_string()),
                    });
                })
            {
                logger::error(&format!("Failed to spawn worker thread: {err}"));
                let _ = tx_err.send(WorkerEvent::Finished {
                    task_id,
                    result: Err(format!("Could not start worker thread: {err}")),
                });
            }
        }
        cx.notify();
    }

    fn ensure_worker_poll(&mut self, cx: &mut Context<Self>) {
        if self.active_poll_task.is_some() {
            return;
        }

        let task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;

            let keep_polling = this
                .update(cx, |state, cx| {
                    let mut changed = false;
                    let mut any_finished_ok = false;

                    while let Ok(ev) = state.worker_rx.try_recv() {
                        changed = true;
                        match ev {
                            WorkerEvent::Started { task_id, pid } => {
                                if let Some(item) = state.tasks.iter_mut().find(|t| t.task_id == task_id) {
                                    item.child_pid = Some(pid);
                                }
                            }
                            WorkerEvent::Progress { task_id, snapshot } => {
                                if let Some(item) = state.tasks.iter_mut().find(|t| t.task_id == task_id)
                                    && matches!(item.status, TaskStatus::Running { .. })
                                {
                                    item.status = TaskStatus::Running {
                                        progress: snapshot.percent,
                                        speed_bps: snapshot.speed_bps,
                                        eta_secs: snapshot.eta_secs,
                                        elapsed_secs: snapshot.elapsed_secs,
                                        stage: Arc::from(snapshot.stage),
                                    };
                                }
                            }
                            WorkerEvent::Finished { task_id, result } => {
                                state.cancel_flags.remove(&task_id);
                                if let Some(item) = state.tasks.iter_mut().find(|t| t.task_id == task_id) {
                                    item.child_pid = None;
                                    match result {
                                        Ok(()) => {
                                            item.status = TaskStatus::Completed;
                                            any_finished_ok = true;
                                            if item.from_auto_update {
                                                state.auto_completed_batch =
                                                    state.auto_completed_batch.saturating_add(1);
                                            } else if matches!(
                                                item.kind,
                                                TaskKind::Install | TaskKind::Update
                                            ) {
                                                state.manual_completed_batch =
                                                    state.manual_completed_batch.saturating_add(1);
                                            }
                                            if item.kind == TaskKind::Update {
                                                let pkg_id = item.package_id.clone();
                                                let mgr = item.manager;
                                                state.updates.retain(|u| !(u.id == pkg_id && u.manager == mgr));
                                                cache::save_cache(&state.installed, &state.updates, &state.skipped_updates);
                                            }
                                            if matches!(item.kind, TaskKind::Uninstall | TaskKind::ForceUninstall) {
                                                let pkg_id = item.package_id.clone();
                                                let pkg_name = item.package_name.clone();
                                                let mgr = item.manager;
                                                state.installed.retain(|i| !(i.id == pkg_id && i.manager == mgr));
                                                state.installed_selected.remove(&(mgr, pkg_id.clone()));
                                                if !state
                                                    .recently_uninstalled
                                                    .iter()
                                                    .any(|e| e.id == pkg_id.as_ref())
                                                {
                                                    let name_str = pkg_name.as_ref().to_string();
                                                    let id_str = pkg_id.as_ref().to_string();
                                                    state.recently_uninstalled.push(UninstalledEntry {
                                                        name: name_str.clone(),
                                                        id: id_str.clone(),
                                                    });
                                                    // Queue automatic background leftover scan for the uninstalled app
                                                    state.deep_clean_pending.push((name_str, id_str));
                                                }
                                                cache::save_cache(&state.installed, &state.updates, &state.skipped_updates);
                                            }
                                        }
                                        Err(msg) => {
                                            if msg.contains("cancelled") {
                                                item.status = TaskStatus::Cancelled;
                                            } else if msg.contains("Update skipped:")
                                                || msg.contains("-1978335189")
                                                || msg.contains("-1978335145")
                                                || msg
                                                    .to_ascii_lowercase()
                                                    .contains("does not apply to your system")
                                                || msg
                                                    .to_ascii_lowercase()
                                                    .contains("portable package as it has been modified")
                                            {
                                                let pkg_id = item.package_id.clone();
                                                let mgr = item.manager;
                                                let is_modified_portable = msg.contains("-1978335145")
                                                    || msg
                                                        .to_ascii_lowercase()
                                                        .contains("portable package as it has been modified");
                                                let skipped_ver = item
                                                    .version
                                                    .as_ref()
                                                    .map(|v| v.as_ref().to_string())
                                                    .or_else(|| {
                                                        state
                                                            .updates
                                                            .iter()
                                                            .find(|u| u.id == pkg_id && u.manager == mgr)
                                                            .map(|u| u.available_version.as_ref().to_string())
                                                    })
                                                    .unwrap_or_default();
                                                item.status = TaskStatus::Skipped(Arc::from(
                                                    if is_modified_portable {
                                                        "Modified portable package — skipped to prevent auto-update loop."
                                                    } else {
                                                        "Newer version doesn't apply to your system."
                                                    },
                                                ));
                                                state.skipped_updates.retain(|s| {
                                                    !(s.manager == mgr && s.id == pkg_id.as_ref())
                                                });
                                                state.skipped_updates.push(cache::SkippedUpdate {
                                                    manager: mgr,
                                                    id: pkg_id.as_ref().to_string(),
                                                    version: skipped_ver,
                                                });
                                                state
                                                    .updates
                                                    .retain(|u| !(u.id == pkg_id && u.manager == mgr));
                                                let inst_clone = state.installed.clone();
                                                let upd_clone = state.updates.clone();
                                                let skip_clone = state.skipped_updates.clone();
                                                cx.background_spawn(async move {
                                                    cache::save_cache(
                                                        &inst_clone,
                                                        &upd_clone,
                                                        &skip_clone,
                                                    );
                                                })
                                                .detach();
                                            } else {
                                                item.status = TaskStatus::Failed(Arc::from(msg));
                                            }
                                        }
                                    }
                                }
                                state.pump_queue(state.settings.pre_elevate_on_action, cx);
                            }
                        }
                    }

                    let still_active = state.tasks.iter().any(|t| t.status.is_active());
                    if changed {
                        state.ram_mb = working_set_mb();
                        cx.notify();
                    }
                    if !still_active {
                        state.active_poll_task = None;
                        if any_finished_ok {
                            state.trigger_scan(cx);
                        }
                        if !state.deep_clean_pending.is_empty() {
                            let pending = std::mem::take(&mut state.deep_clean_pending);
                            state.trigger_leftover_scan(pending, cx);
                        }
                    }
                    still_active
                })
                .unwrap_or(false);

            if !keep_polling {
                break;
            }
        });

        self.active_poll_task = Some(task);
    }

    pub fn cancel_task(&mut self, task_id: u64, cx: &mut Context<Self>) {
        if let Some(flag) = self.cancel_flags.remove(&task_id) {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(item) = self.tasks.iter_mut().find(|t| t.task_id == task_id)
            && matches!(item.status, TaskStatus::Queued)
        {
            item.status = TaskStatus::Cancelled;
        }
        self.pump_queue(false, cx);
        cx.notify();
    }

    pub fn clear_finished_tasks(&mut self, cx: &mut Context<Self>) {
        self.tasks.retain(|t| t.status.is_active());
        cx.notify();
    }

    fn trim_task_history(&mut self) {
        if self.tasks.len() <= MAX_TASK_HISTORY {
            return;
        }
        let excess = self.tasks.len() - MAX_TASK_HISTORY;
        let mut removed = 0;
        self.tasks.retain(|t| {
            if removed < excess && t.status.is_terminal() {
                removed += 1;
                false
            } else {
                true
            }
        });
    }

    pub fn active_task_for(&self, manager: PackageManager, id: &Arc<str>) -> Option<&TaskItem> {
        self.tasks
            .iter()
            .rev()
            .find(|t| t.manager == manager && &t.package_id == id)
    }

    pub fn is_installed(&self, manager: PackageManager, id: &Arc<str>) -> bool {
        self.installed
            .iter()
            .any(|app| app.manager == manager && app.id.eq_ignore_ascii_case(id))
    }

    pub fn last_scan_label(&self) -> String {
        match self.last_scan_at {
            None if self.is_scanning_updates => match self.cache_saved_at {
                Some(ts) => format!("{} · refreshing…", cache::format_cache_age(ts)),
                None => "scanning now".into(),
            },
            None => match self.cache_saved_at {
                Some(ts) => cache::format_cache_age(ts),
                None => "not checked yet".into(),
            },
            Some(at) => {
                let secs = at.elapsed().as_secs();
                if secs < 10 {
                    "checked just now".into()
                } else if secs < 60 {
                    format!("checked {secs}s ago")
                } else {
                    format!("checked {}m ago", secs / 60)
                }
            }
        }
    }

    pub fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_bg = cx.theme().sidebar;
        let sidebar_fg = cx.theme().sidebar_foreground;
        let sidebar_border = cx.theme().sidebar_border;
        let muted_fg = cx.theme().muted_foreground;
        let success = cx.theme().success;
        let danger = cx.theme().danger;

        let update_count = self.updates.len();
        let active_jobs = self.tasks.iter().filter(|t| t.status.is_active()).count();

        v_flex()
            .w(gpui_kit::rems(13.0))
            .flex_shrink_0()
            .h_full()
            .bg(sidebar_bg)
            .text_color(sidebar_fg)
            .border_r_1()
            .border_color(sidebar_border)
            .p_3()
            .justify_between()
            .child(
                v_flex()
                    .gap_1()
                    .child(self.nav_item(
                        ActiveSection::Discover,
                        "Discover",
                        LucideIcon::Search,
                        0,
                        cx,
                    ))
                    .child(self.nav_item(
                        ActiveSection::Updates,
                        "Updates",
                        LucideIcon::RefreshCw,
                        update_count,
                        cx,
                    ))
                    .child(self.nav_item(
                        ActiveSection::Ignored,
                        "Ignored",
                        LucideIcon::CircleMinus,
                        self.skipped_updates.len()
                            + self
                                .settings
                                .package_policies
                                .values()
                                .filter(|p| {
                                    matches!(
                                        p,
                                        UpdatePolicy::ManualOnly
                                            | UpdatePolicy::IgnoreThisUpdate
                                            | UpdatePolicy::PinVersion
                                    )
                                })
                                .count(),
                        cx,
                    ))
                    .child(self.nav_item(
                        ActiveSection::Installed,
                        "Installed",
                        LucideIcon::PackageCheck,
                        0,
                        cx,
                    ))
                    .child(self.nav_item(
                        ActiveSection::DeepCleaner,
                        "Deep Cleaner",
                        LucideIcon::Trash,
                        self.leftover_items.len(),
                        cx,
                    ))
                    .child(self.nav_item(
                        ActiveSection::Activity,
                        "Activity",
                        LucideIcon::Activity,
                        active_jobs,
                        cx,
                    )),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        v_flex()
                            .px_2p5()
                            .py_2()
                            .gap_1p5()
                            .rounded_md()
                            .bg(cx.theme().background.opacity(0.6))
                            .border_1()
                            .border_color(sidebar_border)
                            .child(div().text_xs().font_medium().text_color(muted_fg).child("Sources"))
                            .children(PackageManager::PRIORITY_ORDER.into_iter().map(|mgr| {
                                let ok = self.availability.is_available(mgr);
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .text_xs()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .size_1p5()
                                                    .rounded_full()
                                                    .bg(if ok { success } else { danger.opacity(0.5) }),
                                            )
                                            .child(div().text_color(sidebar_fg).child(mgr.short_label())),
                                    )
                            })),
                    )
                    .child(self.nav_item(
                        ActiveSection::Settings,
                        "Settings",
                        LucideIcon::Settings,
                        0,
                        cx,
                    )),
            )
    }

    fn nav_item(
        &self,
        section: ActiveSection,
        label: &'static str,
        icon: LucideIcon,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.section == section;
        let bg = if selected {
            cx.theme().sidebar_accent
        } else {
            cx.theme().transparent
        };
        let fg = if selected {
            cx.theme().sidebar_accent_foreground
        } else {
            cx.theme().muted_foreground
        };
        let hover_bg = cx.theme().sidebar_accent.opacity(0.6);

        h_flex()
            .id(SharedString::from(format!("nav:{label}")))
            .w_full()
            .h_8()
            .px_2p5()
            .gap_2p5()
            .items_center()
            .justify_between()
            .rounded_md()
            .bg(bg)
            .text_color(fg)
            .hover(move |el| if selected { el } else { el.bg(hover_bg) })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.section = section;
                if section == ActiveSection::DeepCleaner {
                    this.auto_scan_uninstalled_if_needed(cx);
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .gap_2p5()
                    .items_center()
                    .child(Icon::new(icon).small())
                    .child(
                        div()
                            .text_sm()
                            .when(selected, |el| el.font_medium())
                            .child(label),
                    ),
            )
            .when(count > 0, |this| {
                this.child(
                    Badge::new()
                        .count(count)
                        .color(if selected {
                            cx.theme().primary
                        } else {
                            cx.theme().secondary_foreground.opacity(0.85)
                        }),
                )
            })
    }

    fn render_status_bar(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        let active_tasks: Vec<&TaskItem> =
            self.tasks.iter().filter(|t| t.status.is_active()).collect();
        let active_count = active_tasks.len();

        let left_content = if let Some(first) = active_tasks.first() {
            let (progress, summary) = match &first.status {
                TaskStatus::Running {
                    progress,
                    speed_bps,
                    eta_secs,
                    elapsed_secs,
                    stage,
                } => {
                    let snap = ProgressSnapshot {
                        percent: *progress,
                        speed_bps: *speed_bps,
                        eta_secs: *eta_secs,
                        elapsed_secs: *elapsed_secs,
                        stage: stage.as_ref().to_string(),
                    };
                    (*progress, snap.display_label())
                }
                _ => (None, "Queued".to_string()),
            };
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div().w_24().child(
                        Progress::new("status-bar-progress")
                            .xsmall()
                            .loading(false)
                            .value(progress.unwrap_or(3.0)),
                    ),
                )
                .child(SharedString::from(if active_count == 1 {
                    format!("{} {} · {summary}", first.kind.active_label(), first.package_name)
                } else {
                    format!(
                        "{active_count} active · {} {} · {summary}",
                        first.kind.active_label(),
                        first.package_name
                    )
                }))
                .into_any_element()
        } else if self.is_scanning_updates {
            div()
                .child("Checking Winget, Scoop (portable), and Chocolatey…")
                .into_any_element()
        } else if self.settings.auto_update_enabled {
            div()
                .child(format!(
                    "Idle · Auto-update every {}m",
                    self.settings.auto_update_interval_minutes
                ))
                .into_any_element()
        } else {
            div().child("Idle").into_any_element()
        };

        let task_speed_bps: f64 = active_tasks
            .iter()
            .filter_map(|t| match &t.status {
                TaskStatus::Running { speed_bps, .. } => *speed_bps,
                _ => None,
            })
            .sum();
        let total_speed_bps = self.net_speed_bps.max(task_speed_bps);
        let speed_label = if total_speed_bps >= 1024.0 {
            format!("↓ {}", crate::progress::format_speed(total_speed_bps))
        } else {
            "↓ 0 KB/s".to_string()
        };

        StatusBar::new()
            .left(left_content)
            .right(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(Icon::new(LucideIcon::Download).xsmall())
                            .child(SharedString::from(speed_label)),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(Icon::new(LucideIcon::MemoryStick).xsmall())
                            .child(SharedString::from(format!("{:.1} MB RAM", self.ram_mb))),
                    ),
            )
    }
}

impl Render for ParcelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = cx.theme().is_dark();
        let fg = cx.theme().foreground;
        let bg = cx.theme().background;

        let helper_pid = self.elevated.helper_pid();
        let ram_mb = self.ram_mb;
        let is_scanning = self.is_scanning_updates;
        let is_searching = self.is_searching;
        let active_proc_rows: Vec<(u64, String, String, Option<u32>)> = self
            .tasks
            .iter()
            .filter(|t| t.status.is_active())
            .map(|t| {
                let status_label = match &t.status {
                    TaskStatus::Running { progress, stage, .. } => match progress {
                        Some(p) => format!("{stage} ({p:.0}%)"),
                        None => stage.as_ref().to_string(),
                    },
                    _ => "Queued".to_string(),
                };
                (
                    t.task_id,
                    format!("{} · {}", t.manager.as_str(), t.package_name),
                    status_label,
                    t.child_pid,
                )
            })
            .collect();
        let process_count = 1
            + usize::from(helper_pid.is_some())
            + active_proc_rows.len()
            + usize::from(is_scanning)
            + usize::from(is_searching);
        let weak_proc = cx.entity().downgrade();

        v_flex()
            .size_full()
            .bg(bg)
            .text_color(fg)
            // Native-style draggable TitleBar
            .child(
                TitleBar::new()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::default().data(CARDBOARD_BOX_SVG).small())
                            .child(div().text_sm().font_semibold().text_color(fg).child("allgetgpui")),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .pr_2()
                            // Quick command palette menu (navigation, Update all, Export/Import)
                            .child({
                                let weak_cmd = cx.entity().downgrade();
                                Button::new("titlebar-commands-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(LucideIcon::Search).xsmall())
                                    .label("Commands")
                                    .dropdown_menu(move |menu, _, _| {
                                        let w_disc = weak_cmd.clone();
                                        let w_upd = weak_cmd.clone();
                                        let w_inst = weak_cmd.clone();
                                        let w_act = weak_cmd.clone();
                                        let w_set = weak_cmd.clone();
                                        let w_chk = weak_cmd.clone();
                                        let w_all = weak_cmd.clone();
                                        let w_exp = weak_cmd.clone();
                                        let w_imp = weak_cmd.clone();
                                        menu.label("Quick actions")
                                            .item(
                                                PopupMenuItem::new("Check for updates")
                                                    .icon(Icon::new(LucideIcon::RefreshCw).xsmall())
                                                    .on_click(move |_, _, cx| {
                                                        let _ = w_chk.update(cx, |this, cx| {
                                                            this.section = ActiveSection::Updates;
                                                            this.trigger_scan(cx);
                                                        });
                                                    }),
                                            )
                                            .item(
                                                PopupMenuItem::new("Update all pending apps")
                                                    .icon(Icon::new(LucideIcon::Zap).xsmall())
                                                    .on_click(move |_, window, cx| {
                                                        let _ = w_all.update(cx, |this, cx| {
                                                            this.section = ActiveSection::Updates;
                                                            this.update_all(window, cx);
                                                        });
                                                    }),
                                            )
                                            .separator()
                                            .label("Navigate")
                                            .item(PopupMenuItem::new("Discover").on_click(move |_, _, cx| {
                                                let _ = w_disc.update(cx, |t, cx| { t.section = ActiveSection::Discover; cx.notify(); });
                                            }))
                                            .item(PopupMenuItem::new("Updates").on_click(move |_, _, cx| {
                                                let _ = w_upd.update(cx, |t, cx| { t.section = ActiveSection::Updates; cx.notify(); });
                                            }))
                                            .item(PopupMenuItem::new("Installed").on_click(move |_, _, cx| {
                                                let _ = w_inst.update(cx, |t, cx| { t.section = ActiveSection::Installed; cx.notify(); });
                                            }))
                                            .item(PopupMenuItem::new("Activity").on_click(move |_, _, cx| {
                                                let _ = w_act.update(cx, |t, cx| { t.section = ActiveSection::Activity; cx.notify(); });
                                            }))
                                            .item(PopupMenuItem::new("Settings").on_click(move |_, _, cx| {
                                                let _ = w_set.update(cx, |t, cx| { t.section = ActiveSection::Settings; cx.notify(); });
                                            }))
                                            .separator()
                                            .label("Manifest")
                                            .item(PopupMenuItem::new("Export installed manifest").on_click(move |_, window, cx| {
                                                let _ = w_exp.update(cx, |t, cx| { t.export_installed_manifest(window, cx); });
                                            }))
                                            .item(PopupMenuItem::new("Import manifest").on_click(move |_, window, cx| {
                                                let _ = w_imp.update(cx, |t, cx| { t.import_installed_manifest(window, cx); });
                                            }))
                                    })
                            })
                            // Dropdown showing EVERY process related to allgetgpui
                            .child(
                                Button::new("titlebar-processes-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(LucideIcon::Activity).xsmall())
                                    .label(format!("Processes ({process_count})"))
                                    .dropdown_menu(move |mut menu, _, _| {
                                        menu = menu
                                            .label("allgetgpui processes")
                                            .item(
                                                PopupMenuItem::new(format!(
                                                    "allgetgpui.exe (UI)  ·  PID {}  ·  {ram_mb:.1} MB",
                                                    std::process::id()
                                                ))
                                                .icon(Icon::new(LucideIcon::Package2).xsmall())
                                                .disabled(true),
                                            );

                                        if let Some(pid) = helper_pid {
                                            let weak_rel = weak_proc.clone();
                                            menu = menu.item(
                                                PopupMenuItem::new(format!(
                                                    "Admin helper  ·  PID {pid}  (click to release)"
                                                ))
                                                .icon(Icon::new(LucideIcon::ShieldCheck).xsmall())
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak_rel.update(cx, |this, cx| {
                                                        this.release_admin(cx);
                                                    });
                                                }),
                                            );
                                        } else {
                                            menu = menu.item(
                                                PopupMenuItem::new("Admin helper  ·  Inactive")
                                                    .icon(Icon::new(LucideIcon::Shield).xsmall())
                                                    .disabled(true),
                                            );
                                        }

                                        if is_scanning || is_searching || !active_proc_rows.is_empty()
                                        {
                                            menu = menu.separator().label("Active tasks");
                                        }
                                        if is_scanning {
                                            menu = menu.item(
                                                PopupMenuItem::new("Background update scan (winget / scoop / choco)")
                                                    .icon(Icon::new(LucideIcon::RefreshCw).xsmall())
                                                    .disabled(true),
                                            );
                                        }
                                        if is_searching {
                                            menu = menu.item(
                                                PopupMenuItem::new("Parallel package search")
                                                    .icon(Icon::new(LucideIcon::Search).xsmall())
                                                    .disabled(true),
                                            );
                                        }
                                        for (tid, title, status, pid) in &active_proc_rows {
                                            let pid_str = pid
                                                .map_or_else(|| "starting".into(), |p| format!("PID {p}"));
                                            let tid_copy = *tid;
                                            let weak_cancel = weak_proc.clone();
                                            menu = menu.item(
                                                PopupMenuItem::new(format!(
                                                    "{title}  ·  {pid_str}  ·  {status}  (Cancel)"
                                                ))
                                                .icon(Icon::new(LucideIcon::Terminal).xsmall())
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak_cancel.update(cx, |this, cx| {
                                                        this.cancel_task(tid_copy, cx);
                                                    });
                                                }),
                                            );
                                        }

                                        let weak_open = weak_proc.clone();
                                        menu.separator().item(
                                            PopupMenuItem::new("Open Activity view")
                                                .icon(Icon::new(LucideIcon::Activity).xsmall())
                                                .on_click(move |_, _, cx| {
                                                    let _ = weak_open.update(cx, |this, cx| {
                                                        this.section = ActiveSection::Activity;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("titlebar-tray-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(LucideIcon::ChevronDown).xsmall())
                                    .tooltip("Hide to system tray")
                                    .on_click(|_, _, _| {
                                        tray::hide_main_window();
                                    }),
                            )
                            .child(
                                Button::new("titlebar-theme-btn")
                                    .ghost()
                                    .xsmall()
                                    .icon(
                                        Icon::new(if is_dark {
                                            LucideIcon::Sun
                                        } else {
                                            LucideIcon::Moon
                                        })
                                        .xsmall(),
                                    )
                                    .tooltip("Toggle theme")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_theme(window, cx);
                                    })),
                            ),
                    ),
            )
            // Main workspace row: sidebar + active pane
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .items_stretch()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .child(match self.section {
                                ActiveSection::Discover => {
                                    search_view::render_search_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::Updates => {
                                    updates_view::render_updates_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::Ignored => {
                                    ignored_view::render_ignored_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::Installed => {
                                    installed_view::render_installed_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::DeepCleaner => {
                                    deep_cleaner_view::render_deep_cleaner_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::Activity => {
                                    queue_view::render_queue_view(self, window, cx)
                                        .into_any_element()
                                }
                                ActiveSection::Settings => {
                                    settings_view::render_settings_view(self, window, cx)
                                        .into_any_element()
                                }
                            })
                            // Subtle 160ms exponential ease-out fade on view switch (honors reduce_motion).
                            .with_animation(
                                SharedString::from(format!("section-fade:{:?}", self.section)),
                                Animation::new(Duration::from_millis(160))
                                    .with_easing(ease_out_cubic),
                                |el, delta| el.opacity(0.45 + 0.55 * delta),
                            ),
                    ),
            )
            // Compact bottom status bar with live progress and RAM readout
            .child(self.render_status_bar(cx))
    }
}
