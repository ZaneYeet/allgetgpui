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
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};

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
        // Send WM_WAKE_EXISTING (WM_APP + 43) to the existing tray window so it restores the GUI.
        // Retry briefly in case the first instance is still initializing its tray window at login.
        let class_name: Vec<u16> = OsStr::new(WAKE_EVENT_MSG)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        for _ in 0..10 {
            let tray_hwnd = unsafe { FindWindowW(class_name.as_ptr(), std::ptr::null()) };
            if !tray_hwnd.is_null() {
                unsafe {
                    PostMessageW(tray_hwnd, WM_APP + 43, 0, 0);
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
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
