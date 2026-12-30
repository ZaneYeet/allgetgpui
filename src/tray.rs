//! Lightweight native Windows system tray icon (zero extra crates, 0% idle CPU).
//!
//! Reliability & deadlock-safety guarantees:
//! - Registers `"TaskbarCreated"` and retries `Shell_NotifyIconW(NIM_ADD)` on startup so
//!   autostarted (`--minimized`) instances always appear in the system tray even when
//!   launched before `explorer.exe` finishes initializing the taskbar.
//! - Finds the main GPUI window even when it is initially hidden (`--minimized` /
//!   `IsWindowVisible == 0`), fixing the bug where reopening from tray or second launch failed.
//! - Uses `ShowWindowAsync` and thread-local `Shell_NotifyIconW(NIM_DELETE)` on `WM_CLOSE`
//!   so closing/exiting never deadlocks the UI thread or freezes the Windows shell.

use std::sync::mpsc::Sender;

/// Commands sent from the Win32 tray thread to the GPUI app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Open,
    CheckUpdates,
    ToggleAutostart,
    Exit,
}

#[cfg(target_os = "windows")]
mod win {
    use super::TrayCommand;
    use std::ffi::OsStr;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
        GetCursorPos, GetMessageW, GetWindow, GetWindowLongW, GetWindowThreadProcessId, GW_OWNER,
        GWL_EXSTYLE, GWL_STYLE, HICON, ICONINFO, IsIconic, IsWindow, IsWindowVisible, KillTimer,
        MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, ShowWindowAsync,
        SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu,
        TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL,
        WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_TOOLWINDOW,
    };

    const WM_TRAY_ICON: u32 = WM_APP + 42;
    const WM_WAKE_EXISTING: u32 = WM_APP + 43;
    const ID_OPEN: usize = 1001;
    const ID_CHECK: usize = 1002;
    const ID_AUTOSTART: usize = 1003;
    const ID_EXIT: usize = 1004;
    const TIMER_RETRY_TRAY: usize = 2001;
    const MAX_TRAY_RETRIES: u32 = 60; // up to ~60s after boot

    static TRAY_TX: OnceLock<Mutex<Sender<TrayCommand>>> = OnceLock::new();
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
    static ICON_ADDED: AtomicBool = AtomicBool::new(false);
    static TRAY_RETRY_COUNT: AtomicU32 = AtomicU32::new(0);
    static TRAY_ICON_HANDLE: AtomicIsize = AtomicIsize::new(0);

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn is_system_helper_class(hwnd: HWND) -> bool {
        let mut buf = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(
            class.as_str(),
            "allgetgpuiTrayWindowClass" | "IME" | "MSCTFIME UI" | "CicMarshalWndClass"
        )
    }

    /// Capture the main Parcel window HWND belonging to this process (excluding our hidden tray
    /// HWND and IME helper windows). Crucially, this **also finds hidden windows** created with
    /// `--minimized` (`show: false`).
    #[must_use]
    pub fn find_main_window() -> Option<HWND> {
        let cached = MAIN_HWND.load(Ordering::Relaxed);
        if cached != 0 {
            let hwnd = cached as HWND;
            if unsafe { IsWindow(hwnd) } != 0 {
                return Some(hwnd);
            }
            MAIN_HWND.store(0, Ordering::Relaxed);
        }

        let tray_hwnd = TRAY_HWND.load(Ordering::Relaxed) as HWND;
        let my_pid = std::process::id();
        struct SearchCtx {
            pid: u32,
            tray: HWND,
            preferred: HWND,
            fallback: HWND,
        }
        let mut ctx = SearchCtx {
            pid: my_pid,
            tray: tray_hwnd,
            preferred: std::ptr::null_mut(),
            fallback: std::ptr::null_mut(),
        };

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut SearchCtx) };
            if hwnd == ctx.tray {
                return 1;
            }
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid != ctx.pid {
                return 1;
            }
            if is_system_helper_class(hwnd) {
                return 1;
            }
            let owner = unsafe { GetWindow(hwnd, GW_OWNER) };
            if !owner.is_null() {
                return 1;
            }
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & WS_EX_TOOLWINDOW) != 0 {
                return 1;
            }
            // Prefer visible top-level window with a caption (normal GPUI window).
            if (style & WS_CAPTION) != 0 {
                if unsafe { IsWindowVisible(hwnd) } != 0 {
                    ctx.preferred = hwnd;
                    return 0;
                }
                if ctx.preferred.is_null() {
                    ctx.preferred = hwnd;
                }
            } else if ctx.fallback.is_null() {
                ctx.fallback = hwnd;
            }
            1
        }

        unsafe {
            EnumWindows(Some(enum_proc), (&mut ctx as *mut SearchCtx) as LPARAM);
        }
        let found = if !ctx.preferred.is_null() {
            ctx.preferred
        } else {
            ctx.fallback
        };
        if !found.is_null() {
            MAIN_HWND.store(found as isize, Ordering::Relaxed);
            Some(found)
        } else {
            None
        }
    }

    /// Bring the main Parcel window to the front (restoring from tray or minimized state).
    /// Uses `ShowWindowAsync` to avoid cross-thread `SendMessage` deadlocks with GPUI/DWM.
    pub fn show_main_window() {
        if let Some(hwnd) = find_main_window() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindowAsync(hwnd, SW_RESTORE);
                } else {
                    ShowWindowAsync(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// Hide the main Parcel window to the system tray (keeping auto-update running).
    /// Uses `ShowWindowAsync` to avoid cross-thread `SendMessage` deadlocks.
    pub fn hide_main_window() {
        if let Some(hwnd) = find_main_window() {
            unsafe {
                ShowWindowAsync(hwnd, SW_HIDE);
            }
        }
    }

    pub fn is_main_window_visible() -> bool {
        find_main_window().is_some_and(|hwnd| unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
        })
    }

    /// Show a real native Windows 10/11 toast notification via WinRT `ToastNotificationManager`.
    ///
    /// Runs off the UI thread using a static, zero-interpolation PowerShell script with
    /// XML-escaped title/body passed via environment variables (`ALLGETGPUI_TOAST_TITLE` /
    /// `ALLGETGPUI_TOAST_BODY`). Uses Windows' built-in registered PowerShell AUMID so it
    /// works reliably on unpackaged `.exe` builds without needing MSIX registration.
    pub fn show_system_notification(title: &str, body: &str) {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
[Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]|Out-Null;\
[Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom.XmlDocument,ContentType=WindowsRuntime]|Out-Null;\
$t=[System.Security.SecurityElement]::Escape($env:ALLGETGPUI_TOAST_TITLE);\
$b=[System.Security.SecurityElement]::Escape($env:ALLGETGPUI_TOAST_BODY);\
$xml=New-Object Windows.Data.Xml.Dom.XmlDocument;\
$xml.LoadXml('<toast><visual><binding template=\"ToastGeneric\"><text>'+$t+'</text><text>'+$b+'</text></binding></visual></toast>');\
$toast=[Windows.UI.Notifications.ToastNotification]::new($xml);\
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($toast)";

        let title_owned = title.to_string();
        let body_owned = body.to_string();
        let _ = std::thread::Builder::new()
            .name("allgetgpui-toast".into())
            .spawn(move || {
                let status = Command::new("powershell.exe")
                    .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
                    .env("ALLGETGPUI_TOAST_TITLE", title_owned)
                    .env("ALLGETGPUI_TOAST_BODY", body_owned)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
                if let Err(err) = status {
                    crate::logger::warn(&format!("Toast notification spawn failed: {err}"));
                }
            });
    }

    /// Create a crisp 16×16 kraft cardboard box icon directly in memory (zero external `.ico` files).
    unsafe fn create_parcel_icon() -> HICON {
        const SIZE: usize = 16;
        let mut color_pixels = [0u32; SIZE * SIZE];
        for y in 0..SIZE {
            for x in 0..SIZE {
                let in_body = (2..=13).contains(&x) && (5..=14).contains(&y);
                let in_left_flap = (1..=7).contains(&x) && (2..=4).contains(&y) && (x + y >= 4);
                let in_right_flap =
                    (8..=14).contains(&x) && (2..=4).contains(&y) && ((15 - x) + y >= 4);
                let px = if in_body {
                    let is_edge = x == 2 || x == 13 || y == 14;
                    let is_tape = (7..=8).contains(&x) && (5..=9).contains(&y);
                    let is_seam = y == 5;
                    if is_edge {
                        0xFF30_5680
                    } else if is_tape {
                        0xFFB2_D4E8
                    } else if is_seam {
                        0xFF3C_6694
                    } else if x >= 8 {
                        0xFF54_88BA
                    } else {
                        0xFF6A_A0D0
                    }
                } else if in_left_flap || in_right_flap {
                    if in_left_flap {
                        0xFF7C_B2E0
                    } else {
                        0xFF62_96C6
                    }
                } else {
                    0x0000_0000
                };
                color_pixels[y * SIZE + x] = px;
            }
        }
        let mask_bits = [0u8; SIZE * 4];
        let hbm_color: HBITMAP = unsafe {
            CreateBitmap(
                SIZE as i32,
                SIZE as i32,
                1,
                32,
                color_pixels.as_ptr().cast(),
            )
        };
        let hbm_mask: HBITMAP =
            unsafe { CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, mask_bits.as_ptr().cast()) };
        let mut info: ICONINFO = unsafe { zeroed() };
        info.fIcon = 1;
        info.hbmMask = hbm_mask;
        info.hbmColor = hbm_color;
        let icon = unsafe { CreateIconIndirect(&info) };
        unsafe {
            DeleteObject(hbm_color.cast());
            DeleteObject(hbm_mask.cast());
        }
        icon
    }

    unsafe fn build_notify_icon_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = icon;
        let tip = wide("allgetgpui — Package Manager");
        let copy_len = tip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
        nid
    }

    unsafe fn try_add_tray_icon(hwnd: HWND, icon: HICON) -> bool {
        let nid = unsafe { build_notify_icon_data(hwnd, icon) };
        // Always execute NIM_ADD on the tray thread that owns `hwnd`.
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0;
        ICON_ADDED.store(ok, Ordering::Relaxed);
        ok
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if taskbar_created != 0 && msg == taskbar_created {
            let icon = TRAY_ICON_HANDLE.load(Ordering::Relaxed) as HICON;
            if !icon.is_null() {
                if unsafe { try_add_tray_icon(hwnd, icon) } {
                    crate::logger::info("System tray icon re-added after TaskbarCreated");
                    unsafe {
                        KillTimer(hwnd, TIMER_RETRY_TRAY);
                    }
                } else {
                    TRAY_RETRY_COUNT.store(0, Ordering::Relaxed);
                    unsafe {
                        SetTimer(hwnd, TIMER_RETRY_TRAY, 1000, None);
                    }
                }
            }
            return 0;
        }

        match msg {
            WM_TRAY_ICON => {
                let event = (lparam & 0xFFFF) as u32;
                if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    show_main_window();
                    if let Some(lock) = TRAY_TX.get()
                        && let Ok(tx) = lock.lock()
                    {
                        let _ = tx.send(TrayCommand::Open);
                    }
                } else if event == WM_RBUTTONUP {
                    unsafe {
                        show_context_menu(hwnd);
                    }
                }
                0
            }
            WM_WAKE_EXISTING => {
                show_main_window();
                if let Some(lock) = TRAY_TX.get()
                    && let Ok(tx) = lock.lock()
                {
                    let _ = tx.send(TrayCommand::Open);
                }
                0
            }
            WM_TIMER if wparam == TIMER_RETRY_TRAY => {
                let icon = TRAY_ICON_HANDLE.load(Ordering::Relaxed) as HICON;
                if !icon.is_null() && unsafe { try_add_tray_icon(hwnd, icon) } {
                    crate::logger::info("System tray icon added on startup retry");
                    unsafe {
                        KillTimer(hwnd, TIMER_RETRY_TRAY);
                    }
                } else {
                    let count = TRAY_RETRY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                    if count >= MAX_TRAY_RETRIES {
                        crate::logger::warn(
                            "System tray icon retry limit reached; waiting for TaskbarCreated",
                        );
                        unsafe {
                            KillTimer(hwnd, TIMER_RETRY_TRAY);
                        }
                    }
                }
                0
            }
            WM_CLOSE => {
                unsafe {
                    KillTimer(hwnd, TIMER_RETRY_TRAY);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                if ICON_ADDED.swap(false, Ordering::Relaxed) {
                    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
                    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = 1;
                    unsafe {
                        Shell_NotifyIconW(NIM_DELETE, &nid);
                    }
                }
                TRAY_HWND.store(0, Ordering::Relaxed);
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let autostart = crate::autostart::is_autostart_enabled();

        let open_txt = wide("Open allgetgpui");
        let check_txt = wide("Check for updates");
        let auto_txt = wide("Start with Windows");
        let exit_txt = wide("Exit");

        unsafe {
            AppendMenuW(menu, MF_STRING, ID_OPEN, open_txt.as_ptr());
            AppendMenuW(menu, MF_STRING, ID_CHECK, check_txt.as_ptr());
            AppendMenuW(
                menu,
                MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
                ID_AUTOSTART,
                auto_txt.as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, ID_EXIT, exit_txt.as_ptr());

            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | 0x0100, // TPM_RETURNCMD
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            // Required by Win32 docs so the taskbar releases menu focus cleanly.
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);

            let tray_cmd = match cmd as usize {
                ID_OPEN => {
                    show_main_window();
                    Some(TrayCommand::Open)
                }
                ID_CHECK => Some(TrayCommand::CheckUpdates),
                ID_AUTOSTART => Some(TrayCommand::ToggleAutostart),
                ID_EXIT => Some(TrayCommand::Exit),
                _ => None,
            };
            if let Some(c) = tray_cmd
                && let Some(lock) = TRAY_TX.get()
                && let Ok(tx) = lock.lock()
            {
                let _ = tx.send(c);
            }
        }
    }

    pub fn spawn_tray(tx: Sender<TrayCommand>) {
        let _ = TRAY_TX.set(Mutex::new(tx));

        std::thread::Builder::new()
            .name("parcel-tray".into())
            .spawn(move || unsafe {
                let taskbar_msg_name = wide("TaskbarCreated");
                let taskbar_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());
                TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Relaxed);

                let hinst = GetModuleHandleW(std::ptr::null());
                let class_name = wide("allgetgpuiTrayWindowClass");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: hinst,
                    lpszClassName: class_name.as_ptr(),
                    ..zeroed()
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    crate::logger::error("Failed to create hidden tray window");
                    return;
                }
                TRAY_HWND.store(hwnd as isize, Ordering::Relaxed);

                let icon = create_parcel_icon();
                TRAY_ICON_HANDLE.store(icon as isize, Ordering::Relaxed);

                if try_add_tray_icon(hwnd, icon) {
                    crate::logger::info("System tray icon added");
                } else {
                    // Common on Windows boot when autostart runs before Explorer's tray is ready.
                    crate::logger::warn(
                        "Shell_NotifyIconW(NIM_ADD) returned 0; scheduling retry timer",
                    );
                    TRAY_RETRY_COUNT.store(0, Ordering::Relaxed);
                    SetTimer(hwnd, TIMER_RETRY_TRAY, 1000, None);
                }

                let mut msg: MSG = zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                // Cleanup on exit if WM_DESTROY didn't already remove the icon.
                if ICON_ADDED.swap(false, Ordering::Relaxed) {
                    let mut nid: NOTIFYICONDATAW = zeroed();
                    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = 1;
                    Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                TRAY_ICON_HANDLE.store(0, Ordering::Relaxed);
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
            })
            .ok();
    }

    /// Asynchronously ask the tray thread to remove its icon and exit its message loop.
    ///
    /// Never calls `Shell_NotifyIconW(NIM_DELETE)` from the UI thread, preventing cross-thread
    /// Explorer/shell deadlocks when closing the app.
    pub fn remove_tray() {
        let raw = TRAY_HWND.load(Ordering::Relaxed);
        if raw != 0 {
            let hwnd = raw as HWND;
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
}

pub fn spawn_tray(tx: Sender<TrayCommand>) {
    #[cfg(target_os = "windows")]
    win::spawn_tray(tx);
    #[cfg(not(target_os = "windows"))]
    let _ = tx;
}

pub fn show_main_window() {
    #[cfg(target_os = "windows")]
    win::show_main_window();
}

pub fn hide_main_window() {
    #[cfg(target_os = "windows")]
    win::hide_main_window();
}

#[must_use]
pub fn is_main_window_visible() -> bool {
    #[cfg(target_os = "windows")]
    {
        win::is_main_window_visible()
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Show a native Windows notification via the system tray icon.
pub fn show_system_notification(title: &str, body: &str) {
    #[cfg(target_os = "windows")]
    win::show_system_notification(title, body);
    #[cfg(not(target_os = "windows"))]
    let _ = (title, body);
}

pub fn remove_tray() {
    #[cfg(target_os = "windows")]
    win::remove_tray();
}
