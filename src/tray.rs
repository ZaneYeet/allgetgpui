//! Lightweight native Windows system tray icon (zero extra crates, 0% idle CPU).
//!
//! Menu items:
//! - Open Parcel
//! - Check for updates
//! - Start with Windows (checkmark synced with HKCU Run key)
//! - Exit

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
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, DeleteObject, HBITMAP,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, EnumWindows, GetCursorPos, GetMessageW, GetWindowThreadProcessId,
        HICON, ICONINFO, IsWindowVisible, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
        MSG, PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow, SW_HIDE,
        SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, TranslateMessage,
        DispatchMessageW, WM_APP, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
        WNDCLASSW,
    };

    const WM_TRAY_ICON: u32 = WM_APP + 42;
    const WM_WAKE_EXISTING: u32 = WM_APP + 43;
    const ID_OPEN: usize = 1001;
    const ID_CHECK: usize = 1002;
    const ID_AUTOSTART: usize = 1003;
    const ID_EXIT: usize = 1004;

    static TRAY_TX: OnceLock<Mutex<Sender<TrayCommand>>> = OnceLock::new();
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Capture the main Parcel window HWND belonging to this process (excluding our hidden tray HWND).
    #[must_use]
    pub fn find_main_window() -> Option<HWND> {
        let cached = MAIN_HWND.load(Ordering::Relaxed);
        if cached != 0 {
            return Some(cached as HWND);
        }

        let tray_hwnd = TRAY_HWND.load(Ordering::Relaxed) as HWND;
        let my_pid = std::process::id();
        struct SearchCtx {
            pid: u32,
            tray: HWND,
            found: HWND,
        }
        let mut ctx = SearchCtx {
            pid: my_pid,
            tray: tray_hwnd,
            found: std::ptr::null_mut(),
        };

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
            let ctx = unsafe { &mut *(lparam as *mut SearchCtx) };
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if pid == ctx.pid && hwnd != ctx.tray && unsafe { IsWindowVisible(hwnd) } != 0 {
                ctx.found = hwnd;
                return 0; // stop
            }
            1
        }

        unsafe {
            EnumWindows(Some(enum_proc), (&mut ctx as *mut SearchCtx) as LPARAM);
        }
        if !ctx.found.is_null() {
            MAIN_HWND.store(ctx.found as isize, Ordering::Relaxed);
            Some(ctx.found)
        } else {
            None
        }
    }

    /// Bring the main Parcel window to the front (restoring from tray or minimized state).
    pub fn show_main_window() {
        if let Some(hwnd) = find_main_window() {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// Hide the main Parcel window to the system tray (keeping auto-update running).
    pub fn hide_main_window() {
        if let Some(hwnd) = find_main_window() {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// Create a crisp 16×16 kraft cardboard box icon directly in memory (zero external `.ico` files).
    unsafe fn create_parcel_icon() -> HICON {
        const SIZE: usize = 16;
        // Warm kraft cardboard box with open flaps & cream packing tape (BGRA format).
        let mut color_pixels = [0u32; SIZE * SIZE];
        for y in 0..SIZE {
            for x in 0..SIZE {
                let in_body = (2..=13).contains(&x) && (5..=14).contains(&y);
                let in_left_flap = (1..=7).contains(&x) && (2..=4).contains(&y) && (x + y >= 4);
                let in_right_flap = (8..=14).contains(&x) && (2..=4).contains(&y) && ((15 - x) + y >= 4);
                let px = if in_body {
                    let is_edge = x == 2 || x == 13 || y == 14;
                    let is_tape = (7..=8).contains(&x) && (5..=9).contains(&y);
                    let is_seam = y == 5;
                    if is_edge {
                        0xFF30_5680 // dark kraft border (#805630)
                    } else if is_tape {
                        0xFFB2_D4E8 // cream packing tape (#E8D4B2)
                    } else if is_seam {
                        0xFF3C_6694 // top flap shadow (#94663C)
                    } else if x >= 8 {
                        0xFF54_88BA // shaded right face (#BA8854)
                    } else {
                        0xFF6A_A0D0 // warm kraft front (#D0A06A)
                    }
                } else if in_left_flap || in_right_flap {
                    if in_left_flap {
                        0xFF7C_B2E0 // lit left flap (#E0B27C)
                    } else {
                        0xFF62_96C6 // right flap (#C69662)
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
        let hbm_mask: HBITMAP = unsafe {
            CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, mask_bits.as_ptr().cast())
        };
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

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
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
            WM_DESTROY => {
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
                    0,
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
                let mut nid: NOTIFYICONDATAW = zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.uCallbackMessage = WM_TRAY_ICON;
                nid.hIcon = icon;
                let tip = wide("allgetgpui — Package Manager");
                let copy_len = tip.len().min(nid.szTip.len());
                nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

                if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
                    crate::logger::warn("Shell_NotifyIconW(NIM_ADD) returned 0");
                } else {
                    crate::logger::info("System tray icon added");
                }

                let mut msg: MSG = zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                Shell_NotifyIconW(NIM_DELETE, &nid);
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
            })
            .ok();
    }

    /// Remove the tray icon cleanly before exiting.
    pub fn remove_tray() {
        let raw = TRAY_HWND.swap(0, Ordering::Relaxed);
        if raw != 0 {
            let hwnd = raw as HWND;
            unsafe {
                let mut nid: NOTIFYICONDATAW = zeroed();
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                Shell_NotifyIconW(NIM_DELETE, &nid);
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

pub fn remove_tray() {
    #[cfg(target_os = "windows")]
    win::remove_tray();
}
