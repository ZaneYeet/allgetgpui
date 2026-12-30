#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod cache;
mod dedup;
mod elevation;
mod engine;
mod error;
mod github;
mod logger;
mod memory;
mod model;
mod network;
mod parser;
mod progress;
mod settings;
mod single_instance;
mod theme;
mod tray;
mod ui;
mod uninstaller;

use gpui_kit::component::TitleBar;
use gpui_kit::{AppContext as _, Bounds, Size, WindowBounds, WindowOptions, px};

fn main() {
    std::panic::set_hook(Box::new(|info| {
        logger::error(&format!("PANIC: {info}"));
    }));

    let mut helper_pipe: Option<String> = None;
    let mut parent_pid: Option<u32> = None;
    let mut client_sid: Option<String> = None;
    let mut start_minimized = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--helper-pipe" => helper_pipe = args.next(),
            "--parent-pid" => {
                parent_pid = args.next().and_then(|s| s.parse::<u32>().ok());
            }
            "--client-sid" => client_sid = args.next(),
            "--minimized" => start_minimized = true,
            _ => {}
        }
    }

    // Fast-path: elevated helper bypasses single-instance lock so it runs alongside the GUI.
    if let Some(pipe_name) = helper_pipe {
        if let Err(err) = elevation::run_helper_server(&pipe_name, parent_pid, client_sid.as_deref()) {
            logger::error(&format!("Helper server failed: {err}"));
            std::process::exit(1);
        }
        return;
    }

    // Enforce single running GUI instance — wakes the existing window and exits if already open.
    let Some(_instance_guard) = single_instance::acquire() else {
        logger::info("Existing allgetgpui instance detected; focusing it and exiting");
        return;
    };

    // Clean up any leftover self-update installer after a completed upgrade.
    if let Some(upd_dir) = dirs::data_local_dir().map(|d| d.join("allgetgpui").join("updates")) {
        let stale = upd_dir.join("allgetgpui-installer.exe");
        if stale.is_file() {
            let _ = std::fs::remove_file(stale);
        }
    }

    logger::info(&format!(
        "allgetgpui starting (pid={}, minimized={start_minimized}, elevated={})",
        std::process::id(),
        elevation::is_process_elevated()
    ));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let bounds = Bounds::centered(None, Size::new(px(1100.0), px(720.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(Size::new(px(820.0), px(540.0))),
                show: !start_minimized,
                ..TitleBar::window_options()
            };

            let _ = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::ParcelApp::new(window, cx))
            });
        });
}
