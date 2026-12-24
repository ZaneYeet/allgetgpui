//! Single-instance guard for `allgetgpui` using a Win32 named mutex.
//!
//! When a user launches a second copy while `allgetgpui` is already running
//! (including when it is hidden in the system tray), the second copy restores
//! the existing window to the foreground and exits cleanly.

#[cfg(target_os = "windows")]
mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };

    const MUTEX_NAME: &str = r"Local\allgetgpui-single-instance";
    const WAKE_EVENT_MSG: &str = "allgetgpuiTrayWindowClass";

    pub struct InstanceGuard {
        handle: HANDLE,
    }

    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }

    /// Try to acquire the single-instance lock.
    ///
    /// Returns `Some(guard)` if this is the only running GUI instance.
    /// Returns `None` if another instance is already running (and attempts to restore it).
    #[must_use]
    pub fn acquire() -> Option<InstanceGuard> {
        let wide_name: Vec<u16> = OsStr::new(MUTEX_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: Valid null-terminated UTF-16 mutex name; handle ownership transfers to InstanceGuard.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, wide_name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            wake_existing_instance();
            return None;
        }
        Some(InstanceGuard { handle })
    }

    fn wake_existing_instance() {
        // Send WM_SHOW_EXISTING (WM_APP + 43) to the existing tray window so it restores the GUI.
        let class_name: Vec<u16> = OsStr::new(WAKE_EVENT_MSG)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let tray_hwnd = FindWindowW(class_name.as_ptr(), std::ptr::null());
            if !tray_hwnd.is_null() {
                use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
                PostMessageW(tray_hwnd, WM_APP + 43, 0, 0);
            } else {
                // Fallback: locate a window titled "allgetgpui".
                let title: Vec<u16> = OsStr::new("allgetgpui")
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                if !hwnd.is_null() {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win {
    pub struct InstanceGuard;
    #[must_use]
    pub fn acquire() -> Option<InstanceGuard> {
        Some(InstanceGuard)
    }
}

pub use win::acquire;
